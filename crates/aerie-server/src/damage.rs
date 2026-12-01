//! Damage, death and respawn (spec 39): the rules that need no world. The
//! damage causes and the gameplay configuration's death rules come from the
//! stats table (aerie-assets `entity_stat_types`, lines `C` and `L`); the
//! world (`world/hurt.rs`) applies a hit to a player or a creature and sends
//! what clients see of it.

use std::collections::HashMap;

use aerie_protocol::proto;
use serde_json::Value;

use crate::messages::Msg;
use crate::pages::{Page, js};

/// A hit larger than any health: what `/kill` and the void deal.
pub const KILL: f32 = 2.147_483_6e9;

/// Seconds a player cannot be hurt after it spawned or respawned.
pub const SPAWN_PROTECTION: f32 = 3.0;

/// Seconds a creature's corpse stays before it is removed (the role
/// default), and the particles shown then.
pub const CORPSE_TIME: f32 = 1.5;
pub const CORPSE_PARTICLES: &str = "Effect_Death";

/// The fall rules of the default movement configuration: a landing faster
/// than this hurts.
pub const MIN_FALL_SPEED: f64 = 21.0;
/// Up to this speed a roll takes the whole fall, up to the next a part.
pub const ROLL_FULL_SPEED: f64 = 25.0;
pub const ROLL_PART_SPEED: f64 = 31.0;
pub const ROLL_PART_PERCENT: f64 = 33.0;

/// A damage cause (`Server/Entity/Damage`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cause {
    pub key: String,
    pub inherits: Option<String>,
    pub durability_loss: bool,
    pub stamina_loss: bool,
    pub bypass_resistances: bool,
    pub text_color: Option<String>,
    /// The hurt and death animations (`Hurt`, `Death` unless set).
    pub animation: String,
    pub death_animation: String,
    pub death_message: Option<String>,
}

/// What a player loses when it dies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossMode {
    None,
    All,
    Configured,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeathRules {
    pub mode: LossMode,
    pub amount_percent: f64,
    pub durability_percent: f64,
}

impl Default for DeathRules {
    fn default() -> Self {
        DeathRules {
            mode: LossMode::None,
            amount_percent: 10.0,
            durability_percent: 10.0,
        }
    }
}

/// The causes and the death rules.
#[derive(Clone, Debug, Default)]
pub struct Book {
    causes: HashMap<String, Cause>,
    pub death: DeathRules,
    /// The camera shake a player gets from a hit, by cause.
    shakes: HashMap<String, Shake>,
    /// The camera effects with a shake, by name (a damage step may name
    /// one instead of its cause's).
    effect_shakes: HashMap<String, Shake>,
    /// Tag indexes by name (the reticle events a hit sends its attacker).
    tags: HashMap<String, i32>,
}

/// A camera shake (its index in the registry) and how a hit's share of
/// the player's health becomes its intensity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shake {
    pub index: i32,
    pub mode: proto::AccumulationMode,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Shake {
    /// From its line's JSON: `{Shake, Mode, Input, Output}`.
    fn parse(json: &str) -> Shake {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let list = |k: &str| -> Vec<f32> {
            v.get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_f64)
                        .map(|x| x as f32)
                        .collect()
                })
                .unwrap_or_default()
        };
        let mode = match v.get("Mode").and_then(Value::as_str) {
            Some("Sum") => proto::AccumulationMode::SUM,
            Some("Average") => proto::AccumulationMode::AVERAGE,
            _ => proto::AccumulationMode::SET,
        };
        Shake {
            index: v.get("Shake").and_then(Value::as_i64).unwrap_or(0) as i32,
            mode,
            input: list("Input"),
            output: list("Output"),
        }
    }

    /// The intensity for a hit that took `share` (0 to 1) of the health:
    /// mapped through the effect's points, piece by piece.
    pub fn intensity(&self, share: f32) -> f32 {
        let n = self.input.len().min(self.output.len());
        if n == 0 {
            return share;
        }
        let (mut lo_in, mut lo_out) = (self.input[0], self.output[0]);
        if share < lo_in {
            return lo_out;
        }
        for i in 1..n {
            let (hi_in, hi_out) = (self.input[i], self.output[i]);
            if !(share > hi_in) {
                let a = (share - lo_in) / (hi_in - lo_in);
                return lo_out + a * (hi_out - lo_out);
            }
            lo_in = hi_in;
            lo_out = hi_out;
        }
        lo_out
    }
}

impl Book {
    /// Reads the `C` and `L` lines of the stats table.
    pub fn parse(text: &str) -> Self {
        let mut b = Book::default();
        for l in text.lines() {
            if let Some(rest) = l.strip_prefix("C ") {
                let Some((key, json)) = rest.split_once(' ') else {
                    continue;
                };
                let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
                let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
                let f = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
                b.causes.insert(
                    key.to_owned(),
                    Cause {
                        key: key.to_owned(),
                        inherits: s("Inherits"),
                        durability_loss: f("DurabilityLoss"),
                        stamina_loss: f("StaminaLoss"),
                        bypass_resistances: f("BypassResistances"),
                        text_color: s("DamageTextColor"),
                        animation: s("AnimationId").unwrap_or_else(|| "Hurt".into()),
                        death_animation: s("DeathAnimationId").unwrap_or_else(|| "Death".into()),
                        death_message: s("DeathMessageKey"),
                    },
                );
            } else if let Some(rest) = l.strip_prefix("K ") {
                if let Some((cause, json)) = rest.split_once(' ') {
                    b.shakes.insert(cause.to_owned(), Shake::parse(json));
                }
            } else if let Some(rest) = l.strip_prefix("E ") {
                if let Some((name, json)) = rest.split_once(' ') {
                    b.effect_shakes.insert(name.to_owned(), Shake::parse(json));
                }
            } else if let Some(rest) = l.strip_prefix("T ") {
                if let Some((name, i)) = rest.split_once(' ')
                    && let Ok(i) = i.trim().parse()
                {
                    b.tags.insert(name.to_owned(), i);
                }
            } else if let Some(rest) = l.strip_prefix("L ") {
                let w: Vec<&str> = rest.split_whitespace().collect();
                if let [mode, amount, durability] = w[..] {
                    b.death = DeathRules {
                        mode: match mode.to_ascii_lowercase().as_str() {
                            "all" => LossMode::All,
                            "configured" => LossMode::Configured,
                            _ => LossMode::None,
                        },
                        amount_percent: amount.parse().unwrap_or(10.0),
                        durability_percent: durability.parse().unwrap_or(10.0),
                    };
                }
            }
        }
        b
    }

