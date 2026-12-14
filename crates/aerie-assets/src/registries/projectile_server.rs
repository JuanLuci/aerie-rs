//! What the server needs to fly projectiles (spec 44) beyond the
//! projectile configs it sends clients (`projectile_configs`).
//!
//! Text lines for the start-up cache:
//! - `C key <json>`: a projectile config's model (`model`) and that
//!   model's hit box at unit scale in double precision (`box`);
//! - `P key <json>`: a projectile asset of the older kind (`Projectiles`),
//!   every value resolved through its parents with its default: `model`,
//!   `box`, the launch (`vertical`, `horizontal`, `depth`, `pitch_adjust`,
//!   `muzzle`), the flight (`terminal`, `gravity`, `bounciness`,
//!   `impact_slowdown`, `sticks`, `compute_yaw`, `compute_pitch`,
//!   `rotation`, `density`, `water_terminal`, `damping_rotation`,
//!   `rotation_ratio`), the hit (`damage`, `dead_time`, `dead_time_miss`,
//!   `death_effects_on_hit`), the sound event indexes (`hit_sound`,
//!   `miss_sound`, `bounce_sound`, `death_sound`) and the particles as
//!   written (`hit_particles`, `miss_particles`, `bounce_particles`,
//!   `death_particles`), and its explosion (`explosion`, see
//!   [`explosion`]; null when it has none).
//!
//! The models themselves (`models`) are packed as `u32 len, key, u32 len,
//! packet` repeated, as the NPC models are.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{models, projectile_configs, sound_events};
use crate::Result;
use crate::ctx::Ctx;
use crate::values::Get;

/// The folder of the older projectile assets.
pub const PATH: &str = "Projectiles";

fn triple(v: Option<&Value>) -> [f64; 3] {
    match v {
        Some(v) => [v.f64_or("X", 0.0), v.f64_or("Y", 0.0), v.f64_or("Z", 0.0)],
        None => [0.0; 3],
    }
}

/// A model asset's hit box at unit scale, by key in any letter case.
fn model_box(ctx: &Ctx, key: &str) -> Result<Option<(String, [f64; 6])>> {
    let store = ctx.store(models::MODELS)?;
    let Some(k) = store
        .own
        .keys()
        .find(|k| k.eq_ignore_ascii_case(key))
        .cloned()
    else {
        return Ok(None);
    };
    let a = store.resolved(&k, "ModelAsset");
    let b = a.obj("HitBox");
    let (lo, hi) = (
        triple(b.and_then(|b| b.get("Min"))),
        triple(b.and_then(|b| b.get("Max"))),
    );
    Ok(Some((k, [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])))
}

/// An older projectile asset as the server flies it.
fn older(ctx: &Ctx, a: &Value) -> Result<(Value, Option<String>)> {
    let sound = |k: &str| sound_events::index(ctx, a.str_at(k).as_deref());
    let radius = a.f64_or("Radius", 0.0);
    let height = a.f64_or("Height", 0.0);
    let model = match a.str_at("Appearance") {
        Some(m) => model_box(ctx, &m)?,
        None => None,
    };
    // Without a model: a box as wide as its radius, as high as its height.
    let bx = model.as_ref().map_or(
        [
            -radius / 2.0,
            0.0,
            -radius / 2.0,
            radius / 2.0,
            height,
            radius / 2.0,
        ],
        |m| m.1,
    );
    let particles = |k: &str| a.get(k).cloned().unwrap_or(Value::Null);
    let j = json!({
        "model": model.as_ref().map(|m| m.0.clone()),
        "box": bx,
        "vertical": a.f64_or("VerticalCenterShot", 0.0),
        "horizontal": a.f64_or("HorizontalCenterShot", 0.0),
        "depth": a.f64_or("DepthShot", 0.0),
        "pitch_adjust": a.bool_or("PitchAdjustShot", false),
        "muzzle": a.f64_or("MuzzleVelocity", 0.0),
        "terminal": a.f64_or("TerminalVelocity", 0.0),
        "gravity": a.f64_or("Gravity", 0.0),
        "bounciness": a.f64_or("Bounciness", 0.0),
        "impact_slowdown": a.f64_or("ImpactSlowdown", 0.0),
        "sticks": a.bool_or("SticksVertically", false),
        "compute_yaw": a.bool_or("ComputeYaw", true),
        "compute_pitch": a.bool_or("ComputePitch", true),
        "rotation": a.str_at("RotationMode").unwrap_or_else(|| "Velocity".into()),
        "density": a.f64_or("Density", 2000.0),
        "water_terminal": a.f64_or("WaterTerminalVelocityMultiplier", 1.0),
        "damping_rotation": a.f64_or("DampingRotation", 0.0),
        "rotation_ratio": a.f64_or("RotationSpeedVelocityRatio", 2.0),
        "damage": a.i32_or("Damage", 0),
        "dead_time": a.f64_or("DeadTime", 0.0),
        "dead_time_miss": a.f64_or("DeadTimeMiss", 10.0),
        "death_effects_on_hit": a.bool_or("DeathEffectsOnHit", false),
        "hit_sound": sound("HitSoundEventId")?,
        "miss_sound": sound("MissSoundEventId")?,
        "bounce_sound": sound("BounceSoundEventId")?,
        "death_sound": sound("DeathSoundEventId")?,
        "hit_particles": particles("HitParticles"),
        "miss_particles": particles("MissParticles"),
        "bounce_particles": particles("BounceParticles"),
        "death_particles": particles("DeathParticles"),
        "explosion": match a.obj("ExplosionConfig") {
            Some(e) => explosion(ctx, e)?,
            None => Value::Null,
        },
    });
    Ok((j, model.map(|m| m.0)))
}

