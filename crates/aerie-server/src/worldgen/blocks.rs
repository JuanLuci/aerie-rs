//! Block columns: what fills a column up to its height, the layers that
//! replace the top of the filling, and the covers (plants, rubble) put on
//! the surfaces.
//!
//! Per column, from the top row any biome around could reach down to the
//! lowest row any could leave empty: a row is solid where the averaged
//! threshold is above the averaged noise (or full), and each run of solid
//! rows has a surface on top. Everything below is filled. Static layers
//! repaint fixed height ranges; dynamic layers paint downwards from each
//! surface (and may raise it). Covers then go one row above each surface,
//! drawn with one random sequence per chunk.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::java::{Lcg, Text, floor, mix4};
use super::load::{Node, SeedPath, json_f64, json_i32};
use super::noise::{Prop, Range, Threshold};
use super::zones::{Curve, HEIGHT};

const SALT_LAYERS: Text = Text::known(465823230, 15);
const SALT_DYNAMIC: Text = Text::known(116085664, 13);
const SALT_STATIC: Text = Text::known(-116766091, 12);
const SALT_STATIC_ENTRY: Text = Text::known(796593917, 17);
const SALT_ENTRY_BASE: Text = Text::known(866117743, 11);
const SALT_MASK: Text = Text::known(-1159741597, 19);
const SALT_BLOCK_ARRAY: Text = Text::known(-1596354952, 16);
const SALT_COVER: Text = Text::known(-732850950, 20);
const SALT_WATER: Text = Text::known(-1445767944, 15);

/// Block, fluid and environment names, as small numbers (0 is nothing
/// for blocks and fluids, the unknown environment for environments).
struct Names {
    blocks: Vec<String>,
    block_ids: HashMap<String, u16>,
    fluids: Vec<String>,
    fluid_ids: HashMap<String, u16>,
    /// The level a fluid is put at when none is given, by fluid id.
    fluid_full: Vec<u8>,
    /// Full levels read from the fluid definitions, by name.
    full_by_name: HashMap<String, u8>,
    envs: Vec<String>,
    env_ids: HashMap<String, u16>,
}

fn names() -> &'static Mutex<Names> {
    static N: OnceLock<Mutex<Names>> = OnceLock::new();
    N.get_or_init(|| {
        Mutex::new(Names {
            blocks: vec!["Empty".into()],
            block_ids: HashMap::from([("Empty".into(), 0)]),
            fluids: vec!["Empty".into()],
            fluid_ids: HashMap::from([("Empty".into(), 0)]),
            fluid_full: vec![0],
            full_by_name: HashMap::new(),
            envs: vec!["Unknown".into()],
            env_ids: HashMap::from([("Unknown".into(), 0)]),
        })
    })
}

pub fn block_id(name: &str) -> u16 {
    let mut n = names().lock().unwrap();
    if let Some(&i) = n.block_ids.get(name) {
        return i;
    }
    let i = n.blocks.len() as u16;
    n.blocks.push(name.to_string());
    n.block_ids.insert(name.to_string(), i);
    i
}

pub fn fluid_id(name: &str) -> u16 {
    let mut n = names().lock().unwrap();
    if let Some(&i) = n.fluid_ids.get(name) {
        return i;
    }
    let i = n.fluids.len() as u16;
    let full = n.full_by_name.get(name).copied().unwrap_or(DEFAULT_FULL);
    n.fluids.push(name.to_string());
    n.fluid_ids.insert(name.to_string(), i);
    n.fluid_full.push(full);
    i
}

/// A fluid's level when nothing says otherwise.
const DEFAULT_FULL: u8 = 8;

/// The level a fluid is put at when none is given: its full level.
pub fn fluid_full(id: u16) -> u8 {
    names().lock().unwrap().fluid_full[id as usize]
}

/// Sets the full level of each fluid (by name), from the fluid
/// definitions.
pub fn set_fluid_levels(levels: &HashMap<String, u8>) {
    let mut n = names().lock().unwrap();
    n.full_by_name = levels.clone();
    for i in 1..n.fluids.len() {
        let full = levels.get(&n.fluids[i]).copied().unwrap_or(DEFAULT_FULL);
        n.fluid_full[i] = full;
    }
}

/// An environment's number (the unknown environment is 0).
pub fn env_id(name: &str) -> u16 {
    let mut n = names().lock().unwrap();
    if let Some(&i) = n.env_ids.get(name) {
        return i;
    }
    let i = n.envs.len() as u16;
    n.envs.push(name.to_string());
    n.env_ids.insert(name.to_string(), i);
    i
}

pub fn env_name(id: u16) -> String {
    names().lock().unwrap().envs[id as usize].clone()
}

pub fn block_name(id: u16) -> String {
    names().lock().unwrap().blocks[id as usize].clone()
}

pub fn fluid_name(id: u16) -> String {
    names().lock().unwrap().fluids[id as usize].clone()
}

