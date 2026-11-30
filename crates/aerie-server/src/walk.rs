//! The walking motion controller of NPCs (spec 41): turns a body steering
//! (a wished direction and speed) into a move among blocks, climbing steps,
//! stepping down, dropping and falling, and gives the movement states
//! clients animate with. Numbers follow the official server's controller,
//! its tolerances included.

use crate::collision::{self, Aabb, Contact, Probe, Search, World};
use crate::trig;

/// What a role asks its body (or head) to do this tick.
#[derive(Clone, Debug, PartialEq)]
pub struct Steering {
    pub translation: [f64; 3],
    pub has_translation: bool,
    pub max_distance: f64,
    /// Yaw, pitch, roll hinted from the direction of travel.
    pub hint: [f32; 3],
    pub has_hint: bool,
    pub yaw: f32,
    pub has_yaw: bool,
    pub pitch: f32,
    pub has_pitch: bool,
    pub roll: f32,
    pub has_roll: bool,
    pub relative_turn_speed: f64,
    pub has_relative_turn_speed: bool,
}

impl Default for Steering {
    fn default() -> Self {
        Steering {
            translation: [0.0; 3],
            has_translation: false,
            max_distance: f64::MAX,
            hint: [0.0; 3],
            has_hint: false,
            yaw: 0.0,
            has_yaw: false,
            pitch: 0.0,
            has_pitch: false,
            roll: 0.0,
            has_roll: false,
            relative_turn_speed: 0.0,
            has_relative_turn_speed: false,
        }
    }
}

/// Navigation states of the path finder.
pub mod nav {
    pub const INIT: u8 = 0;
    pub const PROGRESSING: u8 = 1;
    pub const BLOCKED: u8 = 2;
    pub const DEFER: u8 = 3;
    pub const AT_GOAL: u8 = 4;
    pub const ABORTED: u8 = 5;

    /// A state by its asset name (the enum name in any case).
    pub fn parse(s: &str) -> Option<u8> {
        Some(match s.to_ascii_uppercase().as_str() {
            "INIT" => INIT,
            "PROGRESSING" => PROGRESSING,
            "BLOCKED" => BLOCKED,
            "DEFER" => DEFER,
            "AT_GOAL" => AT_GOAL,
            "ABORTED" => ABORTED,
            _ => return None,
        })
    }
}

impl Steering {
    pub fn clear(&mut self) {
        self.clear_translation();
        self.clear_rotation();
    }

    pub fn clear_translation(&mut self) {
        self.translation = [0.0; 3];
        self.max_distance = f64::MAX;
        self.has_translation = false;
        self.hint = [0.0; 3];
        self.has_hint = false;
    }

    pub fn clear_rotation(&mut self) {
        self.yaw = 0.0;
        self.has_yaw = false;
        self.pitch = 0.0;
        self.has_pitch = false;
        self.roll = 0.0;
        self.has_roll = false;
        self.relative_turn_speed = 0.0;
        self.has_relative_turn_speed = false;
    }

    pub fn set_translation(&mut self, t: [f64; 3]) {
        self.translation = t;
        self.has_translation = true;
    }

    pub fn set_yaw(&mut self, v: f32) {
        self.yaw = v;
        self.has_yaw = true;
    }

    pub fn set_pitch(&mut self, v: f32) {
        self.pitch = v;
        self.has_pitch = true;
    }

    pub fn set_roll(&mut self, v: f32) {
        self.roll = v;
        self.has_roll = true;
    }

    /// The relative turn speed (1 unless set).
    pub fn turn_speed(&self) -> f64 {
        if self.has_relative_turn_speed {
            self.relative_turn_speed
        } else {
            1.0
        }
    }

    /// Hints the direction from the translation (or `rotation` when it is
    /// shorter than √0.1); kept when already set unless forced.
    pub fn set_hint(&mut self, rotation: [f32; 3], force: bool) {
        if !force && self.has_hint {
            return;
        }
        let d = self.translation;
        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 0.1 {
            self.hint = rotation;
        } else {
            self.hint = [
                trig::pitch_from(d[0], d[1], d[2]),
                trig::heading_from(d[0], d[2]),
                rotation[2],
            ];
        }
        self.has_hint = true;
    }

    fn has_yaw_or_direction(&self) -> bool {
        self.has_yaw || self.has_hint
    }

    fn yaw_or_direction(&self) -> f32 {
        if self.has_yaw { self.yaw } else { self.hint[1] }
    }

    fn has_pitch_or_direction(&self) -> bool {
        self.has_pitch || self.has_hint
    }

    fn pitch_or_direction(&self) -> f32 {
        if self.has_pitch {
            self.pitch
        } else {
            self.hint[0]
        }
    }
}

/// Relaxed movement constraints.
pub const DAMAGE: u8 = 1;
pub const WADE: u8 = 2;
pub const BREATHE: u8 = 4;
pub const DROP: u8 = 8;
pub const FENCE: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Standing,
    Moving,
    Ascending,
    Descending,
    Dropping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ascent {
    Walk,
    Jump,
    Climb,
    Fly,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descent {
    Walk,
    Fall,
    Idle,
}

/// A walking controller's settings (the role's `Walk` motion controller;
/// angles already in radians).
#[derive(Clone, Debug)]
pub struct Params {
    pub max_horizontal_speed: f64,
    pub min_horizontal_speed: f64,
    pub max_vertical_speed: f64,
    pub max_vertical_speed_fluid: f64,
    pub gravity: f64,
    pub acceleration: f64,
    pub max_rotation_speed: f64,
    pub max_move_turn_angle: f32,
    pub blend_rest_turn_angle: f32,
    pub blend_rest_relative_speed: f64,
    pub max_climb_height: f64,
    pub jump_height: f64,
    pub min_jump_height: f64,
    pub min_jump_distance: f64,
    pub jump_force: f64,
    pub jump_blending: f64,
    pub jump_descent_blending: f64,
    pub jump_descent_steepness: f64,
    pub ascent: Ascent,
    pub climb_speed_mult: f64,
    pub climb_speed_pow: f64,
    pub climb_speed_const: f64,
    pub min_descent_animation_height: f64,
    pub descend_flatness: f64,
    pub descend_speed_compensation: f64,
    pub descent: Descent,
    pub descent_steepness: f64,
    pub descent_blending: f64,
    pub max_drop_height: f64,
    pub max_drop_height_relaxed: f64,
    pub epsilon_speed: f64,
    pub epsilon_angle: f32,
    pub max_head_rotation_speed: f32,
    /// The role's head pitch range (radians), used before the model's; roles
    /// set ±89° unless they turn the override off.
    pub head_pitch_range: Option<[f32; 2]>,
    pub fast_threshold: f64,
    pub fast_threshold_range: f64,
    pub breathes_in_air: bool,
    pub breathes_in_water: bool,
}

impl Default for Params {
    /// The defaults of a `Walk` controller.
    fn default() -> Self {
        let deg = (std::f64::consts::PI / 180.0) as f32;
        Params {
            max_horizontal_speed: 3.0,
            min_horizontal_speed: 0.1,
            max_vertical_speed: 8.0,
            max_vertical_speed_fluid: 4.0,
            gravity: 10.0,
            acceleration: 3.0,
            max_rotation_speed: deg as f64 * 360.0,
            max_move_turn_angle: deg * 90.0,
            blend_rest_turn_angle: deg * 60.0,
            blend_rest_relative_speed: 0.2,
            max_climb_height: 1.3,
            jump_height: 0.5,
            min_jump_height: 0.6,
            min_jump_distance: 0.2,
            jump_force: 1.5,
            jump_blending: 1.0,
            jump_descent_blending: 1.0,
            jump_descent_steepness: 1.0,
            ascent: Ascent::Walk,
            climb_speed_mult: 0.0,
            climb_speed_pow: 1.0,
            climb_speed_const: 5.0,
            min_descent_animation_height: 1.0,
            descend_flatness: 0.7,
            descend_speed_compensation: 0.9,
            descent: Descent::Fall,
            descent_steepness: 1.4,
            descent_blending: 1.8,
            max_drop_height: 3.0,
            max_drop_height_relaxed: 6.0,
            epsilon_speed: 1.0e-5,
            epsilon_angle: deg * 3.0,
            max_head_rotation_speed: 360.0 * deg,
            head_pitch_range: Some(role_head_pitch_range([-89.0, 89.0])),
            fast_threshold: 0.7,
            fast_threshold_range: 0.15,
            breathes_in_air: true,
            breathes_in_water: false,
        }
    }
}

/// What a walking NPC needs from the world besides blocks.
pub trait Env: World {
    /// The NPC could breathe where it is (the role's position cache).
    fn could_breathe_cached(&self) -> bool {
        true
    }
    /// The entity's velocity (position change over the last tick).
    fn velocity(&self) -> [f64; 3] {
        [0.0; 3]
    }
    /// Length² of the last avoidance and separation steering.
    fn avoidance(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
    /// An interaction blocks its movement.
    fn movement_blocked(&self) -> bool {
        false
    }
    /// The block is in the role's fence set.
    fn fence(&self, _id: i32) -> bool {
        false
    }
    /// A fluid's horizontal speed multiplier.
    fn fluid_speed(&self, _fluid: i32) -> f64 {
        1.0
    }
    /// The model's head yaw and pitch ranges (radians), if it sets them.
    fn head_ranges(&self) -> (Option<[f32; 2]>, Option<[f32; 2]>) {
        (None, None)
    }
}

/// The movement states a client animates with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States {
    pub idle: bool,
    pub horizontal_idle: bool,
    pub jumping: bool,
    pub flying: bool,
    pub walking: bool,
    pub running: bool,
    pub sprinting: bool,
    pub crouching: bool,
    pub forced_crouching: bool,
    pub falling: bool,
    pub climbing: bool,
    pub in_fluid: bool,
    pub swimming: bool,
    pub swim_jumping: bool,
    pub on_ground: bool,
    pub mantling: bool,
    pub sliding: bool,
    pub mounting: bool,
    pub rolling: bool,
    pub sitting: bool,
    pub gliding: bool,
    pub sleeping: bool,
}

/// A probe for "how far can I walk from here towards there".
#[derive(Clone, Debug, Default)]
pub struct ProbeMove {
    pub position: [f64; 3],
    pub direction: [f64; 3],
    pub initial: [f64; 3],
    pub target: [f64; 3],
    pub constraints: u8,
    pub edge_blocked: bool,
    /// The walked segments, when recording (path finding).
    pub segments: Option<Vec<Segment>>,
}

/// What a recorded probe segment ends in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seg {
    Start,
    Move,
    BlockedGround,
    HitWall,
    BlockedWall,
    Climb,
    HitEdge,
    BlockedEdge,
    Drop,
    BlockedDrop,
    End,
}

impl Seg {
    /// Whether positions between this segment's start and end lie on a line.
    pub fn interpolates(self) -> bool {
        !matches!(self, Seg::Start | Seg::Climb | Seg::Drop | Seg::BlockedDrop)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub position: [f64; 3],
    /// Distance walked from the start (horizontal).
    pub distance: f64,
    pub kind: Seg,
}

impl ProbeMove {
    pub fn new(from: [f64; 3], direction: [f64; 3], constraints: u8) -> Self {
        ProbeMove {
            position: from,
            direction,
            initial: from,
            target: add(from, direction),
            constraints,
            edge_blocked: false,
            segments: None,
        }
    }

