//! NPC body motions (spec 41): what an instruction steers the body with.
//! `Nothing` stands still, `Sequence` runs motions one after the other
//! (looped by default), `Timer` runs a motion for a random time, and
//! `Wander`/`WanderInCircle` walk to random reachable spots: up to 32
//! directions around the current heading are probed with the walking
//! controller, the first one that reaches the wanted distance is taken (or
//! the best partial one), then the NPC turns to it and walks there.

use serde_json::Value;

use crate::brain::Rng;
use crate::trig;
use crate::walk::{self, Kind, ProbeMove, Steering, Walk};

/// What a motion sees: the controller, the world and the NPC.
pub struct Cx<'a> {
    pub walk: &'a mut Walk,
    pub env: &'a dyn walk::Env,
    /// Where the NPC is leashed to.
    pub leash: [f64; 3],
    /// The NPC's horizontal speed multiplier (effects).
    pub speed_mult: f32,
    pub rng: &'a mut dyn Rng,
    /// The position the instruction's sensor found (its target), if any.
    pub target: Option<[f64; 3]>,
}

#[derive(Clone, Debug)]
pub enum Motion {
    Nothing,
    Sequence(Sequence),
    Timer(Timer),
    Wander(Wander),
    Seek(Box<Seek>),
    Flee(Box<Flee>),
    MaintainDistance(Box<MaintainDistance>),
    Unsupported(String),
}

/// MaintainDistance: keep the sensed target within a distance range —
/// approach it when farther than the range (plus a threshold), back away
/// when nearer, and strafe around it from time to time.
#[derive(Clone, Debug)]
pub struct MaintainDistance {
    desired: [f64; 2],
    target_factor: f64,
    move_threshold: f64,
    threshold2: [f64; 2],
    min_threshold: f64,
    relative_forwards: f64,
    relative_backwards: f64,
    slowdown_threshold: f64,
    strafe_duration: [f64; 2],
    strafe_frequency: [f64; 2],
    target2: f64,
    approaching: bool,
    moving_away: bool,
    strafe_direction: i32,
    strafe_delay: f64,
    pause_strafing: bool,
    seek: crate::npc_path::Pursue,
}

impl MaintainDistance {
    fn new(v: &Value) -> MaintainDistance {
        let desired = range(v.get("DesiredDistanceRange"), [0.0, 0.0]);
        let move_threshold = f(v, "MoveThreshold", 1.0);
        let min = (desired[0] - move_threshold).max(0.0);
        let max = desired[1] + move_threshold;
        MaintainDistance {
            desired,
            target_factor: f(v, "TargetDistanceFactor", 0.5),
            move_threshold,
            threshold2: [min * min, max * max],
            min_threshold: min,
            relative_forwards: f(v, "RelativeForwardsSpeed", 1.0),
            relative_backwards: f(v, "RelativeBackwardsSpeed", 1.0),
            slowdown_threshold: f(v, "MoveTowardsSlowdownThreshold", 2.0),
            strafe_duration: range(v.get("StrafingDurationRange"), [0.0, 0.0]),
            strafe_frequency: range(v.get("StrafingFrequencyRange"), [2.0, 2.0]),
            target2: 0.0,
            approaching: false,
            moving_away: false,
            strafe_direction: 1,
            strafe_delay: 0.0,
            pause_strafing: false,
            seek: crate::npc_path::Pursue::default(),
        }
    }

    fn lerp(&self, t: f64) -> f64 {
        self.desired[0] + (self.desired[1] - self.desired[0]) * t
    }

    fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        out.clear();
        let Some(target) = cx.target else {
            return false;
        };
        let me = cx.walk.position;
        let d2 =
            (me[0] - target[0]).powi(2) + (me[1] - target[1]).powi(2) + (me[2] - target[2]).powi(2);
        let select = [1.0, 0.0, 1.0];
        if d2 > self.threshold2[1] || (self.approaching && d2 > self.target2) {
            if !self.approaching {
                let t = self.lerp(1.0 - self.target_factor);
                self.target2 = t * t;
                self.seek.set_distances(t + self.slowdown_threshold, t);
                self.approaching = true;
                self.moving_away = false;
                cx.walk.backing_away = false;
            }
            self.seek.target = target;
            self.seek.compute(me, select, out);
            scale(out, self.relative_forwards);
        } else if d2 < self.threshold2[0] || (self.moving_away && d2 < self.target2) {
            if !self.moving_away {
                let t = self.lerp(self.target_factor);
                self.target2 = t * t;
                self.moving_away = true;
                self.approaching = false;
                cx.walk.backing_away = true;
            }
            evade(me, target, select, out);
            scale(out, self.relative_backwards);
        } else if self.approaching || self.moving_away {
            self.approaching = false;
            self.moving_away = false;
        }
        let mut yaw =
            trig::normalize_turn(trig::heading_from(target[0] - me[0], target[2] - me[2]));
        if self.strafe_duration[1] > 0.0 {
            if self.strafe_delay > 0.0 {
                self.strafe_delay -= dt;
            } else if self.pause_strafing {
                self.strafe_delay =
                    rand_range(cx.rng, self.strafe_duration[0], self.strafe_duration[1]);
                self.strafe_direction = if cx.rng.next() < 0.5 { 1 } else { -1 };
                self.pause_strafing = false;
            } else {
                self.strafe_delay =
                    rand_range(cx.rng, self.strafe_frequency[0], self.strafe_frequency[1]);
                self.pause_strafing = true;
            }
            if !self.pause_strafing {
                let dir = self.strafe_direction as f64;
                let quarter = std::f32::consts::FRAC_PI_4;
                let angle;
                if !out.has_translation {
                    // Sideways to the target.
                    let mut t = [target[0] - me[0], 0.0, target[2] - me[2]];
                    let l = (t[0] * t[0] + t[2] * t[2]).sqrt();
                    t = [t[0] / l, 0.0, t[2] / l];
                    out.set_translation([t[2] * dir, 0.0, t[0] * -dir]);
                    scale(out, self.relative_forwards);
                    angle = self.strafe_direction as f32 * quarter;
                } else {
                    angle = self.strafe_direction as f32
                        * if self.moving_away { -quarter } else { quarter };
                    let (s, c) = (angle as f64).sin_cos();
                    let t = out.translation;
                    out.translation = [t[0] * c + t[2] * s, t[1], -t[0] * s + t[2] * c];
                }
                cx.walk.backing_away = true;
                if !cx.walk.obstructed {
                    yaw += angle;
                }
            }
        }
        out.set_yaw(yaw);
        false
    }
}

