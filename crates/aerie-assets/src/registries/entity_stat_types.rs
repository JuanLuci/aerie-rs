//! `UpdateEntityStatTypes` (72) from `Server/Entity/Stats` (spec 07).
//!
//! Built-in entry at index 0: `Unknown` (all zero, reset to initial value).
//!
//! | JSON | Packet | Default |
//! | --- | --- | --- |
//! | file name | `id` | |
//! | `InitialValue` | `value` | 0 |
//! | `Min`, `Max` | `min`, `max` | 0 |
//! | `MinValueEffects`, `MaxValueEffects` | same, see below | absent |
//! | `ResetType` (enum name) | `reset_behavior` | `InitialValue` |
//! | `HideFromTooltip` | `hide_from_tooltip` | `false` |
//!
//! Effects: `SoundEventId` → `sound_event_index` (index in SoundEvents, 0 when
//! absent), `TriggerAtZero` → `trigger_at_zero`, `Particles` → `particles`
//! (left out when empty).

use aerie_protocol::proto::{
    EntityStatEffects, EntityStatResetBehavior, EntityStatType, UpdateEntityStatTypes,
};
use serde_json::Value;

use super::{model_particles, sound_events};
use crate::Result;
use crate::ctx::{Ctx, enum_or};
use crate::values::Get;

pub const PATH: &str = "Entity/Stats";
pub const BUILTIN: &[&str] = &["Unknown"];

fn effects(ctx: &Ctx, v: &Value) -> Result<EntityStatEffects> {
    let particles = model_particles::list(ctx, v.get("Particles"))?;
    Ok(EntityStatEffects {
        trigger_at_zero: v.bool_or("TriggerAtZero", false),
        sound_event_index: sound_events::index(ctx, v.str_at("SoundEventId").as_deref())?,
        particles: (!particles.is_empty()).then_some(particles),
    })
}

fn entry(ctx: &Ctx, id: &str, a: &Value) -> Result<EntityStatType> {
    Ok(EntityStatType {
        id: Some(id.to_owned()),
        value: a.f32_or("InitialValue", 0.0),
        min: a.f32_or("Min", 0.0),
        max: a.f32_or("Max", 0.0),
        min_value_effects: a
            .obj("MinValueEffects")
            .map(|v| effects(ctx, v))
            .transpose()?,
        max_value_effects: a
            .obj("MaxValueEffects")
            .map(|v| effects(ctx, v))
            .transpose()?,
        reset_behavior: enum_or(
            a,
            "ResetType",
            EntityStatResetBehavior::from_name,
            EntityStatResetBehavior::INITIAL_VALUE,
        ),
        hide_from_tooltip: a.bool_or("HideFromTooltip", false),
    })
}

pub fn build(ctx: &Ctx) -> Result<UpdateEntityStatTypes> {
    let store = ctx.store(PATH)?;
    let order = ctx.order(PATH, BUILTIN)?;
    let mut map = Vec::new();
    for (i, k) in order.iter().enumerate() {
        let e = if k == "Unknown" {
            EntityStatType {
                id: Some(k.clone()),
                reset_behavior: EntityStatResetBehavior::INITIAL_VALUE,
                ..Default::default()
            }
        } else {
            entry(ctx, k, &store.assets[k])?
        };
        map.push((i as i32, e));
    }
    Ok(UpdateEntityStatTypes {
        r#type: super::INIT,
        max_id: order.len() as i32,
        types: Some(map),
    })
}

/// A camera effect's shake (its index) and how a hit's share of the
/// health becomes its intensity, as JSON; `None` without a shake.
fn shake(ctx: &Ctx, name: &str) -> Result<Option<Value>> {
    let Ok(effects) = ctx.store("Camera/CameraEffect") else {
        return Ok(None);
    };
    let Some(e) = effects.assets.get(name) else {
        return Ok(None);
    };
    let Some(shake) = e.str_at("CameraShake") else {
        return Ok(None);
    };
    let i = ctx.index_or(super::camera_shake::PATH, &[], Some(&shake), i32::MIN)?;
    if i == i32::MIN {
        return Ok(None);
    }
    let intensity = e.obj("Intensity");
    let modifier = intensity.and_then(|x| x.obj("Modifier"));
    Ok(Some(serde_json::json!({
        "Shake": i,
        "Mode": intensity.and_then(|x| x.str_at("AccumulationMode")),
        "Input": modifier.and_then(|x| x.get("Input")).cloned(),
        "Output": modifier.and_then(|x| x.get("Output")).cloned(),
    })))
}

