//! Prefabs: block structures stored as files in the assets
//! (`Server/Prefabs/**.prefab.json`), named by dotted keys, turned by
//! quarter turns and pasted into a chunk.
//!
//! A key names one file (`Trees.Oak.Stage_4.Oak_Stage4_001`) or, ending in
//! `.*`, every file under a folder. A folder's files come in the order the
//! official server lists them from the assets archive: within each folder,
//! the reverse of the order its entries first appear in the archive,
//! folders walked depth first.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::blocks::{Cell, Chunk, at, block_id, fluid_id};
use super::java::Lcg;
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

    /// A filler offset (packed x, z, y in 5 bits each) turned with the
    /// prefab.
    pub fn filler(self, f: u16) -> u16 {
        if self.0 & 3 == 0 || f == 0 {
            return f;
        }
        let sign = |n: i32| if n & 16 != 0 { n | -32 } else { n };
        let (x, z, y) = (
            sign(f as i32 & 31),
            sign(f as i32 >> 5 & 31),
            f as i32 >> 10 & 31,
        );
        let (nx, nz) = (self.x(x, z), self.z(x, z));
        ((nx & 31) | (nz & 31) << 5 | y << 10) as u16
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
    /// Prefabs spawned by blocks of this one, in the official order.
    pub children: Vec<Child>,
    /// Cells that name a block-spawner table (by its id), relative to the
    /// anchor like `cells`.
    pub spawners: HashMap<(i32, i32, i32), String>,
    /// The entities it places that the world acts on (spawn markers and
    /// spawn suppressors), relative to the anchor.
    pub entities: Vec<Entity>,
}

/// What an entity of a prefab is, as far as the world cares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityKind {
    /// A spawn marker, by its marker asset's key.
    Marker(String),
    /// A spawn suppressor, by its suppression asset's key.
    Suppression(String),
}

/// An entity of a prefab: what it is, where (relative to the anchor, or
/// in the world once placed) and its yaw (radians).
#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    pub kind: EntityKind,
    pub pos: [f64; 3],
    pub yaw: f32,
}

/// A block that spawns another prefab where it stands.
#[derive(Clone, Debug)]
pub struct Child {
    pub at: [i32; 3],
    pub key: String,
    pub fit: bool,
    pub inherit_height: bool,
    /// (default weight, weights by name); `None`: pick evenly.
    pub weights: Option<(f64, Vec<(String, f64)>)>,
    pub turn: Turn,
}

/// The iteration order of an insert-only open-addressing hash table of
/// integer keys as the official server's collections library builds it
/// (golden-ratio mixing, linear probing, load factor 0.75, grown to the
/// next power of two, iterated from the last slot down, key 0 first).
pub struct IntTable {
    keys: Vec<i32>,
    has_zero: bool,
    size: usize,
    n: usize,
    max_fill: usize,
}

fn table_size(expected: usize) -> usize {
    let s = ((expected as f64 / 0.75).ceil() as usize).next_power_of_two();
    s.max(2)
}

fn mix(x: i32) -> i32 {
    let h = x.wrapping_mul(-1640531527);
    h ^ ((h as u32) >> 16) as i32
}

impl IntTable {
    pub fn new() -> Self {
        let n = table_size(16);
        IntTable {
            keys: vec![0; n + 1],
            has_zero: false,
            size: 0,
            n,
            max_fill: ((n as f64 * 0.75).ceil() as usize).min(n - 1),
        }
    }

    /// Adds a key (no effect when present).
    pub fn insert(&mut self, k: i32) {
        if k == 0 {
            if self.has_zero {
                return;
            }
            self.has_zero = true;
        } else {
            let mask = self.n - 1;
            let mut pos = mix(k) as u32 as usize & mask;
            loop {
                let c = self.keys[pos];
                if c == 0 {
                    break;
                }
                if c == k {
                    return;
                }
                pos = (pos + 1) & mask;
            }
            self.keys[pos] = k;
        }
        let before = self.size;
        self.size += 1;
        if before >= self.max_fill {
            self.rehash(table_size(self.size + 1));
        }
    }

