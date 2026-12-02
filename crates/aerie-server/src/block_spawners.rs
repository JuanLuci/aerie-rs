//! Block spawners: a cell that names a table of blocks
//! (`Server/Item/Block/Spawners/<id>.json` in the assets) and becomes one
//! of them when its chunk comes into the world. Prefabs place them (spec
//! 40); the pick and the turn depend only on the cell's position, the
//! world seed and, for some entries, the spawner's own turn, so a world
//! made twice gets the same blocks.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::worldgen::java::{mix, mix4, unit};

const DIR: &str = "Server/Item/Block/Spawners/";

/// What the world seed is offset by for these draws.
const SEED_OFFSET: i64 = -1_699_164_769;

/// How a picked block is turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turning {
    /// Not at all.
    Fixed,
    /// A quarter turn drawn from the position.
    Drawn,
    /// As the spawner was turned (the default).
    Kept,
}

/// One block a table can give.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The block's name (`Empty` for nothing).
    pub block: String,
    pub turning: Turning,
    pub weight: f64,
    /// The drop list its container is filled from (spec 21), if any.
    pub droplist: Option<String>,
}

/// The tables by id.
#[derive(Default)]
pub struct Tables {
    tables: HashMap<String, Vec<Entry>>,
}

/// How a block may be turned, as far as quarter turns about the vertical
/// go: what a wanted yaw (0..4) becomes for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variants {
    /// Never turned.
    None,
    /// Two looks: facing along x or along z.
    Wall,
    /// Turned upside down only (any wanted yaw is dropped).
    Flip,
    /// Any yaw.
    Yaw,
}

impl Variants {
    /// From the block type's variant rotation in the registry the server
    /// sends (`None`, `Wall`, `UpDown`, `Pipe`, `DoublePipe`, `NESW`,
    /// `UpDownNESW`, `All` as 0..=7).
    pub fn from_registry(v: i32) -> Variants {
        match v {
            0 => Variants::None,
            1 => Variants::Wall,
            2..=4 => Variants::Flip,
            _ => Variants::Yaw,
        }
    }

    /// The rotation index a block gets when turned to `yaw`.
    fn turned(self, yaw: u8) -> u8 {
        match self {
            Variants::None | Variants::Flip => 0,
            Variants::Wall => yaw & 1,
            Variants::Yaw => yaw & 3,
        }
    }
}

fn parse_turning(v: &Value) -> Turning {
    match v.as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("none") => Turning::Fixed,
        Some("random") => Turning::Drawn,
        _ => Turning::Kept,
    }
}

fn parse_entries(v: &Value) -> Vec<Entry> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Entry {
                block: e["Name"].as_str()?.to_string(),
                turning: parse_turning(&e["RotationMode"]),
                weight: e["Weight"].as_f64().unwrap_or(0.0),
                droplist: e["Components"]["Components"]["ItemContainerBlock"]["Droplist"]
                    .as_str()
                    .map(str::to_string),
            })
        })
        .collect()
}

