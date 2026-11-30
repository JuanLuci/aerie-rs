//! Prefabs: block structures stored as files in the assets
//! (`Server/Prefabs/**.prefab.json`), named by dotted keys, turned by
//! quarter turns and pasted into a chunk.
//!
//! A key names one file (`Trees.Oak.Stage_4.Oak_Stage4_001`) or, ending in
//! `.*`, every file under a folder. A folder's files come in the order the
//! official server lists them from the assets archive: within each folder,
//! the reverse of the order its entries first appear in the archive,
//! folders walked depth first.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::blocks::{Cell, Chunk, block_id, fluid_id};
use super::zones::HEIGHT;

pub const PREFAB_DIR: &str = "Server/Prefabs/";
const SUFFIX: &str = ".prefab.json";

/// A quarter turn about the vertical axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn(pub u8);

impl Turn {
    pub fn x(self, x: i32, z: i32) -> i32 {
        match self.0 & 3 {
            0 => x,
            1 => z,
            2 => -x,
            _ => -z,
        }
    }

    pub fn z(self, x: i32, z: i32) -> i32 {
        match self.0 & 3 {
            0 => z,
            1 => -x,
            2 => -z,
            _ => x,
        }
    }

    pub fn add(self, o: Turn) -> Turn {
        Turn((self.0 + o.0) & 3)
    }

    /// A block's rotation (yaw + 4 pitch + 16 roll) turned with the prefab.
    pub fn block(self, rotation: u8) -> u8 {
        if self.0 == 0 {
            return rotation;
        }
        let yaw = (rotation % 4 + self.0) % 4;
        rotation - rotation % 4 + yaw
    }

    pub fn parse(s: &str) -> Result<Turn> {
        Ok(Turn(match s.trim_start_matches("ROTATION_") {
            "0" => 0,
            "90" => 1,
            "180" => 2,
            "270" => 3,
            r => bail!("bad rotation {r}"),
        }))
    }
}

/// One prefab file: cells relative to its anchor.
pub struct Prefab {
    pub name: String,
    /// (x, y, z, cell)
    pub cells: Vec<(i32, i32, i32, Cell)>,
    pub min: [i32; 3],
    pub max: [i32; 3],
    /// Holds blocks that spawn other prefabs (not pasted yet).
    pub spawns: bool,
}

impl Prefab {
    fn parse(name: &str, v: &Value, migrate: &dyn Fn(&str, i32) -> String) -> Result<Prefab> {
        let version = v["version"].as_i64().unwrap_or(-1);
        if version != 8 {
            bail!("prefab version {version}");
        }
        let anchor = [
            v["anchorX"].as_i64().unwrap_or(0) as i32,
            v["anchorY"].as_i64().unwrap_or(0) as i32,
            v["anchorZ"].as_i64().unwrap_or(0) as i32,
        ];
        let id_version = v["blockIdVersion"].as_i64().unwrap_or(8) as i32;
        let mut map: HashMap<(i32, i32, i32), Cell> = HashMap::new();
        let mut order = Vec::new();
        let mut spawns = false;
        let pos = |b: &Value| -> [i32; 3] {
            [
                b["x"].as_i64().unwrap_or(0) as i32 - anchor[0],
                b["y"].as_i64().unwrap_or(0) as i32 - anchor[1],
                b["z"].as_i64().unwrap_or(0) as i32 - anchor[2],
            ]
        };
        for b in v["blocks"].as_array().into_iter().flatten() {
            let p = pos(b);
            let raw = b["name"]
                .as_str()
                .ok_or_else(|| anyhow!("block without name"))?;
            if raw.contains('%') {
                bail!("blocks placed by chance are not supported yet");
            }
            let key = migrate(raw, id_version);
            let cell = Cell {
                block: block_id(&key),
                rotation: b["rotation"].as_i64().unwrap_or(0) as u8,
                fluid: 0,
            };
            if b.get("components")
                .is_some_and(|c| c.to_string().contains("PrefabSpawner"))
            {
                spawns = true;
            }
            if map.insert((p[0], p[1], p[2]), cell).is_some() {
                bail!("two blocks in one cell");
            }
            order.push((p[0], p[1], p[2]));
        }
        for f in v["fluids"].as_array().into_iter().flatten() {
            let p = pos(f);
            let k = (p[0], p[1], p[2]);
            let e = map.entry(k).or_insert_with(|| {
                order.push(k);
                Cell::default()
            });
            e.fluid = fluid_id(f["name"].as_str().unwrap_or("Empty"));
        }
        let cells: Vec<(i32, i32, i32, Cell)> =
            order.iter().map(|k| (k.0, k.1, k.2, map[k])).collect();
        let (mut min, mut max) = ([i32::MAX; 3], [i32::MIN; 3]);
        for c in &cells {
            for (i, v) in [c.0, c.1, c.2].into_iter().enumerate() {
                min[i] = min[i].min(v);
                max[i] = max[i].max(v);
            }
        }
        if cells.is_empty() {
            (min, max) = ([0; 3], [0; 3]);
        }
        Ok(Prefab {
            name: name.to_string(),
            cells,
            min,
            max,
            spawns,
        })
    }
}