    fn rehash(&mut self, new_n: usize) {
        let mask = new_n - 1;
        let mut new_keys = vec![0; new_n + 1];
        let real = if self.has_zero {
            self.size - 1
        } else {
            self.size
        };
        let mut i = self.n;
        for _ in 0..real {
            loop {
                i -= 1;
                if self.keys[i] != 0 {
                    break;
                }
            }
            let mut pos = mix(self.keys[i]) as u32 as usize & mask;
            while new_keys[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            new_keys[pos] = self.keys[i];
        }
        self.n = new_n;
        self.keys = new_keys;
        self.max_fill = ((new_n as f64 * 0.75).ceil() as usize).min(new_n - 1);
    }

    /// The keys in iteration order.
    pub fn order(&self) -> Vec<i32> {
        let mut out = Vec::with_capacity(self.size);
        if self.has_zero {
            out.push(0);
        }
        for pos in (0..self.n).rev() {
            if self.keys[pos] != 0 {
                out.push(self.keys[pos]);
            }
        }
        out
    }
}

impl Default for IntTable {
    fn default() -> Self {
        Self::new()
    }
}

fn pack(x: i32, z: i32) -> i32 {
    (x << 16) | (z & 0xFFFF)
}

fn unpack(k: i32) -> (i32, i32) {
    ((k >> 16) as i16 as i32, k as i16 as i32)
}

/// A prefab file as read: only what is used, numbers as written (so they
/// read as before: an integer field written as a fraction counts as
/// missing). Reading into this instead of a JSON tree keeps a large file
/// from taking several times its size in memory.
#[derive(serde::Deserialize)]
struct RawPrefab<'a> {
    version: Option<serde_json::Number>,
    #[serde(rename = "anchorX")]
    anchor_x: Option<serde_json::Number>,
    #[serde(rename = "anchorY")]
    anchor_y: Option<serde_json::Number>,
    #[serde(rename = "anchorZ")]
    anchor_z: Option<serde_json::Number>,
    #[serde(rename = "blockIdVersion")]
    block_id_version: Option<serde_json::Number>,
    #[serde(default, borrow)]
    blocks: Vec<RawBlock<'a>>,
    #[serde(default, borrow)]
    fluids: Vec<RawFluid<'a>>,
    #[serde(default)]
    entities: Vec<RawEntity>,
}

#[derive(serde::Deserialize)]
struct RawBlock<'a> {
    x: Option<serde_json::Number>,
    y: Option<serde_json::Number>,
    z: Option<serde_json::Number>,
    #[serde(borrow)]
    name: Option<std::borrow::Cow<'a, str>>,
    rotation: Option<serde_json::Number>,
    filler: Option<serde_json::Number>,
    components: Option<RawComponents>,
}

#[derive(serde::Deserialize)]
struct RawComponents {
    #[serde(rename = "Components")]
    components: Option<RawBlockComponents>,
}

#[derive(serde::Deserialize)]
struct RawBlockComponents {
    #[serde(rename = "BlockSpawner")]
    block_spawner: Option<RawBlockSpawner>,
    #[serde(rename = "PrefabSpawner")]
    prefab_spawner: Option<RawPrefabSpawner>,
}