impl Tables {
    /// Every table in the assets.
    pub fn open(assets: &Path) -> Result<Tables> {
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(assets)?))?;
        let mut raw: HashMap<String, Value> = HashMap::new();
        for i in 0..zip.len() {
            // Names from the central directory; only the tables are opened.
            if !zip.name_for_index(i).is_some_and(|n| n.starts_with(DIR)) {
                continue;
            }
            let mut f = zip.by_index(i)?;
            let Some(id) = f
                .name()
                .strip_prefix(DIR)
                .and_then(|n| n.strip_suffix(".json"))
                .filter(|n| !n.contains('/'))
                .map(str::to_string)
            else {
                continue;
            };
            let mut b = Vec::new();
            f.read_to_end(&mut b)?;
            match crate::worldgen::load::parse_lenient(&b) {
                Ok(v) => {
                    raw.insert(id, v);
                }
                Err(e) => tracing::warn!("block spawners: {id}: {e:#}"),
            }
        }
        let mut tables = HashMap::new();
        for id in raw.keys() {
            // A table without entries of its own takes its parent's.
            let mut at = id.as_str();
            let mut entries = Vec::new();
            for _ in 0..16 {
                let Some(v) = raw.get(at) else { break };
                if v.get("Entries").is_some() {
                    entries = parse_entries(&v["Entries"]);
                    break;
                }
                match v["Parent"].as_str() {
                    Some(p) => at = p,
                    None => break,
                }
            }
            tables.insert(id.clone(), entries);
        }
        Ok(Tables { tables })
    }

    /// The entry table `id` gives at (x, y, z) in a world of `seed`
    /// (`None` for an unknown table or one without entries).
    pub fn pick(&self, id: &str, at: [i32; 3], seed: i64) -> Option<&Entry> {
        let entries = self.tables.get(id)?;
        if entries.len() <= 1 {
            return entries.first();
        }
        let r = unit(mix(mix4(
            at[0] as i64,
            at[1] as i64,
            at[2] as i64,
            seed.wrapping_add(SEED_OFFSET),
        )));
        let sum: f64 = entries.iter().map(|e| e.weight).sum();
        let mut left = r.min(0.99999) * sum;
        entries.iter().find(|e| {
            left -= e.weight;
            left <= 9.99999999995449e-6
        })
    }

    /// What the spawner at `at` of table `id` becomes: the block's name
    /// and rotation index, and the entry's block entity. `spawner` is the
    /// spawner cell's own rotation index; `variants` tells how a block can
    /// be turned.
    pub fn resolve(
        &self,
        id: &str,
        at: [i32; 3],
        seed: i64,
        spawner: u8,
        variants: impl Fn(&str) -> Variants,
    ) -> Option<(&Entry, u8)> {
        let e = self.pick(id, at, seed)?;
        let rotation = match e.turning {
            Turning::Fixed => 0,
            Turning::Drawn => {
                let v = variants(&e.block);
                if v == Variants::None {
                    0
                } else {
                    let h = mix(mix4(
                        at[0] as i64,
                        at[1] as i64,
                        at[2] as i64,
                        seed.wrapping_add(SEED_OFFSET),
                    )) as i32;
                    v.turned(((h & 0xFFFF) % 4) as u8)
                }
            }
            Turning::Kept => variants(&e.block).turned(spawner % 4),
        };
        Some((e, rotation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(json: &str) -> Tables {
        let v: Value = serde_json::from_str(json).unwrap();
        let mut t = Tables::default();
        t.tables.insert("t".into(), parse_entries(&v["Entries"]));
        t
    }

    #[test]
    fn one_entry_is_always_picked_and_keeps_the_spawner_turn() {
        let t = tables(r#"{"Entries":[{"Name":"Chest","Weight":100}]}"#);
        for x in 0..20 {
            let (e, r) = t
                .resolve("t", [x, 60, -x], 5, 2, |_| Variants::Yaw)
                .unwrap();
            assert_eq!((e.block.as_str(), r), ("Chest", 2));
        }
        let (_, r) = t.resolve("t", [0, 0, 0], 5, 3, |_| Variants::Wall).unwrap();
        assert_eq!(r, 1);
        let (_, r) = t.resolve("t", [0, 0, 0], 5, 3, |_| Variants::None).unwrap();
        assert_eq!(r, 0);
        assert!(
            t.resolve("u", [0, 0, 0], 5, 3, |_| Variants::None)
                .is_none()
        );
    }

    #[test]
    fn a_chest_entry_keeps_its_drop_list() {
        let t = tables(
            r#"{"Entries":[{"Name":"Chest","Weight":100,"Components":{"Components":{"ItemContainerBlock":{"Droplist":"Loot_A","StayOpenWhenEmpty":true}}}}]}"#,
        );
        let (e, _) = t.resolve("t", [0, 0, 0], 5, 0, |_| Variants::None).unwrap();
        assert_eq!(e.droplist.as_deref(), Some("Loot_A"));
        let t = tables(r#"{"Entries":[{"Name":"Rock","Weight":1}]}"#);
        let (e, _) = t.resolve("t", [0, 0, 0], 5, 0, |_| Variants::None).unwrap();
        assert_eq!(e.droplist, None);
    }

    #[test]
    fn weights_share_out_the_picks() {
        let t = tables(
            r#"{"Entries":[{"Name":"A","Weight":100},{"Name":"Empty","Weight":100,"RotationMode":"Random"}]}"#,
        );
        let mut n = 0;
        let mut turns = [0; 4];
        for x in 0..400 {
            let (e, r) = t
                .resolve("t", [x, 70, 3 * x], 1796049298795, 0, |_| Variants::Yaw)
                .unwrap();
            if e.block == "A" {
                n += 1;
            } else {
                turns[r as usize] += 1;
            }
        }
        assert!((150..250).contains(&n), "{n}");
        assert!(turns.iter().all(|&c| c > 20), "{turns:?}");
    }
}