/// What the server needs to run stats (spec 17), as text lines for the
/// start-up cache: per stat `S index key initial min max shared reset
/// ignoreInvulnerability` (reset: 0 initial value, 1 max value), and per
/// `Regenerating` entry, in order, `R index interval amount percentage
/// clampAtZero <json>`, the JSON holding the entry's `Conditions` and
/// `Modifiers` as written; and `D stat value` for the gameplay config's
/// `Plugin.Stamina.SprintRegenDelay` (the stat set when a sprint ends).
/// For damage (spec 39): `L` the death losses, `K cause shake` the camera
/// shake of a cause, `E effect shake` every camera effect with a shake (a
/// damage step may name one), `T tag index` the reticle events' tags, and
/// `C cause json` the causes.
pub fn table(ctx: &Ctx) -> Result<String> {
    let store = ctx.store(PATH)?;
    let order = ctx.order(PATH, BUILTIN)?;
    let mut out = String::new();
    for (i, k) in order.iter().enumerate() {
        let nul = Value::Null;
        let a = store.assets.get(k).unwrap_or(&nul);
        out += &format!(
            "S {i} {k} {} {} {} {} {} {}\n",
            a.f64_or("InitialValue", 0.0),
            a.f64_or("Min", 0.0),
            a.f64_or("Max", 0.0),
            a.bool_or("Shared", false) as u8,
            (a.str_at("ResetType").as_deref() == Some("MaxValue")) as u8,
            a.bool_or("IgnoreInvulnerability", false) as u8,
        );
        // Interactions run when the stat reaches its minimum or maximum.
        for (side, key) in [("min", "MinValueEffects"), ("max", "MaxValueEffects")] {
            if let Some(fx) = a.obj(key)
                && fx.get("Interactions").is_some()
            {
                out += &format!(
                    "V {i} {side} {}\n",
                    fx.bool_or("TriggerAtZero", false) as u8
                );
            }
        }
        for r in a
            .get("Regenerating")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let extra = serde_json::json!({
                "Conditions": r.get("Conditions").cloned().unwrap_or(Value::Null),
                "Modifiers": r.get("Modifiers").cloned().unwrap_or(Value::Null),
            });
            out += &format!(
                "R {i} {} {} {} {} {}\n",
                r.f64_or("Interval", 0.0),
                r.f64_or("Amount", 0.0),
                (r.str_at("RegenType").as_deref() == Some("Percentage")) as u8,
                r.bool_or("ClampAtZero", false) as u8,
                extra,
            );
        }
    }
    if let Ok(gameplay) = ctx.store("GameplayConfigs") {
        let d = gameplay.resolved("Default", "GameplayConfig");
        if let Some(s) = d
            .obj("Plugin")
            .and_then(|p| p.obj("Stamina"))
            .and_then(|s| s.obj("SprintRegenDelay"))
            && let Some(stat) = s.str_at("EntityStatId")
        {
            out += &format!("D {stat} {}\n", s.f64_or("Value", 0.0));
        }
        // What a player loses when it dies (spec 39).
        if let Some(death) = d.obj("Death") {
            out += &format!(
                "L {} {} {}\n",
                death
                    .str_at("ItemsLossMode")
                    .unwrap_or_else(|| "None".into()),
                death.f64_or("ItemsAmountLossPercentage", 10.0),
                death.f64_or("ItemsDurabilityLossPercentage", 10.0),
            );
        }
        // The camera shake a hit of a cause gives a player (spec 39).
        if let Some(Value::Object(m)) = d.obj("CameraEffects").and_then(|c| c.obj("DamageEffects"))
        {
            for (cause, effect) in m {
                if let Some(o) = effect
                    .as_str()
                    .map(|n| shake(ctx, n))
                    .transpose()?
                    .flatten()
                {
                    out += &format!("K {cause} {o}\n");
                }
            }
        }
    }
    // The camera effects a damage step may name instead (spec 39).
    if let Ok(effects) = ctx.store("Camera/CameraEffect") {
        let mut names: Vec<&String> = effects.assets.keys().collect();
        names.sort();
        for name in names {
            if let Some(o) = shake(ctx, name)? {
                out += &format!("E {name} {o}\n");
            }
        }
    }
    // The tag indexes of the reticle events a hit sends its attacker.
    for t in ["OnHit", "OnKill"] {
        out += &format!("T {t} {}\n", ctx.tag(t));
    }
    out += &damage_causes(ctx);
    Ok(out)
}

/// The damage causes (`Server/Entity/Damage`), one `C KEY JSON` line each:
/// the cause's own flags (they do not pass down to children) and the death
/// message key, which does (spec 39).
fn damage_causes(ctx: &Ctx) -> String {
    let Ok(store) = ctx.store("Entity/Damage") else {
        return String::new();
    };
    let mut out = String::new();
    for (k, own) in &store.own {
        let mut o = serde_json::Map::new();
        for f in [
            "Inherits",
            "DurabilityLoss",
            "StaminaLoss",
            "BypassResistances",
            "DamageTextColor",
            "AnimationId",
            "DeathAnimationId",
        ] {
            if let Some(v) = own.get(f).filter(|v| !v.is_null()) {
                o.insert(f.into(), v.clone());
            }
        }
        let mut at = Some(k);
        let mut depth = 0;
        while let Some(key) = at {
            if let Some(m) = store.own.get(key).and_then(|a| a.get("DeathMessageKey")) {
                o.insert("DeathMessageKey".into(), m.clone());
                break;
            }
            depth += 1;
            at = store.parents.get(key).filter(|_| depth < 32);
        }
        out += &format!("C {k} {}\n", Value::Object(o));
    }
    out
}