    /// A cause by key; an unknown one has the defaults.
    pub fn cause(&self, key: &str) -> Cause {
        self.causes.get(key).cloned().unwrap_or_else(|| Cause {
            key: key.to_owned(),
            animation: "Hurt".into(),
            death_animation: "Death".into(),
            ..Default::default()
        })
    }

    pub fn shake(&self, cause: &str) -> Option<&Shake> {
        self.shakes.get(cause)
    }

    /// The shake of a camera effect named by a damage step.
    pub fn effect_shake(&self, name: &str) -> Option<&Shake> {
        self.effect_shakes.get(name)
    }

    pub fn tag(&self, name: &str) -> Option<i32> {
        self.tags.get(name).copied()
    }

    /// Whether `cause` is `ancestor` or one of its children.
    pub fn is_or_inherits(&self, cause: &str, ancestor: &str) -> bool {
        let mut at = Some(cause.to_owned());
        for _ in 0..32 {
            let Some(c) = at else {
                return false;
            };
            if c == ancestor {
                return true;
            }
            at = self.causes.get(&c).and_then(|x| x.inherits.clone());
        }
        false
    }

    /// The colour a cause's damage numbers take: its own, else the
    /// nearest of its parents' (at most 8 deep).
    pub fn text_color(&self, key: &str) -> Option<String> {
        let mut at = self.causes.get(key);
        for _ in 0..8 {
            let c = at?;
            if let Some(t) = &c.text_color {
                return Some(t.clone());
            }
            at = c.inherits.as_ref().and_then(|p| self.causes.get(p));
        }
        None
    }
}

/// Who or what dealt a hit.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Nothing in particular (a fall, the void).
    None,
    /// A command, typed by `sender`.
    Command { sender: String, command: String },
    /// An entity (its network id).
    Entity(i32),
}

/// One hit.
#[derive(Clone, Debug, PartialEq)]
pub struct Damage {
    pub source: Source,
    pub cause: String,
    pub amount: f32,
    /// A melee hit's side of it: where it came from and landed, what it
    /// shows.
    pub hit: Option<Box<Hit>>,
    /// What the amount is multiplied by once resistances took their part
    /// (a select step's later hits deal less).
    pub later: f32,
    /// What a guard makes of the amount, before resistances.
    pub guarded: f32,
}

/// Where a melee hit came from and where it landed, and what it shows
/// (spec 39, "Hit effects"): only the first of a step's hits carries the
/// step's effects.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// The attacker's position and head yaw.
    pub from: [f64; 3],
    pub yaw: f32,
    /// The point the step's selector hit, when known.
    pub at: Option<[f64; 3]>,
    pub effects: Option<std::sync::Arc<HitEffects>>,
}

impl Damage {
    pub fn new(source: Source, cause: &str, amount: f32) -> Self {
        Damage {
            source,
            cause: cause.to_owned(),
            amount,
            hit: None,
            later: 1.0,
            guarded: 1.0,
        }
    }

    /// The line the death screen shows. `name` gives an entity's display
    /// name, when it has one.
    pub fn death_message(&self, book: &Book, name: impl Fn(i32) -> Option<Msg>) -> Msg {
        match &self.source {
            Source::Command { sender, command } => Msg::key("server.general.killedByCommand")
                .text("displayName", sender)
                .text("commandName", command),
            Source::Entity(id) => match name(*id) {
                Some(n) => Msg::key("server.general.killedByEntity").msg("damageSource", n),
                None => Msg::key("server.general.deathCause.unknown"),
            },
            Source::None => match book.cause(&self.cause).death_message {
                Some(k) => Msg::key(&k),
                None => Msg::key("server.general.deathCause.unknown"),
            },
        }
    }
}

/// The scale a knockback's horizontal part takes when it has no velocity
/// configuration of its own (what clients expect of the old knockback).
pub const KNOCKBACK_SCALE: f64 = 25.0;

/// The radius around a hit within which players see its particles, unless
/// the step says otherwise.
pub const HIT_VIEW_DISTANCE: f64 = 75.0;

/// What a damage step's hit shows and does besides the health it takes:
/// its `DamageEffects` (spec 39, "Hit effects").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HitEffects {
    pub world_particles: Vec<proto::WorldParticle>,
    pub model_particles: Vec<proto::ModelParticle>,
    /// Heard around the hit, by name.
    pub world_sound: Option<String>,
    /// Heard by the player that was hit instead of the world sound.
    pub player_sound: Option<String>,
    /// How far from the hit players see its particles.
    pub view_distance: f64,
    pub knockback: Option<Knockback>,
    /// A camera effect the player that was hit gets instead of its
    /// cause's.
    pub camera_effect: Option<String>,
    /// What a blocked hit's stamina cost is multiplied by (none: 1).
    pub stamina_drain: Option<f32>,
}

impl HitEffects {
    /// From a damage step's `DamageEffects` (inheritance resolved).
    pub fn parse(v: &Value) -> HitEffects {
        use aerie_assets::values::{Get, direction, vec3};
        let world_particles = v
            .get("WorldParticles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|w| proto::WorldParticle {
                system_id: w.str_at("SystemId"),
                scale: w.f32_or("Scale", 1.0),
                color: w.color("Color"),
                position_offset: w.obj("PositionOffset").map(vec3),
                rotation_offset: w.obj("RotationOffset").map(direction),
            })
            .collect();
        let model_particles = v
            .get("ModelParticles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(aerie_assets::registries::model_particles::one)
            .collect();
        HitEffects {
            world_particles,
            model_particles,
            world_sound: v.str_at("WorldSoundEventId"),
            player_sound: v.str_at("PlayerSoundEventId"),
            view_distance: v.f64_or("ViewDistance", HIT_VIEW_DISTANCE),
            knockback: v.get("Knockback").and_then(Knockback::parse),
            camera_effect: v.str_at("CameraEffect"),
            stamina_drain: v.opt_f32("StaminaDrainMultiplier"),
        }
    }

    /// A blocked hit's effects: the guard's own (its `BlockedEffects`)
    /// take the place of the step's for what they set.
    pub fn blocked(base: Option<&HitEffects>, guard: &HitEffects) -> HitEffects {
        let mut fx = base.cloned().unwrap_or(HitEffects {
            view_distance: HIT_VIEW_DISTANCE,
            ..Default::default()
        });
        if guard.world_sound.is_some() {
            fx.world_sound = guard.world_sound.clone();
        }
        if guard.player_sound.is_some() {
            fx.player_sound = guard.player_sound.clone();
        }
        if !guard.world_particles.is_empty() || !guard.model_particles.is_empty() {
            fx.world_particles = guard.world_particles.clone();
            fx.model_particles = guard.model_particles.clone();
            fx.view_distance = guard.view_distance;
        }
        if guard.camera_effect.is_some() {
            fx.camera_effect = guard.camera_effect.clone();
        }
        if guard.stamina_drain.is_some_and(|m| m != 1.0) {
            fx.stamina_drain = guard.stamina_drain;
        }
        fx
    }
}