#[derive(serde::Deserialize)]
struct RawBlockSpawner {
    #[serde(rename = "BlockSpawnerId")]
    id: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawPrefabSpawner {
    #[serde(rename = "PrefabPath")]
    path: Option<String>,
    #[serde(rename = "FitHeightmap")]
    fit: Option<bool>,
    #[serde(rename = "InheritHeightCondition")]
    inherit_height: Option<bool>,
    #[serde(rename = "PrefabWeights")]
    weights: Option<RawWeights>,
}

#[derive(serde::Deserialize)]
struct RawWeights {
    #[serde(rename = "Default")]
    default: Option<serde_json::Number>,
    #[serde(rename = "Weights")]
    weights: Option<serde_json::Map<String, Value>>,
}

#[derive(serde::Deserialize)]
struct RawFluid<'a> {
    x: Option<serde_json::Number>,
    y: Option<serde_json::Number>,
    z: Option<serde_json::Number>,
    #[serde(borrow)]
    name: Option<std::borrow::Cow<'a, str>>,
    level: Option<serde_json::Number>,
}

#[derive(serde::Deserialize)]
struct RawEntity {
    #[serde(rename = "Components")]
    components: Option<RawEntityComponents>,
}

#[derive(serde::Deserialize)]
struct RawEntityComponents {
    #[serde(rename = "Transform")]
    transform: Option<RawTransform>,
    #[serde(rename = "SpawnMarkerComponent")]
    marker: Option<RawMarker>,
    #[serde(rename = "SpawnSuppression")]
    suppression: Option<RawSuppression>,
}

#[derive(serde::Deserialize)]
struct RawTransform {
    #[serde(rename = "Position")]
    position: Option<RawPosition>,
    #[serde(rename = "Rotation")]
    rotation: Option<RawRotation>,
}

#[derive(serde::Deserialize)]
struct RawPosition {
    #[serde(rename = "X")]
    x: Option<serde_json::Number>,
    #[serde(rename = "Y")]
    y: Option<serde_json::Number>,
    #[serde(rename = "Z")]
    z: Option<serde_json::Number>,
}

#[derive(serde::Deserialize)]
struct RawRotation {
    #[serde(rename = "Yaw")]
    yaw: Option<serde_json::Number>,
}