/// A block (with its rotation and filler offset) and a fluid (with its
/// level) in one cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cell {
    pub block: u16,
    pub rotation: u8,
    pub fluid: u16,
    /// Fluid level; 0 with a fluid means its full level.
    pub level: u8,
    /// For the parts of a block bigger than one cell: the offset to the
    /// cell holding the block, packed (x, z, y in 5 bits each).
    pub filler: u16,
}

/// Parses a block key with optional `|Yaw=`, `|Pitch=`, `|Roll=` (degrees)
/// into a cell; `fluid#NAME` names a fluid alone.
pub fn parse_block(key: &str) -> Result<Cell> {
    if let Some(f) = key.strip_prefix("fluid#") {
        return Ok(Cell {
            fluid: fluid_id(f),
            ..Default::default()
        });
    }
    let quarter = |k: &str| -> Result<u8> {
        let Some(i) = key.find(k) else {
            return Ok(0);
        };
        let rest = &key[i + k.len()..];
        let end = rest.find('|').unwrap_or(rest.len());
        let deg: i32 = rest[..end]
            .parse()
            .map_err(|_| anyhow!("bad rotation in {key}"))?;
        Ok((deg.rem_euclid(360) / 90) as u8)
    };
    let (yaw, pitch, roll) = (quarter("|Yaw=")?, quarter("|Pitch=")?, quarter("|Roll=")?);
    let name = &key[..key.find('|').unwrap_or(key.len())];
    Ok(Cell {
        block: block_id(name),
        rotation: roll * 16 + pitch * 4 + yaw,
        ..Default::default()
    })
}

/// A block given as a name or as `{"Block": ..., "Fluid": ...}`.
fn parse_cell(v: &Value) -> Result<Cell> {
    match v {
        Value::String(s) => parse_block(s),
        Value::Object(o) => {
            let mut c = match o.get("Block") {
                Some(Value::String(b)) => parse_block(b)?,
                _ => Cell::default(),
            };
            if let Some(Value::String(f)) = o.get("Fluid") {
                c.fluid = fluid_id(f);
            }
            Ok(c)
        }
        _ => bail!("bad block {v}"),
    }
}

/// A list of blocks: one value or an array of them.
pub fn parse_cells(v: &Value) -> Result<Vec<Cell>> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => a.iter().map(parse_cell).collect(),
        v => Ok(vec![parse_cell(v)?]),
    }
}

/// A test of a noise at a column: below a limit, or within a threshold.
#[derive(Clone)]
pub enum Mask {
    Always,
    Below(Prop, f64),
    Within(Prop, Threshold),
}

impl Mask {
    pub fn read(seed: SeedPath, n: Option<&Node>) -> Result<Mask> {
        let Some(n) = n else {
            return Ok(Mask::Always);
        };
        if n.v.is_null() {
            return Ok(Mask::Always);
        }
        let seed = seed.append(SALT_MASK);
        if !n.has("Threshold") {
            bail!("a noise mask needs a Threshold");
        }
        let p = Prop::read(seed, n)?;
        let t = n.req("Threshold")?;
        Ok(match &t.v {
            Value::Array(a) if a.len() == 1 && !a[0].is_array() && !a[0].is_object() => {
                Mask::Below(p, json_f64(&a[0])?)
            }
            Value::Array(_) => Mask::Within(p, Threshold::read(Some(&t.v), true)?),
            Value::Null => Mask::Always,
            v => Mask::Below(p, json_f64(v)?),
        })
    }

    pub fn test(&self, seed: i32, x: i32, z: i32) -> bool {
        match self {
            Mask::Always => true,
            Mask::Below(p, l) => p.get2(seed, x as f64, z as f64) < *l,
            Mask::Within(p, t) => t.test(p.get2(seed, x as f64, z as f64)),
        }
    }
}

/// A number per column: a range, picked along an optional noise.
#[derive(Clone)]
pub struct Amount {
    range: Range,
    noise: Option<Prop>,
}

impl Amount {
    fn read(seed: SeedPath, n: &Node, key: &str, noise_key: &str, default: f64) -> Result<Amount> {
        let range = Range::read(n.get(key)?.as_ref(), (default, default))?;
        let noise = match n.get(noise_key)? {
            Some(p) => Some(Prop::read(seed, &p)?),
            None => None,
        };
        Ok(Amount { range, noise })
    }

    pub fn get(&self, seed: i32, x: i32, z: i32) -> f64 {
        match &self.range {
            Range::Constant(c) => *c,
            // Without a noise the value is that of a zero noise, which as a
            // property reads 0.5: the middle of the range.
            r => r.value(
                self.noise
                    .as_ref()
                    .map_or(0.5, |p| p.get2(seed, x as f64, z as f64)),
            ),
        }
    }
}

/// Blocks stacked downwards, each repeated a number of times.
#[derive(Clone)]
pub struct Stack {
    pub entries: Vec<(Cell, Amount)>,
}