/// Scales a steering's translation.
fn scale(out: &mut Steering, k: f64) {
    for t in &mut out.translation {
        *t *= k;
    }
}

/// The evade force with its default distances (slows from 20, stops at
/// 25 blocks; falloff 3): away from the target.
fn evade(me: [f64; 3], target: [f64; 3], select: [f64; 3], out: &mut Steering) {
    let (slowdown, stop, falloff) = (20.0f64, 25.0f64, 3.0f64);
    let t = [
        me[0] * select[0] - target[0] * select[0],
        me[1] * select[1] - target[1] * select[1],
        me[2] * select[2] - target[2] * select[2],
    ];
    out.set_translation(t);
    let d2 = t[0] * t[0] + t[1] * t[1] + t[2] * t[2];
    if d2 >= stop * stop {
        out.clear();
        return;
    }
    out.clear_rotation();
    if d2 < 1.0e-6 {
        // The direction hint (heading 0).
        out.set_translation([
            trig::heading_x(0.0) as f64,
            0.0,
            trig::heading_z(0.0) as f64,
        ]);
        return;
    }
    let l = d2.sqrt();
    let k = if d2 >= slowdown * slowdown {
        ((stop - l) / (stop - slowdown)).powf(1.0 / falloff) / l
    } else {
        1.0 / l
    };
    out.translation = [t[0] * k, t[1] * k, t[2] * k];
}

/// Flee (move away): run from the sensed target in a direction held for a
/// while (with jitter, more of it when close), until the stop distance.
/// Ported: the direct steering; the path finder is still to come.
#[derive(Clone, Debug)]
pub struct Flee {
    stop: f64,
    slowdown: f64,
    falloff: f64,
    hold: [f64; 2],
    sector: f32,
    jitter: f32,
    erratic_d2: f64,
    erratic_jitter: f32,
    erratic_mult: f64,
    relative_speed: f64,
    constraints: u8,
    direction: f32,
    hold_left: f64,
    blocked: bool,
    find: Option<Box<crate::find::Find>>,
}

impl Flee {
    fn new(v: &Value) -> Flee {
        let f = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
        let rad = |deg: f64| (deg * std::f64::consts::PI / 180.0) as f32;
        let jitter = rad(f("DirectionJitter", 45.0));
        let erratic = f("ErraticDistance", 4.0);
        Flee {
            stop: f("StopDistance", 10.0),
            slowdown: f("SlowDownDistance", 8.0),
            falloff: f("Falloff", 3.0),
            hold: range(v.get("HoldDirectionTimeRange"), [2.0, 5.0]),
            sector: rad(f("ChangeDirectionViewSector", 230.0)),
            jitter,
            erratic_d2: erratic * erratic,
            erratic_jitter: (jitter + rad(f("ErraticExtraJitter", 45.0)))
                .clamp(0.0, std::f32::consts::PI),
            erratic_mult: f("ErraticChangeDurationMultiplier", 0.5),
            relative_speed: f("RelativeSpeed", 1.0),
            constraints: legacy_constraints(v, true),
            direction: 0.0,
            hold_left: 0.0,
            blocked: false,
            find: Some(Box::new(crate::find::Find::new(
                v,
                legacy_constraints(v, true),
            ))),
        }
    }

    fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        out.clear();
        let mult = cx.speed_mult as f64;
        if mult == 0.0 {
            return true;
        }
        self.hold_left -= dt * mult;
        let mut find = self.find.take().unwrap();
        let r = 'r: {
            let Some(t) = cx.target else {
                find.set_nav(cx.walk, crate::walk::nav::ABORTED);
                find.was_steering = false;
                break 'r false;
            };
            find.see_target(t);
            cx.walk.relaxed = self.constraints;
            if waypoint_d2(cx.walk.position, t) >= self.stop * self.stop {
                find.set_nav(cx.walk, crate::walk::nav::AT_GOAL);
                find.was_steering = false;
                break 'r false;
            }
            find.run(self, cx, dt, t, out)
        };
        self.find = Some(find);
        r
    }

    fn steer(&mut self, cx: &mut Cx, me: [f64; 3], t: [f64; 3], out: &mut Steering) -> bool {
        if in_view_sector(me[0], me[2], cx.walk.yaw, self.sector, t[0], t[2]) {
            self.hold_left = 0.0;
        }
        if self.hold_left <= 0.0 || self.blocked {
            let d2 = (me[0] - t[0]).powi(2) + (me[1] - t[1]).powi(2) + (me[2] - t[2]).powi(2);
            let erratic = d2 < self.erratic_d2;
            let j = if erratic {
                self.erratic_jitter
            } else {
                self.jitter
            };
            let r = cx.rng.next() as f32;
            self.direction = trig::heading_from(me[0] - t[0], me[2] - t[2]) + (-j + r * 2.0 * j);
            self.hold_left = self.hold[0] + cx.rng.next() * (self.hold[1] - self.hold[0]);
            if erratic {
                self.hold_left *= self.erratic_mult;
            }
            let dir = [
                trig::heading_x(self.direction) as f64 * self.stop,
                0.0,
                trig::heading_z(self.direction) as f64 * self.stop,
            ];
            let mut pm = ProbeMove::new(me, dir, self.constraints);
            let moved = cx.walk.probe(cx.env, &mut pm);
            self.blocked = moved < 1.0e-5;
            if !self.blocked && pm.edge_blocked {
                self.hold_left = 0.0;
            }
        }
        if self.blocked {
            return false;
        }
        // Evade, adhering to the flee direction.
        let d = [me[0] - t[0], 0.0, me[2] - t[2]];
        let d2 = d[0] * d[0] + d[2] * d[2];
        if d2 >= self.stop * self.stop {
            out.clear();
            return false;
        }
        out.clear_rotation();
        let h = [
            trig::heading_x(self.direction) as f64,
            0.0,
            trig::heading_z(self.direction) as f64,
        ];
        let len = (h[0] * h[0] + h[2] * h[2]).sqrt();
        let delta = self.stop - self.slowdown;
        let scale = if d2 >= 1.0e-6 && d2 >= self.slowdown * self.slowdown && delta != 0.0 {
            ((self.stop - d2.sqrt()) / delta).powf(1.0 / self.falloff)
        } else {
            1.0
        };
        let k = scale / len * self.relative_speed;
        out.set_translation([h[0] * k, 0.0, h[2] * k]);
        true
    }
}

impl crate::astar::Goal for Flee {
    fn reached(
        &mut self,
        _walk: &mut Walk,
        _env: &dyn walk::Env,
        _at: [f64; 3],
        _target: [f64; 3],
        estimate: f32,
    ) -> bool {
        estimate <= 0.0
    }

    fn estimate(&self, from: [f64; 3], target: [f64; 3]) -> f32 {
        (self.stop - waypoint_d2(from, target).sqrt()).max(0.0) as f32
    }
}

impl crate::find::Hooks for Flee {
    fn steer(&mut self, cx: &mut Cx, me: [f64; 3], target: [f64; 3], out: &mut Steering) -> bool {
        Flee::steer(self, cx, me, target, out)
    }

    fn should_skip(&mut self, _cx: &mut Cx, _at: [f64; 3], _target: [f64; 3]) -> bool {
        // Only when steering is off (the find state is held out while it runs).
        false
    }
}

/// Whether (x, z) lies in the view sector of `cone` radians around
/// `heading` seen from the viewer.
fn in_view_sector(xv: f64, zv: f64, heading: f32, cone: f32, x: f64, z: f64) -> bool {
    let pi = std::f32::consts::PI;
    if cone > pi {
        return !in_view_sector(xv, zv, heading + pi, 2.0 * pi - cone, x, z);
    }
    let (x, z) = (x - xv, z - zv);
    if x * x + z * z <= 1.0e-6 {
        return true;
    }
    let mut a = trig::heading_from(x, z) - heading;
    while a < -pi {
        a += 2.0 * pi;
    }
    while a > pi {
        a -= 2.0 * pi;
    }
    a *= 2.0;
    -cone <= a && a <= cone
}

/// Seek: go to the sensed target (spec 41): straight while the way is
/// clear, along a found path otherwise.
#[derive(Clone, Debug)]
pub struct Seek {
    p: SeekParams,
    find: crate::find::Find,
}

#[derive(Clone, Debug)]
struct SeekParams {
    pursue: crate::npc_path::Pursue,
    stop: f64,
    height: [f64; 2],
    abort: f64,
    switch2: f64,
    relative_speed: f64,
    constraints: u8,
}

