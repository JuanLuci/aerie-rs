//! What a chunk gets around its blocks: the water each biome fills up to
//! its levels (after caves and prefabs), the colour tint of each column,
//! and the environment of each column (cells may have their own, set by
//! layers, caves and prefabs as they write).

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::blocks::{BiomeBlocks, Cell, Chunk, SIZE, at, env_id, fluid_full};
use super::caves::BlockInfo;
use super::java::{Text, floor};
use super::load::{Node, SeedPath};
use super::noise::Prop;
use super::zones::HEIGHT;

const SALT_TINT: Text = Text::known(188001848, 14);
const SALT_TINT_DEFAULT: Text = Text::known(1103786975, 26);
const SALT_TINT_ENTRY: Text = Text::known(605523226, 19);
const SALT_ENV_ENTRY: Text = Text::known(-637587204, 21);

/// The colour a biome without one gets (red).
const NO_TINT: u32 = 0xFF0000;

/// How far around a column the tint is averaged (a disc).
pub const TINT_RADIUS: i32 = 4;

/// Values with weights, one picked per column along a noise (in 0..1).
pub struct Weighted<T> {
    items: Vec<(T, f64)>,
    sum: f64,
    noise: Option<Prop>,
}

impl<T: Copy> Weighted<T> {
    fn new(items: Vec<(T, f64)>, seed: SeedPath, n: Option<&Node>) -> Result<Self> {
        let sum = items.iter().map(|i| i.1).sum();
        let noise = if items.len() > 1 {
            let n = n
                .and_then(|n| n.get("Noise").transpose())
                .transpose()?
                .ok_or_else(|| anyhow!("several values need a Noise"))?;
            Some(Prop::read(seed, &n)?)
        } else {
            None
        };
        if items.is_empty() {
            bail!("no values");
        }
        Ok(Self { items, sum, noise })
    }

    pub fn get(&self, seed: i32, x: i32, z: i32) -> T {
        let Some(p) = &self.noise else {
            return self.items[0].0;
        };
        let mut left = p.get2(seed, x as f64, z as f64).min(0.99999) * self.sum;
        for (v, w) in &self.items {
            left -= w;
            if left <= 9.99999999995449E-6 {
                return *v;
            }
        }
        self.items[self.items.len() - 1].0
    }
}

/// A value per column: the first entry whose mask takes the column, or
/// the default.
pub struct ByColumn<T> {
    entries: Vec<(super::blocks::Mask, Weighted<T>)>,
    default: Weighted<T>,
}

impl<T: Copy> ByColumn<T> {
    pub fn get(&self, seed: i32, x: i32, z: i32) -> T {
        for (m, w) in &self.entries {
            if m.test(seed, x, z) {
                return w.get(seed, x, z);
            }
        }
        self.default.get(seed, x, z)
    }
}

/// Which node holds the default: `Default` of an object, else the node
/// itself when it is a value or an object (nothing for an array).
fn default_node<'a>(n: Option<&Node<'a>>) -> Result<Option<Node<'a>>> {
    let Some(n) = n else {
        return Ok(None);
    };
    Ok(match &n.v {
        Value::Null | Value::Array(_) => None,
        Value::Object(_) if n.has("Default") => n.get("Default")?,
        _ => Some(Node::new(n.src, &n.v)?),
    })
}

fn entries<'a>(n: Option<&Node<'a>>) -> Result<Vec<Node<'a>>> {
    let Some(a) = n.map(|n| n.get("Entries")).transpose()?.flatten() else {
        return Ok(vec![]);
    };
    a.array()?.iter().map(|e| Node::new(a.src, e)).collect()
}

/// A colour written as hex, with an optional `#` or `0x` (24 bits kept).
fn hex(s: &str) -> Result<u32> {
    let t = s.replace('#', "").replace("0x", "");
    let v = i64::from_str_radix(&t, 16).map_err(|_| anyhow!("bad colour {s}"))?;
    if v > i32::MAX as i64 || v < i32::MIN as i64 {
        bail!("bad colour {s}");
    }
    Ok(v as u32 & 0xFFFFFF)
}