impl Stack {
    fn read(seed: SeedPath, n: Option<&Node>) -> Result<Stack> {
        let Some(n) = n else {
            return Ok(Stack { entries: vec![] });
        };
        let seed = seed.append(SALT_BLOCK_ARRAY);
        let entry = |seed: SeedPath, v: &Value| -> Result<(Cell, Amount)> {
            let seed = seed.append_str(".Entry");
            match v {
                Value::String(s) => {
                    let (name, reps) = match s.split_once(':') {
                        Some((a, b)) => {
                            (a, b.parse::<i32>().map_err(|_| anyhow!("bad count {s}"))?)
                        }
                        None => (s.as_str(), 1),
                    };
                    Ok((
                        parse_block(name)?,
                        Amount {
                            range: Range::Constant(reps as f64),
                            noise: None,
                        },
                    ))
                }
                Value::Object(_) => {
                    let e = Node::new(n.src, v)?;
                    let cell = parse_block(e.req("Type")?.as_str()?)?;
                    let amount = Amount::read(seed, &e, "Repeat", "RepeatNoise", 1.0)?;
                    Ok((cell, amount))
                }
                _ => bail!("bad block array entry {v}"),
            }
        };
        let list: Vec<Value> = match &n.v {
            Value::String(_) => {
                return Ok(Stack {
                    entries: vec![entry(seed, &n.v)?],
                });
            }
            Value::Object(_) if !n.has("Entries") => {
                return Ok(Stack {
                    entries: vec![entry(seed.append_str("-0"), &n.v)?],
                });
            }
            Value::Array(a) => a.clone(),
            _ => n.req("Entries")?.array()?,
        };
        let mut entries = Vec::new();
        for (i, v) in list.iter().enumerate() {
            entries.push(entry(seed.append_str(&format!("-{i}")), v)?);
        }
        Ok(Stack { entries })
    }

    pub fn reps(&self, i: usize, seed: i32, x: i32, z: i32) -> i32 {
        floor(self.entries[i].1.get(seed, x, z))
    }
}

pub struct LayerEntry {
    pub stack: Stack,
    pub mask: Mask,
    pub min: Option<Amount>,
    pub max: Option<Amount>,
}

pub struct Layer {
    pub entries: Vec<LayerEntry>,
    pub mask: Mask,
    pub offset: Option<Amount>,
    /// The environment of the cells the layer paints.
    pub env: Option<u16>,
}

impl Layer {
    pub fn active(&self, seed: i32, x: i32, z: i32) -> Option<&LayerEntry> {
        if !self.mask.test(seed, x, z) {
            return None;
        }
        self.entries.iter().find(|e| e.mask.test(seed, x, z))
    }

    fn read(seed: SeedPath, n: &Node, dynamic: bool) -> Result<Layer> {
        let seed = seed.append(if dynamic { SALT_DYNAMIC } else { SALT_STATIC });
        let read_entry = |seed: SeedPath, e: &Node| -> Result<LayerEntry> {
            let seed = if dynamic {
                seed
            } else {
                seed.append(SALT_STATIC_ENTRY)
            };
            let seed = seed.append(SALT_ENTRY_BASE);
            let stack = Stack::read(seed, e.get("Blocks")?.as_ref())?;
            let mask = Mask::read(seed, e.get("NoiseMask")?.as_ref())?;
            let (min, max) = if dynamic {
                (None, None)
            } else {
                if !e.has("Min") || !e.has("Max") {
                    bail!("a static layer entry needs Min and Max");
                }
                (
                    Some(Amount::read(seed, e, "Min", "MinNoise", 0.0)?),
                    Some(Amount::read(seed, e, "Max", "MaxNoise", 0.0)?),
                )
            };
            Ok(LayerEntry {
                stack,
                mask,
                min,
                max,
            })
        };
        let entries = if n.v.is_null() {
            vec![]
        } else if !n.has("Entries") {
            vec![read_entry(seed, n)?]
        } else {
            let mut out = Vec::new();
            for (i, e) in n.req("Entries")?.array()?.iter().enumerate() {
                out.push(read_entry(
                    seed.append_str(&format!("-{i}")),
                    &Node::new(n.src, e)?,
                )?);
            }
            out
        };
        let mask = Mask::read(seed, n.get("NoiseMask")?.as_ref())?;
        let offset = if dynamic && n.has("Offset") {
            Some(Amount::read(seed, n, "Offset", "OffsetNoise", 0.0)?)
        } else {
            None
        };
        Ok(Layer {
            entries,
            mask,
            offset,
            env: read_env(n)?,
        })
    }
}

pub struct Cover {
    /// (cell, row offset, weight)
    pub parts: Vec<(Cell, i32, f64)>,
    weight_sum: f64,
    pub mask: Mask,
    pub height: Option<Curve>,
    pub parents: Option<Vec<(u16, u16)>>,
    pub density: f64,
    pub on_water: bool,
}