/// Squared distance as the walking controller measures it (horizontal).
fn waypoint_d2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (x, z) = (a[0] - b[0], a[2] - b[2]);
    x * x + z * z
}

impl SeekParams {
    fn goal_reached(&self, at: [f64; 3], target: [f64; 3]) -> bool {
        let dy = target[1] - at[1];
        dy >= self.height[0]
            && dy <= self.height[1]
            && waypoint_d2(at, target) <= self.stop * self.stop
    }

    /// Whether the NPC's box at `at` overlaps the point `t`.
    fn contains(hitbox: [f64; 6], at: [f64; 3], t: [f64; 3]) -> bool {
        (0..3).all(|i| {
            let v = t[i] - at[i];
            v >= hitbox[i] && v < hitbox[i + 3]
        })
    }
}

impl crate::astar::Goal for SeekParams {
    fn reached(
        &mut self,
        _walk: &mut Walk,
        _env: &dyn walk::Env,
        at: [f64; 3],
        target: [f64; 3],
        _estimate: f32,
    ) -> bool {
        self.goal_reached(at, target)
    }

    fn estimate(&self, from: [f64; 3], target: [f64; 3]) -> f32 {
        ((target[0] - from[0]).powi(2)
            + (target[1] - from[1]).powi(2)
            + (target[2] - from[2]).powi(2))
        .sqrt() as f32
    }
}

impl crate::find::Hooks for SeekParams {
    fn steer(&mut self, _cx: &mut Cx, me: [f64; 3], target: [f64; 3], out: &mut Steering) -> bool {
        self.pursue.target = target;
        if !self.pursue.compute(me, [1.0, 0.0, 1.0], out) {
            return false;
        }
        for c in &mut out.translation {
            *c *= self.relative_speed;
        }
        true
    }

    fn should_skip(&mut self, cx: &mut Cx, at: [f64; 3], target: [f64; 3]) -> bool {
        let dir = [target[0] - at[0], target[1] - at[1], target[2] - at[2]];
        let mut pm = ProbeMove::new(at, dir, self.constraints);
        cx.walk.probe(cx.env, &mut pm);
        !self.goal_reached(pm.position, target)
    }

    fn can_switch_to_steering(&mut self, cx: &mut Cx, me: [f64; 3], target: [f64; 3]) -> bool {
        if waypoint_d2(me, target) > self.switch2 {
            return false;
        }
        // The target's own box is not known here: its position stands in.
        let hb = cx.walk.hitbox;
        if Self::contains(hb, me, target) {
            return true;
        }
        let dir = [target[0] - me[0], target[1] - me[1], target[2] - me[2]];
        let mut pm = ProbeMove::new(me, dir, self.constraints);
        cx.walk.probe(cx.env, &mut pm);
        Self::contains(hb, pm.position, target)
    }

    fn looks_at_target(&self) -> bool {
        true
    }
}

impl Seek {
    fn new(v: &Value) -> Seek {
        let f = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
        let stop = f("StopDistance", 10.0);
        let mut pursue = crate::npc_path::Pursue::default();
        pursue.set_distances(f("SlowDownDistance", 8.0), stop);
        pursue.set_falloff(f("Falloff", 3.0));
        let constraints = legacy_constraints(v, true);
        let switch = f("SwitchToSteeringDistance", 20.0);
        Seek {
            p: SeekParams {
                pursue,
                stop,
                height: range(v.get("HeightDifference"), [-1.0, 1.0]),
                abort: f("AbortDistance", 96.0),
                switch2: switch * switch,
                relative_speed: f("RelativeSpeed", 1.0),
                constraints,
            },
            find: crate::find::Find::new(v, constraints),
        }
    }

    fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        out.clear();
        let Some(target) = cx.target else {
            self.find.set_nav(cx.walk, crate::walk::nav::ABORTED);
            self.find.was_steering = false;
            return false;
        };
        let me = cx.walk.position;
        if self.p.abort > 0.0 && waypoint_d2(me, target) >= self.p.abort * self.p.abort {
            self.find.set_nav(cx.walk, crate::walk::nav::ABORTED);
            self.find.was_steering = false;
            return false;
        }
        self.find.see_target(target);
        cx.walk.relaxed = self.p.constraints;
        if self.p.goal_reached(me, target) {
            self.find.set_nav(cx.walk, crate::walk::nav::AT_GOAL);
            self.find.was_steering = false;
            return false;
        }
        self.find.run(&mut self.p, cx, dt, target, out)
    }
}

