//! Projectiles (spec 42): what flies, how it is launched, and how it moves
//! one tick at a time among blocks and entities.
//!
//! Two kinds share the flight: a projectile config (the newer kind, the
//! one clients are sent) and a projectile asset (the older kind, thrown
//! spears and creature shots). Each tick integrates gravity and air drag
//! (one symplectic Euler step), sweeps the projectile's box along the
//! move against entities and then blocks, and ends in a bounce, a rest on
//! a block, a stop in an entity, or a plain move. The numbers follow the
//! official server's order of operations so paths agree within float
//! noise.

use std::collections::HashMap;

use aerie_protocol::proto as p;
use serde_json::Value;

use crate::trig;

/// A box around a position: min x, y, z, then max x, y, z.
pub type Aabb = [f64; 6];

/// The names of the server table and its models among the start-up
/// extras.
pub const TABLE: &str = "projectiles";
pub const MODELS: &str = "projectile_models";

/// Below this squared step a body is still.
const STILL: f64 = 1.0000000000000002e-10;
/// Velocity components this small are zero.
const MIN_VELOCITY: f64 = 1.0e-6;
/// The older kind stops bouncing below this squared step.
const OLDER_BOUNCE_STOP: f64 = 0.16000000000000003;
/// Air's density where no fluid is.
const AIR: f64 = 1.2;

/// The length of one world tick as the flight counts it (a float second,
/// widened).
pub fn tick_seconds() -> f64 {
    (1.0f32 / 30.0) as f64
}

/// How the body turns while it flies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Spin {
    None,
    /// Faces along its velocity.
    #[default]
    Velocity,
    /// Faces along its velocity, the pitch turning at a limited rate.
    Damped,
    /// Faces along its velocity and rolls forward.
    Roll,
}

impl Spin {
    pub fn parse(s: &str) -> Spin {
        match s {
            "None" => Spin::None,
            "VelocityDamped" => Spin::Damped,
            "VelocityRoll" => Spin::Roll,
            _ => Spin::Velocity,
        }
    }
}

/// How a projectile flies.
#[derive(Clone, Debug, PartialEq)]
pub struct Physics {
    pub gravity: f64,
    pub bounciness: f64,
    /// Bounces allowed (−1 for any number).
    pub bounce_count: i32,
    /// Below this speed per tick a bounce ends in a rest.
    pub bounce_limit: f64,
    pub sticks_vertically: bool,
    pub compute_yaw: bool,
    pub compute_pitch: bool,
    pub spin: Spin,
    pub rotation_force: f64,
    pub speed_rotation_factor: f32,
    pub rolling_speed: f32,
    /// Density of the body (its mass is its box's volume times this).
    pub density: f64,
    /// Drag coefficient in air.
    pub drag: f64,
    /// The older kind's rules: its own bounce stop, and a block contact
    /// counts before an entity contact.
    pub older: bool,
}

/// A drag coefficient that makes a body of this mass reach `terminal`
/// speed under `gravity`, through `area`.
fn drag_for(terminal: f64, area: f64, mass: f64, gravity: f64) -> f64 {
    mass * gravity / (area * terminal * terminal)
}

/// The drag coefficient in air, from terminal speeds in air and water: a
/// line through both (by density), read at air's density.
pub fn air_drag(
    bx: &Aabb,
    mass_density: f64,
    gravity: f64,
    air: (f64, f64),
    water: (f64, f64),
) -> f64 {
    let area = (bx[3] - bx[0]) * (bx[5] - bx[2]);
    let mass = volume(bx) * mass_density;
    let d1 = drag_for(air.0, area, mass, gravity);
    let d2 = drag_for(water.0, area, mass, gravity);
    let slope = (d2 - d1) / (water.1 - air.1);
    let offset = d1 - slope * air.1;
    let d = slope * AIR + offset;
    if d.is_finite() { d } else { 0.0 }
}

pub fn volume(bx: &Aabb) -> f64 {
    let (w, h, d) = (bx[3] - bx[0], bx[4] - bx[1], bx[5] - bx[2]);
    if w <= 0.0 || h <= 0.0 || d <= 0.0 {
        0.0
    } else {
        w * h * d
    }
}

fn len2(v: [f64; 3]) -> f64 {
    v[0] * v[0] + (v[1] * v[1] + v[2] * v[2])
}

fn scale(v: [f64; 3], k: f64) -> [f64; 3] {
    [v[0] * k, v[1] * k, v[2] * k]
}

/// `a * v + c`, unfused.
fn fma(a: f64, v: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    [a * v[0] + c[0], a * v[1] + c[1], a * v[2] + c[2]]
}

/// The direction of a heading and a pitch, as the physics code computes
/// it (single-precision products).
pub fn from_angles(yaw: f32, pitch: f32) -> [f64; 3] {
    let sx = trig::cos(pitch);
    [
        (trig::heading_x(yaw) * sx) as f64,
        trig::sin(pitch) as f64,
        (trig::heading_z(yaw) * sx) as f64,
    ]
}

/// A cosine from a sine and the angle, as the vector library computes it.
fn cos_from_sin(sin: f64, angle: f64) -> f64 {
    let cos = (1.0 - sin * sin).sqrt();
    let a = angle + std::f64::consts::FRAC_PI_2;
    let tau = std::f64::consts::TAU;
    let mut b = a - ((a / tau) as i32) as f64 * tau;
    if b < 0.0 {
        b += tau;
    }
    if b >= std::f64::consts::PI { -cos } else { cos }
}

