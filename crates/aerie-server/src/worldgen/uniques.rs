//! Unique prefabs: structures a zone places once per world (the spawn's
//! ruins, the temple), found once per seed, then pasted into the chunks
//! they reach; and the spawn point they give.
//!
//! In a unique zone they go to the zone's centre, moved until the climate
//! mask's distortion maps them back onto it. Elsewhere, random points
//! around an anchor are tried until one passes the rules (spacing from the
//! zone's earlier unique prefabs, noise mask, zone, biome, distance from
//! the zone border, height, ground block).

use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::blocks::{Cell, Chunk, Mask, parse_cells};
use super::caves::BlockMask;
use super::java::{Lcg, Text, floor, mix2};
use super::load::{Node, SeedPath, json_f64};
use super::placement::touches_chunk;
use super::prefabs::{Paste, Store, Turn, paste};
use super::zones::{Curve, HEIGHT};
use super::{Lookup, Seeded};

const SALT_CONTAINER: Text = Text::known(-11012162, 22);
const SALT_GENERATOR: Text = Text::known(686900752, 22);

/// The priority of unique prefabs without a category.
const UNIQUE_CATEGORY: i32 = i32::MAX;

/// A biome rule: `Zone.Name#Type`, each part optional (`*` or no name:
/// every biome).
pub(super) struct BiomeRule {
    pub(super) zone: Option<String>,
    pub(super) name: String,
    /// Tile biomes only (`true`), custom ones only (`false`), or both.
    pub(super) tile: Option<bool>,
}

impl BiomeRule {
    pub(super) fn parse(rule: &str) -> Result<BiomeRule> {
        let zone_mark = rule.find('.').map_or(-1, |i| i as i64);
        let type_mark = rule.find('#').map_or(-1, |i| i as i64);
        let zone = (zone_mark > 0).then(|| rule[..zone_mark as usize].to_string());
        let start = (zone_mark + 1) as usize;
        let end = if type_mark > zone_mark {
            type_mark as usize
        } else {
            rule.len()
        };
        let name = if start == end {
            "*".to_string()
        } else {
            rule[start..end].to_string()
        };
        let tile = if type_mark + 1 <= 0 {
            None
        } else {
            match &rule[(type_mark + 1) as usize..] {
                "Tile" => Some(true),
                "Custom" => Some(false),
                t => bail!("unknown biome type {t}"),
            }
        };
        Ok(BiomeRule { zone, name, tile })
    }
}

/// One unique prefab a zone places.
pub struct UniqueGen {
    pub name: String,
    priority: i32,
    keys: Vec<(String, Option<f64>)>,
    height: Option<Curve>,
    mask: Option<BlockMask>,
    turns: Option<Vec<Turn>>,
    biomes: Option<Vec<BiomeRule>>,
    map: Mask,
    parents: Option<Vec<(u16, u16)>>,
    anchor: (f64, f64),
    spawn_offset: [f64; 3],
    max_distance: f64,
    fit: bool,
    submerge: bool,
    on_water: bool,
    max_attempts: i32,
    exclusion2: f64,
    is_spawn: bool,
    border: f64,
    env: Option<u16>,
}

/// A zone's unique prefabs.
pub struct Uniques {
    off: i32,
    gens: Vec<UniqueGen>,
}

/// A unique prefab placed for a seed.
#[derive(Clone, Debug)]
pub struct Placed {
    pub name: String,
    pub priority: i32,
    pub at: [i32; 3],
    pub path: String,
    pub turn: Turn,
    /// (zone, index in the zone's list)
    pub from: (usize, usize),
    /// Horizontal bounds with what it may spawn, turned and placed.
    pub bounds: [i32; 4],
    exclusion2: f64,
}

fn categories(n: &Node) -> HashMap<String, i32> {
    const FILE: &str = "PrefabCategories.json";
    let mut out = HashMap::new();
    if n.src.exists(FILE) {
        if let Ok(v) = n.src.json(FILE) {
            for (k, v) in v.as_object().into_iter().flatten() {
                if let Some(p) = v.as_i64() {
                    out.insert(k.clone(), p as i32);
                }
            }
        }
    }
    out
}