impl Cover {
    fn read(seed: SeedPath, n: &Node) -> Result<Cover> {
        let seed = seed.append(SALT_COVER);
        let types = parse_cells(&n.req("Type")?.v)?;
        let offsets: Vec<i32> = match n.get("Offset")? {
            None => vec![0; types.len()],
            Some(o) => match &o.v {
                Value::Null => vec![0; types.len()],
                Value::Array(a) => a.iter().map(json_i32).collect::<Result<_>>()?,
                v => vec![json_i32(v)?; types.len()],
            },
        };
        let weights: Vec<f64> = match n.get("Weight")? {
            None => vec![1.0; types.len()],
            Some(w) => w.array()?.iter().map(json_f64).collect::<Result<_>>()?,
        };
        if types.is_empty() || offsets.len() != types.len() || weights.len() != types.len() {
            bail!("cover types, offsets and weights differ");
        }
        let parts: Vec<(Cell, i32, f64)> = (0..types.len())
            .map(|i| (types[i], offsets[i], weights[i]))
            .collect();
        let weight_sum = parts.iter().map(|p| p.2).fold(0.0, |a, w| a + w);
        let height = match n.get("HeightThreshold")? {
            Some(h) => Some(Curve::read(seed, &h)?),
            None => None,
        };
        let parents = match n.get("Parent")? {
            None => None,
            Some(p) => Some(
                parse_cells(&p.v)?
                    .iter()
                    .map(|c| (c.block, c.fluid))
                    .collect(),
            ),
        };
        Ok(Cover {
            parts,
            weight_sum,
            mask: Mask::read(seed, n.get("NoiseMask")?.as_ref())?,
            height,
            parents,
            density: n.f64_or("Density", 1.0)?,
            on_water: n.has("OnWater") && n.req("OnWater")?.v.as_bool().unwrap_or(false),
        })
    }

    pub fn pick(&self, rng: &mut Lcg) -> (Cell, i32) {
        if self.parts.len() == 1 {
            return (self.parts[0].0, self.parts[0].1);
        }
        let mut left = rng.next_double().min(0.99999) * self.weight_sum;
        for p in &self.parts {
            left -= p.2;
            if left <= 9.99999999995449E-6 {
                return (p.0, p.1);
            }
        }
        let p = self.parts[self.parts.len() - 1];
        (p.0, p.1)
    }

    pub fn column_ok(&self, rng: &mut Lcg, seed: i32, x: i32, z: i32) -> bool {
        rng.next_double() < self.density && self.mask.test(seed, x, z)
    }

    pub fn height_ok(&self, rng: &mut Lcg, seed: i32, x: i32, z: i32, y: i32) -> bool {
        let Some(c) = &self.height else {
            return true;
        };
        let t = c.at(
            seed,
            x as f64,
            z as f64,
            y,
            c.context(seed, x as f64, z as f64),
        ) as f64;
        t > 0.0 && (t >= 1.0 || t > rng.next_double())
    }
}

pub struct Water {
    pub cell: Cell,
    pub min: Amount,
    pub max: Amount,
    pub mask: Mask,
}

/// What a biome builds its columns from.
pub struct BiomeBlocks {
    pub filling: Cell,
    /// The environment of the filling's cells above the lowest open row.
    pub filling_env: Option<u16>,
    pub statics: Vec<Layer>,
    pub dynamics: Vec<Layer>,
    pub covers: Vec<Cover>,
    pub water: Vec<Water>,
    /// The colour of the biome's columns, before averaging.
    pub tint: super::finish::ByColumn<u32>,
    /// The environment of the biome's columns.
    pub envs: super::finish::ByColumn<u16>,
}

impl BiomeBlocks {
    pub fn read(seed: SeedPath, biome: &Node) -> Result<BiomeBlocks> {
        let layers = biome
            .get("Layers")?
            .ok_or_else(|| anyhow!("a biome needs Layers"))?;
        let lseed = seed.append(SALT_LAYERS);
        let filling = parse_block(layers.req("Default")?.as_str()?)?;
        let mut statics = Vec::new();
        if let Some(a) = layers.get("Static")? {
            for (i, l) in a.array()?.iter().enumerate() {
                statics.push(Layer::read(
                    lseed.append_str(&format!("-{i}")),
                    &Node::new(biome.src, l)?,
                    false,
                )?);
            }
        }
        let mut dynamics = Vec::new();
        if let Some(a) = layers.get("Dynamic")? {
            for (i, l) in a.array()?.iter().enumerate() {
                dynamics.push(Layer::read(
                    lseed.append_str(&format!("-{i}")),
                    &Node::new(biome.src, l)?,
                    true,
                )?);
            }
        }
        let mut covers = Vec::new();
        if let Some(c) = biome.get("Covers")? {
            match &c.v {
                Value::Array(a) => {
                    for (i, e) in a.iter().enumerate() {
                        covers.push(Cover::read(
                            seed.append_str(&format!("-{i}")),
                            &Node::new(biome.src, e)?,
                        )?);
                    }
                }
                Value::Object(_) => covers.push(Cover::read(seed.append_str("-0"), &c)?),
                _ => {}
            }
        }
        let water = read_water(seed, biome.get("Water")?.as_ref())?;
        let tint = super::finish::read_tint(seed, biome.get("Tint")?.as_ref())?;
        let envs = super::finish::read_envs(seed, biome.get("Environment")?.as_ref())?;
        Ok(BiomeBlocks {
            filling,
            filling_env: read_env(&layers)?,
            statics,
            dynamics,
            covers,
            water,
            tint,
            envs,
        })
    }
}