/// The prefab files of the assets, read on demand.
pub struct Store {
    zip: RefCell<zip::ZipArchive<std::io::BufReader<std::fs::File>>>,
    /// Folder (with trailing `/`) -> children names in listing order.
    tree: HashMap<String, Vec<(String, bool)>>,
    files: HashMap<String, usize>,
    migrations: HashMap<i32, HashMap<String, String>>,
    loaded: RefCell<HashMap<String, Rc<Prefab>>>,
}

impl Store {
    pub fn open(assets: &Path) -> Result<Store> {
        let file = std::fs::File::open(assets)?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
        let mut first: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        let mut seen: std::collections::HashSet<String> = Default::default();
        let mut files = HashMap::new();
        let mut migrations = HashMap::new();
        for i in 0..zip.len() {
            let name = zip.by_index(i)?.name().to_string();
            if let Some(rest) = name.strip_prefix("Server/Item/Block/Migrations/") {
                if let Some(v) = rest
                    .strip_suffix(".json")
                    .and_then(|n| n.parse::<i32>().ok())
                {
                    let mut s = String::new();
                    zip.by_index(i)?.read_to_string(&mut s)?;
                    let j = super::load::parse_lenient(s.as_bytes())?;
                    let m: HashMap<String, String> = j["DirectMigrations"]
                        .as_object()
                        .map(|o| {
                            o.iter()
                                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                                .collect()
                        })
                        .unwrap_or_default();
                    migrations.insert(v, m);
                }
            }
            let Some(rel) = name.strip_prefix(PREFAB_DIR) else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            files.insert(rel.trim_end_matches('/').to_string(), i);
            // Every folder on the way, then the entry, in first appearance.
            let parts: Vec<&str> = rel.trim_end_matches('/').split('/').collect();
            let mut dir = String::new();
            for (k, p) in parts.iter().enumerate() {
                let is_dir = k + 1 < parts.len() || rel.ends_with('/');
                let full = format!("{dir}{p}");
                if seen.insert(full.clone()) {
                    first
                        .entry(dir.clone())
                        .or_default()
                        .push((p.to_string(), is_dir));
                }
                dir = format!("{full}/");
            }
        }
        let tree = first
            .into_iter()
            .map(|(k, mut v)| {
                v.reverse();
                (k, v)
            })
            .collect();
        Ok(Store {
            zip: RefCell::new(zip),
            tree,
            files,
            migrations,
            loaded: RefCell::new(HashMap::new()),
        })
    }

    fn migrate(&self, name: &str, from: i32) -> String {
        let mut n = name.to_string();
        let mut v = from;
        while let Some(m) = self.migrations.get(&v) {
            if let Some(to) = m.get(&n) {
                n = to.clone();
            }
            v += 1;
        }
        n
    }

    /// The prefab file paths (under the prefab folder, without suffix) a key
    /// names, in the official order.
    pub fn resolve(&self, key: &str) -> Vec<String> {
        if let Some(dir) = key.strip_suffix(".*") {
            let dir = if dir.is_empty() {
                String::new()
            } else {
                format!("{}/", dir.replace('.', "/"))
            };
            let mut out = Vec::new();
            self.walk(&dir, &mut out);
            return out;
        }
        let p = key.replace('.', "/");
        if self.files.contains_key(&format!("{p}{SUFFIX}")) {
            return vec![p];
        }
        vec![]
    }