fn vector(v: &Value, n: usize) -> Result<Vec<f64>> {
    Ok(match v {
        Value::Null => vec![0.0; n],
        Value::Array(a) if a.is_empty() => vec![0.0; n],
        Value::Array(a) if a.len() == 1 => vec![json_f64(&a[0])?; n],
        Value::Array(a) => (0..n)
            .map(|i| a.get(i).map_or(Err(anyhow!("short vector")), json_f64))
            .collect::<Result<_>>()?,
        Value::Object(o) => ["X", "Y", "Z"][..n]
            .iter()
            .map(|k| o.get(*k).map_or(Err(anyhow!("vector needs {k}")), json_f64))
            .collect::<Result<_>>()?,
        v => bail!("bad vector {v}"),
    })
}

impl UniqueGen {
    fn read(seed: SeedPath, n: &Node) -> Result<UniqueGen> {
        let seed = seed.append(SALT_GENERATOR);
        let category = n.str_or("Category", "")?;
        let priority = if category.is_empty() {
            UNIQUE_CATEGORY
        } else {
            categories(n)
                .get(&category)
                .copied()
                .unwrap_or(UNIQUE_CATEGORY)
        };
        let keys = match n.raw("Prefab") {
            Value::Array(a) => {
                let weights = match n.raw("Weights") {
                    Value::Array(w) => Some(w),
                    _ => None,
                };
                if weights.is_some_and(|w| w.len() != a.len()) {
                    bail!("prefab weights and names differ in length");
                }
                let mut keys = Vec::new();
                for (i, k) in a.iter().enumerate() {
                    let w = match weights {
                        Some(w) => Some(json_f64(&w[i])?),
                        None => None,
                    };
                    keys.push((k.as_str().unwrap_or_default().to_string(), w));
                }
                keys
            }
            Value::String(s) => vec![(s.clone(), None)],
            _ => bail!("a unique prefab needs Prefab"),
        };
        let c = match n.get("Config")? {
            Some(c) => c,
            None => Node::new(n.src, &Value::Null)?,
        };
        let height = match c.get("HeightThreshold")? {
            Some(h) => Some(Curve::read(seed, &h)?),
            None => None,
        };
        let mask = match c.get("Mask")? {
            Some(m) if !m.v.is_null() => Some(BlockMask::read(&m)?),
            _ => None,
        };
        let turns = match c.get("Rotations")? {
            None => None,
            Some(r) => Some(match &r.v {
                Value::Array(a) => a
                    .iter()
                    .map(|t| Turn::parse(t.as_str().unwrap_or_default()))
                    .collect::<Result<Vec<_>>>()?,
                Value::String(s) => vec![Turn::parse(s)?],
                v => bail!("bad rotations {v}"),
            }),
        };
        let biomes = match c.get("BiomeMask")? {
            Some(m) => match &m.v {
                Value::Array(a) => Some(
                    a.iter()
                        .map(|r| BiomeRule::parse(r.as_str().unwrap_or_default()))
                        .collect::<Result<Vec<_>>>()?,
                ),
                _ => None,
            },
            None => None,
        };
        let parents = match c.get("Parent")? {
            None => None,
            Some(p) => Some(
                parse_cells(&p.v)?
                    .iter()
                    .map(|c| (c.block, c.fluid))
                    .collect(),
            ),
        };
        if !c.has("Anchor") {
            bail!("a unique prefab needs an Anchor");
        }
        let anchor = vector(&c.req("Anchor")?.v, 2)?;
        let spawn_offset = match c.get("SpawnOffset")? {
            Some(o) => vector(&o.v, 3)?,
            None => vec![0.0, -5000.0, 0.0],
        };
        let exclusion = c.f64_or("ExclusionRadius", 50.0)?;
        Ok(UniqueGen {
            name: n.str_or("Name", "NO_NAME_GIVEN")?,
            priority,
            keys,
            height,
            mask,
            turns,
            biomes,
            map: Mask::read(seed, c.get("NoiseMask")?.as_ref())?,
            parents,
            anchor: (anchor[0], anchor[1]),
            spawn_offset: [spawn_offset[0], spawn_offset[1], spawn_offset[2]],
            max_distance: c.f64_or("MaxDistance", 100.0)?,
            fit: c.raw("FitHeightmap").as_bool().unwrap_or(false),
            submerge: c.raw("Submerge").as_bool().unwrap_or(false),
            on_water: c.raw("OnWater").as_bool().unwrap_or(false),
            max_attempts: c.f64_or("MaxAttempts", 5000.0)? as i32,
            exclusion2: exclusion * exclusion,
            is_spawn: c.raw("IsSpawn").as_bool().unwrap_or(false),
            border: c.f64_or("BorderExclusion", 25.0)?,
            env: super::blocks::read_env(&c)?,
        })
    }
}