/// An optional `Environment` name.
pub fn read_env(n: &Node) -> Result<Option<u16>> {
    if !n.v.is_object() || !n.has("Environment") {
        return Ok(None);
    }
    Ok(Some(env_id(n.req("Environment")?.as_str()?)))
}

fn read_water(seed: SeedPath, n: Option<&Node>) -> Result<Vec<Water>> {
    let seed = seed.append(SALT_WATER);
    let Some(n) = n else {
        return Ok(vec![]);
    };
    let zero = || Amount {
        range: Range::Constant(0.0),
        noise: None,
    };
    if n.has("Block") || n.has("Fluid") {
        let cell = if n.has("Block") {
            Cell {
                block: block_id(n.req("Block")?.as_str()?),
                ..Default::default()
            }
        } else {
            Cell {
                fluid: fluid_id(n.req("Fluid")?.as_str()?),
                ..Default::default()
            }
        };
        return Ok(vec![Water {
            cell,
            min: zero(),
            max: Amount::read(seed, n, "Height", "Heightmap", 0.0)?,
            mask: Mask::Always,
        }]);
    }
    let mut out = Vec::new();
    if let Some(a) = n.get("Entries")? {
        for (i, e) in a.array()?.iter().enumerate() {
            let e = Node::new(n.src, e)?;
            let s = seed.append_str(&format!("-{i}")).append_str(".Entry");
            let cell = if e.has("Fluid") {
                Cell {
                    fluid: fluid_id(e.req("Fluid")?.as_str()?),
                    ..Default::default()
                }
            } else if e.has("Block") {
                Cell {
                    block: block_id(e.req("Block")?.as_str()?),
                    ..Default::default()
                }
            } else {
                bail!("a water entry needs Fluid or Block");
            };
            if !e.has("Max") {
                bail!("a water entry needs Max");
            }
            out.push(Water {
                cell,
                min: Amount::read(s, &e, "Min", "MinNoise", 0.0)?,
                max: Amount::read(s, &e, "Max", "MaxNoise", 0.0)?,
                mask: if e.has("NoiseMask") {
                    Mask::read(s, e.get("NoiseMask")?.as_ref())?
                } else {
                    Mask::Always
                },
            });
        }
    }
    Ok(out)
}

/// A 32 x 32 column of cells being generated, with the priority each cell
/// was written with and each cell's environment.
pub struct Chunk {
    pub cells: Vec<Cell>,
    pub priority: Vec<u8>,
    pub env: Vec<u16>,
    /// Per 32-row section, whether a block was ever put in it: until then
    /// writing nothing (with a rotation or filler) keeps the section bare.
    used: [bool; HEIGHT / SIZE],
    /// Cells a prefab gave a block-spawner table, by index: any later
    /// block written there takes it away.
    pub spawners: HashMap<usize, String>,
    /// The spawn markers and suppressors the prefabs placed (world
    /// positions), in the order placed.
    pub entities: Vec<super::prefabs::Entity>,
}

pub const SIZE: usize = 32;

/// The index of a cell: `(y * 32 + z) * 32 + x`.
pub fn at(x: usize, y: i32, z: usize) -> usize {
    (y as usize * SIZE + z) * SIZE + x
}

/// A fluid with a level as a cell holds it: a level of 0 empties the
/// cell and an empty cell has level 0 (levels keep 4 bits).
fn fluid_cell(fluid: u16, level: u8) -> (u16, u8) {
    let level = level & 15;
    if level == 0 || fluid == 0 {
        (0, 0)
    } else {
        (fluid, level)
    }
}

impl Chunk {
    pub fn new() -> Self {
        Self {
            cells: vec![Cell::default(); SIZE * SIZE * HEIGHT],
            priority: vec![0; SIZE * SIZE * HEIGHT],
            env: vec![0; SIZE * SIZE * HEIGHT],
            used: [false; HEIGHT / SIZE],
            spawners: HashMap::new(),
            entities: Vec::new(),
        }
    }

    /// Puts a block, its rotation and filler into cell `i` (row `y`).
    pub fn put_block(&mut self, i: usize, y: i32, c: Cell) {
        if !self.spawners.is_empty() {
            self.spawners.remove(&i);
        }
        let s = y as usize / SIZE;
        if !self.used[s] {
            if c.block == 0 {
                return;
            }
            self.used[s] = true;
        }
        self.cells[i].block = c.block;
        self.cells[i].rotation = c.rotation;
        self.cells[i].filler = c.filler;
    }

    pub fn get(&self, x: usize, y: i32, z: usize) -> Cell {
        if (0..HEIGHT as i32).contains(&y) {
            self.cells[at(x, y, z)]
        } else {
            Cell::default()
        }
    }

    /// Writes a block (keeping the fluid) unless the cell holds something
    /// of higher priority.
    pub fn set_block(&mut self, x: usize, y: i32, z: usize, prio: u8, c: Cell) -> bool {
        if !(0..HEIGHT as i32).contains(&y) {
            return false;
        }
        let i = at(x, y, z);
        if prio & 31 < self.priority[i] & 31 {
            return false;
        }
        self.priority[i] = prio;
        self.put_block(i, y, c);
        true
    }