#[derive(Clone, Debug)]
pub struct Sequence {
    looped: bool,
    restart_on_activate: bool,
    steps: Vec<Motion>,
    finished: bool,
    index: usize,
    active: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Timer {
    range: [f64; 2],
    active_time: f64,
    ttl: f64,
    motion: Box<Motion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Searching,
    Turning,
    Walking,
    Stopped,
}

const DIRECTIONS: usize = 32;
const SEGMENT: f32 = (std::f64::consts::PI / 16.0) as f32;

#[derive(Clone, Debug)]
pub struct Wander {
    min_walk_time: f64,
    max_walk_time: f64,
    relax_heading_change: bool,
    relative_speed: f64,
    stop_distance: f64,
    tests_per_tick: i32,
    constraints: u8,
    pre_ordered: [u8; DIRECTIONS],
    inside_cone: usize,
    /// `Some((radius, flock, sphere))` for WanderInCircle.
    circle: Option<(f64, bool, bool)>,
    state: State,
    angle_offset: f32,
    probe_dy: f64,
    walk_time: f64,
    walk_heading: f32,
    walk_distance: f64,
    direction_index: usize,
    desired_walk_distance: f64,
    escape: bool,
    /// The NPC cannot breathe where it is (probes may wade and hold breath).
    escaping_now: bool,
    walk_distances: [f64; DIRECTIONS],
    walk_directions: [u8; DIRECTIONS],
    target: [f64; 3],
    probe_position: [f64; 3],
    probe_direction: [f64; 3],
    seek: crate::npc_path::Pursue,
    seek_select: [f64; 3],
}

fn f(v: &Value, k: &str, d: f64) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(d)
}

/// A motion's relaxed movement constraints: the `RelaxedConstraints` list, or
/// in the legacy mode (no list) relaxed move constraints → wade and not
/// avoiding block damage → damage.
fn legacy_constraints(v: &Value, relaxed_default: bool) -> u8 {
    let mut constraints = 0;
    if v.get("RelaxedConstraints").is_none() {
        if v.get("RelaxedMoveConstraints")
            .and_then(Value::as_bool)
            .unwrap_or(relaxed_default)
        {
            constraints |= walk::WADE;
        }
        if !v
            .get("AvoidBlockDamage")
            .and_then(Value::as_bool)
            .unwrap_or(true)
        {
            constraints |= walk::DAMAGE;
        }
    } else {
        for c in v["RelaxedConstraints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            constraints |= match c {
                "Damage" | "DAMAGE" => walk::DAMAGE,
                "Wade" | "WADE" => walk::WADE,
                "Breathe" | "BREATHE" => walk::BREATHE,
                "Drop" | "DROP" => walk::DROP,
                "Fence" | "FENCE" => walk::FENCE,
                _ => 0,
            };
        }
    }
    constraints
}

fn range(v: Option<&Value>, d: [f64; 2]) -> [f64; 2] {
    match v {
        Some(Value::Array(a)) if a.len() == 2 => {
            [a[0].as_f64().unwrap_or(d[0]), a[1].as_f64().unwrap_or(d[1])]
        }
        Some(x) if x.is_number() => [x.as_f64().unwrap_or(d[0]); 2],
        _ => d,
    }
}

fn rand_range(r: &mut dyn Rng, a: f64, b: f64) -> f64 {
    a + r.next() * (b - a)
}

/// Builds a motion; unknown types are named in `unsupported`.
pub fn build(v: &Value, unsupported: &mut Vec<String>) -> Motion {
    let ty = v.get("Type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "Nothing" => Motion::Nothing,
        "Sequence" => Motion::Sequence(Sequence {
            looped: v.get("Looped").and_then(Value::as_bool).unwrap_or(true),
            restart_on_activate: v
                .get("RestartOnActivate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            steps: v
                .get("Motions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|m| build(m, unsupported))
                .collect(),
            finished: false,
            index: 0,
            active: None,
        }),
        "Timer" => Motion::Timer(Timer {
            range: range(v.get("Time"), [1.0, 1.0]),
            active_time: 0.0,
            ttl: 0.0,
            motion: Box::new(
                v.get("Motion")
                    .map_or(Motion::Nothing, |m| build(m, unsupported)),
            ),
        }),
        "Wander" | "WanderInCircle" => Motion::Wander(Wander::new(v, ty == "WanderInCircle")),
        "Seek" => Motion::Seek(Box::new(Seek::new(v))),
        "Flee" => Motion::Flee(Box::new(Flee::new(v))),
        "MaintainDistance" => Motion::MaintainDistance(Box::new(MaintainDistance::new(v))),
        other => {
            let s = format!("body motion {other}");
            if !unsupported.contains(&s) {
                unsupported.push(s.clone());
            }
            Motion::Unsupported(s)
        }
    }
}

impl Motion {
    pub fn activate(&mut self, cx: &mut Cx) {
        match self {
            Motion::Seek(s) => s.find.activate(cx.walk),
            Motion::Flee(f) => {
                f.hold_left = 0.0;
                f.blocked = false;
                if let Some(find) = &mut f.find {
                    find.activate(cx.walk);
                }
            }
            Motion::Sequence(s) => {
                if s.restart_on_activate {
                    s.deactivate(cx);
                    s.index = 0;
                    s.finished = false;
                }
                if !s.finished {
                    s.do_activate(cx);
                }
            }
            Motion::Timer(t) => {
                t.active_time = 0.0;
                t.ttl = rand_range(cx.rng, t.range[0], t.range[1]);
                t.motion.activate(cx);
            }
            Motion::Wander(w) => w.restart(cx),
            _ => {}
        }
    }

    pub fn deactivate(&mut self, cx: &mut Cx) {
        match self {
            Motion::Sequence(s) => s.deactivate(cx),
            Motion::Timer(t) => t.motion.deactivate(cx),
            Motion::Seek(s) => s.find.deactivate(),
            Motion::Flee(f) => {
                if let Some(find) = &mut f.find {
                    find.deactivate();
                }
            }
            Motion::MaintainDistance(_) => cx.walk.backing_away = false,
            _ => {}
        }
    }

    /// Steers the body; `false` when the motion is done.
    pub fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        match self {
            Motion::Nothing => {
                out.clear();
                true
            }
            Motion::Sequence(s) => s.compute(cx, dt, out),
            Motion::Timer(t) => {
                if t.active_time >= t.ttl {
                    return false;
                }
                t.active_time += dt;
                if !t.motion.compute(cx, dt, out) {
                    t.active_time = t.ttl;
                    return false;
                }
                true
            }
            Motion::Wander(w) => w.compute(cx, dt, out),
            Motion::Seek(s) => s.compute(cx, dt, out),
            Motion::Flee(f) => f.compute(cx, dt, out),
            Motion::MaintainDistance(m) => m.compute(cx, dt, out),
            Motion::Unsupported(_) => {
                out.clear();
                false
            }
        }
    }
}

impl Sequence {
    fn do_activate(&mut self, cx: &mut Cx) {
        self.active = Some(self.index);
        self.steps[self.index].activate(cx);
    }

    fn deactivate(&mut self, cx: &mut Cx) {
        if let Some(i) = self.active.take() {
            self.steps[i].deactivate(cx);
        }
    }

    fn next(&mut self, cx: &mut Cx, i: usize) {
        if let Some(a) = self.active {
            self.steps[a].deactivate(cx);
        }
        self.index = i;
        self.do_activate(cx);
    }

    fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        if self.finished || self.steps.is_empty() {
            out.clear();
            return false;
        }
        if self.active.is_none() {
            self.do_activate(cx);
        }
        let first = self.active;
        loop {
            let a = self.active.unwrap_or(0);
            if self.steps[a].compute(cx, dt, out) {
                return true;
            }
            if self.index + 1 < self.steps.len() {
                self.next(cx, self.index + 1);
            } else if self.looped {
                self.next(cx, 0);
            } else {
                break;
            }
            if self.active == first {
                break;
            }
        }
        self.deactivate(cx);
        self.finished = true;
        false
    }
}