impl Uniques {
    /// A zone's `UniquePrefabs` (`seed`: the zone's path).
    pub fn read(seed: SeedPath, zone: &Node) -> Result<Uniques> {
        let seed = seed.append(SALT_CONTAINER);
        let mut gens = Vec::new();
        if let Some(u) = zone.get("UniquePrefabs")? {
            if !u.v.is_null() {
                for (i, e) in u.req("Entries")?.array()?.iter().enumerate() {
                    gens.push(UniqueGen::read(
                        seed.append_str(&format!("-{i}")),
                        &Node::new(zone.src, e)?,
                    )?);
                }
            }
        }
        Ok(Uniques {
            off: seed.value(),
            gens,
        })
    }
}

/// The weighted pick among the files the keys name (no draw for one).
fn pick(store: &Store, keys: &[(String, Option<f64>)], rng: &mut Lcg) -> Result<String> {
    let mut list = Vec::new();
    for (k, w) in keys {
        let paths = store.resolve(k);
        let weight = w.map_or(1.0, |w| w / paths.len() as f64);
        for p in paths {
            list.push((p, weight));
        }
    }
    if list.is_empty() {
        bail!("no prefab found for {keys:?}");
    }
    if list.len() == 1 {
        return Ok(list.remove(0).0);
    }
    let sum = list.iter().fold(0.0, |a, e| a + e.1);
    let mut left = rng.next_double().min(0.99999) * sum;
    for (p, w) in list {
        left -= w;
        if left <= 9.99999999995449E-6 {
            return Ok(p);
        }
    }
    bail!("no prefab picked for {keys:?}")
}

/// A point turned a quarter turn at a time, in floating point.
fn turn_f64(t: Turn, x: f64, z: f64) -> (f64, f64) {
    match t.0 & 3 {
        0 => (x, z),
        1 => (z, -x),
        2 => (-x, -z),
        _ => (-z, x),
    }
}

/// The yaw a quarter turn stands for (radians, single precision).
fn turn_yaw(t: Turn) -> f32 {
    match t.0 & 3 {
        0 => 0.0,
        1 => (-std::f64::consts::PI / 2.0) as f32,
        2 => (-std::f64::consts::PI) as f32,
        _ => (-std::f64::consts::PI * 3.0 / 2.0) as f32,
    }
}

/// A spawn point: position and yaw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spawn {
    pub at: [f64; 3],
    pub yaw: f32,
}

/// The spawn points the unique prefabs give, shuffled as for the seed
/// (one far below the ground at (16.5, 16.5) when none does).
pub fn spawn_points(wg: &super::Generator, seed: i32, placed: &[Placed]) -> Vec<Spawn> {
    let mut list = Vec::new();
    for p in placed {
        let g = &wg.zones[p.from.0].uniques.gens[p.from.1];
        if !g.is_spawn {
            continue;
        }
        let (ox, oz) = turn_f64(p.turn, g.spawn_offset[0], g.spawn_offset[2]);
        list.push(Spawn {
            at: [
                ox + p.at[0] as f64 + 0.5,
                g.spawn_offset[1] + p.at[1] as f64,
                oz + p.at[2] as f64 + 0.5,
            ],
            yaw: 0.0 - turn_yaw(p.turn),
        });
    }
    if list.is_empty() {
        list.push(Spawn {
            at: [16.5, -2.1474836E9f32 as f64, 16.5],
            yaw: 0.0,
        });
    }
    let mut rng = Lcg::new((seed as i64).wrapping_mul(1494360372));
    for i in (1..list.len()).rev() {
        let j = rng.next_int(i as i32 + 1) as usize;
        list.swap(i, j);
    }
    list
}