    /// Writes a fluid at its full level.
    pub fn set_fluid(&mut self, x: usize, y: i32, z: usize, prio: u8, fluid: u16) -> bool {
        self.set_fluid_level(x, y, z, prio, fluid, fluid_full(fluid))
    }

    pub fn set_fluid_level(
        &mut self,
        x: usize,
        y: i32,
        z: usize,
        prio: u8,
        fluid: u16,
        level: u8,
    ) -> bool {
        if !(0..HEIGHT as i32).contains(&y) {
            return false;
        }
        let i = at(x, y, z);
        if prio & 31 < self.priority[i] & 31 {
            return false;
        }
        self.priority[i] = prio;
        (self.cells[i].fluid, self.cells[i].level) = fluid_cell(fluid, level);
        true
    }

    /// Sets a cell's environment (`None` leaves it).
    pub fn set_env(&mut self, x: usize, y: i32, z: usize, env: Option<u16>) {
        if let Some(e) = env {
            if (0..HEIGHT as i32).contains(&y) {
                self.env[at(x, y, z)] = e;
            }
        }
    }

    /// Sets the environment of a whole column.
    pub fn set_env_column(&mut self, x: usize, z: usize, env: u16) {
        for y in 0..HEIGHT as i32 {
            self.env[at(x, y, z)] = env;
        }
    }
}

impl Chunk {
    pub fn prio(&self, x: usize, y: i32, z: usize) -> u8 {
        self.priority[at(x, y, z)] & 31
    }

    /// The raw priority, with the submerged mark (32).
    pub fn raw_prio(&self, x: usize, y: i32, z: usize) -> u8 {
        self.priority[at(x, y, z)]
    }

    /// The cave writing rule: cave fill does not replace what a cave
    /// prefab put (8), cave covers may replace cave fill.
    fn cave_rule(&mut self, x: usize, y: i32, z: usize, prio: u8) -> Option<usize> {
        if !(0..HEIGHT as i32).contains(&y) {
            return None;
        }
        let i = at(x, y, z);
        let old = self.priority[i] & 31;
        let current = if old == 8 && prio == 6 {
            6
        } else if old == 6 && prio == 5 {
            5
        } else {
            old
        };
        if prio < current {
            return None;
        }
        self.priority[i] = if old == 8 && prio == 6 { 8 } else { prio };
        Some(i)
    }

    pub fn set_block_cave(&mut self, x: usize, y: i32, z: usize, prio: u8, c: Cell) -> bool {
        let Some(i) = self.cave_rule(x, y, z, prio) else {
            return false;
        };
        self.put_block(i, y, c);
        true
    }

    pub fn set_fluid_cave(&mut self, x: usize, y: i32, z: usize, prio: u8, fluid: u16) -> bool {
        let Some(i) = self.cave_rule(x, y, z, prio) else {
            return false;
        };
        (self.cells[i].fluid, self.cells[i].level) = fluid_cell(fluid, fluid_full(fluid));
        true
    }

    /// Writes a cell whatever was there (its fluid at its full level).
    pub fn override_cell(&mut self, x: usize, y: i32, z: usize, prio: u8, c: Cell) {
        if !(0..HEIGHT as i32).contains(&y) {
            return;
        }
        let i = at(x, y, z);
        self.priority[i] = prio;
        (self.cells[i].fluid, self.cells[i].level) = fluid_cell(c.fluid, fluid_full(c.fluid));
        self.put_block(i, y, Cell { filler: 0, ..c });
    }

    /// The topmost row holding a block light does not pass through (0 if
    /// none).
    pub fn height(&self, x: usize, z: usize, info: &dyn super::caves::BlockInfo) -> i32 {
        let mut y = HEIGHT as i32 - 1;
        while y > 0 {
            let b = self.cells[at(x, y, z)].block;
            if b != 0 && !info.transparent(b) {
                break;
            }
            y -= 1;
        }
        y
    }
}

impl Default for Chunk {
    fn default() -> Self {
        Self::new()
    }
}

/// What one column of a chunk needs from the biome averaging.
pub struct ColumnPlan<'a> {
    pub blocks: &'a BiomeBlocks,
    pub x: i32,
    pub z: i32,
    pub noise: f64,
    pub lowest: i32,
    pub highest: i32,
}

/// Builds the blocks of a chunk: filling and surfaces, layers, covers,
/// column by column in the order the official server goes (x, then z),
/// with one random sequence for the whole chunk.
pub fn populate<'a>(
    seed: i32,
    chunk_x: i32,
    chunk_z: i32,
    out: &mut Chunk,
    plan: impl Fn(usize, usize) -> ColumnPlan<'a>,
    threshold: impl Fn(usize, usize, i32) -> f32,
) {
    let mut rng = Lcg::new(mix4(
        seed as i64,
        chunk_x as i64,
        chunk_z as i64,
        5647422603192711886,
    ));
    for cx in 0..SIZE {
        for cz in 0..SIZE {
            let p = plan(cx, cz);
            column(seed, out, cx, cz, &p, |y| threshold(cx, cz, y), &mut rng);
        }
    }
}