/// Values listed under `key` (one, or an array with optional `Weights`).
fn listed<T>(n: &Node, key: &str, parse: impl Fn(&str) -> Result<T>) -> Result<Vec<(T, f64)>> {
    let v = n.req(key)?;
    match &v.v {
        Value::Array(a) => {
            let weights = match n.get("Weights")? {
                Some(w) => Some(w.array()?),
                None => None,
            };
            if weights.as_ref().is_some_and(|w| w.len() != a.len()) {
                bail!("{key} and Weights differ in length");
            }
            let mut out = Vec::new();
            for (i, e) in a.iter().enumerate() {
                let s = e.as_str().ok_or_else(|| anyhow!("{key}: expected text"))?;
                let w = match &weights {
                    Some(w) => super::load::json_f64(&w[i])?,
                    None => 1.0,
                };
                out.push((parse(s)?, w));
            }
            Ok(out)
        }
        _ => Ok(vec![(parse(v.as_str()?)?, 1.0)]),
    }
}

/// A biome's `Tint`.
pub fn read_tint(seed: SeedPath, n: Option<&Node>) -> Result<ByColumn<u32>> {
    let seed = seed.append(SALT_TINT);
    let colours = |n: Option<&Node>| -> Result<Vec<(u32, f64)>> {
        match n {
            None => Ok(vec![(NO_TINT, 1.0)]),
            Some(n) => match &n.v {
                Value::Null => Ok(vec![(NO_TINT, 1.0)]),
                Value::Object(_) => listed(n, "Colors", hex),
                _ => Ok(vec![(hex(n.as_str()?)?, 1.0)]),
            },
        }
    };
    let d = default_node(n)?;
    let dseed = seed.append(SALT_TINT_DEFAULT).append(SALT_TINT_ENTRY);
    let default = Weighted::new(colours(d.as_ref())?, dseed, d.as_ref())?;
    let mut list = Vec::new();
    for (i, e) in entries(n)?.iter().enumerate() {
        let s = seed.append_str(&format!("-{i}")).append(SALT_TINT_ENTRY);
        let w = Weighted::new(colours(Some(e))?, s, Some(e))?;
        list.push((mask(s, e)?, w));
    }
    Ok(ByColumn {
        entries: list,
        default,
    })
}

fn mask(seed: SeedPath, e: &Node) -> Result<super::blocks::Mask> {
    super::blocks::Mask::read(seed, e.get("NoiseMask")?.as_ref())
}

/// A biome's `Environment`.
pub fn read_envs(seed: SeedPath, n: Option<&Node>) -> Result<ByColumn<u16>> {
    let names = |n: Option<&Node>| -> Result<Vec<(u16, f64)>> {
        match n {
            None => Ok(vec![(0, 1.0)]),
            Some(n) => match &n.v {
                Value::Null => Ok(vec![(0, 1.0)]),
                Value::Object(_) => listed(n, "Names", |s| Ok(env_id(s))),
                _ => Ok(vec![(env_id(n.as_str()?), 1.0)]),
            },
        }
    };
    let d = default_node(n)?;
    let dseed = seed.append(SALT_ENV_ENTRY);
    let default = Weighted::new(names(d.as_ref())?, dseed, d.as_ref())?;
    let mut list = Vec::new();
    for (i, e) in entries(n)?.iter().enumerate() {
        let s = seed.append_str(&format!("-{i}")).append(SALT_ENV_ENTRY);
        let w = Weighted::new(names(Some(e))?, s, Some(e))?;
        list.push((mask(s, e)?, w));
    }
    Ok(ByColumn {
        entries: list,
        default,
    })
}

/// The tint of each column of a chunk (index `z * 32 + x`, `0xAARRGGBB`):
/// each channel averaged over the columns within the disc of radius 4.
/// `raw(dx, dz)` is the biome colour of the column at chunk-relative
/// (dx, dz), for dx and dz in -4..36.
pub fn tints(raw: impl Fn(i32, i32) -> u32) -> Vec<u32> {
    let r = TINT_RADIUS;
    let w = SIZE as i32 + 2 * r;
    let mut grid = vec![0u32; (w * w) as usize];
    for dx in -r..SIZE as i32 + r {
        for dz in -r..SIZE as i32 + r {
            grid[((dx + r) * w + dz + r) as usize] = raw(dx, dz);
        }
    }
    let mut out = vec![0u32; SIZE * SIZE];
    for x in 0..SIZE as i32 {
        for z in 0..SIZE as i32 {
            let (mut sr, mut sg, mut sb, mut n) = (0u32, 0u32, 0u32, 0u32);
            for ix in -r..=r {
                for iz in -r..=r {
                    if ix * ix + iz * iz <= r * r {
                        let c = grid[((x + ix + r) * w + z + iz + r) as usize];
                        sr += c >> 16 & 0xFF;
                        sg += c >> 8 & 0xFF;
                        sb += c & 0xFF;
                        n += 1;
                    }
                }
            }
            out[z as usize * SIZE + x as usize] =
                0xFF00_0000 | (sr / n) << 16 | (sg / n) << 8 | (sb / n);
        }
    }
    out
}

