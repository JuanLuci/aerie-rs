//! A creature's behaviour as it runs in the world (spec 41): its brain, its
//! walking controller, and what it last showed players (animations,
//! movement states). Built from the role's behaviour tree.

use serde_json::Value;

use crate::brain::{Brain, Rng};
use crate::walk::{Params, Walk};

/// Animation slots a creature shows (movement, status, action, face,
/// emote): only status and action are played by the behaviour.
pub const SLOTS: usize = 5;

/// Random numbers for a creature's behaviour.
#[derive(Clone, Debug)]
pub struct Dice(pub u64);

impl Rng for Dice {
    fn next(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let v = self.0.wrapping_mul(0x2545F4914F6CDD1D);
        (v >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A creature's interaction chains. A copy of a creature starts with none
/// running.
#[derive(Default)]
pub struct Chains(pub crate::chains::Manager);

impl Clone for Chains {
    fn clone(&self) -> Self {
        Chains::default()
    }
}

impl std::fmt::Debug for Chains {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Chains")
    }
}

impl std::ops::Deref for Chains {
    type Target = crate::chains::Manager;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Chains {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[derive(Clone, Debug)]
pub struct Ai {
    pub brain: Brain,
    pub walk: Walk,
    pub dice: Dice,
    /// The animation playing in each slot (as the slot is named).
    pub anims: Vec<(String, Option<String>)>,
    pub states: crate::walk::States,
    /// Where it is leashed to, and the rotation kept with it.
    pub leash: [f64; 3],
    pub leash_rotation: (f32, f32),
    /// How far it has fallen since it was last on the ground.
    pub fall: f64,
    /// Its own interaction chains (attacks).
    pub chains: Chains,
    /// Seconds before it may attack again, and whether its last attack's
    /// chain still runs.
    pub attack_pause: f64,
    pub attacking: bool,
    /// Its flock, if any.
    pub flock: Option<u32>,
    /// Roles its flocks may hold, and whether it can lead one.
    pub flock_roles: Vec<String>,
    pub can_lead: bool,
}

/// A flock of creatures: its members in joining order, its leader, the
/// roles it allows (sorted) and how large it may grow.
#[derive(Clone, Debug, Default)]
pub struct Flock {
    pub members: Vec<i32>,
    pub leader: Option<i32>,
    pub allowed: Vec<String>,
    pub max: usize,
}

/// The walking controller's settings from a role's motion controller list
/// (the first `Walk` one); defaults as the official controller has them.
pub fn walk_params(role: &Value) -> Params {
    let deg = (std::f64::consts::PI / 180.0) as f32 as f64;
    let mut p = Params::default();
    let Some(c) = role
        .get("MotionControllerList")
        .and_then(Value::as_array)
        .and_then(|l| {
            l.iter()
                .find(|c| c.get("Type").and_then(Value::as_str) == Some("Walk"))
        })
    else {
        return p;
    };
    let f = |k: &str| c.get(k).and_then(Value::as_f64);
    if let Some(v) = f("MaxWalkSpeed") {
        p.max_horizontal_speed = v;
    }
    if let Some(v) = f("MinWalkSpeed") {
        p.min_horizontal_speed = v;
    }
    if let Some(v) = f("MaxFallSpeed") {
        p.max_vertical_speed = v;
    }
    if let Some(v) = f("MaxSinkSpeedFluid") {
        p.max_vertical_speed_fluid = v;
    }
    if let Some(v) = f("Gravity") {
        p.gravity = v;
    }
    if let Some(v) = f("Acceleration") {
        p.acceleration = v;
    }
    if let Some(v) = f("MaxRotationSpeed") {
        p.max_rotation_speed = v * deg;
    }
    if let Some(v) = f("MaxWalkTurnAngle") {
        p.max_move_turn_angle = (v * deg) as f32;
    }
    if let Some(v) = f("BlendRestTurnAngle") {
        p.blend_rest_turn_angle = (v * deg) as f32;
    }
    if let Some(v) = f("BlendRestRelativeSpeed") {
        p.blend_rest_relative_speed = v;
    }
    if let Some(v) = f("MaxClimbHeight") {
        p.max_climb_height = v;
    }
    if let Some(v) = f("JumpHeight") {
        p.jump_height = v;
    }
    if let Some(v) = f("MinJumpHeight") {
        p.min_jump_height = v;
    }
    if let Some(v) = f("MinJumpDistance") {
        p.min_jump_distance = v;
    }
    if let Some(v) = f("JumpForce") {
        p.jump_force = v;
    }
    if let Some(v) = f("JumpBlending") {
        p.jump_blending = v;
    }
    if let Some(v) = f("JumpDescentBlending") {
        p.jump_descent_blending = v;
    }
    if let Some(v) = f("JumpDescentSteepness") {
        p.jump_descent_steepness = v;
    }
    if let Some(v) = f("ClimbSpeedMult") {
        p.climb_speed_mult = v;
    }
    if let Some(v) = f("ClimbSpeedPow") {
        p.climb_speed_pow = v;
    }
    if let Some(v) = f("ClimbSpeedConst") {
        p.climb_speed_const = v;
    }
    if let Some(v) = f("MinDescentAnimationHeight") {
        p.min_descent_animation_height = v;
    }
    if let Some(v) = f("DescendFlatness") {
        p.descend_flatness = v;
    }
    if let Some(v) = f("DescendSpeedCompensation") {
        p.descend_speed_compensation = v;
    }
    if let Some(v) = f("DescentSteepness") {
        p.descent_steepness = v;
    }
    if let Some(v) = f("DescentBlending") {
        p.descent_blending = v;
    }
    let drop = f("MaxDropHeight").unwrap_or(p.max_drop_height);
    p.max_drop_height = drop;
    p.max_drop_height_relaxed = drop + f("MaxDropHeightRelaxedAdjustment").unwrap_or(3.0);
    if let Some(v) = f("EpsilonSpeed") {
        p.epsilon_speed = v;
    }
    if let Some(v) = f("EpsilonAngle") {
        p.epsilon_angle = (v * deg) as f32;
    }
    if let Some(v) = f("MaxHeadRotationSpeed") {
        p.max_head_rotation_speed = (v * deg) as f32;
    }
    if let Some(v) = f("RunThreshold") {
        p.fast_threshold = v;
    }
    if let Some(v) = f("RunThresholdRange") {
        p.fast_threshold_range = v;
    }
    // The role's head pitch range (unless it turns the override off).
    if role.get("OverrideHeadPitchAngle").and_then(Value::as_bool) == Some(false) {
        p.head_pitch_range = None;
    } else if let Some(r) = role.get("HeadPitchAngleRange").and_then(Value::as_array)
        && r.len() == 2
    {
        p.head_pitch_range = Some(crate::walk::role_head_pitch_range([
            r[0].as_f64().unwrap_or(-89.0),
            r[1].as_f64().unwrap_or(89.0),
        ]));
    }
    p
}

impl Ai {
    /// A creature's behaviour from its role tree, standing at `at` facing
    /// `yaw` with the given hit box and eye height.
    pub fn new(tree: &Value, hitbox: [f64; 6], eye: f32, at: [f64; 3], yaw: f32, seed: u64) -> Ai {
        let mut dice = Dice(seed | 1);
        let brain = Brain::build(tree, &mut dice);
        let mut walk = Walk::new(walk_params(tree), hitbox, eye, at, yaw);
        let f = |k: &str, d: f64| tree.get(k).and_then(Value::as_f64).unwrap_or(d);
        walk.knockback_scale = f("KnockbackScale", 1.0).max(0.0);
        walk.inertia = f("Inertia", 1.0);
        let mut flock_roles: Vec<String> = tree
            .get("FlockAllowedNPC")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        flock_roles.sort();
        Ai {
            brain,
            walk,
            dice,
            anims: Vec::new(),
            states: Default::default(),
            leash: at,
            leash_rotation: (0.0, yaw),
            fall: 0.0,
            chains: Default::default(),
            attack_pause: 0.0,
            attacking: false,
            flock: None,
            flock_roles,
            can_lead: tree
                .get("FlockCanLead")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// Notes an animation played in `slot`; `false` when nothing changes
    /// (a status, movement or face slot already playing it; a slot that
    /// never played anything plays none). Action animations always play.
    pub fn play(&mut self, slot: &str, animation: Option<&str>) -> bool {
        let now = animation.map(str::to_owned);
        match self.anims.iter_mut().find(|(s, _)| s == slot) {
            Some((_, cur)) => {
                if slot != "Action" && *cur == now {
                    return false;
                }
                *cur = now;
            }
            None => {
                if slot != "Action" && now.is_none() {
                    return false;
                }
                self.anims.push((slot.to_owned(), now));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn walk_settings_from_the_role() {
        let p = walk_params(
            &json!({"MotionControllerList": [{"Type": "Walk", "MaxWalkSpeed": 2, "Gravity": 15, "MaxDropHeight": 4}]}),
        );
        assert_eq!(p.max_horizontal_speed, 2.0);
        assert_eq!(p.gravity, 15.0);
        assert_eq!(p.max_drop_height_relaxed, 7.0);
    }

    #[test]
    fn status_animations_play_once() {
        let mut ai = Ai::new(
            &json!({}),
            [-0.4, 0.0, -0.4, 0.4, 0.9, 0.4],
            0.5,
            [0.5, 64.0, 0.5],
            0.0,
            7,
        );
        assert!(!ai.play("Status", None), "nothing played yet");
        assert!(ai.play("Status", Some("Eat")));
        assert!(!ai.play("Status", Some("Eat")));
        assert!(ai.play("Action", Some("Curious")));
        assert!(ai.play("Action", Some("Curious")));
    }
}