#[derive(serde::Deserialize)]
struct RawMarker {
    #[serde(rename = "SpawnMarker")]
    id: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawSuppression {
    #[serde(rename = "SpawnSuppression")]
    id: Option<String>,
}

fn int(n: &Option<serde_json::Number>, d: i64) -> i64 {
    n.as_ref().and_then(serde_json::Number::as_i64).unwrap_or(d)
}

fn float(n: &Option<serde_json::Number>) -> f64 {
    n.as_ref()
        .and_then(serde_json::Number::as_f64)
        .unwrap_or(0.0)
}

impl Prefab {
    fn parse(
        name: &str,
        v: &RawPrefab<'_>,
        migrate: &dyn Fn(&str, i32) -> String,
    ) -> Result<Prefab> {
        let version = int(&v.version, -1);
        if version != 8 {
            bail!("prefab version {version}");
        }
        let anchor = [
            int(&v.anchor_x, 0) as i32,
            int(&v.anchor_y, 0) as i32,
            int(&v.anchor_z, 0) as i32,
        ];
        let id_version = int(&v.block_id_version, 8) as i32;
        let mut map: super::fx::FxMap<(i32, i32, i32), Cell> = Default::default();
        let mut order = Vec::new();
        let mut columns = IntTable::new();
        let mut spawners: super::fx::FxMap<(i32, i32, i32), (u8, Child)> = Default::default();
        let mut tables: HashMap<(i32, i32, i32), String> = HashMap::new();
        let pos = |x: &Option<serde_json::Number>,
                   y: &Option<serde_json::Number>,
                   z: &Option<serde_json::Number>|
         -> [i32; 3] {
            [
                int(x, 0) as i32 - anchor[0],
                int(y, 0) as i32 - anchor[1],
                int(z, 0) as i32 - anchor[2],
            ]
        };
        for b in &v.blocks {
            let p = pos(&b.x, &b.y, &b.z);
            let raw = b
                .name
                .as_deref()
                .ok_or_else(|| anyhow!("block without name"))?;
            if raw.contains('%') {
                bail!("blocks placed by chance are not supported yet");
            }
            let key = migrate(raw, id_version);
            let cell = Cell {
                block: block_id(&key),
                rotation: int(&b.rotation, 0) as u8,
                filler: int(&b.filler, 0) as u16,
                ..Default::default()
            };
            let comps = b.components.as_ref().and_then(|c| c.components.as_ref());
            if let Some(t) = comps
                .and_then(|c| c.block_spawner.as_ref())
                .and_then(|s| s.id.as_deref())
            {
                tables.insert((p[0], p[1], p[2]), t.to_string());
            }
            if let Some(s) = comps.and_then(|c| c.prefab_spawner.as_ref()) {
                let weights = s.weights.as_ref().map(|w| {
                    let list: Vec<(String, f64)> = w
                        .weights
                        .as_ref()
                        .map(|o| {
                            o.iter()
                                .map(|(k, v)| (k.clone(), v.as_f64().unwrap_or(1.0)))
                                .collect()
                        })
                        .unwrap_or_default();
                    let d = w
                        .default
                        .as_ref()
                        .and_then(serde_json::Number::as_f64)
                        .unwrap_or(1.0);
                    (d.max(0.0), list)
                });
                let child = Child {
                    at: p,
                    key: s.path.clone().unwrap_or_default(),
                    fit: s.fit.unwrap_or(false),
                    inherit_height: s.inherit_height.unwrap_or(true),
                    weights: weights.filter(|w| !w.1.is_empty()),
                    turn: Turn(cell.rotation % 4),
                };
                spawners.insert((p[0], p[1], p[2]), (cell.rotation, child));
            }
            columns.insert(pack(p[0], p[2]));
            if map.insert((p[0], p[1], p[2]), cell).is_some() {
                bail!("two blocks in one cell");
            }
            order.push((p[0], p[1], p[2]));
        }
        for f in &v.fluids {
            let p = pos(&f.x, &f.y, &f.z);
            let k = (p[0], p[1], p[2]);
            columns.insert(pack(k.0, k.2));
            let e = map.entry(k).or_insert_with(|| {
                order.push(k);
                Cell::default()
            });
            e.fluid = fluid_id(f.name.as_deref().unwrap_or("Empty"));
            e.level = int(&f.level, 0) as u8;
        }
        let cells: Vec<(i32, i32, i32, Cell)> =
            order.iter().map(|k| (k.0, k.1, k.2, map[k])).collect();
        // The builder's columns: those of the blocks in the order of the
        // first table, then those holding only entities.
        let mut built = IntTable::new();
        let col_order = columns.order();
        for &k in &col_order {
            built.insert(k);
        }
        let mut entity_cols = IntTable::new();
        let mut entities = Vec::new();
        for e in &v.entities {
            let comps = e.components.as_ref();
            let transform = comps.and_then(|c| c.transform.as_ref());
            let pos = transform.and_then(|t| t.position.as_ref());
            let (px, py, pz) =
                pos.map_or((0.0, 0.0, 0.0), |p| (float(&p.x), float(&p.y), float(&p.z)));
            let ex = super::java::floor(px - anchor[0] as f64) & 0xFFFF;
            let ez = super::java::floor(pz - anchor[2] as f64) & 0xFFFF;
            entity_cols.insert(pack(ex, ez));
            let kind = comps.and_then(|c| {
                c.marker
                    .as_ref()
                    .and_then(|m| m.id.clone())
                    .map(EntityKind::Marker)
                    .or_else(|| {
                        c.suppression
                            .as_ref()
                            .and_then(|s| s.id.clone())
                            .map(EntityKind::Suppression)
                    })
            });
            if let Some(kind) = kind {
                let yaw = transform
                    .and_then(|t| t.rotation.as_ref())
                    .map_or(0.0, |r| float(&r.yaw)) as f32;
                entities.push(Entity {
                    kind,
                    pos: [
                        px - anchor[0] as f64,
                        py - anchor[1] as f64,
                        pz - anchor[2] as f64,
                    ],
                    yaw,
                });
            }
        }
        let mut entity_only = Vec::new();
        for k in entity_cols.order() {
            if !col_order.contains(&k) {
                built.insert(k);
                entity_only.push(unpack(k));
            }
        }
        // Cells are pasted column by column in the builder's order, each
        // column upwards (it matters for sections left bare).
        let rank: super::fx::FxMap<i32, usize> = built
            .order()
            .into_iter()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        // Each cell's place worked out once (they are all different: one
        // cell per height of a column).
        let mut keyed: Vec<((usize, i32), (i32, i32, i32, Cell))> = cells
            .into_iter()
            .map(|c| ((rank[&pack(c.0, c.2)], c.1), c))
            .collect();
        keyed.sort_unstable_by_key(|k| k.0);
        let cells: Vec<(i32, i32, i32, Cell)> = keyed.into_iter().map(|k| k.1).collect();
        let mut children = Vec::new();
        if !spawners.is_empty() {
            for k in built.order() {
                let (x, z) = unpack(k);
                let mut ys: Vec<&(u8, Child)> = spawners
                    .iter()
                    .filter(|(p, _)| p.0 == x && p.2 == z)
                    .map(|(_, c)| c)
                    .collect();
                ys.sort_by_key(|c| c.1.at[1]);
                children.extend(ys.into_iter().map(|c| c.1.clone()));
            }
        }
        let (mut min, mut max) = ([i32::MAX; 3], [i32::MIN; 3]);
        for c in &cells {
            for (i, v) in [c.0, c.1, c.2].into_iter().enumerate() {
                min[i] = min[i].min(v);
                max[i] = max[i].max(v);
            }
        }
        // Columns holding only entities widen the horizontal bounds.
        for &(x, z) in &entity_only {
            min[0] = min[0].min(x);
            max[0] = max[0].max(x);
            min[2] = min[2].min(z);
            max[2] = max[2].max(z);
        }
        if cells.is_empty() && entity_only.is_empty() {
            (min, max) = ([0; 3], [0; 3]);
        }
        Ok(Prefab {
            name: name.to_string(),
            cells,
            min,
            max,
            children,
            spawners: tables,
            entities,
        })
    }
}

/// The cells of read prefabs kept at most (about 40 MB).
const LOADED_CELLS: usize = 2_000_000;

/// Read prefabs with their last use.
#[derive(Default)]
struct Loaded {
    by_path: HashMap<String, (Arc<Prefab>, u64)>,
    cells: usize,
    clock: u64,
}

impl Loaded {
    fn get(&mut self, path: &str) -> Option<Arc<Prefab>> {
        self.clock += 1;
        let clock = self.clock;
        self.by_path.get_mut(path).map(|e| {
            e.1 = clock;
            e.0.clone()
        })
    }