fn column(
    seed: i32,
    out: &mut Chunk,
    cx: usize,
    cz: usize,
    p: &ColumnPlan,
    threshold: impl Fn(i32) -> f32,
    rng: &mut Lcg,
) {
    let b = p.blocks;
    let mut surfaces: Vec<i32> = Vec::new();
    let mut y = p.highest;
    let mut empty = true;
    while y >= p.lowest {
        let t = threshold(y) as f64;
        if !(t > p.noise) && t != 1.0 {
            empty = true;
        } else {
            if out.set_block(cx, y, cz, 1, b.filling) {
                out.set_env(cx, y, cz, b.filling_env);
            }
            if empty {
                surfaces.push(y);
                empty = false;
            }
        }
        y -= 1;
    }
    if empty {
        surfaces.push(y);
    }
    while y >= 0 {
        out.set_block(cx, y, cz, 1, b.filling);
        y -= 1;
    }
    static_layers(seed, out, cx, cz, p.x, p.z, b);
    dynamic_layers(seed, out, cx, cz, p.x, p.z, b, &mut surfaces);
    covers(seed, out, cx, cz, p.x, p.z, b, &surfaces, rng);
}

fn put(out: &mut Chunk, cx: usize, y: i32, cz: usize, prio: u8, c: Cell) {
    put_env(out, cx, y, cz, prio, c, None);
}

/// Writes a block, then its fluid; each write that lands sets the cell's
/// environment.
fn put_env(out: &mut Chunk, cx: usize, y: i32, cz: usize, prio: u8, c: Cell, env: Option<u16>) {
    if out.set_block(cx, y, cz, prio, c) {
        out.set_env(cx, y, cz, env);
    }
    if out.set_fluid(cx, y, cz, prio, c.fluid) {
        out.set_env(cx, y, cz, env);
    }
}