/// A guard (a wielding step) against one hit (spec 39): what it does to
/// the hit's damage and knockback, and whether the hit counts as blocked.
#[derive(Clone, Debug, PartialEq)]
pub struct Guarded {
    pub damage: f32,
    pub knockback: f64,
    pub blocked: bool,
}

/// What a guard does to a hit of `cause` from an attacker standing at
/// `from`, on a target at `at` whose body turns `yaw`: its damage
/// modifier for the cause (any damage modifier blocks the hit), and its
/// angled ones when the attacker is within the guard's angle (they block
/// it too); the knockback modifiers likewise (a cause without one: 1).
pub fn guard(g: &Value, cause: &str, from: [f64; 3], at: [f64; 3], yaw: f32) -> Guarded {
    let num = |m: &Value| m.get(cause).and_then(Value::as_f64);
    let mut out = Guarded {
        damage: 1.0,
        knockback: 1.0,
        blocked: false,
    };
    if let Some(m) = g.get("DamageModifiers").and_then(Value::as_object)
        && !m.is_empty()
    {
        out.damage = m.get(cause).and_then(Value::as_f64).unwrap_or(1.0) as f32;
        out.blocked = true;
    }
    out.knockback = g.get("KnockbackModifiers").and_then(num).unwrap_or(1.0);
    let Some(angled) = g.get("AngledWielding").filter(|a| a.is_object()) else {
        return out;
    };
    let rad = |k: &str| {
        (angled.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32)
            * (std::f64::consts::PI / 180.0) as f32
    };
    let within = || {
        let pi = std::f64::consts::PI as f32;
        let a = crate::trig::atan2((from[0] - at[0]) as f32, (from[2] - at[2]) as f32);
        let a = wrap_angle(a + pi - yaw) as f64;
        let diff = rad("Angle") as f64 - a;
        let tau = std::f64::consts::TAU;
        let d = (diff + std::f64::consts::PI).rem_euclid(tau) - std::f64::consts::PI;
        d.abs() < rad("AngleDistance") as f64
    };
    if let Some(m) = angled.get("DamageModifiers").and_then(num)
        && within()
    {
        out.damage *= m as f32;
        out.blocked = true;
    }
    if let Some(m) = angled.get("KnockbackModifiers").and_then(num)
        && within()
    {
        out.knockback *= m;
    }
    out
}

/// An angle brought within (-π, π], in single precision.
pub fn wrap_angle(a: f32) -> f32 {
    let tau = std::f64::consts::TAU as f32;
    let pi = std::f64::consts::PI as f32;
    let mut a = a % tau;
    if a <= -pi {
        a += tau;
    } else if a > pi {
        a -= tau;
    }
    a
}

/// What blocking a hit costs in stamina: its first amount over what a
/// stamina point is worth, in damage (`Damage`) or in a share of the
/// maximum health (the default, 0.04).
pub fn guard_stamina(g: &Value, initial: f32, max_health: f32) -> Option<f32> {
    let c = g.get("StaminaCost").filter(|c| c.is_object())?;
    let value = c.get("Value").and_then(Value::as_f64).unwrap_or(0.04) as f32;
    Some(match c.get("CostType").and_then(Value::as_str) {
        Some("Damage") => initial / value,
        _ => initial / (value * max_health),
    })
}

/// How a knockback's direction is found.
#[derive(Clone, Debug, PartialEq)]
pub enum Push {
    /// From the target towards the attacker (its look when they stand in
    /// the same place), plus an offset turned by the attacker's yaw; a
    /// fixed upward speed.
    Directional {
        relative_x: f64,
        relative_z: f64,
        velocity_y: f64,
    },
    /// Away from a point near the attacker (offset by whole blocks, turned
    /// by its yaw), the direction turned by `rotate_y` degrees; a fixed
    /// upward speed.
    Point {
        velocity_y: f64,
        rotate_y: i32,
        offset_x: i32,
        offset_z: i32,
    },
    /// A fixed direction (unit length) turned by the attacker's yaw.
    Force { direction: [f64; 3] },
}

/// A damage step's knockback.
#[derive(Clone, Debug, PartialEq)]
pub struct Knockback {
    pub force: f64,
    /// Seconds it keeps being applied; 0: once.
    pub duration: f32,
    pub set: bool,
    pub config: Option<proto::VelocityConfig>,
    pub push: Push,
}