    fn walk(&self, dir: &str, out: &mut Vec<String>) {
        for (name, is_dir) in self.tree.get(dir).into_iter().flatten() {
            if *is_dir {
                self.walk(&format!("{dir}{name}/"), out);
            } else if let Some(stem) = name.strip_suffix(SUFFIX) {
                out.push(format!("{dir}{stem}"));
            }
        }
    }

    /// The prefab at a path from [`Store::resolve`].
    pub fn get(&self, path: &str) -> Result<Rc<Prefab>> {
        if let Some(p) = self.loaded.borrow().get(path) {
            return Ok(p.clone());
        }
        let idx = *self
            .files
            .get(&format!("{path}{SUFFIX}"))
            .ok_or_else(|| anyhow!("no prefab {path}"))?;
        let mut s = String::new();
        self.zip
            .borrow_mut()
            .by_index(idx)?
            .read_to_string(&mut s)?;
        let v: Value = serde_json::from_str(s.trim_start_matches('\u{feff}'))
            .with_context(|| path.to_string())?;
        let p = Rc::new(
            Prefab::parse(path, &v, &|n, ver| self.migrate(n, ver))
                .with_context(|| path.to_string())?,
        );
        self.loaded.borrow_mut().insert(path.to_string(), p.clone());
        Ok(p)
    }
}

/// How a prefab is pasted.
pub struct Paste<'a> {
    /// Anchor position in the world.
    pub at: [i32; 3],
    pub turn: Turn,
    /// Write priority (low 5 bits; 32 marks submerged prefabs).
    pub priority: u8,
    /// Follow the ground: each column moves by the ground height there
    /// minus the ground height at the anchor.
    pub fit: bool,
    /// Whether a cell may be replaced: (current, what goes there).
    pub mask: Option<&'a dyn Fn(Cell, Cell) -> bool>,
}

/// Pastes the part of `p` that falls in chunk (cx, cz). `height` gives the
/// ground height of a column.
pub fn paste(
    p: &Prefab,
    how: &Paste,
    cx: i32,
    cz: i32,
    out: &mut Chunk,
    height: &mut dyn FnMut(i32, i32) -> i32,
) {
    let mut origin = how.at;
    if how.fit {
        origin[1] = height(origin[0], origin[2]);
    }
    let (lx0, lz0) = (origin[0] - cx * 32, origin[2] - cz * 32);
    let mut offsets: HashMap<(i32, i32), i32> = HashMap::new();
    for &(x, y, z, cell) in &p.cells {
        let rx = how.turn.x(x, z);
        let rz = how.turn.z(x, z);
        let (bx, bz) = (rx + lx0, rz + lz0);
        if !(0..32).contains(&bx) || !(0..32).contains(&bz) {
            continue;
        }
        let off = if how.fit {
            *offsets
                .entry((rx, rz))
                .or_insert_with(|| height(origin[0] + rx, origin[2] + rz) - origin[1])
        } else {
            0
        };
        let by = y + origin[1] + off;
        if !(0..HEIGHT as i32).contains(&by) {
            continue;
        }
        let (ux, uz) = (bx as usize, bz as usize);
        let put = Cell {
            rotation: how.turn.block(cell.rotation),
            ..cell
        };
        if let Some(m) = how.mask {
            if !m(out.get(ux, by, uz), put) {
                continue;
            }
        }
        out.set_block(ux, by, uz, how.priority, put);
        out.set_fluid(ux, by, uz, how.priority, put.fluid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_turns() {
        let t = Turn(1);
        assert_eq!((t.x(1, 2), t.z(1, 2)), (2, -1));
        assert_eq!((Turn(2).x(1, 2), Turn(2).z(1, 2)), (-1, -2));
        assert_eq!((Turn(3).x(1, 2), Turn(3).z(1, 2)), (-2, 1));
        assert_eq!(Turn(1).block(3), 0);
        assert_eq!(Turn(1).block(16 + 4 + 1), 16 + 4 + 2);
        assert_eq!(Turn(3).add(Turn(2)), Turn(1));
    }
}