fn rotate_x(v: [f64; 3], angle: f64) -> [f64; 3] {
    let s = angle.sin();
    let c = cos_from_sin(s, angle);
    [v[0], v[1] * c - v[2] * s, v[1] * s + v[2] * c]
}

fn rotate_y(v: [f64; 3], angle: f64) -> [f64; 3] {
    let s = angle.sin();
    let c = cos_from_sin(s, angle);
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

/// The area a box shows moving along `v`, times the speed.
fn shown_area(v: [f64; 3], bx: &Aabb) -> f64 {
    let (w, h, d) = (bx[3] - bx[0], bx[4] - bx[1], bx[5] - bx[2]);
    let mut a = 0.0;
    if v[0] != 0.0 {
        a += v[0].abs() * d * h;
    }
    if v[1] != 0.0 {
        a += v[1].abs() * d * w;
    }
    if v[2] != 0.0 {
        a += v[2].abs() * w * h;
    }
    a
}

/// What the projectile's world answers.
pub trait Space {
    /// The solid boxes of a cell (block-local, as placed), `None` when it
    /// is not solid.
    fn boxes(&self, x: i32, y: i32, z: i32) -> Option<Vec<Aabb>>;
    /// The block id of a cell (what a resting projectile leans on).
    fn block(&self, x: i32, y: i32, z: i32) -> i32;
    /// The entities a projectile may hit near `at` within `radius`: id,
    /// position, box, and the named detail boxes (offset, box).
    fn targets(&self, at: [f64; 3], radius: f64) -> Vec<Target>;
}

/// An entity a projectile may hit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub id: i32,
    pub at: [f64; 3],
    pub hitbox: Aabb,
    pub yaw: f32,
    /// Named detail boxes: (name, offset, box).
    pub details: Vec<(String, [f64; 3], Aabb)>,
}

/// One axis of a swept box test (the collision library's 1D slab).
fn slab(p: f64, s: f64, min: f64, max: f64, t: &mut (f64, f64)) -> bool {
    if s.abs() >= 1.0e-5 {
        let t1 = (min - p) / s;
        let t2 = (max - p) / s;
        if t2 >= t1 {
            if t1 > t.0 {
                t.0 = t1;
            }
            if t2 < t.1 {
                t.1 = t2;
            }
        } else {
            if t2 > t.0 {
                t.0 = t2;
            }
            if t1 < t.1 {
                t.1 = t1;
            }
        }
        t.0 <= t.1
    } else {
        !(p < min) && !(p > max)
    }
}

/// When a box moving from `pos` by `step` first meets box `q` at `at`
/// (0 to 1), if it does.
pub fn swept(pos: [f64; 3], step: [f64; 3], bx: &Aabb, at: [f64; 3], q: &Aabb) -> Option<f64> {
    let m = [
        q[0] - bx[3],
        q[1] - bx[4],
        q[2] - bx[5],
        q[3] - bx[0],
        q[4] - bx[1],
        q[5] - bx[2],
    ];
    let mut t = (0.0, f64::MAX);
    let hit = (0..3).all(|a| slab(pos[a], step[a], at[a] + m[a], at[a] + m[a + 3], &mut t))
        && t.0 >= 0.0
        && t.0 <= 1.0;
    hit.then_some(t.0)
}

/// The nearest entity the box meets on its move (not `skip`): when, who,
/// which named part, where the box is then.
pub fn nearest_target(
    targets: &[Target],
    pos: [f64; 3],
    step: [f64; 3],
    bx: &Aabb,
    skip: &[i32],
    details: bool,
) -> Option<(f64, i32, Option<String>, [f64; 3])> {
    let mut best: Option<(f64, i32, Option<String>)> = None;
    for t in targets {
        if skip.contains(&t.id) {
            continue;
        }
        let hit = if details && !t.details.is_empty() {
            t.details.iter().find_map(|(name, off, b)| {
                let o = rotate_y(*off, t.yaw as f64);
                let at = [o[0] + t.at[0], o[1] + t.at[1], o[2] + t.at[2]];
                swept(pos, step, bx, at, b).map(|s| (s, Some(name.clone())))
            })
        } else {
            swept(pos, step, bx, t.at, &t.hitbox).map(|s| (s, None))
        };
        if let Some((s, name)) = hit
            && best.as_ref().is_none_or(|b| s < b.0)
        {
            best = Some((s, t.id, name));
        }
    }
    best.map(|(s, id, name)| (s, id, name, fma(s, step, pos)))
}

/// A block face the box runs into: when (0 to 1), the face normal, the
/// box's position then, the cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub t: f64,
    pub normal: [f64; 3],
    pub point: [f64; 3],
    pub cell: [i32; 3],
}