    fn insert(&mut self, path: &str, p: Arc<Prefab>) {
        self.clock += 1;
        self.cells += p.cells.len();
        if let Some(old) = self.by_path.insert(path.to_string(), (p, self.clock)) {
            self.cells -= old.0.cells.len();
        }
        while self.cells > LOADED_CELLS && self.by_path.len() > 1 {
            let Some(k) = self
                .by_path
                .iter()
                .min_by_key(|(_, e)| e.1)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(e) = self.by_path.remove(&k) {
                self.cells -= e.0.cells.len();
            }
        }
    }
}

/// The prefab files of the assets, read on demand.
pub struct Store {
    zip: Mutex<zip::ZipArchive<std::io::BufReader<std::fs::File>>>,
    /// Folder (with trailing `/`) -> children names in listing order.
    tree: HashMap<String, Vec<(String, bool)>>,
    files: HashMap<String, usize>,
    migrations: HashMap<i32, HashMap<String, String>>,
    /// Prefabs read, by path, with when each was last used: beyond a budget
    /// of cells the least recently used go (they are read again when
    /// wanted; a prefab in use stays alive through its `Arc`).
    loaded: Mutex<Loaded>,
    /// Horizontal bounds with spawned prefabs, by path.
    spreads: Mutex<HashMap<String, [i32; 4]>>,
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
            // From the central directory: opening each entry would read its
            // header too (68 000 of them).
            let Some(name) = zip.name_for_index(i).map(str::to_string) else {
                continue;
            };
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
            zip: Mutex::new(zip),
            tree,
            files,
            migrations,
            loaded: Mutex::new(Loaded::default()),
            spreads: Mutex::new(HashMap::new()),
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
    pub fn get(&self, path: &str) -> Result<Arc<Prefab>> {
        if let Some(p) = self.loaded.lock().unwrap().get(path) {
            return Ok(p);
        }
        let idx = *self
            .files
            .get(&format!("{path}{SUFFIX}"))
            .ok_or_else(|| anyhow!("no prefab {path}"))?;
        let mut s = String::new();
        self.zip
            .lock()
            .unwrap()
            .by_index(idx)?
            .read_to_string(&mut s)?;
        let v: RawPrefab = serde_json::from_str(s.trim_start_matches('\u{feff}'))
            .with_context(|| path.to_string())?;
        let p = Arc::new(
            Prefab::parse(path, &v, &|n, ver| self.migrate(n, ver))
                .with_context(|| path.to_string())?,
        );
        drop(v);
        drop(s);
        self.loaded.lock().unwrap().insert(path, p.clone());
        Ok(p)
    }
}

impl Store {
    /// The horizontal bounds (min x, min z, max x, max z) of a prefab,
    /// unturned, with every prefab its spawners may spawn (each file a key
    /// names, turned as it would be), at most 10 deep.
    pub fn spread(&self, path: &str) -> Result<[i32; 4]> {
        if let Some(b) = self.spreads.lock().unwrap().get(path) {
            return Ok(*b);
        }
        let p = self.get(path)?;
        let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        self.spread_into(&p, 0, 0, Turn(0), 0, &mut b)?;
        self.spreads.lock().unwrap().insert(path.to_string(), b);
        Ok(b)
    }