/// Turns `v` about the vertical axis by `yaw` radians (the game's sense:
/// a yaw of 0 looks towards -z).
pub fn turn_y(v: [f64; 3], yaw: f64) -> [f64; 3] {
    let s = yaw.sin();
    let c = crate::hitzone::cos_from_sin(s, yaw);
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

/// `v` scaled to unit length (by its inverse length, as the official
/// vector maths does).
fn normalized(v: [f64; 3]) -> [f64; 3] {
    let inv = 1.0 / (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|x| x * inv)
}

impl Knockback {
    /// From a step's `Knockback`: its `Type` (`Directional` unless set),
    /// with the fields of that type as written (they do not inherit).
    pub fn parse(v: &Value) -> Option<Knockback> {
        use aerie_assets::values::Get;
        let push = match v.str_at("Type").as_deref() {
            None | Some("Directional") => Push::Directional {
                relative_x: v.f64_or("RelativeX", 0.0),
                relative_z: v.f64_or("RelativeZ", 0.0),
                velocity_y: v.f64_or("VelocityY", 0.0),
            },
            Some("Point") => Push::Point {
                velocity_y: v.f64_or("VelocityY", 0.0),
                rotate_y: v.i32_or("RotateY", 0),
                offset_x: v.i32_or("OffsetX", 0),
                offset_z: v.i32_or("OffsetZ", 0),
            },
            Some("Force") => {
                let d = v.obj("Direction").map_or([0.0, 1.0, 0.0], |d| {
                    [d.f64_or("X", 0.0), d.f64_or("Y", 0.0), d.f64_or("Z", 0.0)]
                });
                Push::Force {
                    direction: normalized(d),
                }
            }
            Some(_) => return None,
        };
        let config = v.obj("VelocityConfig").map(|c| proto::VelocityConfig {
            ground_resistance: c.f32_or("GroundResistance", 0.82),
            ground_resistance_max: c.f32_or("GroundResistanceMax", 0.0),
            air_resistance: c.f32_or("AirResistance", 0.96),
            air_resistance_max: c.f32_or("AirResistanceMax", 0.0),
            threshold: c.f32_or("Threshold", 1.0),
            style: c
                .str_at("Style")
                .and_then(|n| proto::VelocityThresholdStyle::from_name(&n))
                .or_else(|| proto::VelocityThresholdStyle::from_name("Linear"))
                .unwrap_or_default(),
        });
        Some(Knockback {
            force: v.f64_or("Force", 0.0),
            duration: v.f32_or("Duration", 0.0).max(0.0),
            set: v.str_at("VelocityType").as_deref() == Some("Set"),
            config,
            push,
        })
    }

    /// The velocity it gives a target at `target` hit by an attacker at
    /// `from` whose head turns `yaw`.
    pub fn vector(&self, from: [f64; 3], yaw: f32, target: [f64; 3]) -> [f64; 3] {
        let yaw = yaw as f64;
        let ahead = || turn_y([0.0, 0.0, -1.0], yaw);
        let l2 = |v: [f64; 3]| v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
        match &self.push {
            Push::Directional {
                relative_x,
                relative_z,
                velocity_y,
            } => {
                let to = [
                    from[0] - target[0],
                    from[1] - target[1],
                    from[2] - target[2],
                ];
                let mut d = if l2(to) <= 1.0e-8 {
                    ahead()
                } else {
                    normalized(to)
                };
                if *relative_x != 0.0 || *relative_z != 0.0 {
                    let r = turn_y([*relative_x, 0.0, *relative_z], yaw);
                    d = [d[0] + r[0], d[1], d[2] + r[2]];
                }
                [d[0] * self.force, *velocity_y, d[2] * self.force]
            }
            Push::Point {
                velocity_y,
                rotate_y,
                offset_x,
                offset_z,
            } => {
                let mut at = from;
                if *offset_x != 0 || *offset_z != 0 {
                    let o = turn_y([*offset_x as f64, 0.0, *offset_z as f64], yaw);
                    at = [from[0] + o[0], from[1] + o[1], from[2] + o[2]];
                }
                let away = [target[0] - at[0], target[1] - at[1], target[2] - at[2]];
                let mut d = if l2(away) > 1.0e-8 {
                    away.map(|x| x / l2(away).sqrt())
                } else {
                    ahead()
                };
                if *rotate_y != 0 {
                    d = turn_y(d, (*rotate_y as f64).to_radians());
                }
                [d[0] * self.force, *velocity_y, d[2] * self.force]
            }
            Push::Force { direction } => turn_y(*direction, yaw).map(|x| x * self.force),
        }
    }
}

/// A knockback a target has taken: the velocity it is given (each tick
/// until `timer` passes `duration`), and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Pushed {
    pub velocity: [f64; 3],
    pub set: bool,
    pub config: Option<proto::VelocityConfig>,
    pub duration: f32,
    pub timer: f32,
}

/// An armor piece as damage sees it: its resistances and enhancements,
/// and whether it is broken.
pub struct Piece<'a> {
    pub armor: &'a proto::ItemArmor,
    pub broken: bool,
}

/// A hit's amount after the resistances of the entity it lands on (spec
/// 39): its armor's and its effects', summed per cause. A piece adds its
/// flat and share resistances and its base resistance to each cause it
/// names; a broken piece (when penalties apply) loses `broken_penalty` of
/// what its cause has gathered so far. The hit's cause takes its entry,
/// then the entries of its parents in turn, as long as they have one.
pub fn resisted<'a>(
    book: &Book,
    cause: &str,
    amount: f32,
    pieces: &[Piece],
    penalties: bool,
    broken_penalty: f64,
    effects: impl Iterator<Item = &'a crate::effects::Resistance>,
) -> f32 {
    #[derive(Default)]
    struct Mods {
        flat: f32,
        share: f32,
        parent: Option<String>,
    }
    let mut map: HashMap<String, Mods> = HashMap::new();
    for p in pieces {
        for (c, list) in p.armor.damage_resistance.iter().flatten() {
            let m = map.entry(c.clone()).or_default();
            for r in list {
                if r.calculation_type == proto::ResistanceCalculationType::FLAT {
                    m.flat += r.amount;
                } else {
                    m.share += r.amount;
                }
            }
            m.flat += p.armor.base_damage_resistance as f32;
            if let Some(parent) = book.causes.get(c).and_then(|x| x.inherits.clone()) {
                m.parent = Some(parent);
            }
            if penalties && p.broken {
                let keep = (1.0 - broken_penalty) as f32;
                m.flat *= keep;
                m.share *= keep;
            }
        }
    }
    for r in effects {
        let m = map.entry(r.cause.clone()).or_default();
        match r.flat {
            Some(true) => m.flat += r.amount,
            Some(false) => m.share += r.amount,
            None => {}
        }
    }
    if book.cause(cause).bypass_resistances {
        return amount;
    }
    let Some(mut m) = map.get(cause) else {
        return amount;
    };
    let take = |a: f32, m: &Mods| (a - m.flat).max(0.0) * (1.0 - m.share).max(0.0);
    let mut a = take(amount, m);
    for _ in 0..32 {
        let Some(next) = m.parent.as_ref().and_then(|p| map.get(p)) else {
            break;
        };
        m = next;
        a = take(a, m);
    }
    a
}

/// A hit's amount after the attacker's effects that change the damage it
/// deals (those naming its cause or a parent of it).
pub fn dealt<'a>(
    book: &Book,
    cause: &str,
    amount: f32,
    effects: impl Iterator<Item = &'a crate::effects::Resistance>,
) -> f32 {
    let (mut flat, mut share) = (0.0f32, 0.0f32);
    for r in effects.filter(|r| book.is_or_inherits(cause, &r.cause)) {
        if r.flat == Some(true) {
            flat += r.amount;
        } else {
            share += r.amount;
        }
    }
    if flat != 0.0 || share != 0.0 {
        ((amount + flat) * (1.0 + share)).max(0.0)
    } else {
        amount
    }
}

/// What the attacker's armor adds to its hit's damage: (added, factor),
/// from each piece's enhancements of the step's causes and of its damage
/// class.
pub fn enhancement(pieces: &[&proto::ItemArmor], causes: &[&str], class: &str) -> (f32, f32) {
    let (mut add, mut factor) = (0.0f32, 1.0f32);
    let mut take = |list: &[proto::Modifier]| {
        for m in list {
            if m.calculation_type == proto::CalculationType::ADDITIVE {
                add += m.amount;
            } else {
                factor += m.amount;
            }
        }
    };
    for p in pieces {
        for c in causes {
            if let Some((_, l)) = p.damage_enhancement.iter().flatten().find(|(k, _)| k == c) {
                take(l);
            }
        }
        let class = class.to_lowercase();
        if let Some((_, l)) = p
            .damage_class_enhancement
            .iter()
            .flatten()
            .find(|(k, _)| *k == class)
        {
            take(l);
        }
    }
    (add, factor)
}