/// The first block face the box runs into within `stop` of the move, met
/// head on (a face it only touches or moves away from does not count).
pub fn sweep_blocks(
    space: &dyn Space,
    pos: [f64; 3],
    step: [f64; 3],
    bx: &Aabb,
    stop: f64,
) -> Option<Contact> {
    const EPS: f64 = 1.0e-5;
    let lo: Vec<i32> = (0..3)
        .map(|a| ((pos[a] + bx[a]).min(pos[a] + step[a] + bx[a]) - EPS).floor() as i32)
        .collect();
    let hi: Vec<i32> = (0..3)
        .map(|a| ((pos[a] + bx[a + 3]).max(pos[a] + step[a] + bx[a + 3]) + EPS).floor() as i32)
        .collect();
    let mut best: Option<Contact> = None;
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let Some(boxes) = space.boxes(x, y, z) else {
                    continue;
                };
                let at = [x as f64, y as f64, z as f64];
                for b in boxes {
                    let Some(h) = crate::items::against(pos, step, *bx, b, at) else {
                        continue;
                    };
                    let facing =
                        step[0] * h.normal[0] + step[1] * h.normal[1] + step[2] * h.normal[2];
                    if facing >= 0.0 || h.t > stop {
                        continue;
                    }
                    if best.is_none_or(|c| h.t < c.t) {
                        best = Some(Contact {
                            t: h.t,
                            normal: h.normal,
                            point: h.point,
                            cell: [x, y, z],
                        });
                    }
                }
            }
        }
    }
    best
}

/// Where a projectile is in its flight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Active,
    /// Lying on (or stuck in) a block; it moves again when that block
    /// changes.
    Resting,
    /// Stopped in an entity.
    Inactive,
}

/// What a tick ended in.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// It did not move.
    Still,
    Moved,
    /// It bounced off a block at the point.
    Bounced([f64; 3]),
    /// It came to rest on (or in) a block: where, the cell.
    Landed([f64; 3], [i32; 3]),
    /// It stopped in an entity: where, which, the named part.
    Hit([f64; 3], i32, Option<String>),
}

/// One projectile's moving parts.
#[derive(Clone, Debug)]
pub struct Flight {
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    /// Body yaw, pitch, roll.
    pub rot: [f32; 3],
    pub state: State,
    pub bx: Aabb,
    pub physics: Physics,
    /// The velocity it takes at the start of its next tick (its launch).
    next: Option<[f64; 3]>,
    /// Force kept for the next tick (from the damped turn).
    force: [f64; 3],
    /// Drag and gravity as last set: both start at nothing, so the first
    /// tick flies straight.
    drag: f64,
    gravity: f64,
    on_ground: bool,
    bounces: i32,
    falling_after_break: bool,
    /// The block it rests against and the id it had.
    rest_on: Option<([i32; 3], i32)>,
}

impl Flight {
    pub fn new(pos: [f64; 3], rot: [f32; 3], launch: [f64; 3], bx: Aabb, physics: Physics) -> Self {
        Flight {
            pos,
            vel: [0.0; 3],
            rot,
            state: State::Active,
            bx,
            physics,
            next: Some(launch),
            force: [0.0; 3],
            drag: 0.0,
            gravity: 0.0,
            on_ground: false,
            bounces: 0,
            falling_after_break: false,
            rest_on: None,
        }
    }

    fn mass(&self) -> f64 {
        volume(&self.bx) * self.physics.density
    }

    /// One symplectic Euler step of `dt` from `v`: the velocity after.
    fn integrate(&self, v: [f64; 3], mass: f64, dt: f64) -> [f64; 3] {
        let speed = len2(v).sqrt();
        let limit = scale(v, -mass / dt);
        let mut f = self.force;
        let area = shown_area(v, &self.bx);
        let per_speed = if area == 0.0 { 0.0 } else { area / speed };
        let k = self.drag * per_speed * speed;
        let mut drag = scale(v, -k);
        for a in 0..3 {
            if limit[a] < 0.0 {
                if drag[a] < limit[a] {
                    drag[a] = limit[a];
                }
            } else if drag[a] > limit[a] {
                drag[a] = limit[a];
            }
        }
        for a in 0..3 {
            f[a] += drag[a];
        }
        if !self.on_ground {
            f[1] += -self.gravity * mass;
        }
        let acc = scale(f, 1.0 / mass);
        let mut out = fma(dt, acc, v);
        for x in &mut out {
            if *x >= -MIN_VELOCITY && *x <= MIN_VELOCITY {
                *x = 0.0;
            }
        }
        out
    }

    /// Turns the body after a tick: `after` is the velocity the step
    /// reached, `before` the one it started with.
    fn turn(&mut self, dt: f64, after: [f64; 3], before: [f64; 3]) {
        let ph = &self.physics;
        if !(ph.compute_yaw || ph.compute_pitch) {
            return;
        }
        let (vx, vz) = (after[0], after[2]);
        let h2 = vx * vx + vz * vz;
        if h2.is_nan() {
            return;
        }
        let max_step = (len2(self.vel) * dt * ph.speed_rotation_factor as f64) as f32;
        if h2 <= STILL {
            if self.falling_after_break && ph.compute_pitch && after[1] * after[1] > STILL {
                let target = trig::pitch_from(vx, after[1], vz);
                let delta = trig::normalize_turn(target - self.rot[1]).clamp(-max_step, max_step);
                self.rot[1] += delta;
            }
            return;
        }
        let heading = trig::normalize_turn(trig::heading_from(vx, vz));
        match ph.spin {
            Spin::None => {}
            Spin::Velocity => {
                if ph.compute_yaw {
                    self.rot[0] = heading;
                }
                if ph.compute_pitch {
                    self.rot[1] = trig::pitch_from(vx, after[1], vz);
                }
            }
            Spin::Damped => {
                if ph.compute_yaw {
                    self.rot[0] = heading;
                }
                if ph.compute_pitch {
                    let pitch = self.rot[1];
                    let mut target = trig::pitch_from(vx, self.vel[1], vz);
                    let mut delta = trig::normalize_turn(target - pitch);
                    if delta > max_step {
                        target = pitch + max_step;
                        delta = max_step;
                    } else if delta < -max_step {
                        target = pitch - max_step;
                        delta = -max_step;
                    }
                    self.rot[1] = target;
                    let k = delta as f64 * -ph.rotation_force;
                    self.force = fma(k, after, self.force);
                }
            }
            Spin::Roll => {
                self.rot[0] = heading;
                self.rot[1] -= len2(before).sqrt() as f32 * ph.rolling_speed;
            }
        }
    }