fn static_layers(
    seed: i32,
    out: &mut Chunk,
    cx: usize,
    cz: usize,
    x: i32,
    z: i32,
    b: &BiomeBlocks,
) {
    for layer in &b.statics {
        let Some(e) = layer.active(seed, x, z) else {
            continue;
        };
        let min_v = floor(e.min.as_ref().unwrap().get(seed, x, z));
        let max_v = floor(e.max.as_ref().unwrap().get(seed, x, z));
        let min = min_v.max(0);
        let mut ly = max_v;
        let mut last = None;
        for i in 0..e.stack.entries.len() {
            let reps = e.stack.reps(i, seed, x, z);
            if reps <= 0 {
                continue;
            }
            let c = e.stack.entries[i].0;
            last = Some(c);
            for _ in 0..reps {
                ly -= 1;
                if out.get(cx, ly, cz).block != 0 {
                    put_env(out, cx, ly, cz, 2, c, layer.env);
                }
                if ly <= min {
                    return;
                }
            }
        }
        if e.stack.entries.is_empty() && layer.env.is_some() {
            let max = max_v.min(HEIGHT as i32);
            for y in (min..max).rev() {
                out.set_env(cx, y, cz, layer.env);
            }
        }
        if let Some(c) = last {
            while ly > min {
                ly -= 1;
                if out.get(cx, ly, cz).block != 0 {
                    put(out, cx, ly, cz, 2, c);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dynamic_layers(
    seed: i32,
    out: &mut Chunk,
    cx: usize,
    cz: usize,
    x: i32,
    z: i32,
    b: &BiomeBlocks,
    surfaces: &mut [i32],
) {
    for s in surfaces.iter_mut() {
        let surface = *s;
        let mut y = surface;
        let mut max_y = surface;
        'layers: for layer in &b.dynamics {
            let Some(e) = layer.active(seed, x, z) else {
                continue;
            };
            y += layer
                .offset
                .as_ref()
                .map_or(0, |o| floor(o.get(seed, x, z)));
            max_y = max_y.max(y);
            for i in 0..e.stack.entries.len() {
                let reps = e.stack.reps(i, seed, x, z);
                let c = e.stack.entries[i].0;
                for _ in 0..reps {
                    if y <= surface && out.get(cx, y, cz).block == 0 {
                        break 'layers;
                    }
                    put_env(out, cx, y, cz, 2, c, layer.env);
                    y -= 1;
                }
            }
        }
        if max_y > surface {
            *s = max_y;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn covers(
    seed: i32,
    out: &mut Chunk,
    cx: usize,
    cz: usize,
    x: i32,
    z: i32,
    b: &BiomeBlocks,
    surfaces: &[i32],
    rng: &mut Lcg,
) {
    if surfaces.is_empty() {
        return;
    }
    let parent_ok = |out: &Chunk, c: &Cover, y: i32, default: Cell| -> bool {
        if !(y > 0 && y < HEIGHT as i32) {
            return false;
        }
        let Some(ps) = &c.parents else {
            return true;
        };
        let below = out.get(cx, y - 1, cz);
        let block = if below.block == 0 {
            default.block
        } else {
            below.block
        };
        let fluid = if below.fluid == 0 {
            default.fluid
        } else {
            below.fluid
        };
        ps.contains(&(block, fluid))
    };
    for w in &b.water {
        for c in &b.covers {
            if c.on_water && c.column_ok(rng, seed, x, z) {
                let y = floor(w.max.get(seed, x, z)) + 1;
                if c.height_ok(rng, seed, x, z, y) && parent_ok(out, c, y, w.cell) {
                    let (cell, off) = c.pick(rng);
                    put(out, cx, y + off, cz, 3, cell);
                }
            }
        }
    }
    for &s in surfaces {
        let y = s + 1;
        for c in &b.covers {
            if !c.on_water
                && parent_ok(out, c, y, Cell::default())
                && c.column_ok(rng, seed, x, z)
                && c.height_ok(rng, seed, x, z, y)
            {
                let (cell, off) = c.pick(rng);
                put(out, cx, y + off, cz, 3, cell);
            }
        }
    }
}

/// One line per column, `x z: from-to=Block[@rotation][+Fluid] ...` over
/// runs of equal cells (nothing left out).
pub fn describe(c: &Chunk) -> Vec<String> {
    let mut lines = Vec::new();
    for x in 0..SIZE {
        for z in 0..SIZE {
            let mut s = format!("{x} {z}:");
            let mut prev: Option<String> = None;
            let mut start = 0;
            for y in 0..=HEIGHT as i32 {
                let cur = if y < HEIGHT as i32 {
                    let c = c.get(x, y, z);
                    (c.block != 0 || c.fluid != 0).then(|| cell_text(c))
                } else {
                    None
                };
                if cur != prev {
                    if let Some(p) = &prev {
                        s.push_str(&format!(" {start}-{}={p}", y - 1));
                    }
                    prev = cur;
                    start = y;
                }
            }
            lines.push(s);
        }
    }
    lines
}

pub fn cell_text(c: Cell) -> String {
    let mut t = block_name(c.block);
    if c.rotation != 0 {
        t.push_str(&format!("@{}", c.rotation));
    }
    if c.fluid != 0 {
        t.push('+');
        t.push_str(&fluid_name(c.fluid));
    }
    t
}

/// For comparisons: per layer, the active entry, offset and repetitions.
pub fn debug_layers(b: &BiomeBlocks, seed: i32, x: i32, z: i32) -> Vec<String> {
    let mut out = Vec::new();
    let reps = |e: &LayerEntry| -> String {
        (0..e.stack.entries.len())
            .map(|i| {
                format!(
                    " {}x{}",
                    block_name(e.stack.entries[i].0.block),
                    e.stack.reps(i, seed, x, z)
                )
            })
            .collect()
    };
    for l in &b.dynamics {
        let a = l.active(seed, x, z);
        let idx = a.map_or(-1, |a| {
            l.entries.iter().position(|e| std::ptr::eq(e, a)).unwrap() as i32
        });
        let off = l.offset.as_ref().map_or(0, |o| floor(o.get(seed, x, z)));
        out.push(format!(
            "dyn active={idx} off={off}{}",
            a.map(reps).unwrap_or_default()
        ));
    }
    for l in &b.statics {
        let a = l.active(seed, x, z);
        let idx = a.map_or(-1, |a| {
            l.entries.iter().position(|e| std::ptr::eq(e, a)).unwrap() as i32
        });
        let mut s = format!("static active={idx}");
        if let Some(e) = a {
            s.push_str(&format!(
                " min={:?} max={:?}{}",
                e.min.as_ref().unwrap().get(seed, x, z),
                e.max.as_ref().unwrap().get(seed, x, z),
                reps(e)
            ));
        }
        out.push(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_keys() {
        let c = parse_block("Rock_Stone|Yaw=90|Roll=180").unwrap();
        assert_eq!(block_name(c.block), "Rock_Stone");
        assert_eq!(c.rotation, 2 * 16 + 1);
        let f = parse_block("fluid#Water_Source").unwrap();
        assert_eq!((f.block, fluid_name(f.fluid).as_str()), (0, "Water_Source"));
    }

    #[test]
    fn a_range_without_noise_takes_its_middle() {
        let a = Amount {
            range: Range::Normal {
                min: 1.0,
                range: 4.0,
            },
            noise: None,
        };
        assert_eq!(a.get(0, 0, 0), 3.0);
    }

    #[test]
    fn priorities_keep_covers_over_layers() {
        let mut c = Chunk::new();
        let stone = parse_block("Rock_Stone").unwrap();
        let grass = parse_block("Plant_Grass").unwrap();
        assert!(c.set_block(0, 10, 0, 3, grass));
        assert!(!c.set_block(0, 10, 0, 2, stone));
        assert_eq!(c.get(0, 10, 0).block, grass.block);
        assert!(!c.set_block(0, 320, 0, 3, grass));
    }
}