/// What a hit did to a creature, for its behaviour to sense (the brain's
/// damage sensor): who hit it, how, how hard and when (the world's tick).
#[derive(Clone, Debug, PartialEq)]
pub struct Hurt {
    /// The attacker's network id, when an entity dealt it.
    pub attacker: Option<i32>,
    pub cause: String,
    /// The health it took, after resistances and rounding.
    pub amount: f32,
    pub tick: u64,
}

/// A player's side of damage: whether it is dead (and of what), its fall,
/// how long it is still protected after spawning, and how long ago it was
/// last hurt.
#[derive(Clone, Debug, Default)]
pub struct Life {
    pub dead: Option<Death>,
    pub fall: Fall,
    pub protected_for: f32,
    pub since_damage: Option<f32>,
    pub breath: Breath,
}

/// What a player breathes (spec 39): what was at its eyes at the last
/// check, and whether it is out of air there. Checked once a second; a
/// change of game mode checks again at once.
#[derive(Clone, Debug, PartialEq)]
pub struct Breath {
    /// A solid block's box holds the eyes; `None` before the first check.
    pub solid: Option<bool>,
    /// The fluid at the eyes (0: none, -1: not checked yet).
    pub fluid: i32,
    pub suffocating: bool,
    /// Check again at the next tick, whatever changed.
    pub recheck: bool,
}

impl Default for Breath {
    fn default() -> Self {
        Breath {
            solid: None,
            fluid: -1,
            suffocating: false,
            recheck: false,
        }
    }
}

impl Breath {
    /// Takes what is at the eyes now. Only a change (or a recheck) is
    /// looked at again: then the entity can breathe when it cannot be hurt
    /// or nothing solid and no fluid is there.
    pub fn check(&mut self, solid: bool, fluid: i32, invulnerable: bool) {
        if !std::mem::take(&mut self.recheck) && self.solid == Some(solid) && self.fluid == fluid {
            return;
        }
        self.solid = Some(solid);
        self.fluid = fluid;
        self.suffocating = !(invulnerable || !solid && fluid == 0);
    }

    /// The hit for running out of air while suffocating: drowning in a
    /// fluid, else suffocation inside a block.
    pub fn hit(&self) -> Option<(&'static str, f32)> {
        if !self.suffocating {
            return None;
        }
        Some(if self.fluid != 0 {
            ("Drowning", DROWNING_DAMAGE)
        } else {
            ("Suffocation", SUFFOCATION_DAMAGE)
        })
    }
}

/// How often breathing and the void are checked, in seconds.
pub const ENVIRONMENT_INTERVAL: f32 = 1.0;
/// Health a check takes from an entity out of air, in a fluid and in a
/// block.
pub const DROWNING_DAMAGE: f32 = 10.0;
pub const SUFFOCATION_DAMAGE: f32 = 20.0;

/// What the void does to an entity whose feet are at `y`: nothing at or
/// above 0, a hit of 50 below it, and death below -32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Void {
    Safe,
    Hurt(f32),
    Kill,
}

pub fn void_at(y: f64) -> Void {
    if y >= 0.0 {
        Void::Safe
    } else if y < -32.0 {
        Void::Kill
    } else {
        Void::Hurt(50.0)
    }
}

/// A death waiting for its respawn.
#[derive(Clone, Debug)]
pub struct Death {
    /// What it died of.
    pub cause: String,
}

/// A hit's amount as health takes it: rounded half up to a whole number
/// (as Java rounds a float).
pub fn rounded(amount: f32) -> f32 {
    if amount.is_nan() {
        return 0.0;
    }
    let r = (amount + 0.5).floor();
    r.clamp(i32::MIN as f32, i32::MAX as f32)
}

/// The amount a command prints: one decimal, as `%.1f` writes it.
pub fn one_decimal(v: f64) -> String {
    format!("{v:.1}")
}

/// A percentage as the death screen writes it: at most two decimals, no
/// trailing zeros or point.
pub fn percent(v: f64) -> String {
    let s = format!("{:.2}", (v * 100.0).round() / 100.0);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_owned() }
}

/// The damage of a landing at `speed` (blocks per second, downwards) for
/// an entity with `max_health`: none below the rolling speed; rolling
/// takes all of it up to one speed and a part up to the next.
pub fn fall_damage(speed: f64, max_health: f32, rolling: bool) -> i32 {
    if !(speed > MIN_FALL_SPEED) {
        return 0;
    }
    let percent = (0.58f32 as f64 * (speed - MIN_FALL_SPEED)).powi(2) + 10.0;
    let mut d = (max_health as f64 / 100.0 * percent).floor() as i32;
    if rolling {
        if speed <= ROLL_FULL_SPEED {
            d = 0;
        } else if speed <= ROLL_PART_SPEED {
            d = (d as f64 * (1.0 - ROLL_PART_PERCENT / 100.0)) as i32;
        }
    }
    d
}

/// What a client reported, in the order the server takes it.
#[derive(Clone, Debug)]
enum Input {
    States(proto::MovementStates),
    Velocity(f64),
    MoveTo(f64),
}

/// A player's fall: the distance it has fallen without touching the
/// ground, and what its client reported since the last tick. Each tick
/// the landings reported are checked first (with the fall distance as it
/// was before the tick), then the reports are applied.
#[derive(Clone, Debug, Default)]
pub struct Fall {
    pub distance: f64,
    velocity: f64,
    states: proto::MovementStates,
    y: Option<f64>,
    queue: Vec<Input>,
}

impl Fall {
    /// A movement packet's parts: its states, its velocity, its position.
    pub fn report(
        &mut self,
        states: Option<&proto::MovementStates>,
        vy: Option<f64>,
        y: Option<f64>,
    ) {
        if let Some(s) = states {
            self.queue.push(Input::States(s.clone()));
        }
        if let Some(v) = vy {
            self.queue.push(Input::Velocity(v));
        }
        if let Some(y) = y {
            self.queue.push(Input::MoveTo(y));
        }
    }

    /// The player was moved (a teleport): where it is now; what it has
    /// fallen stays.
    pub fn placed(&mut self, y: f64) {
        self.y = Some(y);
    }