    /// One tick of flight among `space`'s blocks and entities; `skip`: the
    /// entities it passes through (its shooter, itself).
    pub fn tick(&mut self, space: &dyn Space, dt: f64, skip: &[i32]) -> Outcome {
        if self.state == State::Inactive {
            self.vel = [0.0; 3];
            return Outcome::Still;
        }
        if self.state == State::Resting {
            let moved = self
                .rest_on
                .is_some_and(|(c, id)| space.block(c[0], c[1], c[2]) != id);
            if len2(self.force) == 0.0 && !moved {
                return Outcome::Still;
            }
            self.state = State::Active;
            self.falling_after_break = true;
            self.rest_on = None;
        }
        let mass = self.mass();
        let mut vel = self.vel;
        if let Some(n) = self.next.take() {
            vel = n;
        }
        if !(len2(vel) * dt * dt >= STILL) && !(len2(self.force) > 0.0) {
            vel = [0.0; 3];
        }
        let before = vel;
        let mut after = self.integrate(before, mass, dt);
        vel = after;
        let mut movement = scale(vel, dt);
        self.force = [0.0; 3];
        if !(len2(vel) * dt * dt >= STILL) {
            vel = [0.0; 3];
        }
        // Entities first: the nearest one met limits the block sweep.
        let radius = len2(movement).sqrt() + 8.0;
        let targets = space.targets(self.pos, radius);
        let entity = nearest_target(
            &targets,
            self.pos,
            movement,
            &self.bx,
            skip,
            !self.physics.older,
        );
        let stop = match &entity {
            Some((t, ..)) if (0.0..=1.0).contains(t) => *t,
            _ => 1.0,
        };
        let mut contact_point = fma(stop, movement, self.pos);
        let mut start = stop;
        let mut contact = None;
        if movement != [0.0; 3] {
            if let Some(c) = sweep_blocks(space, self.pos, movement, &self.bx, stop) {
                contact_point = c.point;
                start = c.t;
                contact = Some(c);
            }
            if !self.physics.older {
                movement = [
                    contact_point[0] - self.pos[0],
                    contact_point[1] - self.pos[1],
                    contact_point[2] - self.pos[2],
                ];
            }
        }
        let clip = if contact.is_some() { start } else { 1.0 };
        if clip > 0.0 && clip < 1.0 {
            after = self.integrate(before, mass, dt * clip);
            vel = after;
        }
        self.drag = self.physics.drag;
        self.gravity = self.physics.gravity;
        self.on_ground = false;
        let hit = |s: &mut Self, vel: [f64; 3]| {
            let (_, id, name, at) = entity.clone().expect("an entity contact");
            s.pos = at;
            s.vel = vel;
            s.state = State::Inactive;
            Outcome::Hit(at, id, name)
        };
        if entity.is_some() && (!self.physics.older || contact.is_none()) {
            let out = hit(self, vel);
            self.turn(dt, after, before);
            return out;
        }
        let out = if let Some(c) = contact {
            self.pos = c.point;
            self.bounces += 1;
            let dot = vel[0] * c.normal[0] + vel[1] * c.normal[1] + vel[2] * c.normal[2];
            let n2 = len2(c.normal);
            if n2 != 0.0 {
                vel = fma(-2.0 * (dot / n2), c.normal, vel);
            }
            let ph = &self.physics;
            let counted = ph.bounce_count == -1 || self.bounces <= ph.bounce_count;
            if ph.older || counted {
                vel = scale(vel, ph.bounciness);
            }
            let keeps = if ph.older {
                !(len2(vel) * dt * dt < OLDER_BOUNCE_STOP)
            } else {
                counted && !(len2(vel) * dt * dt < ph.bounce_limit * ph.bounce_limit)
            };
            if keeps {
                self.vel = vel;
                Outcome::Bounced(c.point)
            } else {
                let ground = c.normal == [0.0, 1.0, 0.0];
                let mut out = Outcome::Still;
                if ph.sticks_vertically || ground {
                    self.state = State::Resting;
                    let [x, y, z] = c.cell;
                    self.rest_on = Some((c.cell, space.block(x, y, z)));
                    self.on_ground = ground;
                    self.falling_after_break = false;
                    out = Outcome::Landed(c.point, c.cell);
                }
                self.vel = [0.0; 3];
                out
            }
        } else {
            for a in 0..3 {
                self.pos[a] += movement[a];
            }
            self.vel = vel;
            if movement == [0.0; 3] {
                Outcome::Still
            } else {
                Outcome::Moved
            }
        };
        self.turn(dt, after, before);
        out
    }
}