    fn spread_into(
        &self,
        p: &Prefab,
        x: i32,
        z: i32,
        turn: Turn,
        depth: u32,
        b: &mut [i32; 4],
    ) -> Result<()> {
        if depth >= 10 {
            return Ok(());
        }
        let [x0, z0, x1, z1] = p.turned(turn);
        b[0] = b[0].min(x + x0);
        b[1] = b[1].min(z + z0);
        b[2] = b[2].max(x + x1);
        b[3] = b[3].max(z + z1);
        for c in &p.children {
            let cx = x + turn.x(c.at[0], c.at[2]);
            let cz = z + turn.z(c.at[0], c.at[2]);
            for path in self.resolve(&c.key) {
                let child = self.get(&path)?;
                self.spread_into(&child, cx, cz, turn.add(c.turn), depth + 1, b)?;
            }
        }
        Ok(())
    }
}

impl Prefab {
    /// The horizontal bounds (min x, min z, max x, max z) once turned: the
    /// two corners turned, then ordered.
    pub fn turned(&self, t: Turn) -> [i32; 4] {
        let (ax, az) = (t.x(self.min[0], self.min[2]), t.z(self.min[0], self.min[2]));
        let (bx, bz) = (t.x(self.max[0], self.max[2]), t.z(self.max[0], self.max[2]));
        [ax.min(bx), az.min(bz), ax.max(bx), az.max(bz)]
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
    /// Seeds the draws that pick spawned prefabs.
    pub seed: i64,
    /// Whether a spawner that inherits the height condition spawns, at
    /// (x, z, y), drawing from the paste's random sequence (always when
    /// `None`).
    pub spawn: Option<&'a dyn Fn(i32, i32, i32, &mut Lcg) -> bool>,
    /// The environment of every cell the paste reaches.
    pub env: Option<u16>,
}

struct State<'a, 'b> {
    store: &'a Store,
    how: &'a Paste<'a>,
    chunk: (i32, i32),
    out: &'a mut Chunk,
    height: &'b mut dyn FnMut(i32, i32) -> i32,
    rng: Lcg,
    world: [i32; 3],
    turn: Turn,
    fit: bool,
    origin_h: i32,
    depth: u32,
}

/// Pastes the part of `p` that falls in chunk (cx, cz), then the prefabs
/// its spawner blocks name, recursively (at most 10 deep). `height` gives
/// the ground height of a column.
pub fn paste(
    store: &Store,
    p: &Prefab,
    how: &Paste,
    cx: i32,
    cz: i32,
    out: &mut Chunk,
    height: &mut dyn FnMut(i32, i32) -> i32,
) -> Result<()> {
    let mut s = State {
        store,
        how,
        chunk: (cx, cz),
        out,
        height,
        rng: Lcg::new(how.seed),
        world: how.at,
        turn: how.turn,
        fit: how.fit,
        origin_h: 0,
        depth: 0,
    };
    s.place(p)
}

impl State<'_, '_> {
    fn local(&self) -> (i32, i32) {
        (
            self.world[0] - self.chunk.0 * 32,
            self.world[2] - self.chunk.1 * 32,
        )
    }