/// An `ExplosionConfig` (an older projectile's, an `Explode` step's) as
/// the server runs it (spec 44): every value with its default
/// (`damage_entities`, `damage_blocks`, `detonate`, `block_radius`,
/// `block_falloff`, `drop_chance`, `entity_radius`, `entity_damage`,
/// `cause`, `entity_falloff`), the sound as an event index (`sound`), the
/// knockback and the particles as written (`knockback`, `particles`), and
/// the item tool's specs (`tool`: `[{gather, power, quality}]` in order,
/// null without an item tool).
pub fn explosion(ctx: &Ctx, v: &Value) -> Result<Value> {
    let tool = v.obj("ItemTool").map(|t| {
        t.get("Specs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(json!({
                    "gather": s.str_at("GatherType")?,
                    "power": s.f64_or("Power", 0.0),
                    "quality": s.i32_or("Quality", 0),
                }))
            })
            .collect::<Vec<_>>()
    });
    Ok(json!({
        "damage_entities": v.bool_or("DamageEntities", true),
        "damage_blocks": v.bool_or("DamageBlocks", true),
        "detonate": v.bool_or("DetonateExplosiveBlocks", true),
        "block_radius": v.i32_or("BlockDamageRadius", 3),
        "block_falloff": v.f64_or("BlockDamageFalloff", 1.0),
        "drop_chance": v.f64_or("BlockDropChance", 1.0),
        "entity_radius": v.f64_or("EntityDamageRadius", 5.0),
        "entity_damage": v.f64_or("EntityDamage", 50.0),
        "cause": v.str_at("EntityDamageCause").unwrap_or_else(|| "Environment".into()),
        "entity_falloff": v.f64_or("EntityDamageFalloff", 1.0),
        "knockback": v.get("Knockback").cloned().unwrap_or(Value::Null),
        "particles": v.get("Particles").cloned().unwrap_or(Value::Null),
        "sound": sound_events::index(ctx, v.str_at("SoundEventId").as_deref())?,
        "tool": tool,
    }))
}

/// The table and the models it names.
pub fn build(ctx: &Ctx) -> Result<(String, Vec<u8>)> {
    let mut out = String::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let configs = ctx.store(projectile_configs::PATH)?;
    for k in configs.own.keys() {
        let a = configs.resolved(k, "ProjectileConfig");
        let Some(m) = a.str_at("Model") else {
            continue;
        };
        let Some((mk, bx)) = model_box(ctx, &m)? else {
            continue;
        };
        out += &format!("C {k} {}\n", json!({"model": mk, "box": bx}));
        used.insert(mk);
    }
    let assets = ctx.store(PATH)?;
    for k in assets.own.keys() {
        let a = assets.resolved(k, "Projectile");
        let (j, model) = older(ctx, &a)?;
        out += &format!("P {k} {j}\n");
        used.extend(model);
    }
    let mut blob = Vec::new();
    for m in used {
        let Some(unit) = models::model(ctx, &m, None)? else {
            continue;
        };
        let mut bytes = Vec::new();
        aerie_protocol::wire::Wire::encode(&unit, &mut bytes)?;
        blob.extend((m.len() as u32).to_le_bytes());
        blob.extend(m.as_bytes());
        blob.extend((bytes.len() as u32).to_le_bytes());
        blob.extend(bytes);
    }
    Ok((out, blob))
}