/// Where a projectile of the newer kind starts and how fast: from the
/// look's position and direction, its config's spawn offset and turn.
pub fn launch_newer(kind: &Kind, eye: [f64; 3], look: [f32; 3]) -> ([f64; 3], [f32; 3], [f64; 3]) {
    let dir = trig::direction(look[1], look[0]);
    let mut yaw = trig::normalize_turn(trig::heading_from(dir[0], dir[2]));
    let mut pitch = trig::pitch_from(dir[0], dir[1], dir[2]);
    let mut roll = 0.0f32;
    pitch += kind.turn[0];
    yaw += kind.turn[1];
    roll += kind.turn[2];
    let dir = from_angles(yaw, pitch);
    let mut off = [
        kind.offset[0] as f64,
        kind.offset[1] as f64,
        kind.offset[2] as f64,
    ];
    if kind.offset_by_pitch {
        off = rotate_x(off, pitch as f64);
    }
    if kind.offset_by_yaw {
        off = rotate_y(off, yaw as f64);
    }
    let pos = [eye[0] + off[0], eye[1] + off[1], eye[2] + off[2]];
    (pos, [yaw, pitch, roll], scale(dir, kind.force))
}

/// Where a projectile of the older kind starts and how fast.
pub fn launch_older(kind: &Kind, eye: [f64; 3], yaw: f32, pitch: f32) -> ([f64; 3], [f64; 3]) {
    let o = &kind.older;
    let mut off = [0.0; 3];
    if o.depth != 0.0 {
        off = normalized(
            from_angles(yaw, if o.pitch_adjust { pitch } else { 0.0 }),
            o.depth,
        );
    }
    off[0] += o.horizontal * -(trig::heading_z(yaw) as f64);
    off[1] += -o.vertical;
    off[2] += o.horizontal * trig::heading_x(yaw) as f64;
    let pos = [eye[0] + off[0], eye[1] + off[1], eye[2] + off[2]];
    (pos, normalized(from_angles(yaw, pitch), kind.force))
}

/// `v` made `length` long, as the vector library does it.
fn normalized(v: [f64; 3], length: f64) -> [f64; 3] {
    let inv = 1.0 / len2(v).sqrt() * length;
    scale(v, inv)
}

/// What the older kind does on its own when it hits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Older {
    pub vertical: f64,
    pub horizontal: f64,
    pub depth: f64,
    pub pitch_adjust: bool,
    pub damage: f32,
    /// Seconds it stays after a hit, after a miss.
    pub dead_time: f64,
    pub dead_time_miss: f64,
    pub death_effects_on_hit: bool,
    pub hit_sound: i32,
    pub miss_sound: i32,
    pub bounce_sound: i32,
    pub death_sound: i32,
    pub hit_particles: Option<Value>,
    pub miss_particles: Option<Value>,
    pub bounce_particles: Option<Value>,
    pub death_particles: Option<Value>,
}

/// A projectile kind as launches use it.
#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    pub key: String,
    /// The newer kind (a projectile config).
    pub newer: bool,
    /// The model asset it shows.
    pub model: String,
    pub bx: Aabb,
    pub physics: Physics,
    /// Launch speed.
    pub force: f64,
    /// Spawn offset and whether the look's pitch and yaw turn it.
    pub offset: [f32; 3],
    pub offset_by_pitch: bool,
    pub offset_by_yaw: bool,
    /// Turn added to the look: pitch, yaw, roll.
    pub turn: [f32; 3],
    /// Root interactions by interaction type (newer kind).
    pub roots: Vec<(p::InteractionType, i32)>,
    pub launch_world_sound: i32,
    pub launch_local_sound: i32,
    pub loop_sound: i32,
    pub older: Older,
}

/// Every projectile kind and the models they show.
#[derive(Default)]
pub struct Book {
    kinds: HashMap<String, std::sync::Arc<Kind>>,
    pub models: HashMap<String, p::Model>,
}