    fn place(&mut self, p: &Prefab) -> Result<()> {
        if self.fit {
            self.origin_h = (self.height)(self.world[0], self.world[2]);
            self.world[1] = self.origin_h;
        }
        let (lx0, lz0) = self.local();
        let mut offsets: HashMap<(i32, i32), i32> = HashMap::new();
        for &(x, y, z, cell) in &p.cells {
            let rx = self.turn.x(x, z);
            let rz = self.turn.z(x, z);
            let (bx, bz) = (rx + lx0, rz + lz0);
            if !(0..32).contains(&bx) || !(0..32).contains(&bz) {
                continue;
            }
            let off = if self.fit {
                let (w, h0) = (self.world, self.origin_h);
                let height = &mut self.height;
                *offsets
                    .entry((rx, rz))
                    .or_insert_with(|| height(w[0] + rx, w[2] + rz) - h0)
            } else {
                0
            };
            let by = y + self.world[1] + off;
            if !(0..HEIGHT as i32).contains(&by) {
                continue;
            }
            let (ux, uz) = (bx as usize, bz as usize);
            let put = Cell {
                rotation: self.turn.block(cell.rotation),
                filler: self.turn.filler(cell.filler),
                ..cell
            };
            if let Some(m) = self.how.mask {
                if !m(self.out.get(ux, by, uz), put) {
                    continue;
                }
            }
            if self.out.set_block(ux, by, uz, self.how.priority, put)
                && let Some(t) = p.spawners.get(&(x, y, z))
            {
                self.out.spawners.insert(at(ux, by, uz), t.clone());
            }
            self.out
                .set_fluid_level(ux, by, uz, self.how.priority, put.fluid, put.level);
            self.out.set_env(ux, by, uz, self.how.env);
        }
        // The entities of the columns in this chunk, turned about the
        // middle of the anchor's cell, with the column's height offset.
        for e in &p.entities {
            let (ex, ez) = (super::java::floor(e.pos[0]), super::java::floor(e.pos[2]));
            let (rx, rz) = (self.turn.x(ex, ez), self.turn.z(ex, ez));
            if !(0..32).contains(&(rx + lx0)) || !(0..32).contains(&(rz + lz0)) {
                continue;
            }
            let off = if self.fit {
                let (w, h0) = (self.world, self.origin_h);
                let height = &mut self.height;
                *offsets
                    .entry((rx, rz))
                    .or_insert_with(|| height(w[0] + rx, w[2] + rz) - h0)
            } else {
                0
            };
            let (dx, dz) = (e.pos[0] - 0.5, e.pos[2] - 0.5);
            let (tx, tz) = match self.turn.0 & 3 {
                0 => (dx, dz),
                1 => (dz, -dx),
                2 => (-dx, -dz),
                _ => (-dz, dx),
            };
            let y = e.pos[1] + (self.world[1] + off) as f64;
            if !(0.0..HEIGHT as f64).contains(&y) {
                continue;
            }
            self.out.entities.push(Entity {
                kind: e.kind.clone(),
                pos: [
                    tx + 0.5 + self.world[0] as f64,
                    y,
                    tz + 0.5 + self.world[2] as f64,
                ],
                yaw: e.yaw + self.turn.0 as f32 * std::f32::consts::FRAC_PI_2,
            });
        }
        for c in &p.children {
            if self.depth >= 10 {
                continue;
            }
            let x = self.turn.x(c.at[0], c.at[2]);
            let z = self.turn.z(c.at[0], c.at[2]);
            let saved = (self.world, self.turn, self.fit, self.origin_h);
            self.depth += 1;
            let r = self.child(x, c.at[1], z, c);
            self.depth -= 1;
            (self.world, self.turn, self.fit, self.origin_h) = saved;
            r?;
        }
        Ok(())
    }

