//! What the living world needs of the blocks beyond the client's block
//! registry (random block ticks and farming, spec 50), as text lines for the
//! start-up cache:
//!
//! - `R key <json>`: the block's random tick procedure, resolved down its
//!   parent chain (one line of JSON);
//! - `RT key target…`: for a procedure that spreads, the blocks carrying the
//!   tag it spreads to;
//! - `F key <json>`: the block's farming settings, resolved;
//! - `E key component…`: the block's block-entity components (`TilledSoil`,
//!   `FarmingBlock`);
//! - `M name <json>`: a growth modifier (`Farming/Modifiers`);
//! - `MT tag block…`: for a tag a prefab farming stage may replace
//!   (`ReplaceMaskTags`), the blocks carrying it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::Result;
use crate::ctx::Ctx;
use crate::values::Get;

/// The growth modifiers.
pub const MODIFIERS: &str = "Farming/Modifiers";

fn line(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

pub fn table(ctx: &Ctx) -> Result<String> {
    let mut out = String::new();
    let blocks = ctx.store(super::blocks::PATH)?;
    let items = ctx.store(super::blocks::ITEMS)?;
    let mut keys: Vec<&String> = blocks.own.keys().collect();
    keys.sort();
    // Tags spread procedures name, then the blocks that carry each.
    let mut wanted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut procedures = Vec::new();
    // Tags prefab farming stages may replace.
    let mut masks: BTreeSet<String> = BTreeSet::new();
    for k in &keys {
        if k.contains(char::is_whitespace) {
            continue;
        }
        let a = blocks.resolved(k, "BlockType");
        if let Some(p) = a.obj("RandomTickProcedure").filter(|p| p.is_object()) {
            if let Some(tag) = p.str_at("AllowedTag") {
                wanted.entry(tag).or_default();
            }
            procedures.push(((*k).clone(), p.clone()));
        }
        if let Some(f) = a.obj("Farming").filter(|f| f.is_object()) {
            out += &format!("F {k} {}\n", line(f));
            for st in f
                .obj("Stages")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|m| m.values())
                .filter_map(Value::as_array)
                .flatten()
            {
                for t in st
                    .get("ReplaceMaskTags")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    masks.insert(t.to_owned());
                    wanted.entry(t.to_owned()).or_default();
                }
            }
        }
        let comps: Vec<&String> = a
            .obj("BlockEntity")
            .and_then(|e| e.obj("Components"))
            .and_then(Value::as_object)
            .map(|m| {
                m.keys()
                    .filter(|c| !c.contains(char::is_whitespace))
                    .collect()
            })
            .unwrap_or_default();
        if !comps.is_empty() {
            let names: Vec<&str> = comps.iter().map(|s| s.as_str()).collect();
            out += &format!("E {k} {}\n", names.join(" "));
        }
    }
    if !wanted.is_empty() {
        for k in &keys {
            if k.contains(char::is_whitespace) {
                continue;
            }
            for t in super::blocks::tag_names(&blocks, &items, k) {
                if let Some(set) = wanted.get_mut(&t) {
                    set.insert((*k).clone());
                }
            }
        }
    }
    for (k, p) in procedures {
        out += &format!("R {k} {}\n", line(&p));
        if let Some(set) = p.str_at("AllowedTag").and_then(|t| wanted.get(&t)) {
            let list: Vec<&str> = set.iter().map(String::as_str).collect();
            out += &format!("RT {k} {}\n", list.join(" "));
        }
    }
    for t in &masks {
        if let Some(set) = wanted.get(t)
            && !t.contains(char::is_whitespace)
        {
            let list: Vec<&str> = set.iter().map(String::as_str).collect();
            out += &format!("MT {t} {}\n", list.join(" "));
        }
    }
    if let Ok(mods) = ctx.store(MODIFIERS) {
        let mut names: Vec<&String> = mods.own.keys().collect();
        names.sort();
        for n in names {
            if n.contains(char::is_whitespace) {
                continue;
            }
            let a = mods.resolved(n, "GrowthModifierAsset");
            out += &format!("M {n} {}\n", line(&a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the game's assets at hand (`AERIE_ASSETS`), the table holds
    /// grass spreading, crops and tilled soil.
    #[test]
    fn grass_crops_and_soil_are_in_the_table() {
        let Some(zip) = std::env::var_os("AERIE_ASSETS") else {
            return;
        };
        let ctx = Ctx::new(crate::pack::Pack::open(std::path::Path::new(&zip)).unwrap());
        let t = table(&ctx).unwrap();
        if std::env::var_os("AERIE_PRINT").is_some() {
            println!("{t}");
        }
        assert!(t.lines().any(|l| l.starts_with("R Soil_Grass ")));
        assert!(
            t.lines()
                .any(|l| l.starts_with("RT Soil_Grass ") && l.contains(" Soil_Dirt"))
        );
        assert!(
            t.lines()
                .any(|l| l.starts_with("F Plant_Crop_Wheat_Block "))
        );
        assert!(
            t.lines()
                .any(|l| l.starts_with("E Soil_Dirt_Tilled ") && l.contains("TilledSoil"))
        );
        assert!(t.lines().any(|l| l.starts_with("M Water ")));
    }
}