impl Wander {
    fn new(v: &Value, circle: bool) -> Self {
        let deg = (std::f64::consts::PI / 180.0) as f32;
        let min_h = deg * f(v, "MinHeadingChange", 0.0) as f32;
        let max_h = deg * f(v, "MaxHeadingChange", 90.0) as f32;
        let min_dir = (min_h / SEGMENT).floor() as i32;
        let max_dir = (max_h / SEGMENT).ceil() as i32;
        let mut pre = [0u8; DIRECTIONS];
        let mut count = 0usize;
        let mut add = |d: i32, count: &mut usize| {
            pre[*count] = d as u8;
            *count += 1;
            if d != 0 && d != 16 {
                pre[*count] = (32 - d) as u8;
                *count += 1;
            }
        };
        for d in min_dir..=max_dir {
            add(d, &mut count);
        }
        let inside = count;
        for d in 0..min_dir {
            add(d, &mut count);
        }
        for d in max_dir + 1..=16 {
            add(d, &mut count);
        }
        let constraints = legacy_constraints(v, false);
        Wander {
            min_walk_time: f(v, "MinWalkTime", 2.0),
            max_walk_time: f(v, "MaxWalkTime", 4.0),
            relax_heading_change: v
                .get("RelaxHeadingChange")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            relative_speed: f(v, "RelativeSpeed", 0.5),
            stop_distance: f(v, "StopDistance", 0.5),
            tests_per_tick: f(v, "TestsPerTick", 1.0) as i32,
            constraints,
            pre_ordered: pre,
            inside_cone: inside,
            circle: circle.then(|| {
                (
                    f(v, "Radius", 10.0),
                    v.get("Flock").and_then(Value::as_bool).unwrap_or(false),
                    v.get("UseSphere").and_then(Value::as_bool).unwrap_or(false),
                )
            }),
            state: State::Stopped,
            angle_offset: 0.0,
            probe_dy: 0.0,
            walk_time: 0.0,
            walk_heading: 0.0,
            walk_distance: 0.0,
            direction_index: 0,
            desired_walk_distance: 0.0,
            escape: false,
            escaping_now: false,
            walk_distances: [0.0; DIRECTIONS],
            walk_directions: [0; DIRECTIONS],
            target: [0.0; 3],
            probe_position: [0.0; 3],
            probe_direction: [0.0; 3],
            seek: crate::npc_path::Pursue::default(),
            seek_select: [1.0, 0.0, 1.0],
        }
    }