impl Book {
    /// From the projectile config registry, the server table and its
    /// models (`projectile_server` in the assets crate).
    pub fn build(configs: Option<&[u8]>, table: &str, models: &[u8]) -> Book {
        use aerie_protocol::wire::Wire;
        let mut b = Book::default();
        let mut at = 0usize;
        let take = |at: &mut usize| -> Option<&[u8]> {
            let n = u32::from_le_bytes(models.get(*at..*at + 4)?.try_into().ok()?) as usize;
            let s = models.get(*at + 4..*at + 4 + n)?;
            *at += 4 + n;
            Some(s)
        };
        while let (Some(k), Some(m)) = (take(&mut at), take(&mut at)) {
            if let Ok((m, _)) = p::Model::decode(m, 0) {
                b.models.insert(String::from_utf8_lossy(k).into_owned(), m);
            }
        }
        let mut boxes: HashMap<String, (String, Aabb)> = HashMap::new();
        for l in table.lines() {
            let mut f = l.splitn(3, ' ');
            let (Some(t), Some(k), Some(j)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(j) else {
                continue;
            };
            match t {
                "C" => {
                    if let (Some(m), Some(bx)) = (v["model"].as_str(), aabb(&v["box"])) {
                        boxes.insert(k.to_owned(), (m.to_owned(), bx));
                    }
                }
                "P" => {
                    let kind = older_kind(k, &v);
                    b.kinds.insert(k.to_lowercase(), kind.into());
                }
                _ => {}
            }
        }
        if let Some(bytes) = configs
            && let Ok((m, _)) = p::UpdateProjectileConfigs::decode(bytes, 0)
        {
            for (k, c) in m.configs.into_iter().flatten() {
                let Some((model, bx)) = boxes.get(&k).cloned() else {
                    continue;
                };
                b.kinds.insert(
                    format!("config:{}", k.to_lowercase()),
                    newer_kind(&k, &c, model, bx).into(),
                );
            }
        }
        b
    }

    /// A projectile config by name.
    pub fn config(&self, key: &str) -> Option<std::sync::Arc<Kind>> {
        self.kinds
            .get(&format!("config:{}", key.to_lowercase()))
            .cloned()
    }

    /// An older projectile asset by name.
    pub fn asset(&self, key: &str) -> Option<std::sync::Arc<Kind>> {
        self.kinds.get(&key.to_lowercase()).cloned()
    }

    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn insert(&mut self, kind: Kind) {
        let key = if kind.newer {
            format!("config:{}", kind.key.to_lowercase())
        } else {
            kind.key.to_lowercase()
        };
        self.kinds.insert(key, kind.into());
    }
}

fn aabb(v: &Value) -> Option<Aabb> {
    let a = v.as_array()?;
    let mut out = [0.0; 6];
    for (i, x) in a.iter().take(6).enumerate() {
        out[i] = x.as_f64()?;
    }
    (a.len() == 6).then_some(out)
}

/// A projectile config as the server flies it.
pub fn newer_kind(key: &str, c: &p::ProjectileConfig, model: String, bx: Aabb) -> Kind {
    let ph = c.physics_config.clone().unwrap_or_default();
    let rot = c.rotation_offset.clone().unwrap_or_default();
    let spin = match ph.rotation_mode {
        p::RotationMode::NONE => Spin::None,
        p::RotationMode::VELOCITY => Spin::Velocity,
        p::RotationMode::VELOCITY_ROLL => Spin::Roll,
        _ => Spin::Damped,
    };
    Kind {
        key: key.to_owned(),
        newer: true,
        model,
        bx,
        physics: Physics {
            gravity: ph.gravity,
            bounciness: ph.bounciness,
            bounce_count: ph.bounce_count,
            bounce_limit: ph.bounce_limit,
            sticks_vertically: ph.sticks_vertically,
            compute_yaw: ph.compute_yaw,
            compute_pitch: ph.compute_pitch,
            spin,
            rotation_force: ph.rotation_force,
            speed_rotation_factor: ph.speed_rotation_factor,
            rolling_speed: ph.rolling_speed,
            density: ph.density,
            drag: air_drag(
                &bx,
                ph.density,
                ph.gravity,
                (ph.terminal_velocity_air, ph.density_air),
                (ph.terminal_velocity_water, ph.density_water),
            ),
            older: false,
        },
        force: c.launch_force,
        offset: c.spawn_offset.unwrap_or_default(),
        offset_by_pitch: c.rotate_spawn_offset_by_pitch,
        offset_by_yaw: c.rotate_spawn_offset_by_yaw,
        turn: [rot.pitch, rot.yaw, rot.roll],
        roots: c.interactions.clone().unwrap_or_default(),
        launch_world_sound: c.launch_world_sound_event_index,
        launch_local_sound: c.launch_local_sound_event_index,
        loop_sound: c.projectile_sound_event_index,
        older: Older::default(),
    }
}

/// An older projectile asset (a `P` line of the server table).
pub fn older_kind(key: &str, v: &Value) -> Kind {
    let f = |k: &str, d: f64| v[k].as_f64().unwrap_or(d);
    let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
    let i = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
    let fx = |k: &str| Some(v[k].clone()).filter(|x| x.is_object());
    let bx = aabb(&v["box"]).unwrap_or([-0.125, 0.0, -0.125, 0.125, 0.25, 0.125]);
    let gravity = f("gravity", 0.0);
    let terminal = f("terminal", 0.0);
    // Its drag is worked out before its own density is set: with the
    // default body density.
    let drag = air_drag(
        &bx,
        700.0,
        gravity,
        (terminal, AIR),
        (terminal * f("water_terminal", 1.0), 998.0),
    );
    Kind {
        key: key.to_owned(),
        newer: false,
        model: v["model"].as_str().unwrap_or_default().to_owned(),
        bx,
        physics: Physics {
            gravity,
            bounciness: f("bounciness", 0.0) * (1.0 - f("impact_slowdown", 0.0)),
            bounce_count: -1,
            bounce_limit: 0.4,
            sticks_vertically: b("sticks", false),
            compute_yaw: b("compute_yaw", true),
            compute_pitch: b("compute_pitch", true),
            spin: Spin::parse(v["rotation"].as_str().unwrap_or("Velocity")),
            rotation_force: f("damping_rotation", 0.0),
            speed_rotation_factor: f("rotation_ratio", 2.0) as f32,
            rolling_speed: 0.1,
            density: f("density", 2000.0),
            drag,
            older: true,
        },
        force: f("muzzle", 0.0),
        offset: [0.0; 3],
        offset_by_pitch: false,
        offset_by_yaw: false,
        turn: [0.0; 3],
        roots: Vec::new(),
        launch_world_sound: 0,
        launch_local_sound: 0,
        loop_sound: 0,
        older: Older {
            vertical: f("vertical", 0.0),
            horizontal: f("horizontal", 0.0),
            depth: f("depth", 0.0),
            pitch_adjust: b("pitch_adjust", false),
            damage: i("damage") as f32,
            dead_time: f("dead_time", 0.0),
            dead_time_miss: f("dead_time_miss", 10.0),
            death_effects_on_hit: b("death_effects_on_hit", false),
            hit_sound: i("hit_sound"),
            miss_sound: i("miss_sound"),
            bounce_sound: i("bounce_sound"),
            death_sound: i("death_sound"),
            hit_particles: fx("hit_particles"),
            miss_particles: fx("miss_particles"),
            bounce_particles: fx("bounce_particles"),
            death_particles: fx("death_particles"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floor of solid blocks at y < 0 and an optional wall at z <= `wall`.
    struct Floor {
        wall: Option<i32>,
        targets: Vec<Target>,
    }

    impl Space for Floor {
        fn boxes(&self, _x: i32, y: i32, z: i32) -> Option<Vec<Aabb>> {
            let solid = y < 0 || self.wall.is_some_and(|w| z <= w);
            solid.then(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
        }
        fn block(&self, x: i32, y: i32, z: i32) -> i32 {
            self.boxes(x, y, z).map_or(0, |_| 1)
        }
        fn targets(&self, _at: [f64; 3], _radius: f64) -> Vec<Target> {
            self.targets.clone()
        }
    }

    fn arrow_physics() -> Physics {
        let bx = [-0.075, -0.075, -0.075, 0.075, 0.075, 0.075];
        Physics {
            gravity: 32.0,
            bounciness: 0.0,
            bounce_count: -1,
            bounce_limit: 0.4,
            sticks_vertically: true,
            compute_yaw: true,
            compute_pitch: true,
            spin: Spin::Damped,
            rotation_force: 3.0,
            speed_rotation_factor: 2.0,
            rolling_speed: 0.1,
            density: 700.0,
            drag: air_drag(&bx, 700.0, 32.0, (50.0, 1.2), (15.0, 998.0)),
            older: false,
        }
    }

    const ARROW: Aabb = [-0.075, -0.075, -0.075, 0.075, 0.075, 0.075];

    #[test]
    fn the_first_tick_flies_straight_then_gravity_and_drag_pull() {
        let open = Floor {
            wall: None,
            targets: vec![],
        };
        let mut f = Flight::new(
            [0.0, 100.0, 0.0],
            [0.0; 3],
            [35.0, 0.0, 0.0],
            ARROW,
            arrow_physics(),
        );
        let dt = tick_seconds();
        assert_eq!(f.tick(&open, dt, &[]), Outcome::Moved);
        // No gravity or drag yet: a straight step.
        assert_eq!(f.pos[1], 100.0);
        assert!((f.pos[0] - 35.0 * dt).abs() < 1e-12);
        let x1 = f.pos[0];
        f.tick(&open, dt, &[]);
        assert!(f.pos[1] < 100.0, "gravity pulls from the second tick");
        assert!(f.pos[0] - x1 < 35.0 * dt, "drag slows it");
        // Drag at terminal speed balances gravity.
        let mass = volume(&ARROW) * 700.0;
        let area = 0.15 * 0.15;
        let k = arrow_physics().drag;
        assert!((k * area * 50.0 * 50.0 - mass * 32.0).abs() < 1e-9);
    }

    #[test]
    fn an_arrow_sticks_in_a_wall() {
        let wall = Floor {
            wall: Some(-5),
            targets: vec![],
        };
        let mut f = Flight::new(
            [0.5, 10.5, 0.5],
            [0.0; 3],
            [0.0, 0.0, -35.0],
            ARROW,
            arrow_physics(),
        );
        let dt = tick_seconds();
        let mut landed = None;
        for _ in 0..30 {
            if let Outcome::Landed(at, cell) = f.tick(&wall, dt, &[]) {
                landed = Some((at, cell));
                break;
            }
        }
        let (at, cell) = landed.expect("it lands");
        assert_eq!(cell[2], -5);
        assert!((at[2] - (-4.0 + 0.075)).abs() < 1e-9);
        assert_eq!(f.state, State::Resting);
        assert_eq!(f.vel, [0.0; 3]);
        // It stays while the wall does.
        assert_eq!(f.tick(&wall, dt, &[]), Outcome::Still);
        // The wall goes: it falls.
        let open = Floor {
            wall: None,
            targets: vec![],
        };
        f.force = [0.0, -1.0, 0.0];
        assert_ne!(f.tick(&open, dt, &[]), Outcome::Still);
    }

    #[test]
    fn an_arrow_stops_in_the_nearest_entity_but_not_its_shooter() {
        let space = Floor {
            wall: None,
            targets: vec![
                Target {
                    id: 7,
                    at: [3.0, 10.0, 0.0],
                    hitbox: [-0.4, 0.0, -0.4, 0.4, 1.0, 0.4],
                    ..Default::default()
                },
                Target {
                    id: 1,
                    at: [0.0, 9.5, 0.0],
                    hitbox: [-0.3, 0.0, -0.3, 0.3, 1.8, 0.3],
                    ..Default::default()
                },
            ],
        };
        let mut f = Flight::new(
            [0.0, 10.5, 0.0],
            [0.0; 3],
            [35.0, 0.0, 0.0],
            ARROW,
            arrow_physics(),
        );
        let dt = tick_seconds();
        let mut hit = None;
        for _ in 0..10 {
            if let Outcome::Hit(at, id, _) = f.tick(&space, dt, &[1]) {
                hit = Some((at, id));
                break;
            }
        }
        let (at, id) = hit.expect("it hits");
        assert_eq!(id, 7);
        assert!((at[0] - (3.0 - 0.4 - 0.075)).abs() < 1e-9);
        assert_eq!(f.state, State::Inactive);
        assert_eq!(f.tick(&space, dt, &[1]), Outcome::Still);
    }

    #[test]
    fn a_bouncy_body_bounces_then_rests_on_the_ground() {
        let floor = Floor {
            wall: None,
            targets: vec![],
        };
        let mut ph = arrow_physics();
        ph.bounciness = 0.5;
        ph.bounce_limit = 0.1;
        ph.sticks_vertically = false;
        let mut f = Flight::new([0.5, 3.0, 0.5], [0.0; 3], [0.0, -40.0, 0.0], ARROW, ph);
        let dt = tick_seconds();
        let mut bounced = false;
        let mut landed = false;
        for _ in 0..200 {
            match f.tick(&floor, dt, &[]) {
                Outcome::Bounced(_) => bounced = true,
                Outcome::Landed(at, cell) => {
                    landed = true;
                    assert_eq!(cell[1], -1);
                    assert!((at[1] - 0.075).abs() < 1e-9);
                    break;
                }
                _ => {}
            }
        }
        assert!(bounced && landed);
        assert!(f.on_ground);
    }

    #[test]
    fn launches_add_offsets_and_turns() {
        let mut k = newer_kind(
            "Arrow",
            &p::ProjectileConfig {
                physics_config: Some(p::PhysicsConfig {
                    gravity: 32.0,
                    terminal_velocity_air: 50.0,
                    terminal_velocity_water: 15.0,
                    density: 700.0,
                    density_air: 1.2,
                    density_water: 998.0,
                    ..Default::default()
                }),
                launch_force: 35.0,
                spawn_offset: Some([0.15, -0.25, 0.0]),
                rotation_offset: Some(p::Direction {
                    pitch: 2.0f32.to_radians(),
                    yaw: 0.25f32.to_radians(),
                    roll: 0.0,
                }),
                rotate_spawn_offset_by_pitch: true,
                rotate_spawn_offset_by_yaw: true,
                ..Default::default()
            },
            "Arrow_Crude".into(),
            ARROW,
        );
        let (pos, rot, vel) = launch_newer(&k, [0.0, 10.0, 0.0], [0.0, 0.0, 0.0]);
        // Looking along −z, turned up 2° and left 0.25°.
        assert!((rot[1] - 2.0f32.to_radians()).abs() < 1e-3);
        assert!((rot[0] - 0.25f32.to_radians()).abs() < 1e-3);
        let speed = len2(vel).sqrt();
        assert!((speed - 35.0).abs() < 1e-3);
        assert!(vel[2] < -34.9 && vel[1] > 1.0);
        // The offset: right of and below the eyes.
        assert!((pos[0] - 0.15).abs() < 0.01 && (pos[1] - 9.75).abs() < 0.01);
        k.offset = [0.0; 3];
        let (pos, ..) = launch_newer(&k, [0.0, 10.0, 0.0], [0.0, 0.0, 0.0]);
        assert_eq!(pos, [0.0, 10.0, 0.0]);
    }

    #[test]
    fn older_assets_parse_and_launch_ahead_of_the_eyes() {
        let v: Value = serde_json::from_str(
            r#"{"model":"Spear_Iron","box":[-0.05,-0.05,-0.05,0.05,0.05,0.05],
            "muzzle":50,"terminal":100,"gravity":20,"sticks":true,"damage":15,
            "depth":1,"horizontal":0.1,"hit_sound":265,"miss_sound":316,
            "hit_particles":{"SystemId":"Impact_Blade_01"},"dead_time_miss":10}"#,
        )
        .unwrap();
        let k = older_kind("Spear_Iron", &v);
        assert!(k.physics.older && k.physics.sticks_vertically);
        assert_eq!(k.physics.spin, Spin::Velocity);
        assert_eq!(k.physics.density, 2000.0);
        assert_eq!(k.older.damage, 15.0);
        assert_eq!(k.older.hit_sound, 265);
        assert!(k.older.hit_particles.is_some() && k.older.miss_particles.is_none());
        // Looking along +x (yaw −π/2): one block ahead, 0.1 to the right.
        let yaw = -std::f32::consts::FRAC_PI_2;
        let (pos, vel) = launch_older(&k, [0.0, 10.0, 0.0], yaw, 0.0);
        assert!((pos[0] - 1.0).abs() < 1e-3, "{pos:?}");
        assert!((pos[2] - 0.1).abs() < 1e-3, "{pos:?}");
        assert!((vel[0] - 50.0).abs() < 1e-3);
    }

    #[test]
    fn drag_from_terminal_speeds() {
        let bx = [-0.5, 0.0, -0.5, 0.5, 1.0, 0.5];
        // Same terminal speed in air and water: the same drag at any density.
        let d = air_drag(&bx, 1000.0, 10.0, (20.0, 1.2), (20.0, 998.0));
        assert!((d - 1000.0 * 10.0 / 400.0).abs() < 1e-9);
        // No gravity: no drag.
        assert_eq!(air_drag(&bx, 1000.0, 0.0, (20.0, 1.2), (5.0, 998.0)), 0.0);
    }

    #[test]
    fn swept_boxes_meet_at_the_first_touch() {
        let t = swept(
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            &[-0.5, -0.5, -0.5, 0.5, 0.5, 0.5],
            [3.0, 0.0, 0.0],
            &[-0.5, -0.5, -0.5, 0.5, 0.5, 0.5],
        );
        assert_eq!(t, Some(0.5));
        assert_eq!(
            swept(
                [0.0, 5.0, 0.0],
                [4.0, 0.0, 0.0],
                &ARROW,
                [3.0, 0.0, 0.0],
                &ARROW
            ),
            None
        );
    }
}
