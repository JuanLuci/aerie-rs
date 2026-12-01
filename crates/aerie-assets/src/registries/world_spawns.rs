//! What the server needs to populate the world with creatures (spec 42):
//! the spawn density of each environment, the world spawn rules, the flock
//! sizes they name, and the block sets and fluid tags those rules test the
//! ground with.
//!
//! Text lines for the start-up cache:
//! - `E index name density`: an environment (its registry index, its key,
//!   its `SpawnDensity` down its parent chain, 0 when none);
//! - `S key <json>`: a world spawn rule as its file says it (with its
//!   parent's fields under its own, should it name one);
//! - `F key <json>`: a flock definition;
//! - `B name id id …`: a block set's block indexes;
//! - `T tag id id …`: the fluids carrying a tag that some rule names;
//! - `M key <json>`: a spawn marker (spec 46), with its parent's fields;
//! - `P key <json>`: a spawn suppression.

use std::collections::BTreeSet;
use std::fmt::Write;

use serde_json::Value;

use super::{block_sets, environments, fluids};
use crate::Result;
use crate::ctx::Ctx;

pub const SPAWNS: &str = "NPC/Spawn/World";
pub const FLOCKS: &str = "NPC/Flocks";
pub const MARKERS: &str = "NPC/Spawn/Markers";
pub const SUPPRESSIONS: &str = "NPC/Spawn/Suppression";

pub fn table(ctx: &Ctx) -> Result<String> {
    let mut out = String::new();
    // Environments: index, key and density.
    let envs = ctx.store(environments::PATH)?;
    let order = ctx.order(environments::PATH, environments::BUILTIN)?;
    let idx = ctx.indexes(environments::PATH, environments::BUILTIN)?;
    for (n, k) in order.iter().enumerate() {
        let i = idx.get(&k.to_lowercase()).copied().unwrap_or(n as i32);
        let density = if envs.own.contains_key(k) {
            envs.resolved(k, "Environment")
                .get("SpawnDensity")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let _ = writeln!(out, "E {i} {k} {density}");
    }
    // The rules, and the fluid tags they name.
    let mut tags = BTreeSet::new();
    let spawns = ctx.store(SPAWNS)?;
    for k in spawns.own.keys() {
        let Some(v) = spawns.assets.get(k) else {
            continue;
        };
        for n in v
            .get("NPCs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(t) = n.get("SpawnFluidTag").and_then(Value::as_str) {
                tags.insert(t.to_owned());
            }
        }
        let _ = writeln!(out, "S {k} {v}");
    }
    let flocks = ctx.store(FLOCKS)?;
    for k in flocks.own.keys() {
        if let Some(v) = flocks.assets.get(k) {
            let _ = writeln!(out, "F {k} {v}");
        }
    }
    // Spawn markers and suppressions (spec 46).
    for (path, tag) in [(MARKERS, 'M'), (SUPPRESSIONS, 'P')] {
        let store = ctx.store(path)?;
        for k in store.own.keys() {
            if let Some(v) = store.assets.get(k) {
                let _ = writeln!(out, "{tag} {k} {v}");
            }
        }
    }
    // Block sets, by name.
    for (_, set) in block_sets::build(ctx)?.block_sets.into_iter().flatten() {
        let (Some(name), Some(blocks)) = (set.name, set.blocks) else {
            continue;
        };
        let _ = write!(out, "B {name}");
        for b in blocks {
            let _ = write!(out, " {b}");
        }
        out.push('\n');
    }
    // Fluids by tag.
    let fl = ctx.store(fluids::PATH)?;
    let forder = ctx.order(fluids::PATH, fluids::BUILTIN)?;
    let fidx = ctx.indexes(fluids::PATH, fluids::BUILTIN)?;
    for t in tags {
        let _ = write!(out, "T {t}");
        for (n, k) in forder.iter().enumerate() {
            if !fl.own.contains_key(k) {
                continue;
            }
            if crate::tags::of(&fl, k).expanded.iter().any(|e| *e == t) {
                let i = fidx.get(&k.to_lowercase()).copied().unwrap_or(n as i32);
                let _ = write!(out, " {i}");
            }
        }
        out.push('\n');
    }
    Ok(out)
}