impl Lookup<'_> {
    /// The unique prefabs of the world: those of the unique zones first (in
    /// the order the zones were placed), then the other zones' in zone
    /// order.
    pub fn unique_prefabs(&mut self, store: &Store) -> Result<Vec<Placed>> {
        let wg = self.wg;
        let seeded: &Seeded = self.seeded;
        let mut out = Vec::new();
        let mut visited = vec![false; wg.zones.len()];
        for &ui in &seeded.order {
            let u = &seeded.uniques[ui];
            let zi = wg
                .zones
                .iter()
                .position(|z| z.name == u.zone)
                .ok_or_else(|| anyhow!("no zone {}", u.zone))?;
            out.extend(self.zone_uniques(store, zi, Some(u.at))?);
            visited[zi] = true;
        }
        for zi in 0..wg.zones.len() {
            if !visited[zi] {
                out.extend(self.zone_uniques(store, zi, None)?);
            }
        }
        Ok(out)
    }

    fn zone_uniques(
        &mut self,
        store: &Store,
        zi: usize,
        centre: Option<(i32, i32)>,
    ) -> Result<Vec<Placed>> {
        let wg = self.wg;
        let seed = self.seeded.seed;
        let u = &wg.zones[zi].uniques;
        let mut rng = Lcg::new(seed.wrapping_add(u.off) as i64);
        let mut out: Vec<Placed> = Vec::new();
        for (gi, g) in u.gens.iter().enumerate() {
            let at = match centre {
                Some(c) => self.at_zone_centre(g, c)?,
                None => {
                    let mut failed = 0;
                    let found = loop {
                        let f = self.try_place(g, zi, &mut rng, &out)?;
                        failed += 1;
                        if f.is_some() || failed > g.max_attempts {
                            break f;
                        }
                    };
                    match found {
                        Some(a) => a,
                        None => {
                            let (x, z) = (floor(g.anchor.0), floor(g.anchor.1));
                            [x, self.unique_height(g, x, z)?, z]
                        }
                    }
                }
            };
            let path = pick(store, &g.keys, &mut rng)?;
            let turn = match &g.turns {
                Some(t) if !t.is_empty() => t[rng.next_int(t.len() as i32) as usize],
                _ => Turn(0),
            };
            let [x0, z0, x1, z1] = store.spread(&path)?;
            let (ax, az) = (turn.x(x0, z0), turn.z(x0, z0));
            let (bx, bz) = (turn.x(x1, z1), turn.z(x1, z1));
            out.push(Placed {
                name: g.name.clone(),
                priority: g.priority,
                at,
                path,
                turn,
                from: (zi, gi),
                bounds: [
                    at[0] + ax.min(bx),
                    at[2] + az.min(bz),
                    at[0] + ax.max(bx),
                    at[2] + az.max(bz),
                ],
                exclusion2: g.exclusion2,
            });
        }
        Ok(out)
    }

    /// The ground (or water level, for prefabs on water) at a column.
    fn unique_height(&mut self, g: &UniqueGen, x: i32, z: i32) -> Result<i32> {
        let c = self.column(x, z)?;
        let water = &self.wg.biome(&c).blocks.water;
        if g.on_water && !water.is_empty() {
            let seed = self.seeded.seed;
            let mut total = i32::MIN;
            for w in water {
                let (min, max) = (floor(w.min.get(seed, x, z)), floor(w.max.get(seed, x, z)));
                if min <= max && max > total {
                    total = max;
                }
            }
            return Ok(if total < 0 { i32::MIN } else { total });
        }
        self.height(x, z)
    }

    /// A unique zone's centre, moved so that the climate mask's distortion
    /// takes it back near the centre.
    fn at_zone_centre(&mut self, g: &UniqueGen, c: (i32, i32)) -> Result<[i32; 3]> {
        let seed = self.seeded.seed;
        let warp = &self.wg.climate.warp;
        let (mut x, mut z) = c;
        for _ in 0..8 {
            let px = floor(warp.x2(seed, x as f64, z as f64));
            let pz = floor(warp.y2(seed, x as f64, z as f64));
            x -= (px - c.0) / 2;
            z -= (pz - c.1) / 2;
        }
        Ok([x, self.unique_height(g, x, z)?, z])
    }

    fn biome_ok(&self, g: &UniqueGen, zi: usize, id: i32) -> Result<bool> {
        let Some(rules) = &g.biomes else {
            return Ok(true);
        };
        for r in rules {
            let zone = match &r.zone {
                Some(n) => self
                    .wg
                    .zones
                    .iter()
                    .find(|z| z.name == *n)
                    .ok_or_else(|| anyhow!("no zone {n}"))?,
                None => &self.wg.zones[zi],
            };
            let mut found = false;
            for (i, b) in zone.biomes.iter().enumerate() {
                let is_tile = i < zone.tiles;
                if r.tile.is_some_and(|t| t != is_tile) {
                    continue;
                }
                if r.name == "*" || b.name == r.name {
                    found = true;
                    if b.id == id {
                        return Ok(true);
                    }
                }
            }
            if !found {
                bail!("no biome {} in {}", r.name, zone.name);
            }
        }
        Ok(false)
    }

    fn try_place(
        &mut self,
        g: &UniqueGen,
        zi: usize,
        rng: &mut Lcg,
        earlier: &[Placed],
    ) -> Result<Option<[i32; 3]>> {
        let seed = self.seeded.seed;
        let distance = rng.next_double() * g.max_distance;
        let angle = rng.next_float() * (std::f64::consts::PI * 2.0) as f32;
        let x = g.anchor.0 + crate::trig::cos(angle) as f64 * distance;
        let z = g.anchor.1 + crate::trig::sin(angle) as f64 * distance;
        let (lx, lz) = (floor(x), floor(z));
        for e in earlier {
            let dx = e.at[0] as f64 - x;
            let dz = e.at[2] as f64 - z;
            let d = dx * dx + dz * dz;
            if d <= e.exclusion2 || d <= g.exclusion2 {
                return Ok(None);
            }
        }
        if !g.map.test(seed, lx, lz) {
            return Ok(None);
        }
        let c = self.column(lx, lz)?;
        if c.zone != zi {
            return Ok(None);
        }
        let biome = self.wg.biome(&c);
        if !self.biome_ok(g, zi, biome.id)? || c.border < g.border {
            return Ok(None);
        }
        let y = self.unique_height(g, lx, lz)?;
        if let Some(h) = &g.height {
            let (xf, zf) = (lx as f64, lz as f64);
            let t = h.at(seed, xf, zf, y, h.context(seed, xf, zf)) as f64;
            if !(t > 0.0 && (t >= 1.0 || t > rng.next_double())) {
                return Ok(None);
            }
        }
        // The ground block: what a cover of the biome would sink into the
        // ground there (drawn as block population would), then the top
        // block of its layers.
        let blocks = &biome.blocks;
        let accepts = |c: Cell| {
            g.parents
                .as_ref()
                .is_none_or(|p| p.iter().any(|e| *e == (c.block, c.fluid)))
        };
        let mut ground = None;
        for cover in &blocks.covers {
            if y < HEIGHT as i32
                && cover.column_ok(rng, seed, lx, lz)
                && cover.height_ok(rng, seed, lx, lz, y)
            {
                let (cell, offset) = cover.pick(rng);
                if offset == -1 {
                    ground = Some(cell);
                    break;
                }
            }
        }
        if let Some(gc) = ground {
            if gc != Cell::default() && !accepts(gc) {
                return Ok(None);
            }
        }
        let mut top = blocks.filling;
        for layer in &blocks.dynamics {
            if let Some(e) = layer.active(seed, lx, lz) {
                top = Cell::default();
                for (i, (cell, _)) in e.stack.entries.iter().enumerate() {
                    if e.stack.reps(i, seed, lx, lz) > 0 {
                        top = *cell;
                        break;
                    }
                }
                break;
            }
        }
        if !accepts(top) {
            return Ok(None);
        }
        Ok(Some([lx, y, lz]))
    }

    /// Pastes the unique prefabs that reach chunk (cx, cz).
    pub fn paste_uniques(
        &mut self,
        store: &Store,
        placed: &[Placed],
        cx: i32,
        cz: i32,
        out: &mut Chunk,
    ) -> Result<()> {
        let wg = self.wg;
        for p in placed {
            if !touches_chunk(cx, cz, p.bounds) {
                continue;
            }
            let g = &wg.zones[p.from.0].uniques.gens[p.from.1];
            let prefab = store.get(&p.path)?;
            let mask = g
                .mask
                .as_ref()
                .map(|m| move |cur: Cell, next: Cell| m.replaces(cur, next));
            let how = Paste {
                at: p.at,
                turn: p.turn,
                priority: if g.submerge { 41 } else { 9 },
                fit: g.fit,
                mask: mask.as_ref().map(|m| m as &dyn Fn(Cell, Cell) -> bool),
                seed: mix2(p.at[0] as i64, p.at[2] as i64).wrapping_mul(-1058827062),
                spawn: None,
                env: g.env,
            };
            let failed = std::cell::RefCell::new(None);
            let lk = std::cell::RefCell::new(&mut *self);
            let mut height = |x: i32, z: i32| match lk.borrow_mut().height(x, z) {
                Ok(h) => h,
                Err(e) => {
                    *failed.borrow_mut() = Some(e);
                    0
                }
            };
            paste(store, &prefab, &how, cx, cz, out, &mut height)?;
            if let Some(e) = failed.into_inner() {
                return Err(e);
            }
        }
        Ok(())
    }
}