    /// One tick: the damage of each landing (nothing when `enabled` is
    /// off), then the reports are applied.
    pub fn tick(&mut self, max_health: f32, enabled: bool) -> Vec<i32> {
        let queue = std::mem::take(&mut self.queue);
        let mut hits = Vec::new();
        if enabled {
            let mut speed = self.velocity.abs();
            for i in &queue {
                match i {
                    Input::Velocity(v) => speed = v.abs(),
                    Input::States(s) if s.on_ground && self.distance > 0.0 => {
                        if speed > MIN_FALL_SPEED && !s.in_fluid {
                            let d = fall_damage(speed, max_health, s.rolling);
                            if d > 0 {
                                hits.push(d);
                            }
                        }
                        self.distance = 0.0;
                    }
                    _ => {}
                }
            }
        }
        for i in queue {
            match i {
                Input::States(s) => self.states = s,
                Input::Velocity(v) => self.velocity = v,
                Input::MoveTo(y) => {
                    let s = &self.states;
                    if s.in_fluid || s.climbing || s.flying || s.gliding || s.on_ground {
                        self.distance = 0.0;
                    } else if let Some(from) = self.y
                        && from > y
                    {
                        self.distance += from - y;
                    }
                    self.y = Some(y);
                }
            }
        }
        hits
    }
}

/// The first of `ids` the model has an animation set for.
pub fn first_bound(model: Option<&proto::Model>, ids: &[String]) -> Option<String> {
    let sets = model?.animation_sets.as_ref()?;
    ids.iter()
        .find(|id| sets.iter().any(|(k, _)| k == *id))
        .cloned()
}

/// The animations tried for a hurt or a death: the cause's own (with
/// `Swim` or `Fly` first when swimming or flying), then the default.
pub fn animation_ids(own: &str, default: &str, states: &proto::MovementStates) -> Vec<String> {
    let mut v = Vec::new();
    if states.swimming {
        v.push(format!("{own}Swim"));
    } else if states.flying {
        v.push(format!("{own}Fly"));
    }
    v.push(own.to_owned());
    v.push(default.to_owned());
    v
}