    /// Records a segment when recording.
    fn seg(&mut self, kind: Seg, distance: f64) {
        let position = self.position;
        if let Some(v) = &mut self.segments {
            v.push(Segment {
                position,
                distance,
                kind,
            });
        }
    }

    /// Turns the last recorded segment into `kind`.
    fn last_seg(&mut self, kind: Seg) {
        if let Some(l) = self.segments.as_mut().and_then(|v| v.last_mut()) {
            l.kind = kind;
        }
    }

    /// The position `distance` along the recorded walk.
    pub fn position_at(&self, distance: f64) -> Option<[f64; 3]> {
        let segs = self.segments.as_ref()?;
        if segs.len() < 2 {
            return None;
        }
        if distance <= 0.0 {
            return Some(segs[0].position);
        }
        let mut i = 1;
        let mut seg = segs[0];
        let mut prev = seg;
        while i < segs.len() {
            prev = seg;
            seg = segs[i];
            if seg.distance >= distance {
                break;
            }
            i += 1;
        }
        Some(if seg.distance <= distance {
            seg.position
        } else if seg.kind.interpolates() {
            let l = (distance - prev.distance) / (seg.distance - prev.distance);
            [
                prev.position[0] + (seg.position[0] - prev.position[0]) * l,
                prev.position[1] + (seg.position[1] - prev.position[1]) * l,
                prev.position[2] + (seg.position[2] - prev.position[2]) * l,
            ]
        } else {
            prev.position
        })
    }
}

/// One walking NPC's controller state.
#[derive(Clone, Debug)]
pub struct Walk {
    pub p: Params,
    /// The collision box (relative to the position).
    pub hitbox: Aabb,
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub head: [f32; 3],
    pub on_ground: bool,
    pub in_water: bool,
    /// The block the NPC stands on (`None` when none).
    pub below: Option<i32>,
    below_solid: bool,
    pub horizontal_speed_multiplier: f64,
    pub effect_speed_multiplier: f64,
    pub move_speed: f64,
    pub fall_speed: f64,
    pub kind: Kind,
    previous_kind: Kind,
    last_states_kind: Option<Kind>,
    pub obstructed: bool,
    /// Backing away from (or strafing around) a target (a role flag the
    /// IsBackingAway sensor reads).
    pub backing_away: bool,
    /// The path finder's navigation state (`nav::*`), its throttled time
    /// and the target's squared move since the last path, as the Nav
    /// sensor reads them.
    pub nav: u8,
    /// A RecomputePath action asked for a new path this tick.
    pub recompute_path: bool,
    pub nav_throttle: f64,
    pub nav_delta2: f64,
    fully_rotated: bool,
    current_relative_speed: f64,
    fall_start_height: f64,
    predicted_fall_height: f64,
    total_drop_distance: f64,
    climb_up_distance: f64,
    current_climb_forward: f64,
    max_climb_forward: f64,
    climb_up_direction: [f64; 3],
    climb_forward_direction: [f64; 3],
    climb_speed: f64,
    jumping: bool,
    current_jump_height: f64,
    jump_drop_height: f64,
    jump_block_height: f64,
    jump_drop_direction: [f64; 3],
    last_valid: [f64; 3],
    pub relaxed: u8,
    effective: u8,
    breathing_depth: f64,
    constraint_depth: f64,
    footing: Vec<i32>,
    footing_valid: bool,
    footing_position: [f64; 3],
    pub requires_precise: bool,
    pub precise_target: Option<[f64; 3]>,
    pub blending: bool,
    pub blend_heading: f64,
    pub blend_heading_position: Option<[f64; 3]>,
    pub blend_level: f64,
    previous_speed: f64,
    fast: bool,
    idle: bool,
    horizontal_idle: bool,
    result: Search,
    tmp: Search,
    /// Velocities applied to the body (knockbacks), each decaying with
    /// its resistances; while any runs the body is pushed, not walked.
    pub applied: Vec<Applied>,
    /// The external velocity (only its fall while pushed here).
    pub external: [f64; 3],
    ignore_damping: bool,
    /// The role's `KnockbackScale`.
    pub knockback_scale: f64,
    /// The model's mass and drag coefficient (its terminal speed).
    pub mass: f64,
    pub drag: f64,
    /// The creature is dead (it no longer walks; it falls or is pushed).
    pub dead: bool,
    /// The role's `Inertia`.
    pub inertia: f64,
}

/// How a velocity applied to a body decays: its resistance per 1/60 s on
/// the ground and in the air, from `*_max` below the threshold speed to
/// the plain value at it (linearly with the speed, or its square).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resistance {
    pub ground: f32,
    pub ground_max: f32,
    pub air: f32,
    pub air_max: f32,
    pub threshold: f32,
    pub squared: bool,
}

impl Resistance {
    /// Without a velocity configuration of its own.
    pub const DEFAULT: Resistance = Resistance {
        ground: 0.82,
        ground_max: 0.82,
        air: 0.995,
        air_max: 0.96,
        threshold: 10.0,
        squared: false,
    };

    fn at(&self, v: [f64; 3], ground: bool) -> f32 {
        let (min, max) = if ground {
            (self.ground, self.ground_max)
        } else {
            (self.air, self.air_max)
        };
        if max < 0.0 {
            return min;
        }
        let (len, limit) = if self.squared {
            (dot(v, v) as f32, self.threshold * self.threshold)
        } else {
            (len(v) as f32, self.threshold)
        };
        if len < limit {
            let mul = len / limit;
            min * mul + max * (1.0 - mul)
        } else {
            min
        }
    }
}

/// A velocity applied to the body.
#[derive(Clone, Debug)]
pub struct Applied {
    pub velocity: [f64; 3],
    pub resistance: Resistance,
    can_clear: bool,
}

/// The world's ticks per second (the knockback decay assumes it).
const TPS: f64 = 30.0;
/// The movement settings' velocity resistance (the scale of a knockback
/// without a configuration of its own, across).
const VELOCITY_RESISTANCE: f32 = 0.242;