    fn restart(&mut self, cx: &mut Cx) {
        self.state = State::Searching;
        self.escape = false;
        self.walk_time =
            rand_range(cx.rng, self.min_walk_time, self.max_walk_time) / cx.speed_mult as f64;
        self.desired_walk_distance = self.relative_speed * cx.walk.maximum_speed() * self.walk_time;
        self.direction_index = 0;
        self.angle_offset = if self.relax_heading_change {
            cx.rng.next() as f32 * SEGMENT
        } else {
            0.0
        };
        // Walking controllers are 2D: no height range; the draw is still
        // made.
        self.probe_dy = rand_range(cx.rng, -0.0, 0.0);
        self.walk_directions = self.pre_ordered;
        shuffle(&mut self.walk_directions, 0, self.inside_cone, cx.rng);
        if self.inside_cone < 31 {
            shuffle(
                &mut self.walk_directions,
                self.inside_cone,
                DIRECTIONS,
                cx.rng,
            );
        }
        self.walk_distances = [0.0; DIRECTIONS];
    }

    fn to_angle(&self, cx: &Cx, direction: u8) -> f32 {
        trig::normalize_angle(cx.walk.yaw + direction as f32 * SEGMENT + self.angle_offset)
    }

    fn target_for(&mut self, cx: &Cx, heading: f32, distance: f64) {
        self.probe_position = cx.walk.position;
        self.probe_direction = [
            trig::heading_x(heading) as f64 * distance,
            self.probe_dy * distance / self.desired_walk_distance,
            trig::heading_z(heading) as f64 * distance,
        ];
        self.target = add(self.probe_position, self.probe_direction);
    }

    /// How far a move from `from` to `to` may go and stay in the circle.
    fn constrain(&self, cx: &Cx, from: [f64; 3], to: [f64; 3], dist: f64) -> f64 {
        let Some((radius, _flock, sphere)) = self.circle else {
            return dist;
        };
        let reference = cx.leash;
        let r2 = radius * radius;
        if sphere {
            let d2 = |a: [f64; 3], b: [f64; 3]| (a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2);
            let end = d2(to, reference);
            if end <= r2 {
                return dist;
            }
            let start = d2(from, reference);
            if start >= r2 {
                return if end <= start { dist } else { 0.0 };
            }
            return line_sphere_lerp(reference, radius, from, to) * dist;
        }
        // Distances on the plane across the world's up axis.
        let proj = |a: [f64; 3], b: [f64; 3]| (b[0] - a[0]).powi(2) + (b[2] - a[2]).powi(2);
        let end = proj(to, reference);
        if end <= r2 {
            return dist;
        }
        let start = proj(from, reference);
        if start >= r2 {
            return if end <= start { dist } else { 0.0 };
        }
        // The official ray-circle picks its plane by "up has no x": with
        // up = (0, 1, 0) that is the y/z plane, not x/z (kept as is).
        let t = ray_circle(
            from[1] - reference[1],
            from[2] - reference[2],
            to[1] - from[1],
            to[2] - from[2],
            radius,
        );
        dist * t.max(0.0)
    }

    fn probe_direction(&mut self, cx: &mut Cx, index: usize) -> bool {
        let dir = self.walk_directions[index];
        let heading = self.to_angle(cx, dir);
        self.target_for(cx, heading, self.desired_walk_distance);
        let constrained = self.constrain(
            cx,
            self.probe_position,
            self.target,
            self.desired_walk_distance,
        );
        if constrained < 1.0e-5 {
            return false;
        }
        if constrained < self.desired_walk_distance {
            self.probe_direction = mul(
                self.probe_direction,
                constrained / self.desired_walk_distance,
            );
        }
        let mut cons = self.constraints;
        if self.escaping_now {
            cons |= walk::BREATHE | walk::WADE;
        }
        let mut pm = ProbeMove::new(self.probe_position, self.probe_direction, cons);
        let moved = cx.walk.probe(cx.env, &mut pm);
        if moved < 1.0e-5 {
            return false;
        }
        self.walk_distances[index] = moved;
        if moved < self.desired_walk_distance {
            return false;
        }
        if moved < constrained {
            self.probe_direction = mul(self.probe_direction, moved / constrained);
        }
        self.walk_distance = moved;
        self.walk_heading = heading;
        self.target = add(self.probe_position, self.probe_direction);
        true
    }

    fn best_direction(&mut self, cx: &mut Cx) -> bool {
        let mut index = None;
        let mut distance = 0.0;
        let (mut count, mut avg) = (0.0, 0.0);
        for i in 0..self.direction_index {
            if self.walk_distances[i] > 0.0 {
                count += 1.0;
                avg += self.walk_distances[i];
            }
        }
        if count > 0.0 {
            avg /= count;
            for i in 0..self.direction_index {
                let d = self.walk_distances[i];
                if d > distance {
                    distance = d;
                    index = Some(i);
                    if d >= avg {
                        let r = cx.rng.next();
                        if r <= 0.5 {
                            distance *= r * -1.4 + 1.0;
                            break;
                        }
                    }
                }
            }
        }
        let Some(i) = index else {
            return false;
        };
        self.walk_heading = self.to_angle(cx, self.walk_directions[i]);
        self.walk_distance = distance;
        let (h, d) = (self.walk_heading, self.walk_distance);
        self.target_for(cx, h, d);
        true
    }