    fn child(&mut self, x: i32, y: i32, z: i32, c: &Child) -> Result<()> {
        let parent_fit = self.fit;
        self.world = [self.world[0] + x, self.world[1] + y, self.world[2] + z];
        self.fit = c.fit;
        self.turn = self.turn.add(c.turn);
        if parent_fit {
            let off = (self.height)(self.world[0], self.world[2]) - self.origin_h;
            self.world[1] += off;
        }
        let (lx, lz) = self.local();
        if (0..HEIGHT as i32).contains(&self.world[1])
            && (0..32).contains(&lx)
            && (0..32).contains(&lz)
        {
            self.out.set_block(
                lx as usize,
                self.world[1],
                lz as usize,
                self.how.priority,
                Cell::default(),
            );
        }
        if c.inherit_height {
            if let Some(spawn) = self.how.spawn {
                if !spawn(self.world[0], self.world[2], self.world[1], &mut self.rng) {
                    return Ok(());
                }
            }
        }
        let paths = self.store.resolve(&c.key);
        if paths.is_empty() {
            return Ok(());
        }
        let pick = if paths.len() == 1 {
            0
        } else {
            let weighted = c.weights.as_ref().and_then(|(default, list)| {
                let v = self.rng.next_double();
                let start = c.key.strip_suffix('*').map(str::len);
                let mut sum = 0.0;
                let mut cum = Vec::new();
                for p in &paths {
                    let name = match start {
                        Some(s) => p[s.min(p.len())..].replace('/', "."),
                        None => c.key.clone(),
                    };
                    sum += list
                        .iter()
                        .find(|(n, _)| *n == name)
                        .map_or(*default, |e| e.1);
                    cum.push(sum);
                }
                let wv = v.min(0.99999) * sum;
                cum.iter().position(|&w| wv <= w)
            });
            match weighted {
                Some(i) => i,
                None => self.rng.next_int(paths.len() as i32) as usize,
            }
        };
        let p = self.store.get(&paths[pick])?;
        self.place(&p)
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

    #[test]
    fn table_order_survives_growth() {
        let mut t = IntTable::new();
        for k in [5, 0, -3, 77, 5] {
            t.insert(k);
        }
        let o = t.order();
        assert_eq!(o[0], 0);
        assert_eq!(o.len(), 4);
        for k in 1..100 {
            t.insert(pack(k, -k));
        }
        let o = t.order();
        assert_eq!(o.len(), 103);
        assert_eq!(unpack(pack(-7, 9)), (-7, 9));
    }
}