/// Fills each column with its biome's water: every water entry whose mask
/// takes the column fills its rows from its lowest to its highest level,
/// in cells nothing above the covers wrote (or that a submerged prefab
/// wrote). An entry with a block puts it there first (where allowed);
/// the fluid goes into every such cell that is not a full cube.
pub fn water<'a>(
    seed: i32,
    out: &mut Chunk,
    chunk: (i32, i32),
    biome: impl Fn(usize, usize) -> &'a BiomeBlocks,
    info: &dyn BlockInfo,
) {
    for lx in 0..SIZE {
        for lz in 0..SIZE {
            let (x, z) = (chunk.0 * 32 + lx as i32, chunk.1 * 32 + lz as i32);
            for w in &biome(lx, lz).water {
                if !w.mask.test(seed, x, z) {
                    continue;
                }
                let min = floor(w.min.get(seed, x, z));
                let max = floor(w.max.get(seed, x, z));
                for y in min.max(0)..=max.min(HEIGHT as i32 - 1) {
                    submerge(out, lx, y, lz, w.cell, info);
                }
            }
        }
    }
}

fn submerge(out: &mut Chunk, x: usize, y: i32, z: usize, w: Cell, info: &dyn BlockInfo) {
    let i = at(x, y, z);
    let raw = out.priority[i];
    let low = raw & 31 < 4;
    if !low && raw & 32 == 0 {
        return;
    }
    let block = if w.block != 0 && low {
        // Written at the cell's own priority, now marked.
        out.priority[i] = raw | 0xE0;
        out.put_block(
            i,
            y,
            Cell {
                block: w.block,
                ..Default::default()
            },
        );
        w.block
    } else {
        out.cells[i].block
    };
    if (block == 0 || info.known(block)) && !info.solid(block) {
        out.priority[i] |= 0xE0;
        let fluid = w.fluid;
        let level = fluid_full(fluid) & 15;
        let (f, l) = if level == 0 || fluid == 0 {
            (0, 0)
        } else {
            (fluid, level)
        };
        out.cells[i].fluid = f;
        out.cells[i].level = l;
    }
}

/// The full level of every fluid (`MaxFluidLevel`, following `Parent`;
/// 8 when nothing says), from the fluid definitions in `Assets.zip`.
pub fn read_fluid_levels(
    assets: &std::path::Path,
) -> Result<std::collections::HashMap<String, u8>> {
    use std::collections::HashMap;
    use std::io::Read;
    const DIR: &str = "Server/Item/Block/Fluids/";
    let file = std::fs::File::open(assets)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
    let mut defs: HashMap<String, Value> = HashMap::new();
    for i in 0..zip.len() {
        // Names from the central directory; only the fluids are opened.
        if !zip.name_for_index(i).is_some_and(|n| n.starts_with(DIR)) {
            continue;
        }
        let mut e = zip.by_index(i)?;
        let Some(name) = e
            .name()
            .strip_prefix(DIR)
            .and_then(|n| n.strip_suffix(".json"))
            .map(str::to_string)
        else {
            continue;
        };
        if name.contains('/') {
            continue;
        }
        let mut data = Vec::new();
        e.read_to_end(&mut data)?;
        defs.insert(name, super::load::parse_lenient(&data)?);
    }
    let level = |start: &str| -> u8 {
        let mut k = start.to_string();
        for _ in 0..32 {
            let Some(d) = defs.get(&k) else { break };
            if let Some(v) = d.get("MaxFluidLevel").and_then(Value::as_i64) {
                return v as u8;
            }
            match d.get("Parent").and_then(Value::as_str) {
                Some(p) => k = p.to_string(),
                None => break,
            }
        }
        8
    };
    Ok(defs.keys().map(|k| (k.clone(), level(k))).collect())
}