    fn compute(&mut self, cx: &mut Cx, dt: f64, out: &mut Steering) -> bool {
        out.clear();
        if cx.speed_mult == 0.0 {
            self.state = State::Stopped;
            return true;
        }
        if self.state == State::Stopped {
            self.restart(cx);
        }
        let escape = !cx.env.could_breathe_cached();
        self.escaping_now = escape;
        if self.state == State::Searching && self.direction_index == 0 {
            self.escape = escape;
        } else if self.escape && !escape {
            self.restart(cx);
        }
        let in_progress = matches!(
            cx.walk.kind,
            Kind::Ascending | Kind::Descending | Kind::Dropping
        );
        if in_progress {
            if self.state == State::Walking {
                self.walk_time -= dt;
                cx.walk.relaxed = self.constraints;
            }
            return true;
        }
        if !cx.walk.can_steer() {
            return true;
        }
        if cx.walk.obstructed && self.state == State::Walking {
            self.restart(cx);
        }
        if self.state == State::Searching {
            let mut tests = 0;
            loop {
                if self.direction_index == DIRECTIONS
                    || !self.relax_heading_change && self.direction_index == self.inside_cone
                {
                    if self.best_direction(cx) {
                        break;
                    }
                    self.restart(cx);
                } else {
                    let i = self.direction_index;
                    if self.probe_direction(cx, i) {
                        break;
                    }
                    self.direction_index += 1;
                }
                tests += 1;
                if tests >= self.tests_per_tick {
                    return true;
                }
            }
            let stop = self.stop_distance.max(0.0).min(self.walk_distance);
            let slow = (2.0 * stop).min(self.walk_distance);
            self.seek.set_distances(slow, stop);
            self.seek.target = self.target;
            self.state = State::Turning;
        }
        if self.state == State::Turning {
            let turn = trig::turn_angle(self.walk_heading, cx.walk.yaw);
            if (turn.abs() as f64) >= 0.05235988f32 as f64 {
                out.set_yaw(self.walk_heading);
                return true;
            }
            self.state = State::Walking;
        }
        if self.state == State::Walking {
            self.walk_time -= dt;
            if !self.seek.compute(cx.walk.position, self.seek_select, out) || self.walk_time <= 0.0
            {
                self.restart(cx);
            }
            cx.walk.relaxed = self.constraints;
            for c in &mut out.translation {
                *c *= self.relative_speed;
            }
        }
        true
    }
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn mul(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// Fisher–Yates over `[from, to)` as the official helper does it.
fn shuffle(a: &mut [u8; DIRECTIONS], from: usize, to: usize, rng: &mut dyn Rng) {
    if to <= from + 1 {
        return;
    }
    let mut i = to - 1;
    while i > from {
        let n = i + 1 - from;
        let index = ((rng.next() * n as f64) as usize).min(n - 1) + from;
        a.swap(index, i);
        i -= 1;
    }
}

fn ray_circle(sx: f64, sy: f64, dx: f64, dy: f64, r: f64) -> f64 {
    let a = dx * dx + dy * dy;
    let b = 2.0 * (sx * dx + sy * dy);
    let c = sx * sx + sy * sy - r * r;
    let mut k = b * b - 4.0 * a * c;
    if k < 0.0 {
        return -1.0;
    }
    k = k.sqrt();
    let a2 = a * 2.0;
    let r1 = (-b - k) / a2;
    let r2 = (-b + k) / a2;
    if r1 < 0.0 {
        if r2 < 0.0 { -1.0 } else { r2 }
    } else if r2 < 0.0 {
        r1
    } else {
        r1.min(r2)
    }
}

fn line_sphere_lerp(center: [f64; 3], radius: f64, p: [f64; 3], q: [f64; 3]) -> f64 {
    let sel = [1.0, 0.0, 1.0];
    let t1 = [
        (q[0] - p[0]) * sel[0],
        (q[1] - p[1]) * sel[1],
        (q[2] - p[2]) * sel[2],
    ];
    let t2 = [
        (p[0] - center[0]) * sel[0],
        (p[1] - center[1]) * sel[1],
        (p[2] - center[2]) * sel[2],
    ];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let a = dot(t1, t1);
    let b = 2.0 * dot(t1, t2);
    let c = dot(t2, t2) - radius * radius;
    let k = b * b - 4.0 * a * c;
    if a == 0.0 {
        return if c == 0.0 { 0.0 } else { 1.0 };
    }
    if k < 0.0 {
        return 1.0;
    }
    if k == 0.0 {
        let d = -b / (2.0 * a);
        return if (0.0..=1.0).contains(&d) { d } else { 1.0 };
    }
    let k = k.sqrt() / (2.0 * a);
    let d = -b / (2.0 * a);
    let (mut d1, mut d2) = (d - k, d + k);
    if d2 < d1 {
        std::mem::swap(&mut d1, &mut d2);
    }
    if d1 > 1.0 {
        1.0
    } else if d1 >= 0.0 {
        d1
    } else if (0.0..=1.0).contains(&d2) {
        d2
    } else {
        1.0
    }
}