const UP: [f64; 3] = [0.0, 1.0, 0.0];
const DOWN: [f64; 3] = [0.0, -1.0, 0.0];
const SELECT: [f64; 3] = [1.0, 0.0, 1.0];

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn fma(a: [f64; 3], s: f64, b: [f64; 3]) -> [f64; 3] {
    [a[0] + s * b[0], a[1] + s * b[1], a[2] + s * b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The sign of `v` (0 for 0).
fn signum(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        v
    }
}

/// `v` mapped from one range onto another, clamped to the new one.
fn to_range(v: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    if to_min == to_max || from_min == from_max {
        return to_min;
    }
    let n = (v - from_min) * (to_max - to_min) / (from_max - from_min) + to_min;
    n.clamp(to_min.min(to_max), to_min.max(to_max))
}

fn len(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn normalize(a: [f64; 3], to: f64) -> [f64; 3] {
    let l = len(a);
    if l == 0.0 { a } else { mul(a, to / l) }
}

/// Squared distance on the walk plane (x, z).
fn plane2(p: [f64; 3], q: [f64; 3]) -> f64 {
    let d = [
        (p[0] - q[0]) * SELECT[0],
        (p[1] - q[1]) * SELECT[1],
        (p[2] - q[2]) * SELECT[2],
    ];
    dot(d, d)
}

fn plane(p: [f64; 3], q: [f64; 3]) -> f64 {
    plane2(p, q).sqrt()
}

/// A role's head pitch range in degrees, in radians as the official server
/// converts it.
pub fn role_head_pitch_range(deg: [f64; 2]) -> [f32; 2] {
    let k = (std::f64::consts::PI / 180.0) as f32 as f64;
    [(deg[0] * k) as f32, (deg[1] * k) as f32]
}

/// A heading along (x, z), `def` when (x, z) is about zero.
fn heading_or(x: f64, z: f64, def: f32) -> f32 {
    if x * x + z * z < 1.0e-12 {
        def
    } else {
        trig::heading_from(x, z)
    }
}

/// Velocity under acceleration `a` with drag towards `terminal`.
fn accelerate_drag_capped(v: f64, a: f64, t: f64, terminal: f64) -> f64 {
    let v = v + t * a * (1.0 - (v / terminal).abs().powf(3.0));
    if v <= terminal { v } else { terminal }
}

fn gravity_drag(v: f64, a: f64, t: f64, terminal: f64) -> f64 {
    let drag = a * (v / terminal).abs().powf(3.0);
    if v < 0.0 {
        let n = v - t * (a - drag);
        if v < -terminal && n > -terminal {
            -terminal
        } else {
            n
        }
    } else {
        let n = v - t * (a + drag);
        if v > terminal && n < terminal {
            terminal
        } else {
            n
        }
    }
}

fn clip(v: f64, eps: f64) -> f64 {
    if v >= -eps && v <= eps { 0.0 } else { v }
}

fn valid_number(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

/// Ignores unloaded cells when judging a spot (they still make it invalid).
fn loaded(p: &Probe) -> bool {
    p.id != i32::MIN
}

impl Walk {
    /// A controller for a box at a spot facing `yaw`.
    pub fn new(p: Params, hitbox: Aabb, eye_height: f32, position: [f64; 3], yaw: f32) -> Self {
        let breathing_depth = 1.0e-5 + eye_height as f64;
        let constraint_depth = if p.breathes_in_air && p.breathes_in_water {
            breathing_depth
        } else if p.breathes_in_air {
            0.25f64.min(breathing_depth * 0.5)
        } else {
            1.0e-5
        };
        Walk {
            p,
            hitbox,
            position,
            yaw,
            pitch: 0.0,
            roll: 0.0,
            head: [0.0, yaw, 0.0],
            on_ground: false,
            in_water: false,
            below: None,
            below_solid: false,
            horizontal_speed_multiplier: 1.0,
            effect_speed_multiplier: 1.0,
            move_speed: 0.0,
            fall_speed: 0.0,
            kind: Kind::Standing,
            previous_kind: Kind::Standing,
            last_states_kind: None,
            obstructed: false,
            backing_away: false,
            nav: nav::AT_GOAL,
            recompute_path: false,
            nav_throttle: 0.0,
            nav_delta2: 0.0,
            fully_rotated: true,
            current_relative_speed: 0.0,
            fall_start_height: 0.0,
            predicted_fall_height: 0.0,
            total_drop_distance: 0.0,
            climb_up_distance: 0.0,
            current_climb_forward: 0.0,
            max_climb_forward: 0.0,
            climb_up_direction: [0.0; 3],
            climb_forward_direction: [0.0; 3],
            climb_speed: 0.0,
            jumping: false,
            current_jump_height: 0.0,
            jump_drop_height: 0.0,
            jump_block_height: 0.0,
            jump_drop_direction: [0.0; 3],
            last_valid: position,
            relaxed: 0,
            effective: 0,
            breathing_depth,
            constraint_depth,
            footing: Vec::new(),
            footing_valid: false,
            footing_position: [f64::NAN; 3],
            requires_precise: false,
            precise_target: None,
            blending: false,
            blend_heading: f64::NAN,
            blend_heading_position: None,
            blend_level: 0.5,
            previous_speed: 0.0,
            fast: false,
            idle: false,
            horizontal_idle: false,
            result: Search::new(),
            tmp: Search::new(),
            applied: Vec::new(),
            external: [0.0; 3],
            ignore_damping: false,
            knockback_scale: 1.0,
            mass: 68.0,
            drag: 0.5,
            dead: false,
            inertia: 1.0,
        }
    }

    /// Whether a velocity pushes the body (it is not walked then).
    pub fn forced(&self) -> bool {
        self.external != [0.0; 3] || !self.applied.is_empty()
    }

    /// Adds a velocity (a knockback): scaled by the role's knockback scale
    /// and, without a resistance of its own, across by the movement
    /// settings' scale.
    pub fn add_velocity(&mut self, v: [f64; 3], resistance: Option<Resistance>) {
        let mut v = [
            v[0] * self.knockback_scale,
            v[1] * self.knockback_scale,
            v[2] * self.knockback_scale,
        ];
        if resistance.is_none() {
            let across = 0.18000000000000005 * VELOCITY_RESISTANCE as f64;
            v[0] *= across;
            v[2] *= across;
        }
        self.applied.push(Applied {
            velocity: v,
            resistance: resistance.unwrap_or(Resistance::DEFAULT),
            can_clear: false,
        });
        self.ignore_damping = false;
    }

    /// Replaces every velocity with one (scaled by the role's knockback
    /// scale).
    pub fn set_velocity(&mut self, v: [f64; 3], resistance: Option<Resistance>) {
        let v = [
            v[0] * self.knockback_scale,
            v[1] * self.knockback_scale,
            v[2] * self.knockback_scale,
        ];
        self.applied.clear();
        self.external = [0.0; 3];
        self.ignore_damping = false;
        if dot(v, v) != 0.0 {
            self.applied.push(Applied {
                velocity: v,
                resistance: resistance.unwrap_or(Resistance::DEFAULT),
                can_clear: false,
            });
        }
    }

    /// The fall speed after `dt` under gravity towards the body's terminal
    /// speed (from its mass, drag and the box's footprint).
    fn new_fall_speed(&self, dt: f64, fall: f64) -> f64 {
        let b = self.hitbox;
        let area = ((b[3] - b[0]) * (b[5] - b[2])).abs();
        let terminal =
            -(64.0 * (self.mass * 1000.0) / (0.001225 * (area * 1_000_000.0) * self.drag)).sqrt();
        let ratio = (fall / terminal).abs();
        let step = 32.0 * (signum(terminal) - signum(fall) * (ratio * ratio * ratio)) * dt;
        if fall < terminal && step > 0.0 {
            (fall + step).min(terminal)
        } else if fall > terminal && step < 0.0 {
            (fall + step).max(terminal)
        } else {
            fall
        }
    }

    /// The pushed body's move (the applied velocities plus the external
    /// one, which falls).
    fn push_move(&mut self, dt: f64) -> [f64; 3] {
        let mut t = self.external;
        for e in &mut self.applied {
            if e.velocity[1] + self.external[1] <= 0.0 || e.velocity[1] < 0.0 {
                e.can_clear = true;
            }
            if self.on_ground && e.can_clear {
                e.velocity[1] = 0.0;
            }
            t = add(t, e.velocity);
        }
        let mut t = [t[0] * dt, t[1] * dt, t[2] * dt];
        if !self.on_ground || self.external[1] >= 0.0 || self.external[1].is_nan() {
            self.external[1] = self.new_fall_speed(dt, self.external[1]);
        } else if t[1] < 0.0 {
            t[1] = 0.0;
            self.external[1] = 0.0;
        }
        t
    }

    /// After the move: the external velocity is damped across (unless
    /// ignoring damping) and the applied ones decay; spent ones go.
    fn decay_pushes(&mut self) {
        if self.external != [0.0; 3] && !self.ignore_damping {
            if dot(self.external, self.external) >= 1.0000000000000002e-10 {
                let drag = if self.on_ground {
                    0.82
                } else {
                    let h = (self.external[0] * self.external[0]
                        + self.external[2] * self.external[2])
                        .sqrt();
                    to_range(h, 6.0, 10.0, 0.96f32 as f64, 0.995f32 as f64)
                };
                let drag = f64::powf(drag, 60.0 / TPS);
                self.external[0] *= drag;
                self.external[2] *= drag;
                let eps = 0.1f32 as f64;
                for c in &mut self.external {
                    if c.abs() <= eps {
                        *c = 0.0;
                    }
                }
            } else {
                self.external = [0.0; 3];
            }
        }
        let exponent = 60.0 / TPS;
        let ground = self.on_ground;
        for e in &mut self.applied {
            let r = e.resistance.at(e.velocity, ground);
            let scale = (r as f64).powf(exponent);
            e.velocity[0] *= scale;
            e.velocity[2] *= scale;
        }
        self.applied
            .retain(|e| dot(e.velocity, e.velocity) >= 0.001);
    }

    /// A move under physics alone (dead or pushed): blocks stop it, the
    /// ground catches it, nothing is climbed.
    fn physics_move(&mut self, w: &dyn Env, dt: f64, t: [f64; 3]) -> f64 {
        self.result.set_collision_and_walkable(collision::SOLID, 13);
        self.obstructed = false;
        let old = self.result.set_damage_blocking(false);
        let mut r = std::mem::take(&mut self.result);
        r.find(w, None, self.hitbox, self.position, t, false);
        r.set_damage_blocking(old);
        let collision = r.first_collision().cloned();
        let ground_hit = r.collisions.iter().any(|c| c.normal == UP);
        let (start_slide, end_slide) = if r.sliding {
            (r.slide_start, r.slide_end)
        } else {
            (f64::MAX, f64::MAX)
        };
        self.result = r;
        self.last_valid = self.position;
        let was_on_ground = self.on_ground;
        let Some(c) = collision else {
            self.position = add(self.position, t);
            self.on_ground = start_slide <= 1.0 && end_slide >= 1.0;
            if self.on_ground {
                self.set_kind(Kind::Standing);
            } else {
                self.set_kind(Kind::Dropping);
                if was_on_ground {
                    self.fall_start_height = self.position[1];
                    self.fall_speed = 0.0;
                }
            }
            if !self.valid_position(w, self.position) {
                let (p, scale) = self.bisect(w, self.last_valid, self.position);
                self.position = p;
                if scale == 0.0 {
                    self.obstructed = true;
                }
            }
            self.process_triggers(w);
            return dt;
        };
        let scale = c.start;
        self.position = c.point;
        let rest = sub(add(self.last_valid, t), c.point);
        if rest != [0.0; 3] {
            let d = dot(rest, c.normal);
            self.position = add(self.position, fma(rest, -d, c.normal));
        }
        let mut scale = scale;
        if !self.valid_position(w, self.position) {
            let (p, s) = self.bisect(w, self.last_valid, self.position);
            self.position = p;
            scale *= s;
        }
        if !self.forced() {
            if c.normal == UP {
                self.set_kind(Kind::Standing);
                if !self.on_ground {
                    self.on_ground = true;
                    self.read_ground(w);
                }
                self.fall_speed = 0.0;
            } else if c.normal == DOWN {
                self.fall_speed = 0.0;
                self.set_kind(Kind::Dropping);
            } else {
                self.obstructed = true;
                self.set_kind(Kind::Standing);
            }
        } else {
            if self.ignore_damping {
                self.ignore_damping = false;
                self.external = [0.0; 3];
            }
            if ground_hit {
                self.on_ground = true;
                self.fall_speed = 0.0;
            }
            self.set_kind(Kind::Dropping);
            if c.normal == DOWN {
                self.fall_speed = 0.0;
            }
        }
        self.process_triggers(w);
        dt * scale
    }

    fn set_kind(&mut self, k: Kind) {
        self.kind = k;
    }

    fn switched_to(&self, k: Kind) -> bool {
        self.kind == k && self.previous_kind != k
    }

    pub fn maximum_speed(&self) -> f64 {
        self.p.max_horizontal_speed
            * self.horizontal_speed_multiplier
            * self.effect_speed_multiplier
    }

    fn max_body_rotation_speed(&self) -> f64 {
        self.p.max_rotation_speed * self.effect_speed_multiplier
    }

    pub fn on_solid_ground(&self) -> bool {
        self.on_ground && self.below.is_some() && self.below_solid
    }

    /// Whether the controller may steer: alive, not pushed, on solid
    /// ground.
    pub fn can_steer(&self) -> bool {
        !self.dead && !self.forced() && self.on_solid_ground()
    }

    /// Re-reads the ground under the box (after the position changed).
    pub fn read_ground(&mut self, w: &dyn Env) {
        if self.footing_position != self.position {
            self.footing_valid = false;
            self.footing_position = self.position;
        }
        let bottom = self.position[1] + self.hitbox[1];
        let mut by = bottom.floor() as i32;
        if bottom - (by as f64) < 1.0e-5 {
            by -= 1;
        }
        let nudge = |v: f64| {
            if v > 0.0 {
                v + f64::EPSILON
            } else {
                v - f64::EPSILON
            }
        };
        let (xp, zp) = (nudge(self.position[0]), nudge(self.position[2]));
        let (x0, x1) = (
            (xp + self.hitbox[0]).floor() as i32,
            (xp + self.hitbox[3]).floor() as i32,
        );
        let (z0, z1) = (
            (zp + self.hitbox[2]).floor() as i32,
            (zp + self.hitbox[5]).floor() as i32,
        );
        let mut different = !self.footing_valid;
        self.footing_valid = true;
        let mut cells = Vec::new();
        // Chunk by chunk (32 blocks), x outer, as the official scan walks them.
        let chunks = |a: i32, b: i32| {
            (a.div_euclid(32)..=b.div_euclid(32))
                .map(move |c| ((c * 32).max(a), (c * 32 + 31).min(b)))
        };
        'scan: for (cx0, cx1) in chunks(x0, x1) {
            for (cz0, cz1) in chunks(z0, z1) {
                if !w.column_loaded(cx0, cz0) {
                    self.footing_valid = false;
                    self.below = None;
                    self.below_solid = false;
                    self.on_ground = false;
                    break 'scan;
                }
                for x in cx0..=cx1 {
                    for z in cz0..=cz1 {
                        let c = w.cell(x, by, z).unwrap_or_default();
                        cells.push((x, z, c));
                    }
                }
            }
        }
        if self.footing_valid {
            let now: Vec<i32> = cells.iter().map(|(_, _, c)| c.id).collect();
            if now != self.footing {
                different = true;
                self.footing = now;
            }
        }
        if different && self.footing_valid {
            self.below = None;
            self.below_solid = false;
            self.on_ground = false;
            'found: for (x, z, c) in &cells {
                if c.id == 0 {
                    continue;
                }
                let facts = w.block(c.id);
                if !facts.solid {
                    continue;
                }
                let (mut ox, mut oy, mut oz) = (*x, by, *z);
                if c.filler != 0 {
                    let f = collision::unpack_filler(c.filler);
                    ox -= f[0];
                    oy -= f[1];
                    oz -= f[2];
                }
                let boxes = w.boxes(c.id, c.rot);
                let at = [ox as f64, oy as f64, oz as f64];
                let code = collision::intersect(self.position, self.hitbox, at, boxes.overall);
                if code == 0 {
                    continue;
                }
                let tests: Vec<Aabb> = if boxes.details.len() > 1 {
                    boxes.details.clone()
                } else {
                    vec![boxes.overall]
                };
                for b in tests {
                    let code = collision::intersect(self.position, self.hitbox, at, b);
                    let ground =
                        code & 2 != 0 && at[1] + b[1] - self.position[1] - self.hitbox[1] < 0.0;
                    if ground && code & 40 == 40 {
                        self.below = Some(c.id);
                        self.below_solid = true;
                        self.on_ground = true;
                        break 'found;
                    }
                }
            }
        }
        let (fx, fy, fz) = (
            self.position[0].floor() as i32,
            (self.position[1] + self.hitbox[1]).floor() as i32,
            self.position[2].floor() as i32,
        );
        let fluid = w.cell(fx, fy, fz).map_or(0, |c| c.fluid);
        self.in_water = fluid != 0;
        self.horizontal_speed_multiplier = if self.in_water {
            w.fluid_speed(fluid)
        } else {
            1.0
        };
    }

    /// Material (solid?) and fluid where a point is.
    fn material_at(&self, w: &dyn Env, x: f64, y: f64, z: f64) -> (bool, i32) {
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let Some(c) = w.cell(bx, by, bz) else {
            return (false, 0);
        };
        let mut fluid = c.fluid;
        if fluid != 0 {
            let f = w.fluid(fluid);
            if y - by as f64 > c.level as f64 / f.max_level as f64 {
                fluid = 0;
            }
        }
        if c.id == 0 {
            return (false, fluid);
        }
        let facts = w.block(c.id);
        if facts.unknown || !facts.solid {
            return (false, fluid);
        }
        let boxes = w.boxes(c.id, c.rot);
        let (dx, dy, dz) = if c.filler != 0 {
            let f = collision::unpack_filler(c.filler);
            (f[0] as f64, f[1] as f64, f[2] as f64)
        } else {
            (0.0, 0.0, 0.0)
        };
        let p = [x - bx as f64 + dx, y - by as f64 + dy, z - bz as f64 + dz];
        let inside = |b: &Aabb| (0..3).all(|a| p[a] >= b[a] && p[a] <= b[a + 3]);
        let hit = if boxes.details.len() > 1 {
            boxes.details.iter().any(inside)
        } else {
            inside(&boxes.overall)
        };
        (hit, fluid)
    }

    fn could_breathe_at(&self, w: &dyn Env, x: f64, y: f64, z: f64) -> bool {
        let (solid, fluid) = self.material_at(w, x, y, z);
        if fluid != 0 {
            self.p.breathes_in_water
        } else {
            !solid && self.p.breathes_in_air
        }
    }

    fn valid_walk_position(&self, w: &dyn Env, p: [f64; 3], constraints: u8) -> bool {
        if !w.column_loaded(p[0].floor() as i32, p[2].floor() as i32) {
            return false;
        }
        if constraints & BREATHE != 0 {
            return true;
        }
        if !self.could_breathe_at(w, p[0], p[1] + self.breathing_depth, p[2]) {
            return false;
        }
        let feet = self.breathing_depth != self.constraint_depth && constraints & WADE == 0;
        !feet || self.could_breathe_at(w, p[0], p[1] + self.constraint_depth, p[2])
    }

    /// The box fits at `p` (no solid block overlapped, all cells loaded).
    pub fn valid_position(&mut self, w: &dyn Env, p: [f64; 3]) -> bool {
        self.result
            .validate(w, None, self.hitbox, p, collision::SOLID, &loaded)
            != -1
    }

    fn climbable(&self, w: &dyn Env, c: &Contact, constraints: u8) -> bool {
        let Some(id) = c.id else {
            return false;
        };
        let facts = w.block(id);
        let fluid = w.fluid(c.fluid);
        (constraints & DAMAGE != 0 || facts.damage <= 0 && fluid.damage <= 0)
            && (constraints & FENCE != 0 || !w.fence(id))
    }

    fn effective_drop(&self, constraints: u8) -> f64 {
        if constraints & DROP != 0 {
            self.p.max_drop_height_relaxed
        } else {
            self.p.max_drop_height
        }
    }

    /// Drops collisions with the floor inside the supported stretch.
    fn discard_ignorable(&self, s: &mut Search, constraints: u8) -> Option<Contact> {
        let avoid = constraints & DAMAGE == 0;
        let end = s.slide_end;
        let mut c = s.first_collision().cloned();
        while let Some(x) = c {
            if avoid && x.will_damage {
                return Some(x);
            }
            if !x.known || x.normal != UP || x.start > end {
                return Some(x);
            }
            c = s.forget_first().cloned();
        }
        None
    }

    fn max_move_factor(&mut self, w: &dyn Env, pos: [f64; 3], v: [f64; 3], constraints: u8) -> f64 {
        let mut s = std::mem::take(&mut self.tmp);
        s.find(w, None, self.hitbox, pos, v, true);
        let c = if v[1] != 0.0 {
            s.first_collision().cloned()
        } else {
            self.discard_ignorable(&mut s, constraints)
        };
        self.tmp = s;
        c.map_or(1.0, |c| c.start.clamp(0.0, 1.0))
    }

    fn find_drop(&mut self, w: &dyn Env, pos: [f64; 3], max: f64) -> Option<Contact> {
        self.tmp.set_collision_by_material(collision::SOLID);
        self.tmp
            .find(w, None, self.hitbox, pos, mul(DOWN, max), true);
        self.tmp.first_collision().cloned()
    }

    fn drop_distance(&mut self, w: &dyn Env, pos: [f64; 3], max: f64) -> f64 {
        self.find_drop(w, pos, max).map_or(max, |c| c.start * max)
    }

    /// Whether dropping from `pos` is refused; `Some(landing)` when free.
    fn drop_blocked(
        &mut self,
        w: &dyn Env,
        pos: [f64; 3],
        max: f64,
        constraints: u8,
    ) -> Result<[f64; 3], ()> {
        let Some(first) = self.find_drop(w, pos, max) else {
            return Err(());
        };
        let landing = first.point;
        if constraints & DAMAGE == 0 {
            let start = first.start;
            let mut c = Some(first);
            while let Some(x) = c {
                if x.will_damage {
                    return Err(());
                }
                c = self.tmp.forget_first().cloned();
                if c.as_ref().is_some_and(|n| n.start > start) {
                    break;
                }
            }
        }
        if !self.valid_walk_position(w, landing, constraints) {
            return Err(());
        }
        Ok(landing)
    }

    /// How high a step ahead along `dir` can be climbed (0 for none),
    /// with the head room as the second value.
    #[allow(clippy::too_many_arguments)]
    fn climb_height(
        &mut self,
        w: &dyn Env,
        pos: [f64; 3],
        dir: [f64; 3],
        height: f64,
        forward: f64,
        constraints: u8,
    ) -> (f64, f64) {
        let wade = constraints & WADE != 0;
        self.tmp
            .set_collision_and_walkable(collision::SOLID, if wade { 13 } else { 5 });
        let scale = self.max_move_factor(w, pos, mul(UP, height), constraints);
        let height = height * scale;
        if height == 0.0 {
            return (0.0, 0.0);
        }
        let from = add(pos, normalize(dir, forward));
        let up = mul(UP, height);
        let saved = self.tmp.overlaps;
        self.tmp.overlaps = true;
        self.tmp.find(w, None, self.hitbox, from, up, false);
        self.tmp.overlaps = saved;
        let mut top = 0.0;
        let mut high = 1.0;
        let list: Vec<Contact> = self.tmp.remaining().to_vec();
        for c in &list {
            if !c.known || !self.climbable(w, c, constraints) {
                break;
            }
            if c.normal == DOWN {
                if c.start > top {
                    high = c.start;
                    break;
                }
                if c.end > top {
                    top = c.end;
                    if top > 1.00001 {
                        return (0.0, 0.0);
                    }
                }
            }
        }
        if top == 0.0 {
            return (0.0, 0.0);
        }
        let at = fma(from, top, up);
        if !self.valid_walk_position(w, at, constraints) {
            return (0.0, 0.0);
        }
        (height * top, height * high)
    }

    fn try_climb(&mut self, w: &dyn Env, translation: [f64; 3], constraints: u8) -> bool {
        let can_jump = self.p.jump_height > 0.0;
        self.current_climb_forward = 0.0;
        self.max_climb_forward = 0.1;
        let (climb, high) = self.climb_height(
            w,
            self.position,
            translation,
            self.p.max_climb_height + self.p.jump_height,
            self.max_climb_forward,
            constraints,
        );
        self.climb_up_distance = climb;
        let target = climb + self.p.jump_height;
        if climb > self.p.max_climb_height + 1.0e-5 {
            self.climb_up_distance = 0.0;
        } else if can_jump && climb >= self.p.min_jump_height && high >= target {
            self.current_jump_height = target;
            self.jump_drop_height = self.current_jump_height - climb;
            self.jump_block_height = climb;
            self.jump_drop_direction = DOWN;
            self.climb_up_distance = self.current_jump_height;
            let step = normalize(translation, 0.4);
            let from = add(self.position, [0.0, climb, 0.0]);
            let forward = self.max_move_factor(w, from, step, constraints);
            self.max_climb_forward += forward * 0.4;
            self.jumping = self.max_climb_forward >= self.p.min_jump_distance;
        } else {
            self.jumping = false;
        }
        self.climb_up_distance > 0.0
    }

    fn climb_speed_for(&self, walk: f64) -> f64 {
        let mut s = self.p.climb_speed_const;
        if walk != 0.0 && self.p.climb_speed_mult != 0.0 {
            s += self.p.climb_speed_mult * walk.powf(self.p.climb_speed_pow);
        }
        s
    }

    fn climb_move(dir: [f64; 3], mut left: f64, mut distance: f64, t: &mut [f64; 3]) -> f64 {
        if distance >= left {
            distance = left;
            left = 0.0;
        } else {
            let n = left - distance;
            if n <= 1.0e-5 {
                distance = left;
                left = 0.0;
            } else {
                left = n;
            }
        }
        *t = mul(dir, distance);
        left
    }

    fn descend_direction(&mut self, t: [f64; 3]) {
        self.climb_forward_direction = DOWN;
        if self.p.descend_flatness <= 0.0 {
            return;
        }
        let f = t[0] * t[0] + t[2] * t[2];
        if f <= 1.0e-12 {
            return;
        }
        let scale = self.p.descend_flatness / f.sqrt();
        let mut d = [scale * t[0], -1.0, scale * t[2]];
        d = normalize(d, 1.0);
        let h = (d[0] * d[0] + d[2] * d[2]).sqrt();
        if h > 1.0e-6 {
            d = mul(d, 1.0 + (1.0 / h - 1.0) * self.p.descend_speed_compensation);
        }
        self.climb_forward_direction = d;
    }

    /// Starts stepping down or dropping when leaving the ground; `true`
    /// when a descent turned into a drop.
    fn initiate_descend(&mut self, w: &dyn Env, t: [f64; 3], was_on_ground: bool) -> bool {
        if was_on_ground && self.kind != Kind::Descending && self.kind != Kind::Dropping {
            self.fall_start_height = self.position[1];
            self.fall_speed = 0.0;
            self.predicted_fall_height =
                self.drop_distance(w, self.position, self.p.max_drop_height);
            self.total_drop_distance = 0.0;
            self.descend_direction(t);
        }
        if self.kind != Kind::Dropping {
            if self.fall_start_height - self.position[1] > self.p.max_climb_height
                || self.predicted_fall_height > self.p.max_climb_height + 1.0e-5
            {
                let was = self.kind == Kind::Descending;
                self.set_kind(Kind::Dropping);
                return was;
            }
            if self.kind != Kind::Descending {
                self.set_kind(Kind::Descending);
            }
        }
        false
    }

    fn validate_ground(&mut self, w: &dyn Env, drop: f64, constraints: u8) -> bool {
        if self
            .drop_blocked(w, self.position, drop, constraints)
            .is_err()
        {
            self.position = self.last_valid;
            self.obstructed = true;
            return true;
        }
        if !self.valid_walk_position(w, self.position, constraints)
            && self.valid_walk_position(w, self.last_valid, constraints)
        {
            self.position = self.last_valid;
            self.obstructed = true;
            return true;
        }
        false
    }

    fn shorten_slide(&self, t: [f64; 3], end: f64) -> f64 {
        let h = self.hitbox;
        let hw = [
            (h[3] - h[0]) * 0.1 * SELECT[0],
            (h[4] - h[1]) * 0.1 * SELECT[1],
            (h[5] - h[2]) * 0.1 * SELECT[2],
        ];
        let margin = hw[0].max(hw[1].max(hw[2])).max(0.05);
        let l = len(t) * end;
        if l > margin {
            end * (l - margin) / l
        } else {
            0.0
        }
    }

    fn shorten_between(start: [f64; 3], end: [f64; 3]) -> ([f64; 3], f64) {
        let l = len(sub(end, start));
        if l <= 0.05 {
            return (end, 0.0);
        }
        let f = (l - 0.05) / l;
        (
            [
                start[0] + (end[0] - start[0]) * f,
                start[1] + (end[1] - start[1]) * f,
                start[2] + (end[2] - start[2]) * f,
            ],
            f,
        )
    }

    fn shorten_movement(&mut self, scale: f64) -> f64 {
        let (p, f) = Self::shorten_between(self.last_valid, self.position);
        if f != 0.0 {
            self.position = p;
        }
        scale * f
    }

    /// Searches between a valid and an invalid spot for the last valid
    /// one; returns its fraction.
    fn bisect_with(
        &mut self,
        valid: [f64; 3],
        invalid: [f64; 3],
        ok: &mut dyn FnMut(&mut Self, [f64; 3]) -> bool,
    ) -> ([f64; 3], f64) {
        let (mut v, mut iv) = (valid, invalid);
        let (mut vd, mut id) = (0.0, 1.0);
        let (mut vw, mut iw) = (0.1, 0.9);
        while dot(sub(v, iv), sub(v, iv)) > 0.05 * 0.05 {
            let d = vw * vd + iw * id;
            let r = [
                vw * v[0] + iw * iv[0],
                vw * v[1] + iw * iv[1],
                vw * v[2] + iw * iv[2],
            ];
            if ok(self, r) {
                vd = d;
                v = r;
            } else {
                id = d;
                iv = r;
                vw = 0.5;
                iw = 0.5;
            }
        }
        (v, vd)
    }

    fn bisect(&mut self, w: &dyn Env, valid: [f64; 3], invalid: [f64; 3]) -> ([f64; 3], f64) {
        if !self.valid_position(w, valid) {
            return (invalid, 1.0);
        }
        self.bisect_with(valid, invalid, &mut |s, p| s.valid_position(w, p))
    }

    fn compute_heading(
        &mut self,
        desired: f32,
        rel: f64,
        heading: f32,
        dt: f64,
        update: bool,
        stop: bool,
    ) -> f32 {
        let mut turn = trig::turn_angle(heading, desired) as f64;
        let eps = self.p.epsilon_angle as f64;
        let heading = if turn >= -eps && turn <= eps {
            if update {
                self.fully_rotated = true;
            }
            desired
        } else {
            let max = dt * self.max_body_rotation_speed() * rel;
            turn = turn.clamp(-max, max);
            if update {
                self.fully_rotated = false;
            }
            trig::normalize_turn((heading as f64 + turn) as f32)
        };
        if stop && turn.abs() > self.p.max_move_turn_angle as f64 {
            self.move_speed = 0.0;
        }
        heading
    }

    fn blend_turn(&self, heading: f32, move_heading: f32) -> f32 {
        let desired = if self.blend_heading.is_nan() {
            move_heading
        } else {
            self.blend_heading as f32
        };
        trig::turn_angle(heading, desired)
    }

    fn blend_heading_with(
        &self,
        heading: f32,
        move_heading: f32,
        dt: f64,
        speed: f64,
        mut turn: f32,
        rel: f64,
    ) -> f32 {
        let rot = self.max_body_rotation_speed();
        let max = (dt * rot * rel).clamp(0.0, std::f64::consts::FRAC_PI_2 as f32 as f64) as f32;
        if let Some(at) = self.blend_heading_position
            && speed > 0.0
        {
            turn *= self.blend_level as f32;
            let arrival = plane(self.position, at) / speed;
            if arrival * rot * rel > turn as f64 {
                turn = trig::turn_angle(heading, move_heading);
            }
        }
        trig::normalize_turn(heading + turn.clamp(-max, max))
    }

    fn blend_heading(&self, heading: f32, move_heading: f32, dt: f64, speed: f64, rel: f64) -> f32 {
        let turn = self.blend_turn(heading, move_heading);
        self.blend_heading_with(heading, move_heading, dt, speed, turn, rel)
    }

    fn lock_orientation(&self, s: &mut Steering, heading: f32) {
        s.set_yaw(heading);
        s.set_pitch(self.pitch);
        s.set_roll(self.roll);
    }

    fn clamp_speeds(&mut self) {
        self.move_speed = self.move_speed.clamp(-200.0, 200.0);
        self.fall_speed = self.fall_speed.clamp(-200.0, 200.0);
    }

    fn checked(t: [f64; 3]) -> [f64; 3] {
        if !valid_number(t) || dot(t, t) > 1_000_000.0 {
            [0.0; 3]
        } else {
            t
        }
    }

    /// The translation wished for `dt` (computeMove).
    fn compute_move(
        &mut self,
        w: &dyn Env,
        s: &mut Steering,
        dt: f64,
        movement_blocked: bool,
    ) -> [f64; 3] {
        self.previous_kind = self.kind;
        self.fully_rotated = true;
        let mut t = [0.0; 3];
        let mut direction = s.translation;
        direction[1] = 0.0;
        s.translation[1] = 0.0;
        self.current_relative_speed = len(direction);
        if !s.has_pitch {
            s.set_pitch(0.0);
        }
        let max_vertical = if self.in_water {
            self.p.max_vertical_speed_fluid
        } else {
            self.p.max_vertical_speed
        };
        let max_horizontal = self.maximum_speed();
        if self.dead && !self.forced() {
            self.climb_up_distance = 0.0;
            self.current_climb_forward = 0.0;
            self.max_climb_forward = 0.0;
            s.set_yaw(self.yaw);
            if self.on_ground {
                s.set_pitch(0.0);
            } else {
                s.set_pitch(self.pitch);
                t = w.velocity();
            }
            t[1] = self.new_fall_speed(dt, t[1]);
            return [t[0] * dt, t[1] * dt, t[2] * dt];
        }
        if self.forced() {
            self.climb_up_distance = 0.0;
            self.current_climb_forward = 0.0;
            self.max_climb_forward = 0.0;
            t = self.push_move(dt);
            if self.on_ground && self.ignore_damping {
                let speed = len(self.external) - dt * self.inertia * self.p.acceleration * 5.0;
                self.external = if speed > 0.0 {
                    normalize(self.external, speed)
                } else {
                    [0.0; 3]
                };
            }
            s.set_yaw(self.yaw);
            return t;
        }
        if movement_blocked {
            return t;
        }
        let mut heading = self.yaw;
        match self.kind {
            Kind::Ascending => {
                if self.requires_precise
                    && let Some(target) = self.precise_target
                {
                    let max = plane(target, self.position) + self.current_climb_forward;
                    if max < self.max_climb_forward {
                        self.max_climb_forward = max;
                    }
                }
                let mut distance = dt * self.climb_speed;
                let rel = s.turn_speed();
                if self.jumping {
                    if self.climb_up_distance > 0.0 {
                        distance *=
                            (self.climb_up_distance * self.climb_up_distance * self.p.jump_force)
                                .powf(self.p.jump_blending)
                                .max(1.0);
                        self.climb_up_distance = Self::climb_move(
                            self.climb_up_direction,
                            self.climb_up_distance,
                            distance,
                            &mut t,
                        );
                    } else if self.jump_drop_height > 0.0 {
                        let diff = self.current_jump_height - self.jump_drop_height;
                        distance *= (diff * diff * self.p.jump_descent_steepness)
                            .powf(self.p.jump_descent_blending)
                            .max(1.0);
                        self.jump_drop_height = Self::climb_move(
                            self.jump_drop_direction,
                            self.jump_drop_height,
                            distance,
                            &mut t,
                        );
                    } else {
                        self.set_kind(Kind::Dropping);
                    }
                    let above = self.current_jump_height - self.climb_up_distance - t[1];
                    let mut moved = 0.0;
                    if above > self.jump_block_height {
                        let pct = if self.climb_up_distance > 0.0 {
                            (above - self.jump_block_height) / above / 2.0
                        } else {
                            0.5 + (1.0
                                - self.jump_drop_height
                                    / (self.current_jump_height - self.jump_block_height))
                                / 2.0
                        };
                        let expected = (self.max_climb_forward * pct).min(self.max_climb_forward);
                        moved = (expected - self.current_climb_forward).max(0.0);
                        self.current_climb_forward = expected;
                        t[0] += self.climb_forward_direction[0] * moved;
                        t[2] += self.climb_forward_direction[2] * moved;
                    }
                    if self.blending {
                        let mh = heading_or(
                            self.climb_forward_direction[0],
                            self.climb_forward_direction[2],
                            heading,
                        );
                        heading = self.blend_heading(heading, mh, dt, moved / dt, rel);
                    }
                    self.lock_orientation(s, heading);
                    self.fall_speed = 0.0;
                    self.on_ground = false;
                    return Self::checked(t);
                }
                let moved;
                if self.climb_up_distance > 0.0 {
                    let prev = self.climb_up_distance;
                    self.climb_up_distance =
                        Self::climb_move(self.climb_up_direction, prev, distance, &mut t);
                    moved = prev - self.climb_up_distance;
                } else if self.current_climb_forward < self.max_climb_forward {
                    let remaining = self.max_climb_forward - self.current_climb_forward;
                    moved = if distance < remaining {
                        if remaining - distance <= 1.0e-5 {
                            remaining
                        } else {
                            distance
                        }
                    } else {
                        remaining
                    };
                    self.current_climb_forward += moved;
                    t = mul(self.climb_forward_direction, moved);
                    self.on_ground = false;
                } else {
                    self.set_kind(Kind::Dropping);
                    moved = 0.0;
                }
                if self.blending {
                    let mh = heading_or(
                        self.climb_forward_direction[0],
                        self.climb_forward_direction[2],
                        heading,
                    );
                    heading = self.blend_heading(heading, mh, dt, moved / dt, rel);
                }
                self.lock_orientation(s, heading);
                self.fall_speed = 0.0;
                self.on_ground = false;
                self.clamp_speeds();
                Self::checked(t)
            }
            Kind::Descending => {
                let mut max_forward = self.current_relative_speed * max_horizontal;
                if self.requires_precise
                    && let Some(target) = self.precise_target
                {
                    let d = plane(self.position, target);
                    if d < max_forward * dt {
                        max_forward = d / dt;
                    }
                }
                self.fall_speed =
                    accelerate_drag_capped(self.fall_speed, 5.0 * self.p.gravity, dt, max_vertical)
                        .max(0.0);
                self.move_speed =
                    max_forward.clamp(0.0, self.move_speed + dt * self.p.acceleration);
                if self.move_speed > max_horizontal {
                    self.move_speed = max_horizontal;
                }
                if self.move_speed <= 0.3 * self.p.max_horizontal_speed {
                    self.set_kind(Kind::Dropping);
                }
                let mut vertical = self.climb_forward_direction[1];
                if self.predicted_fall_height > 0.0 {
                    self.total_drop_distance +=
                        (self.climb_forward_direction[1] * self.move_speed * dt).abs();
                    let scaled = (self.total_drop_distance / self.predicted_fall_height).min(1.0);
                    vertical *= self.p.descent_steepness.powf(self.p.descent_blending)
                        * scaled.powf(self.p.descent_blending);
                }
                t = mul(
                    [
                        self.climb_forward_direction[0],
                        vertical,
                        self.climb_forward_direction[2],
                    ],
                    self.move_speed * dt,
                );
                t[1] = t[1].min(-self.fall_speed * dt);
                let e = self.p.epsilon_speed;
                t = [clip(t[0], e), clip(t[1], e), clip(t[2], e)];
                if self.blending {
                    let mh = heading_or(
                        self.climb_forward_direction[0],
                        self.climb_forward_direction[2],
                        heading,
                    );
                    heading = self.blend_heading(heading, mh, dt, self.move_speed, s.turn_speed());
                }
                self.lock_orientation(s, heading);
                self.clamp_speeds();
                Self::checked(t)
            }
            _ => {
                self.clamp_speeds();
                let can_steer = self.can_steer();
                let mut blend_resting = false;
                let mut move_heading;
                let rel = s.turn_speed();
                if can_steer {
                    move_heading = heading_or(direction[0], direction[2], heading);
                    if self.requires_precise && !self.blending {
                        let mut turn = trig::turn_angle(heading, move_heading);
                        let eps = self.p.epsilon_angle;
                        if turn < -eps || turn > eps {
                            let max = (dt * self.max_body_rotation_speed() * rel)
                                .clamp(0.0, std::f64::consts::FRAC_PI_2 as f32 as f64)
                                as f32;
                            turn = turn.clamp(-max, max);
                            heading = trig::normalize_turn(heading + turn);
                            s.set_yaw(heading);
                            self.fully_rotated = false;
                            return [0.0; 3];
                        }
                        heading = move_heading;
                    }
                    self.move_speed = (self.current_relative_speed * max_horizontal)
                        .clamp(0.0, self.move_speed + dt * self.p.acceleration);
                    if self.fall_speed > 0.0 {
                        self.fall_speed = 0.0;
                    }
                    if self.move_speed < self.p.epsilon_speed {
                        self.move_speed = 0.0;
                    } else if self.move_speed < self.p.min_horizontal_speed {
                        self.move_speed = self.p.min_horizontal_speed;
                    }
                    if self.blending {
                        if self.p.blend_rest_turn_angle > 0.0 {
                            let turn = self.blend_turn(heading, move_heading);
                            if turn.abs() > self.p.blend_rest_turn_angle {
                                blend_resting = true;
                            }
                            heading = self.blend_heading_with(
                                heading,
                                move_heading,
                                dt,
                                self.move_speed,
                                turn,
                                rel,
                            );
                        } else {
                            heading =
                                self.blend_heading(heading, move_heading, dt, self.move_speed, rel);
                        }
                        s.set_yaw(heading);
                        self.fully_rotated = true;
                    } else if s.has_yaw_or_direction() {
                        let yaw = s.yaw_or_direction();
                        heading = self.compute_heading(yaw, rel, heading, dt, false, false);
                        s.set_yaw(heading);
                    } else if self.move_speed != 0.0 {
                        heading = self.compute_heading(move_heading, rel, heading, dt, true, true);
                        move_heading = heading;
                        s.set_yaw(heading);
                    }
                } else {
                    let v = w.velocity();
                    move_heading = heading_or(v[0], v[2], heading);
                    if !s.has_yaw_or_direction() {
                        s.set_yaw(heading);
                    }
                    self.fall_speed =
                        -gravity_drag(-self.fall_speed, 5.0 * self.p.gravity, dt, max_vertical);
                }
                if self.move_speed > max_horizontal {
                    self.move_speed = max_horizontal;
                }
                self.fall_speed = self.fall_speed.clamp(-max_vertical, max_vertical);
                let mut applied = self.move_speed;
                if blend_resting {
                    applied = applied.min(self.p.blend_rest_relative_speed * self.maximum_speed());
                }
                t[0] = applied * dt * trig::heading_x(move_heading) as f64;
                t[2] = applied * dt * trig::heading_z(move_heading) as f64;
                t[1] = -self.fall_speed * dt;
                let max_d = s.max_distance;
                if self.can_steer() && max_d < f64::MAX && max_d > 0.0 {
                    let l = (t[0] * t[0] * SELECT[0]
                        + t[1] * t[1] * SELECT[1]
                        + t[2] * t[2] * SELECT[2])
                        .sqrt();
                    if l > max_d {
                        t = mul(t, max_d / l);
                    }
                }
                self.clamp_speeds();
                Self::checked(t)
            }
        }
    }

    /// Runs the move's trigger step: re-reads the ground at the new spot.
    fn process_triggers(&mut self, w: &dyn Env) {
        self.read_ground(w);
    }

    /// Applies a translation (executeMove); returns the time used.
    fn execute_move(&mut self, w: &dyn Env, mut dt: f64, t: [f64; 3]) -> f64 {
        let mut eff = self.relaxed;
        if !self.on_solid_ground() {
            eff |= DAMAGE | WADE;
        }
        if self.in_water && eff & WADE == 0 && !self.valid_walk_position(w, self.position, eff) {
            eff |= WADE;
        }
        if !w.could_breathe_cached() {
            eff |= BREATHE;
        }
        self.effective = eff;
        let avoid_damage = eff & DAMAGE == 0;
        let wade = eff & WADE != 0;
        let drop = self.effective_drop(eff);
        self.result
            .set_collision_and_walkable(collision::SOLID, if wade { 13 } else { 5 });
        self.obstructed = false;
        let old = self.result.set_damage_blocking(avoid_damage);
        let mut r = std::mem::take(&mut self.result);
        let short = !r.find(w, None, self.hitbox, self.position, t, false);
        r.set_damage_blocking(old);
        let mut collision = r.first_collision().cloned();
        let (start_slide, mut end_slide) = if r.sliding {
            if self.on_ground {
                collision = self.discard_ignorable(&mut r, eff);
            }
            (r.slide_start, r.slide_end)
        } else {
            (f64::MAX, f64::MAX)
        };
        self.result = r;
        let needs_rotation = self.requires_precise && !self.fully_rotated;
        self.last_valid = self.position;
        let was_on_ground = self.on_ground;
        let Some(c) = collision else {
            let mut scale;
            if was_on_ground && end_slide < 1.0 {
                if self.on_solid_ground() && needs_rotation {
                    self.obstructed = false;
                    end_slide = self.shorten_slide(t, end_slide);
                } else {
                    self.on_ground = false;
                    let at = fma(self.position, end_slide, t);
                    if self.drop_blocked(w, at, drop, eff).is_err()
                        && self.valid_walk_position(w, self.last_valid, eff)
                    {
                        end_slide = self.shorten_slide(t, end_slide);
                        self.obstructed = true;
                        self.on_ground = true;
                    }
                }
                self.position = fma(self.position, end_slide, t);
                scale = end_slide;
                dt *= end_slide;
                if self.on_ground && self.validate_ground(w, drop, eff) {
                    scale = 0.0;
                }
            } else {
                self.position = add(self.position, t);
                self.on_ground = start_slide <= 1.0 && end_slide >= 1.0;
                scale = 1.0;
                if was_on_ground
                    && self.on_ground
                    && !self.valid_walk_position(w, self.position, eff)
                    && self.valid_walk_position(w, self.last_valid, eff)
                {
                    let (p, f) = self.bisect_with(self.last_valid, self.position, &mut |s, p| {
                        s.valid_walk_position(w, p, eff)
                    });
                    self.position = p;
                    scale *= f;
                    if f == 0.0 {
                        self.obstructed = true;
                    }
                }
            }
            if self.kind != Kind::Ascending {
                if self.on_ground {
                    let moved =
                        t[0] * t[0] * SELECT[0] + t[1] * t[1] * SELECT[1] + t[2] * t[2] * SELECT[2]
                            > 0.0;
                    self.set_kind(if !self.obstructed && moved {
                        Kind::Moving
                    } else {
                        Kind::Standing
                    });
                } else if self.initiate_descend(w, t, was_on_ground) {
                    self.position = self.last_valid;
                    self.move_speed = 0.0;
                    scale = 0.0;
                }
            }
            if !self.valid_position(w, self.position) {
                if self.kind == Kind::Descending {
                    self.set_kind(Kind::Dropping);
                }
                let (p, f) = self.bisect(w, self.last_valid, self.position);
                self.position = p;
                scale *= f;
                if f == 0.0 {
                    self.obstructed = true;
                }
            }
            let _ = scale;
            self.process_triggers(w);
            return dt;
        };
        let mut scale = c.start;
        self.position = c.point;
        if !self.valid_position(w, self.position) {
            let (p, f) = self.bisect(w, self.last_valid, self.position);
            self.position = p;
            scale *= f;
        }
        if c.normal == UP {
            if self.on_ground && self.drop_blocked(w, self.position, drop, eff).is_ok() {
                self.initiate_descend(w, t, true);
                self.on_ground = false;
            } else {
                if self.on_ground {
                    self.obstructed = true;
                    if avoid_damage && c.will_damage {
                        scale = self.shorten_movement(scale);
                    }
                } else if self.kind == Kind::Dropping {
                    let fall = self.fall_start_height - self.position[1];
                    if fall >= self.p.max_drop_height {
                        self.move_speed = 0.0;
                    } else if fall > self.p.max_climb_height {
                        self.move_speed *= (fall - self.p.max_climb_height)
                            / (self.p.max_drop_height - self.p.max_climb_height);
                        self.clamp_speeds();
                    }
                }
                self.set_kind(Kind::Standing);
                if !self.on_ground {
                    self.on_ground = true;
                    self.read_ground(w);
                }
            }
            if self.on_ground && self.validate_ground(w, drop, eff) {
                scale = 0.0;
            }
            self.process_triggers(w);
            return dt * scale;
        }
        if c.normal == DOWN {
            self.fall_speed = 0.0;
            self.set_kind(Kind::Dropping);
            if self.on_ground && self.validate_ground(w, drop, eff) {
                scale = 0.0;
            }
            self.process_triggers(w);
            return dt * scale;
        }
        let mut climb = if !short
            && !needs_rotation
            && self.on_solid_ground()
            && c.known
            && self.climbable(w, &c, eff)
        {
            self.try_climb(w, t, eff)
        } else {
            if avoid_damage && c.will_damage {
                scale = self.shorten_movement(scale);
            }
            false
        };
        self.obstructed = self.fully_rotated && !climb && !short;
        if self.on_ground && self.validate_ground(w, drop, eff) {
            climb = false;
            scale = 0.0;
        }
        self.process_triggers(w);
        dt *= scale;
        let (avoid, separation) = w.avoidance();
        if climb {
            self.set_kind(Kind::Ascending);
            self.climb_up_direction = UP;
            self.climb_forward_direction = normalize(t, 1.0);
            self.climb_speed = self.climb_speed_for(self.move_speed);
            self.on_ground = false;
        } else if avoid < 1.0e-5 && separation < 1.0e-5 {
            let mut rest = sub(add(self.last_valid, t), c.point);
            if rest != [0.0; 3] {
                let d = dot(rest, c.normal);
                rest = fma(rest, -d, c.normal);
                self.position = add(self.position, rest);
            }
            if !self.valid_position(w, self.position) {
                let (p, _) = self.bisect(w, self.last_valid, self.position);
                self.position = p;
            }
            let moved = dot(
                sub(self.last_valid, self.position),
                sub(self.last_valid, self.position),
            );
            self.set_kind(if moved > self.p.epsilon_speed {
                Kind::Moving
            } else {
                Kind::Standing
            });
        } else {
            self.set_kind(Kind::Standing);
        }
        dt
    }

    fn calculate_yaw(
        &mut self,
        w: &dyn Env,
        body: &Steering,
        head: &mut Steering,
        max_head: f32,
        max_body: f32,
        t: [f64; 3],
    ) {
        let body_yaw_before = self.yaw;
        if body.has_yaw_or_direction() {
            self.yaw = body.yaw_or_direction();
        } else if t[0] * t[0] + t[2] * t[2] > 0.1 {
            self.yaw = trig::heading_from(t[0], t[2]);
        }
        let steered = head.has_yaw;
        if !steered {
            head.set_yaw(self.yaw);
        }
        let current = self.head[1];
        let turn = trig::turn_angle(current, head.yaw).clamp(-max_head, max_head);
        head.set_yaw(trig::normalize_turn(current + turn));
        if steered {
            let offset = trig::wrap_angle(head.yaw - self.yaw);
            let quarter = std::f64::consts::FRAC_PI_4 as f32;
            let [lo, hi] = w.head_ranges().0.unwrap_or([-quarter, quarter]);
            if offset > hi || offset < lo {
                let initial = self.yaw;
                if !body.has_yaw {
                    let target = trig::wrap_angle(self.yaw + offset);
                    let bt = trig::turn_angle(body_yaw_before, target).clamp(-max_body, max_body);
                    self.yaw = trig::wrap_angle(self.yaw + bt);
                }
                head.set_yaw(trig::wrap_angle(
                    initial + if offset > hi { hi } else { lo },
                ));
            }
        }
    }

    fn calculate_pitch(
        &mut self,
        w: &dyn Env,
        body: &Steering,
        head: &mut Steering,
        max_head: f32,
        t: [f64; 3],
    ) {
        if body.has_pitch_or_direction() {
            self.pitch = body.pitch_or_direction();
        } else if dot(t, t) > 0.1 {
            self.pitch = trig::pitch_from(t[0], t[1], t[2]);
        }
        let steered = head.has_pitch;
        if !steered {
            head.set_pitch(self.pitch);
        }
        let current = self.head[0];
        let turn = trig::turn_angle(current, head.pitch).clamp(-max_head, max_head);
        head.set_pitch(trig::normalize_turn(current + turn));
        if steered {
            let offset = trig::wrap_angle(head.pitch - self.pitch);
            let quarter = std::f64::consts::FRAC_PI_4 as f32;
            let [lo, hi] = self
                .p
                .head_pitch_range
                .or(w.head_ranges().1)
                .unwrap_or([-quarter, quarter]);
            if offset > hi {
                head.set_pitch(trig::wrap_angle(self.pitch + hi));
            } else if offset < lo {
                head.set_pitch(trig::wrap_angle(self.pitch + lo));
            }
        }
    }

    /// One steering step of `dt` seconds (steer0): reads nothing new from
    /// the entity (the caller keeps `position`/`yaw` current), moves and
    /// turns body and head.
    pub fn steer(&mut self, w: &dyn Env, body: &mut Steering, head: &mut Steering, dt: f64) {
        self.read_ground(w);
        if !w.could_breathe_cached() {
            self.relaxed |= BREATHE | WADE;
        }
        let blocked = w.movement_blocked();
        let t = self.compute_move(w, body, dt, blocked);
        let t = if dot(t, t) > 1_000_000.0 { [0.0; 3] } else { t };
        if !w.could_breathe_cached() {
            self.relaxed |= BREATHE | WADE;
        }
        if self.dead || self.forced() {
            self.physics_move(w, dt, t);
        } else {
            self.execute_move(w, dt, t);
        }
        if self.obstructed && !self.on_ground {
            self.move_speed = 0.0;
        }
        self.requires_precise = false;
        self.precise_target = None;
        self.blending = false;
        self.blend_heading = f64::NAN;
        self.blend_heading_position = None;
        self.relaxed = 0;
        if !w.could_breathe_cached() {
            self.relaxed |= BREATHE | WADE;
        }
        let max_body = (dt * self.max_body_rotation_speed() * body.turn_speed()) as f32;
        let max_head = (dt
            * self.p.max_head_rotation_speed as f64
            * head.turn_speed()
            * self.effect_speed_multiplier) as f32;
        self.calculate_yaw(w, body, head, max_head, max_body, t);
        self.calculate_pitch(w, body, head, max_head, t);
        if body.has_roll {
            self.roll = body.roll;
        }
        if !head.has_roll {
            head.set_roll(self.roll);
        }
        // Walking keeps the body upright.
        self.pitch = 0.0;
        self.roll = 0.0;
        self.head = [head.pitch, head.yaw, head.roll];
        self.decay_pushes();
    }

    /// Updates the movement states from the tick's velocity.
    pub fn update_states(
        &mut self,
        w: &dyn Env,
        st: &mut States,
        body: &Steering,
        velocity: [f64; 3],
    ) {
        let last_fast = st.running;
        st.climbing = false;
        st.swim_jumping = false;
        let fx = self.position[0].floor() as i32;
        let fy = (self.position[1] + self.hitbox[1]).floor() as i32;
        let fz = self.position[2].floor() as i32;
        if w.column_loaded(fx, fz) {
            st.in_fluid = w.cell(fx, fy, fz).is_some_and(|c| c.fluid != 0);
        }
        st.on_ground = self.on_ground;
        let speed = plane(velocity, [0.0; 3]);
        let speed = 0.7 * self.previous_speed + 0.30000000000000004 * speed;
        self.previous_speed = speed;
        self.fast = self.fast_kind(speed);
        self.idle = body.translation == [0.0; 3];
        self.horizontal_idle = speed == 0.0;
        if Some(self.kind) != self.last_states_kind
            || last_fast != self.fast
            || st.idle != self.idle
            || st.horizontal_idle != self.horizontal_idle
        {
            let fast = self.fast;
            match self.kind {
                Kind::Moving => moving_states(st, fast),
                Kind::Ascending => {
                    if !self.jumping {
                        match self.p.ascent {
                            Ascent::Walk => {
                                (st.jumping, st.idle, st.flying) = (false, false, false)
                            }
                            Ascent::Jump => (st.jumping, st.idle, st.flying) = (true, false, false),
                            Ascent::Climb => {
                                (st.jumping, st.idle, st.flying) = (false, false, false);
                                st.climbing = true;
                            }
                            Ascent::Fly => (st.jumping, st.idle, st.flying) = (false, false, true),
                            Ascent::Idle => (st.jumping, st.idle, st.flying) = (false, true, false),
                        }
                    } else {
                        st.jumping = true;
                        st.idle = false;
                        st.flying = false;
                    }
                    st.horizontal_idle = self.horizontal_idle;
                    st.falling = false;
                    st.running = fast;
                    st.walking = !fast;
                    st.sprinting = false;
                    st.swimming = false;
                }
                Kind::Descending => {
                    if self.predicted_fall_height >= self.p.min_descent_animation_height - 1.0e-5 {
                        match self.p.descent {
                            Descent::Walk => {
                                (st.falling, st.idle, st.running, st.walking, st.flying) =
                                    (false, false, fast, !fast, false)
                            }
                            Descent::Fall => {
                                (st.falling, st.idle, st.running, st.walking, st.flying) =
                                    (true, false, false, false, false)
                            }
                            Descent::Idle => {
                                (st.falling, st.idle, st.running, st.walking, st.flying) =
                                    (false, true, false, false, false)
                            }
                        }
                    } else {
                        (st.falling, st.idle, st.running, st.walking, st.flying) =
                            (false, false, fast, !fast, false);
                    }
                    st.horizontal_idle = false;
                    st.swimming = false;
                    st.jumping = false;
                    st.sprinting = false;
                }
                Kind::Dropping => st.falling = true,
                Kind::Standing => {
                    st.flying = false;
                    st.idle = true;
                    st.horizontal_idle = true;
                    st.walking = false;
                    st.running = false;
                    st.falling = false;
                    st.swimming = false;
                    st.jumping = false;
                }
            }
        }
        self.last_states_kind = Some(self.kind);
    }

    fn fast_kind(&self, speed: f64) -> bool {
        if self.jumping && self.kind == Kind::Ascending {
            return self.fast;
        }
        let threshold = if self.fast {
            self.p.fast_threshold - self.p.fast_threshold_range
        } else {
            self.p.fast_threshold + self.p.fast_threshold_range
        } * self.p.max_horizontal_speed;
        speed > threshold
    }

    /// How far the NPC could walk from the probe's start towards its target
    /// (probeMove).
    pub fn probe(&mut self, w: &dyn Env, pm: &mut ProbeMove) -> f64 {
        pm.edge_blocked = false;
        if let Some(v) = &mut pm.segments {
            v.clear();
        }
        let mut movement = pm.direction;
        let mut left = movement[0] * movement[0] * SELECT[0]
            + movement[1] * movement[1] * SELECT[1]
            + movement[2] * movement[2] * SELECT[2];
        if left == 0.0 {
            return 0.0;
        }
        let cons = pm.constraints;
        let avoid_damage = cons & DAMAGE == 0;
        let wade = cons & WADE != 0;
        let drop = self.effective_drop(cons);
        self.result
            .set_collision_and_walkable(collision::SOLID, if wade { 13 } else { 5 });
        let initial = pm.initial;
        let target = pm.target;
        let on_ground = if initial == self.position {
            self.on_ground
        } else {
            let mut r = std::mem::take(&mut self.result);
            let v = r.validate(w, None, self.hitbox, pm.position, collision::SOLID, &|_| {
                true
            });
            self.result = r;
            v == 1
        };
        movement = [
            movement[0] * SELECT[0],
            movement[1] * SELECT[1],
            movement[2] * SELECT[2],
        ];
        if pm.segments.is_some() {
            let p = pm.position;
            pm.position = initial;
            pm.seg(Seg::Start, 0.0);
            pm.position = p;
        }
        if !on_ground {
            match self.drop_blocked(w, pm.position, drop, cons) {
                Err(()) => {
                    pm.edge_blocked = true;
                    let d = plane(initial, pm.position);
                    pm.seg(Seg::BlockedDrop, d);
                    return d;
                }
                Ok(landing) => {
                    pm.position = landing;
                    pm.seg(Seg::Drop, plane(initial, pm.position));
                }
            }
        }
        let towards = |p: [f64; 3]| -> ([f64; 3], f64) {
            let m = [
                (target[0] - p[0]) * SELECT[0],
                (target[1] - p[1]) * SELECT[1],
                (target[2] - p[2]) * SELECT[2],
            ];
            (m, plane2(p, target))
        };
        while left > 0.0 {
            let old = self.result.set_damage_blocking(avoid_damage);
            let mut r = std::mem::take(&mut self.result);
            let short = !r.find(w, None, self.hitbox, pm.position, movement, true);
            r.set_damage_blocking(old);
            let mut c = r.first_collision().cloned();
            let end_slide = if r.sliding { r.slide_end } else { f64::MAX };
            if r.sliding {
                c = self.discard_ignorable(&mut r, cons);
            }
            self.result = r;
            match c {
                Some(c) if c.start <= end_slide => {
                    if avoid_damage && c.will_damage {
                        let (p, f) = Self::shorten_between(pm.position, c.point);
                        if f != 0.0 {
                            pm.position = p;
                        }
                        left = 0.0;
                    } else {
                        let before = pm.position;
                        pm.position = c.point;
                        if !self.valid_walk_position(w, pm.position, cons)
                            && self.valid_walk_position(w, initial, cons)
                        {
                            pm.position = before;
                            let d = plane(initial, before);
                            pm.seg(Seg::BlockedGround, d);
                            return d;
                        }
                        (movement, left) = towards(pm.position);
                    }
                    if c.normal == UP {
                        let d = plane(initial, pm.position);
                        pm.seg(Seg::BlockedGround, d);
                        return d;
                    }
                    pm.seg(Seg::HitWall, plane(initial, pm.position));
                    if !c.known || left < 0.010000000000000002 || !self.climbable(w, &c, cons) {
                        pm.last_seg(Seg::BlockedWall);
                        return plane(initial, pm.position);
                    }
                    let climb = if short {
                        0.0
                    } else {
                        let max = self.p.max_climb_height;
                        self.climb_height(w, pm.position, movement, max, 0.1, cons)
                            .0
                    };
                    if climb <= 0.0 {
                        pm.last_seg(Seg::BlockedWall);
                        return plane(initial, pm.position);
                    }
                    pm.position = fma(pm.position, climb, UP);
                    pm.seg(Seg::Climb, plane(initial, pm.position));
                    (movement, left) = towards(pm.position);
                }
                _ => {
                    if end_slide >= 1.0 {
                        let before = pm.position;
                        pm.position = add(pm.position, movement);
                        if !self.valid_walk_position(w, pm.position, cons)
                            && self.valid_walk_position(w, initial, cons)
                        {
                            pm.position = before;
                            let d = plane(initial, before);
                            pm.seg(Seg::BlockedGround, d);
                            return d;
                        }
                        let d = plane(initial, pm.position);
                        pm.seg(Seg::Move, d);
                        return d;
                    }
                    pm.position = fma(pm.position, end_slide, movement);
                    pm.seg(Seg::HitEdge, plane(initial, pm.position));
                    match self.drop_blocked(w, pm.position, drop, cons) {
                        Err(()) => {
                            if wade || self.valid_walk_position(w, initial, cons) {
                                pm.edge_blocked = true;
                                pm.last_seg(Seg::BlockedEdge);
                                return plane(initial, pm.position);
                            }
                            pm.seg(Seg::Drop, plane(initial, pm.position));
                        }
                        Ok(landing) => {
                            pm.position = landing;
                            pm.seg(Seg::Drop, plane(initial, pm.position));
                        }
                    }
                    (movement, left) = towards(pm.position);
                }
            }
        }
        let d = plane(initial, pm.position);
        pm.seg(Seg::End, d);
        d
    }
}

fn moving_states(st: &mut States, fast: bool) {
    st.flying = false;
    st.idle = false;
    st.horizontal_idle = false;
    st.falling = false;
    st.walking = !fast;
    st.running = fast;
    st.swimming = false;
    st.jumping = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{BlockFacts, Boxes, Cell, FluidFacts};
    use std::collections::HashMap;

    /// Stone (id 1) at the given cells, air elsewhere, all loaded.
    struct Pen(HashMap<(i32, i32, i32), i32>);

    impl Pen {
        fn floor() -> Self {
            let mut m = HashMap::new();
            for x in -16..16 {
                for z in -16..16 {
                    m.insert((x, 63, z), 1);
                }
            }
            Pen(m)
        }
    }

    impl World for Pen {
        fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
            Some(Cell {
                id: self.0.get(&(x, y, z)).copied().unwrap_or(0),
                ..Cell::default()
            })
        }
        fn column_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn block(&self, id: i32) -> BlockFacts {
            BlockFacts {
                solid: id == 1,
                empty: id == 0,
                ..BlockFacts::default()
            }
        }
        fn fluid(&self, _: i32) -> FluidFacts {
            FluidFacts {
                max_level: 8,
                ..FluidFacts::default()
            }
        }
        fn boxes(&self, _: i32, _: i32) -> Boxes {
            Boxes::unit()
        }
    }

    impl Env for Pen {}

    const PIG: Aabb = [-0.45, 0.0, -0.45, 0.45, 0.9, 0.45];
    const DT: f64 = 1.0 / 30.0;

    fn pig(at: [f64; 3]) -> Walk {
        let p = Params {
            max_horizontal_speed: 2.0,
            acceleration: 100.0,
            gravity: 15.0,
            max_vertical_speed: 15.0,
            jump_height: 0.1,
            max_climb_height: 1.0,
            ..Params::default()
        };
        Walk::new(p, PIG, 0.7, at, 0.0)
    }

    fn walk_north(w: &mut Walk, pen: &Pen, ticks: usize) {
        for _ in 0..ticks {
            let mut body = Steering::default();
            body.set_translation([0.0, 0.0, -1.0]);
            let mut head = Steering::default();
            w.steer(pen, &mut body, &mut head, DT);
        }
    }

    /// A knockback without a resistance of its own pushes the body (it
    /// cannot steer meanwhile) by its velocity scaled across, decaying on
    /// the ground until it is spent.
    #[test]
    fn knockback_pushes_and_decays() {
        let pen = Pen::floor();
        let mut w = pig([0.5, 64.0, 0.5]);
        let mut head = Steering::default();
        w.steer(&pen, &mut Steering::default(), &mut head, DT);
        assert!(w.on_ground && w.can_steer());
        w.add_velocity([0.0, 0.0, 25.0], None);
        assert!(w.forced() && !w.can_steer());
        let mut moves = Vec::new();
        for _ in 0..60 {
            let z = w.position[2];
            w.steer(&pen, &mut Steering::default(), &mut head, DT);
            moves.push(w.position[2] - z);
            if !w.forced() {
                break;
            }
        }
        let first = 25.0 * 0.18000000000000005 * (0.242f32 as f64) * DT;
        assert!((moves[0] - first).abs() < 1.0e-12, "{moves:?}");
        assert!(moves.windows(2).all(|m| m[1] < m[0]), "{moves:?}");
        assert!(!w.forced() && moves.len() < 60);
        assert_eq!(w.position[1], 64.0);
    }

    /// On flat ground the NPC walks at its full speed along the steering.
    #[test]
    fn walks_on_flat_ground() {
        let pen = Pen::floor();
        let mut w = pig([0.5, 64.0, 0.5]);
        walk_north(&mut w, &pen, 30);
        assert!(w.on_ground);
        assert_eq!(w.kind, Kind::Moving);
        assert!(
            (w.position[2] - (0.5 - 2.0)).abs() < 1.0e-9,
            "{:?}",
            w.position
        );
        assert_eq!(w.position[1], 64.0);
    }

    /// A wall stops it.
    #[test]
    fn stops_at_a_wall() {
        let mut pen = Pen::floor();
        for x in -2..3 {
            for y in 64..67 {
                pen.0.insert((x, y, -3), 1);
            }
        }
        let mut w = pig([0.5, 64.0, 0.5]);
        walk_north(&mut w, &pen, 60);
        assert!(
            (w.position[2] - (-2.0 + 0.45)).abs() < 1.0e-6,
            "{:?}",
            w.position
        );
        assert!(w.obstructed);
    }

    /// A one-block step is climbed.
    #[test]
    fn climbs_a_step() {
        let mut pen = Pen::floor();
        for x in -4..5 {
            for z in -10..-2 {
                pen.0.insert((x, 64, z), 1);
            }
        }
        let mut w = pig([0.5, 64.0, 0.5]);
        walk_north(&mut w, &pen, 60);
        // A small jump: up by the step plus the jump height, then down.
        assert!((w.position[1] - 65.0).abs() < 1.0e-9, "{:?}", w.position);
        assert!(w.on_ground);
        assert!(w.position[2] < -3.0);
    }

    /// Walking off a one-block ledge steps down onto the lower floor.
    #[test]
    fn steps_down_a_ledge() {
        let mut pen = Pen::floor();
        for x in -4..5 {
            for z in -2..2 {
                pen.0.insert((x, 64, z), 1);
            }
        }
        let mut w = pig([0.5, 65.0, 0.5]);
        walk_north(&mut w, &pen, 60);
        assert_eq!(w.position[1], 64.0, "{:?}", w.position);
        assert!(w.on_ground);
    }

    /// The probe reports how far a walk would go before a wall.
    #[test]
    fn probe_stops_at_a_wall() {
        let mut pen = Pen::floor();
        for x in -2..3 {
            pen.0.insert((x, 64, -3), 1);
            pen.0.insert((x, 65, -3), 1);
        }
        let mut w = pig([0.5, 64.0, 0.5]);
        w.read_ground(&pen);
        let mut pm = ProbeMove::new(w.position, [0.0, 0.0, -5.0], 0);
        let d = w.probe(&pen, &mut pm);
        assert!((d - (2.5 - 0.45)).abs() < 1.0e-9, "{d}");
    }

    /// The table atan2 gives the headings of the four directions.
    #[test]
    fn headings() {
        assert_eq!(trig::heading_from(0.0, -1.0), 0.0);
        let west = trig::heading_from(-1.0, 0.0);
        assert!((west - std::f32::consts::FRAC_PI_2).abs() < 1.0e-6);
    }
}