/// A message as interface text takes it (`{"MessageId": …}`).
pub fn msg_json(m: &proto::FormattedMessage) -> String {
    let mut parts = Vec::new();
    if let Some(t) = &m.raw_text {
        parts.push(format!("\"RawText\": {}", js(t)));
    }
    if let Some(k) = &m.message_id {
        parts.push(format!("\"MessageId\": {}", js(k)));
    }
    if let Some(mp) = m.message_params.as_ref().filter(|v| !v.is_empty()) {
        let v: Vec<String> = mp
            .iter()
            .map(|(n, x)| format!("{}: {}", js(n), msg_json(x)))
            .collect();
        parts.push(format!("\"MessageParams\": {{{}}}", v.join(", ")));
    }
    if let Some(p) = m.params.as_ref().filter(|v| !v.is_empty()) {
        let v: Vec<String> = p
            .iter()
            .map(|(n, x)| format!("{}: {}", js(n), param_json(x)))
            .collect();
        parts.push(format!("\"Params\": {{{}}}", v.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

fn param_json(v: &proto::ParamValue) -> String {
    match v {
        proto::ParamValue::StringParamValue(s) => js(s.value.as_deref().unwrap_or("")),
        proto::ParamValue::IntParamValue(i) => i.value.to_string(),
        proto::ParamValue::LongParamValue(i) => i.value.to_string(),
        proto::ParamValue::DoubleParamValue(d) => d.value.to_string(),
        proto::ParamValue::BoolParamValue(b) => b.value.to_string(),
    }
}

/// The page key Aerie gives the death screen.
pub const RESPAWN_PAGE: &str = "aerie.respawn";

/// The death screen: why the player died, and (`show_data`, not in
/// creative) what it lost, then the button that respawns it.
pub fn respawn_page(
    reason: Msg,
    show_data: bool,
    rules: &DeathRules,
    lost: &[(String, i32)],
) -> proto::CustomPage {
    let mut p = Page::default();
    p.append(None, "Pages/RespawnPage.ui");
    p.set("#DeathReason.TextSpans", msg_json(&reason.into_inner()));
    if !show_data {
        p.show("#DeathData.Visible", false);
    } else {
        let status = if rules.mode == LossMode::None {
            Msg::key("server.general.itemsLossPrevented")
        } else {
            Msg::key("server.general.itemsDurabilityLoss")
                .text("percentage", &percent(rules.durability_percent))
        };
        p.set("#ItemsLossStatus.TextSpans", msg_json(&status.into_inner()));
        if lost.is_empty() {
            p.show("#ItemsAmountLoss.Visible", false);
            p.show("#DroppedItemsContainer.Visible", false);
        } else {
            p.set(
                "#ItemsAmountLoss.TextSpans",
                msg_json(&Msg::key("server.general.itemsAmountLoss").into_inner()),
            );
            p.show("#DroppedItemsContainer.Visible", true);
            p.clear("#DroppedItemsContainer");
            for (i, (item, n)) in lost.iter().enumerate() {
                let at = format!("#DroppedItemsContainer[{i}] ");
                p.append(Some("#DroppedItemsContainer"), "Pages/DroppedItemSlot.ui");
                p.set_text(&format!("{at}#ItemIcon.ItemId"), item);
                p.set(&format!("{at}#ItemIcon.Quantity"), n.to_string());
                if *n > 1 {
                    p.set_text(&format!("{at}#QuantityLabel.Text"), &n.to_string());
                } else {
                    p.show(&format!("{at}#QuantityLabel.Visible"), false);
                }
            }
        }
    }
    p.bind(
        proto::CustomUIEventBindingType::ACTIVATING,
        "#RespawnButton",
        format!("{{{}: {}}}", js("Action"), js("Confirm")),
        true,
    );
    let mut page = p.finish(RESPAWN_PAGE, true);
    page.lifetime = proto::CustomPageLifetime::CANT_CLOSE;
    page
}

/// Whether a death screen event asks to respawn.
pub fn is_confirm(data: &str) -> bool {
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| {
            v.get("Action")
                .and_then(Value::as_str)
                .map(|s| s == "Confirm")
        })
        .unwrap_or(false)
}

/// The stacks lost to a death in the `Configured` mode: from each stack
/// that drops on death, the given part of it (at least one). The death
/// screen lists them merged by item for items that stack, single ones
/// first.
pub fn lose_part(quantity: i32, percent: f64) -> i32 {
    ((quantity as f64 * percent / 100.0).floor() as i32).max(1)
}

/// The lost stacks as the death screen lists them: items that do not
/// stack one by one, then the others summed per item (in the order of a
/// Java hash map of their keys).
pub fn merged_for_screen(lost: &[(String, i32, i32)]) -> Vec<(String, i32)> {
    let mut single = Vec::new();
    let mut merged: Vec<(String, i32)> = Vec::new();
    for (item, n, max_stack) in lost {
        if *max_stack <= 1 {
            single.push((item.clone(), *n));
        } else if let Some(m) = merged.iter_mut().find(|m| &m.0 == item) {
            m.1 += n;
        } else {
            merged.push((item.clone(), *n));
        }
    }
    // A Java hash map's order: by bucket, insertion order within one.
    let mut table = 16usize;
    while merged.len() * 4 > table * 3 {
        table *= 2;
    }
    merged.sort_by_key(|(k, _)| {
        let h = aerie_assets::chm::java_hash(k);
        ((h ^ (h >> 16)) as usize) & (table - 1)
    });
    single.extend(merged);
    single
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn a_step_s_effects_are_read() {
        let v: Value = serde_json::from_str(
            r#"{"Knockback": {"Force": 2, "RelativeZ": -1, "VelocityY": 3, "VelocityType": "Set"},
                "WorldSoundEventId": "Hit", "PlayerSoundEventId": "Ouch",
                "WorldParticles": [{"SystemId": "Spark", "PositionOffset": {"Y": 1}}]}"#,
        )
        .unwrap();
        let fx = HitEffects::parse(&v);
        assert_eq!(fx.view_distance, HIT_VIEW_DISTANCE);
        assert_eq!(fx.world_sound.as_deref(), Some("Hit"));
        assert_eq!(fx.player_sound.as_deref(), Some("Ouch"));
        assert_eq!(fx.world_particles[0].system_id.as_deref(), Some("Spark"));
        assert_eq!(fx.world_particles[0].position_offset, Some([0.0, 1.0, 0.0]));
        let k = fx.knockback.unwrap();
        assert!(k.set && k.config.is_none() && k.duration == 0.0);
        assert_eq!(
            k.push,
            Push::Directional {
                relative_x: 0.0,
                relative_z: -1.0,
                velocity_y: 3.0
            }
        );
        // Without a type it is a push along the line between the two
        // (that does not inherit the parent's fields), adding by default.
        let k = Knockback::parse(&serde_json::json!({"Force": 1})).unwrap();
        assert!(!k.set);
        assert!(close(
            k.vector([0.0, 0.0, 0.0], 0.0, [0.0, 0.0, 2.0]),
            [0.0, 0.0, -1.0]
        ));
    }

    /// A sword's guard: no damage modifier of its own, an angled one
    /// (90° either side of where the body faces) that stops physical
    /// damage and keeps a quarter of the knockback.
    #[test]
    fn a_guard_blocks_from_the_front_only() {
        let g = serde_json::json!({
            "AngledWielding": {
                "Angle": 0, "AngleDistance": 90,
                "DamageModifiers": {"Physical": 0},
                "KnockbackModifiers": {"Physical": 0.25}
            },
            "StaminaCost": {"Value": 10, "CostType": "Damage"}
        });
        // Facing −z (yaw 0), the attacker in front, then behind.
        let at = [0.0, 64.0, 0.0];
        let front = guard(&g, "Physical", [0.3, 64.0, -1.5], at, 0.0);
        assert_eq!(
            front,
            Guarded {
                damage: 0.0,
                knockback: 0.25,
                blocked: true
            }
        );
        let back = guard(&g, "Physical", [0.0, 64.0, 1.5], at, 0.0);
        assert_eq!(
            back,
            Guarded {
                damage: 1.0,
                knockback: 1.0,
                blocked: false
            }
        );
        // A cause it does not name goes through.
        assert!(!guard(&g, "Fall", [0.0, 64.0, -1.5], at, 0.0).blocked);
        // Any damage modifier blocks, the cause's or 1.
        let plain = serde_json::json!({"DamageModifiers": {"Fire": 0.5}});
        let b = guard(&plain, "Physical", [0.0, 64.0, 1.5], at, 0.0);
        assert!(b.blocked && b.damage == 1.0);
        assert_eq!(guard_stamina(&g, 24.5, 100.0), Some(2.45));
        let pct = serde_json::json!({"StaminaCost": {}});
        assert_eq!(guard_stamina(&pct, 8.0, 100.0), Some(2.0));
        // The guard's blocked effects take the place of the step's.
        let step = HitEffects::parse(&serde_json::json!({
            "WorldSoundEventId": "Bite", "WorldParticles": [{"SystemId": "Blood"}],
            "Knockback": {"Force": 1}
        }));
        let fx = HitEffects::blocked(
            Some(&step),
            &HitEffects::parse(&serde_json::json!({"WorldSoundEventId": "Clang"})),
        );
        assert_eq!(fx.world_sound.as_deref(), Some("Clang"));
        assert_eq!(fx.world_particles, step.world_particles);
        assert!(fx.knockback.is_some());
    }

    #[test]
    fn knockback_directions() {
        let k = |v: Value| Knockback::parse(&v).unwrap();
        // Along the line from the target to the attacker, plus the
        // offset turned by the attacker's yaw.
        let d = k(serde_json::json!({"Force": 2, "RelativeZ": -1, "VelocityY": 3}));
        assert!(close(
            d.vector([0.0, 0.0, 0.0], 0.0, [0.0, 0.0, 2.0]),
            [0.0, 3.0, -4.0]
        ));
        // Standing in the same place: along the attacker's look.
        let yaw = std::f64::consts::FRAC_PI_2 as f32;
        let v = d.vector([1.0, 0.0, 1.0], yaw, [1.0, 0.0, 1.0]);
        assert!((v[0] + 4.0).abs() < 1e-6 && v[2].abs() < 1e-6, "{v:?}");
        // Away from the attacker, turned.
        let p = k(serde_json::json!({"Type": "Point", "Force": 1, "RotateY": 90}));
        let v = p.vector([0.0, 0.0, 0.0], 0.0, [0.0, 0.0, 2.0]);
        assert!((v[0] - 1.0).abs() < 1e-6 && v[2].abs() < 1e-6, "{v:?}");
        // A fixed direction, of unit length, turned by the yaw.
        let f = k(serde_json::json!({"Type": "Force", "Force": 5, "Direction": {"Z": -2}}));
        let v = f.vector([0.0, 0.0, 0.0], yaw, [9.0, 9.0, 9.0]);
        assert!(
            (v[0] + 5.0).abs() < 1e-6 && v[1] == 0.0 && v[2].abs() < 1e-6,
            "{v:?}"
        );
        assert!(Knockback::parse(&serde_json::json!({"Type": "Nope"})).is_none());
    }

    #[test]
    fn resistances_and_enhancements() {
        let book = Book::parse(
            "C Physical {\"DurabilityLoss\":true}\n\
             C Slash {\"Inherits\":\"Physical\",\"DamageTextColor\":\"#ff0000\"}\n\
             C Cut {\"Inherits\":\"Slash\"}\n\
             C Command {\"BypassResistances\":true}\n\
             T OnHit 7\n",
        );
        assert_eq!(book.tag("OnHit"), Some(7));
        assert_eq!(book.text_color("Cut").as_deref(), Some("#ff0000"));
        assert_eq!(book.text_color("Physical"), None);
        assert!(book.is_or_inherits("Cut", "Physical") && !book.is_or_inherits("Physical", "Cut"));
        let percent = |a: f32| proto::ResistanceModifier {
            calculation_type: proto::ResistanceCalculationType::PERCENT,
            amount: a,
        };
        let armor = proto::ItemArmor {
            base_damage_resistance: 1.0,
            damage_resistance: Some(vec![
                ("Physical".into(), vec![percent(0.5)]),
                ("Slash".into(), vec![percent(0.1)]),
            ]),
            ..Default::default()
        };
        let piece = |broken| Piece {
            armor: &armor,
            broken,
        };
        let none = std::iter::empty();
        // (21 - 1) * 0.9, then its parent's: (18 - 1) * 0.5.
        let a = resisted(&book, "Slash", 21.0, &[piece(false)], true, 0.75, none);
        assert!((a - 8.5).abs() < 1e-5, "{a}");
        // No entry of its own: untouched; bypassing: untouched.
        assert_eq!(
            resisted(
                &book,
                "Cut",
                21.0,
                &[piece(false)],
                true,
                0.75,
                std::iter::empty()
            ),
            21.0
        );
        assert_eq!(
            resisted(
                &book,
                "Command",
                21.0,
                &[piece(false)],
                true,
                0.75,
                std::iter::empty()
            ),
            21.0
        );
        // A broken piece keeps a quarter of what it gives.
        let a = resisted(
            &book,
            "Physical",
            21.0,
            &[piece(true)],
            true,
            0.75,
            std::iter::empty(),
        );
        assert!((a - (21.0 - 0.25) * (1.0 - 0.125)).abs() < 1e-5, "{a}");
        // Effects add to the armor's.
        let weak = crate::effects::Resistance {
            cause: "Physical".into(),
            flat: Some(false),
            amount: -1.0,
        };
        let a = resisted(
            &book,
            "Physical",
            10.0,
            &[],
            true,
            0.75,
            [&weak].into_iter(),
        );
        assert_eq!(a, 20.0);
        let a = dealt(&book, "Cut", 10.0, [&weak].into_iter());
        assert_eq!(a, 0.0);
        let enhanced = proto::ItemArmor {
            damage_enhancement: Some(vec![(
                "Physical".into(),
                vec![proto::Modifier {
                    calculation_type: proto::CalculationType::ADDITIVE,
                    amount: 2.0,
                    ..Default::default()
                }],
            )]),
            damage_class_enhancement: Some(vec![(
                "light".into(),
                vec![proto::Modifier {
                    calculation_type: proto::CalculationType::MULTIPLICATIVE,
                    amount: 0.5,
                    ..Default::default()
                }],
            )]),
            ..Default::default()
        };
        assert_eq!(
            enhancement(&[&enhanced], &["Physical"], "Light"),
            (2.0, 1.5)
        );
        assert_eq!(enhancement(&[&enhanced], &["Fire"], "Charged"), (0.0, 1.0));
    }

    #[test]
    fn rounding_is_half_up() {
        assert_eq!(rounded(7.4), 7.0);
        assert_eq!(rounded(7.5), 8.0);
        assert_eq!(rounded(-0.5), 0.0);
        assert_eq!(rounded(KILL), i32::MAX as f32);
    }

    #[test]
    fn falls() {
        assert_eq!(fall_damage(20.0, 100.0, false), 0);
        // (0.58 * 4)² + 10 = 15.38… percent of 100.
        assert_eq!(fall_damage(25.0, 100.0, false), 15);
        assert_eq!(fall_damage(25.0, 100.0, true), 0);
        assert_eq!(fall_damage(30.0, 100.0, false), 37);
        assert_eq!(fall_damage(30.0, 100.0, true), 24);
    }

    #[test]
    fn a_landing_after_a_fall_hurts_the_next_tick() {
        let air = proto::MovementStates::default();
        let ground = proto::MovementStates {
            on_ground: true,
            ..Default::default()
        };
        let mut f = Fall::default();
        f.placed(100.0);
        assert_eq!(f.distance, 0.0);
        f.report(Some(&air), Some(-30.0), Some(90.0));
        assert!(f.tick(100.0, true).is_empty());
        assert_eq!(f.distance, 10.0);
        f.report(Some(&ground), None, None);
        assert_eq!(f.tick(100.0, true), vec![fall_damage(30.0, 100.0, false)]);
        assert_eq!(f.distance, 0.0);
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(10.0), "10");
        assert_eq!(percent(12.5), "12.5");
        assert_eq!(percent(33.3333), "33.33");
    }

    #[test]
    fn causes_and_messages() {
        let b = Book::parse(
            "C Fall {\"Inherits\":\"Environment\",\"DeathMessageKey\":\"server.general.deathCause.fall\"}\n\
             C Environment {\"DurabilityLoss\":true,\"BypassResistances\":true}\n\
             L Configured 50 10\n",
        );
        assert_eq!(b.death.mode, LossMode::Configured);
        let d = Damage::new(Source::None, "Fall", 10.0);
        let m = d.death_message(&b, |_| None).into_inner();
        assert_eq!(
            m.message_id.as_deref(),
            Some("server.general.deathCause.fall")
        );
        let k = Damage::new(
            Source::Command {
                sender: "P".into(),
                command: "kill".into(),
            },
            "Command",
            KILL,
        );
        assert_eq!(
            msg_json(&k.death_message(&b, |_| None).into_inner()),
            "{\"MessageId\": \"server.general.killedByCommand\", \"Params\": {\"commandName\": \"kill\", \"displayName\": \"P\"}}"
        );
    }

    #[test]
    fn breathing_follows_what_is_at_the_eyes() {
        let mut b = Breath::default();
        assert_eq!(b.hit(), None);
        // Under water: out of air, drowning.
        b.check(false, 2, false);
        assert!(b.suffocating);
        assert_eq!(b.hit(), Some(("Drowning", 10.0)));
        // Inside stone: suffocation.
        b.check(true, 0, false);
        assert_eq!(b.hit(), Some(("Suffocation", 20.0)));
        // Nothing changed: a game mode change alone is not seen ...
        b.check(true, 0, true);
        assert!(b.suffocating);
        // ... unless it asks to look again.
        b.recheck = true;
        b.check(true, 0, true);
        assert!(!b.suffocating && !b.recheck);
        b.check(false, 0, false);
        assert_eq!(b.hit(), None);
    }

    #[test]
    fn the_void() {
        assert_eq!(void_at(0.0), Void::Safe);
        assert_eq!(void_at(-0.001), Void::Hurt(50.0));
        assert_eq!(void_at(-32.0), Void::Hurt(50.0));
        assert_eq!(void_at(-32.5), Void::Kill);
        assert_eq!(void_at(f64::NAN), Void::Hurt(50.0));
    }
}
