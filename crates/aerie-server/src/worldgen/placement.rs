//! Prefab placement: the prefabs a biome scatters over its surface (trees,
//! rocks, ruins), chosen per chunk after block population and caves.
//!
//! Each biome lists entries: prefab keys with weights and a pattern. The
//! pattern's grid of jittered points gives candidate positions; a point
//! keeps its candidate when it passes the pattern's noise mask, lies in
//! that biome, and its height, ground block and base pass the pattern's
//! rules. Every check draws from one random sequence seeded by the point,
//! in a fixed order. Candidates of a higher category priority then remove
//! the lower ones they overlap, and what is left is pasted into the chunk.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::Lookup;
use super::blocks::Mask;
use super::blocks::{Cell, Chunk};
use super::caves::BlockMask;
use super::java::{Lcg, Text, floor, mix2, mix3, random3};
use super::load::{Node, SeedPath, json_f64};
use super::noise::Range;
use super::prefabs::{Paste, Prefab, Store, Turn, paste};
use super::zones::{Curve, HEIGHT, PointGen};

const SALT_CONTAINER: Text = Text::known(-1447246513, 16);
const SALT_ENTRY: Text = Text::known(-1052423069, 21);
const SALT_PATTERN: Text = Text::known(2021356693, 23);

/// The priority of a pattern without a category (and of every category
/// the assets do not define).
const NO_CATEGORY: i32 = i32::MIN;

/// A check of the ground around a prefab's base.
#[derive(Clone, Copy, Debug)]
struct BaseCheck {
    /// The base's size as a share of the prefab's.
    scale: f32,
    /// The smallest prefab (largest side) the check applies to.
    size: i32,
    /// How far the ground may lie below the prefab's bottom.
    tolerance: i32,
}

/// Where and how the prefabs of an entry are placed.
pub struct Pattern {
    off: i32,
    pub priority: i32,
    points: PointGen,
    height: Option<Curve>,
    mask: Option<BlockMask>,
    map: Mask,
    parents: Option<Vec<(u16, u16)>>,
    turns: Option<Vec<Turn>>,
    displacement: Option<Range>,
    fit: bool,
    on_water: bool,
    deep: bool,
    submerge: bool,
    pub max_size: i32,
    exclusion: i32,
    base: Vec<BaseCheck>,
    /// The environment of the cells its prefabs reach (from the entry).
    env: Option<u16>,
}

/// An entry's prefabs once their keys are resolved.
struct Resolved {
    /// (path, weight)
    list: Vec<(String, f64)>,
    sum: f64,
    /// The largest side of any of them (spawned prefabs included).
    extents: i32,
}

/// Prefab keys with weights, placed along a pattern.
pub struct Entry {
    /// (key, weight given in the file)
    keys: Vec<(String, Option<f64>)>,
    pub pattern: Pattern,
    resolved: OnceLock<Resolved>,
}

/// A biome's prefab entries.
pub struct Container {
    pub entries: Vec<Entry>,
    /// The largest `MaxSize` of the entries' patterns.
    pub max_size: i32,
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

fn flag(n: &Node, k: &str) -> bool {
    n.raw(k).as_bool().unwrap_or(false)
}

impl Pattern {
    fn read(seed: SeedPath, n: &Node) -> Result<Pattern> {
        let seed = seed.append(SALT_PATTERN);
        let height = match n.get("HeightThreshold")? {
            Some(h) => Some(Curve::read(seed, &h)?),
            None => None,
        };
        let category = n.str_or("Category", "")?;
        let priority = if category.is_empty() {
            NO_CATEGORY
        } else {
            categories(n).get(&category).copied().unwrap_or(NO_CATEGORY)
        };
        let points = PointGen::read(
            seed,
            &n.get("GridGenerator")?
                .ok_or_else(|| anyhow!("a prefab pattern needs a GridGenerator"))?,
        )?;
        let mask = match n.get("Mask")? {
            Some(m) if !m.v.is_null() => Some(BlockMask::read(&m)?),
            _ => None,
        };
        let map = Mask::read(seed, n.get("NoiseMask")?.as_ref())?;
        let parents = match n.get("Parent")? {
            None => None,
            Some(p) => Some(
                super::blocks::parse_cells(&p.v)?
                    .iter()
                    .map(|c| (c.block, c.fluid))
                    .collect(),
            ),
        };
        let turns = match n.get("Rotations")? {
            None => None,
            Some(r) => Some(match &r.v {
                Value::Array(a) => {
                    if a.is_empty() {
                        bail!("an empty list of rotations");
                    }
                    a.iter()
                        .map(|t| Turn::parse(t.as_str().unwrap_or_default()))
                        .collect::<Result<Vec<_>>>()?
                }
                Value::String(s) => vec![Turn::parse(s)?],
                v => bail!("bad rotations {v}"),
            }),
        };
        let displacement = match n.get("Displacement")? {
            Some(d) => Some(Range::read(Some(&d), (0.0, 0.0))?),
            None => None,
        };
        let deep = flag(n, "DeepSearch");
        if deep && height.is_none() {
            bail!("a deep search needs a HeightThreshold");
        }
        let mut base = Vec::new();
        if let Value::Array(a) = n.raw("BaseChecks") {
            for c in a {
                let c = Node::new(n.src, c)?;
                base.push(BaseCheck {
                    scale: c.f64_or("BaseScale", 1.0)? as f32,
                    size: c.f64_or("PrefabSize", 20.0)? as i32,
                    tolerance: c.f64_or("HeightTolerance", 2.0)? as i32,
                });
            }
            // Largest prefab size first; equal sizes keep their order.
            base.sort_by(|a, b| b.size.cmp(&a.size));
        }
        Ok(Pattern {
            off: seed.value(),
            priority,
            points,
            height,
            mask,
            map,
            parents,
            turns,
            displacement,
            fit: flag(n, "FitHeightmap"),
            on_water: flag(n, "OnWater"),
            deep,
            submerge: n.raw("Submerge").as_bool().unwrap_or(false),
            max_size: n.f64_or("MaxSize", 5.0)? as i32,
            exclusion: n.f64_or("ExclusionRadius", 0.0)? as i32,
            base,
            env: None,
        })
    }

    /// The height rule at a row: always passes without a curve; a value
    /// between 0 and 1 is compared with a draw.
    fn height_ok(&self, seed: i32, x: i32, z: i32, y: i32, rng: &mut Lcg) -> bool {
        height_rule(self.height.as_ref(), seed, x, z, y, rng)
    }

    fn displacement(&self, seed: i32, x: i32, z: i32) -> i32 {
        match &self.displacement {
            None => 0,
            Some(r) => floor(r.value(random3(
                seed.wrapping_add(self.off) as i64,
                x as i64,
                z as i64,
            ))),
        }
    }
}

pub(super) fn height_rule(
    c: Option<&Curve>,
    seed: i32,
    x: i32,
    z: i32,
    y: i32,
    rng: &mut Lcg,
) -> bool {
    let Some(c) = c else {
        return true;
    };
    let (xf, zf) = (x as f64, z as f64);
    let t = c.at(seed, xf, zf, y, c.context(seed, xf, zf)) as f64;
    t > 0.0 && (t >= 1.0 || t > rng.next_double())
}

/// The prefab keys of an entry (`Prefab`: a key or a list) with the
/// weights given in `Weight`.
pub(super) fn read_keys(n: &Node, prefab: &Node) -> Result<Vec<(String, Option<f64>)>> {
    Ok(match &prefab.v {
        Value::Array(a) => {
            let weights = match n.raw("Weight") {
                Value::Array(w) => Some(w),
                Value::Null => None,
                v => bail!("bad prefab weights {v}"),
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
        v => vec![(v.as_str().unwrap_or_default().to_string(), None)],
    })
}

/// The prefab files the keys name, each with its weight: a listed weight
/// is shared by the files a key names.
pub(super) fn resolve_keys(
    store: &Store,
    keys: &[(String, Option<f64>)],
) -> Result<Vec<(String, f64)>> {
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
    Ok(list)
}

/// A weighted pick among (path, weight) for a value in 0..1.
pub(super) fn pick_weighted(list: &[(String, f64)], sum: f64, v: f64) -> Option<&str> {
    let mut left = v.min(0.99999) * sum;
    for (p, w) in list {
        left -= w;
        if left <= 9.99999999995449E-6 {
            return Some(p);
        }
    }
    None
}

impl Entry {
    fn read(seed: SeedPath, n: &Node) -> Result<Entry> {
        let seed = seed.append(SALT_ENTRY);
        let prefab = n
            .get("Prefab")?
            .ok_or_else(|| anyhow!("a prefab entry needs Prefab"))?;
        let keys = read_keys(n, &prefab)?;
        let mut pattern = Pattern::read(
            seed,
            &n.get("Pattern")?
                .ok_or_else(|| anyhow!("a prefab entry needs a Pattern"))?,
        )?;
        pattern.env = super::blocks::read_env(n)?;
        Ok(Entry {
            keys,
            pattern,
            resolved: OnceLock::new(),
        })
    }

    fn resolved(&self, store: &Store) -> Result<&Resolved> {
        if let Some(r) = self.resolved.get() {
            return Ok(r);
        }
        let list = resolve_keys(store, &self.keys)?;
        let sum = list.iter().fold(0.0, |a, e| a + e.1);
        let mut extents = 0;
        for (p, _) in &list {
            let [x0, z0, x1, z1] = store.spread(p)?;
            extents = extents.max(x1 - x0).max(z1 - z0);
        }
        Ok(self
            .resolved
            .get_or_init(|| Resolved { list, sum, extents }))
    }
}

impl Resolved {
    /// A weighted pick (no draw when there is one prefab).
    fn pick(&self, rng: &mut Lcg) -> Option<&str> {
        if self.list.len() == 1 {
            return Some(&self.list[0].0);
        }
        pick_weighted(&self.list, self.sum, rng.next_double())
    }
}

impl Container {
    /// A biome's `Prefabs`, if it has any (a value that is not an object
    /// with `Entries` gives an empty container).
    pub fn read(seed: SeedPath, biome: &Node) -> Result<Option<Container>> {
        let Some(n) = biome.get("Prefabs")? else {
            return Ok(None);
        };
        let seed = seed.append(SALT_CONTAINER);
        let mut entries = Vec::new();
        if let Some(a) = n.get("Entries")? {
            for (i, e) in a.array()?.iter().enumerate() {
                let e = Node::new(n.src, e)?;
                entries.push(
                    Entry::read(seed.append_str(&format!("-{i}")), &e)
                        .map_err(|err| anyhow!("prefab entry {i}: {err:#}"))?,
                );
            }
        }
        let max_size = entries
            .iter()
            .map(|e| e.pattern.max_size)
            .max()
            .unwrap_or(0);
        Ok(Some(Container { entries, max_size }))
    }
}

/// A prefab chosen to be placed.
struct Candidate {
    at: [i32; 3],
    turn: Turn,
    path: String,
    prefab: Arc<Prefab>,
    /// (zone, biome, entry)
    from: (usize, usize, usize),
}

/// A unique prefab already placed for the seed, as far as surface
/// prefabs care: where it is and its category priority.
#[derive(Clone, Copy, Debug)]
pub struct Exclusion {
    pub x: i32,
    pub z: i32,
    pub priority: i32,
}

fn intersects(a: [i32; 6], b: [i32; 6]) -> bool {
    a[3] >= b[0] && a[0] <= b[3] && a[4] >= b[1] && a[1] <= b[4] && a[5] >= b[2] && a[2] <= b[5]
}

/// A candidate's box: (min x, min y, min z, max x, max y, max z).
fn bounds(c: &Candidate) -> [i32; 6] {
    let [x0, z0, x1, z1] = c.prefab.turned(c.turn);
    [
        c.at[0] + x0,
        c.at[1] + c.prefab.min[1],
        c.at[2] + z0,
        c.at[0] + x1,
        c.at[1] + c.prefab.max[1],
        c.at[2] + z1,
    ]
}

/// Whether a box (min x, min z, max x, max z) reaches chunk (cx, cz).
pub fn touches_chunk(cx: i32, cz: i32, b: [i32; 4]) -> bool {
    cx * 32 + 31 >= b[0] && cx * 32 <= b[2] && cz * 32 + 31 >= b[1] && cz * 32 <= b[3]
}

impl Lookup<'_> {
    /// The height a deep search finds: the highest row the pattern's curve
    /// allows that is solid.
    fn deep_height(&mut self, x: i32, z: i32, curve: &Curve) -> Result<i32> {
        let m = self.mix(x, z)?;
        let noise = m.noise();
        let (lo, hi) = (curve.lowest_non_one(), curve.highest_non_zero());
        let mut y = m.highest(self.wg);
        while y > 0 {
            if y >= lo && y <= hi {
                let t = m.threshold(self.wg, self.seeded.seed, x, z, y);
                if t as f64 > noise || t == 1.0 {
                    return Ok(y);
                }
            }
            y -= 1;
        }
        Ok(0)
    }

    /// The biomes whose prefabs may reach chunk (cx, cz), by id:
    /// (zone, biome).
    fn prefab_biomes(&mut self, cx: i32, cz: i32) -> Result<Vec<(usize, usize)>> {
        let wg = self.wg;
        let seed = self.seeded.seed;
        let mut found: Vec<(i32, usize, usize)> = Vec::new();
        let mut add = |zone: usize, biome: usize| {
            let id = wg.zones[zone].biomes[biome].id;
            if !found.iter().any(|f| f.0 == id) {
                found.push((id, zone, biome));
            }
        };
        let (min_x, min_z) = (cx * 32 - 5, cz * 32 - 5);
        let (max_x, max_z) = (cx * 32 + 31 + 5, cz * 32 + 31 + 5);
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let c = self.column(x, z)?;
                if wg.biome(&c).prefabs.is_some() {
                    add(c.zone, c.biome);
                }
            }
        }
        // A coarse sweep further out, for prefabs of biomes not reaching
        // the chunk's own surroundings.
        let ext = wg.extents;
        let mut z = min_z - ext;
        while z <= max_z + ext {
            let mut x = min_x - ext;
            while x <= max_x + ext {
                if x < min_x || z < min_z || x > max_x || z > max_z {
                    let (zi, _) = wg.zone_at(self.seeded, x as f64, z as f64, 0.0)?;
                    let zone = &wg.zones[zi];
                    let e = zone.extents;
                    if x >= min_x - e && z >= min_z - e && x <= max_x + e && z <= max_z + e {
                        let tile = zone.tile_at(seed, x, z);
                        if zone.biomes[tile].prefabs.is_some() {
                            add(zi, tile);
                        }
                        let tile_id = zone.biomes[tile].id;
                        for (bi, b) in zone.biomes.iter().enumerate().skip(zone.tiles) {
                            let parent_ok = b
                                .custom
                                .as_ref()
                                .and_then(|r| r.parents.as_ref())
                                .is_none_or(|p| p.contains(&tile_id));
                            if b.prefabs.is_some() && parent_ok {
                                add(zi, bi);
                            }
                        }
                    }
                }
                x += 8;
            }
            z += 8;
        }
        found.sort_by_key(|f| f.0);
        Ok(found.into_iter().map(|f| (f.1, f.2)).collect())
    }

    /// Whether the ground at a candidate suits the pattern: the block a
    /// cover of the biome would sink into the ground there, if any, then
    /// the top block of its layers.
    fn parent_ok(
        &self,
        pattern: &Pattern,
        blocks: &super::blocks::BiomeBlocks,
        x: i32,
        y: i32,
        z: i32,
        rng: &mut Lcg,
    ) -> bool {
        let Some(parents) = &pattern.parents else {
            return true;
        };
        let seed = self.seeded.seed;
        let accepts = |c: Cell| parents.iter().any(|p| *p == (c.block, c.fluid));
        let mut ground = None;
        for cover in &blocks.covers {
            if y < HEIGHT as i32
                && cover.column_ok(rng, seed, x, z)
                && cover.height_ok(rng, seed, x, z, y)
            {
                let (cell, offset) = cover.pick(rng);
                if offset == -1 {
                    ground = Some(cell);
                    break;
                }
            }
        }
        if let Some(g) = ground {
            if g != Cell::default() && !accepts(g) {
                return false;
            }
        }
        let mut top = blocks.filling;
        for layer in &blocks.dynamics {
            if let Some(e) = layer.active(seed, x, z) {
                top = Cell::default();
                for (i, (cell, _)) in e.stack.entries.iter().enumerate() {
                    if e.stack.reps(i, seed, x, z) > 0 {
                        top = *cell;
                        break;
                    }
                }
                break;
            }
        }
        accepts(top)
    }

    /// Whether the ground under the edges of the prefab's base is high
    /// enough (only the first check that applies to its size counts).
    fn base_ok(
        &mut self,
        pattern: &Pattern,
        prefab: &Prefab,
        at: [i32; 3],
        turn: Turn,
    ) -> Result<bool> {
        if pattern.base.is_empty() {
            return Ok(true);
        }
        let [x0, z0, x1, z1] = prefab.turned(turn);
        let (min_x, min_z, max_x, max_z) = (at[0] + x0, at[2] + z0, at[0] + x1, at[2] + z1);
        let (size_x, size_z) = (max_x - min_x, max_z - min_z);
        let size = size_x.max(size_z);
        for check in &pattern.base {
            if size < check.size {
                continue;
            }
            let mid_x = (min_x + max_x) >> 1;
            let mid_z = (min_z + max_z) >> 1;
            let limit = at[1] + prefab.min[1] - check.tolerance;
            let rad_x = floor(((size_x >> 1) as f32 * check.scale) as f64);
            let rad_z = floor(((size_z >> 1) as f32 * check.scale) as f64);
            let edges = [
                (rad_x, mid_x - rad_x, mid_z),
                (rad_x, mid_x + rad_x, mid_z),
                (rad_z, mid_x, mid_z - rad_z),
                (rad_z, mid_x, mid_z + rad_z),
            ];
            for (r, hx, hz) in edges {
                // A small base is not checked along that axis.
                if r > 3 && self.height(hx, hz)? < limit {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        Ok(true)
    }

    /// The surface prefabs of the biomes, placed into chunk (cx, cz)
    /// (`out` holds the chunk after block population and caves). Prefabs
    /// of a lower category than a unique prefab within the pattern's
    /// exclusion radius are left out.
    pub fn surface_prefabs(
        &mut self,
        store: &Store,
        cx: i32,
        cz: i32,
        out: &mut Chunk,
        uniques: &[Exclusion],
    ) -> Result<()> {
        let wg = self.wg;
        let seed = self.seeded.seed;
        let mut candidates: Vec<(Candidate, i32)> = Vec::new();
        let mut min_priority = i32::MAX;
        for (zi, bi) in self.prefab_biomes(cx, cz)? {
            let biome = &wg.zones[zi].biomes[bi];
            let Some(container) = &biome.prefabs else {
                continue;
            };
            for (ei, entry) in container.entries.iter().enumerate() {
                let p = &entry.pattern;
                let res = entry.resolved(store)?;
                let prefab_seed = mix3(seed as i64, biome.id as i64, ei as i64 + 1);
                let ext = res.extents as f64;
                let mut points = Vec::new();
                p.points.collect(
                    seed,
                    ((cx * 32) as f64 - ext, (cz * 32) as f64 - ext),
                    ((cx * 32 + 31) as f64 + ext, (cz * 32 + 31) as f64 + ext),
                    |x, z| points.push((x, z)),
                );
                for (px, pz) in points {
                    let (x, z) = (floor(px), floor(pz));
                    let mut rng =
                        Lcg::new(mix3(prefab_seed, x as i64, z as i64).wrapping_mul(1609272495));
                    if !p.map.test(seed, x, z) {
                        continue;
                    }
                    if p.exclusion > 0 {
                        let r2 = p.exclusion as i64 * p.exclusion as i64;
                        let near = uniques.iter().any(|u| {
                            let (dx, dz) = (x as i64 - u.x as i64, z as i64 - u.z as i64);
                            p.priority < u.priority && dx * dx + dz * dz <= r2
                        });
                        if near {
                            continue;
                        }
                    }
                    let c = self.column(x, z)?;
                    if (c.zone, c.biome) != (zi, bi) {
                        continue;
                    }
                    let Some(path) = res.pick(&mut rng) else {
                        continue;
                    };
                    let prefab = store.get(path)?;
                    let turn = match &p.turns {
                        Some(t) => t[rng.next_int(t.len() as i32) as usize],
                        None => Turn(rng.next_int(4) as u8),
                    };
                    let ground = if p.on_water && p.deep {
                        let mut h = i32::MIN;
                        for w in &biome.blocks.water {
                            let max = floor(w.max.get(seed, x, z));
                            if max != i32::MIN && p.height_ok(seed, x, z, max, &mut rng) {
                                h = max;
                                break;
                            }
                        }
                        h
                    } else if p.on_water {
                        let mut total = i32::MIN;
                        for w in &biome.blocks.water {
                            let (min, max) =
                                (floor(w.min.get(seed, x, z)), floor(w.max.get(seed, x, z)));
                            if min <= max && max > total {
                                total = max;
                            }
                        }
                        if total < 0 { i32::MIN } else { total }
                    } else if p.deep {
                        self.deep_height(x, z, p.height.as_ref().unwrap())?
                    } else {
                        self.height(x, z)?
                    };
                    let y = ground.wrapping_add(p.displacement(seed, x, z));
                    if !p.height_ok(seed, x, z, y, &mut rng) {
                        continue;
                    }
                    if !self.parent_ok(p, &biome.blocks, x, y, z, &mut rng) {
                        continue;
                    }
                    if !self.base_ok(p, &prefab, [x, y, z], turn)? {
                        continue;
                    }
                    min_priority = min_priority.min(p.priority);
                    candidates.push((
                        Candidate {
                            at: [x, y, z],
                            turn,
                            path: path.to_string(),
                            prefab,
                            from: (zi, bi, ei),
                        },
                        p.priority,
                    ));
                }
            }
        }
        // Higher categories push out the lower ones they overlap.
        let mut dropped = vec![false; candidates.len()];
        for i in 0..candidates.len() {
            let (c, prio) = &candidates[i];
            if *prio <= min_priority || dropped[i] {
                continue;
            }
            let b = bounds(c);
            for j in 0..candidates.len() {
                let (o, oprio) = &candidates[j];
                if prio > oprio && intersects(b, bounds(o)) {
                    dropped[j] = true;
                }
            }
        }
        for (i, (c, _)) in candidates.iter().enumerate() {
            if dropped[i] {
                continue;
            }
            let [x0, z0, x1, z1] = store.spread(&c.path)?;
            let (ax, az) = (c.turn.x(x0, z0), c.turn.z(x0, z0));
            let (bx, bz) = (c.turn.x(x1, z1), c.turn.z(x1, z1));
            let spread = [
                c.at[0] + ax.min(bx),
                c.at[2] + az.min(bz),
                c.at[0] + ax.max(bx),
                c.at[2] + az.max(bz),
            ];
            if !touches_chunk(cx, cz, spread) {
                continue;
            }
            let p = &wg.zones[c.from.0].biomes[c.from.1]
                .prefabs
                .as_ref()
                .unwrap()
                .entries[c.from.2]
                .pattern;
            self.place(store, c, p, cx, cz, out)?;
        }
        Ok(())
    }

    fn place(
        &mut self,
        store: &Store,
        c: &Candidate,
        p: &Pattern,
        cx: i32,
        cz: i32,
        out: &mut Chunk,
    ) -> Result<()> {
        let seed = self.seeded.seed;
        let mask = p
            .mask
            .as_ref()
            .map(|m| move |cur: Cell, next: Cell| m.replaces(cur, next));
        let spawn = |x: i32, z: i32, y: i32, rng: &mut Lcg| p.height_ok(seed, x, z, y, rng);
        let how = Paste {
            at: c.at,
            turn: c.turn,
            priority: if p.submerge { 41 } else { 9 },
            fit: p.fit,
            mask: mask.as_ref().map(|m| m as &dyn Fn(Cell, Cell) -> bool),
            seed: mix2(c.at[0] as i64, c.at[2] as i64).wrapping_mul(-1058827062),
            spawn: if p.height.is_some() {
                Some(&spawn)
            } else {
                None
            },
            env: p.env,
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
        paste(store, &c.prefab, &how, cx, cz, out, &mut height)?;
        if let Some(e) = failed.into_inner() {
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turned_bounds_and_chunk_reach() {
        let p = Prefab {
            name: String::new(),
            cells: vec![],
            min: [-2, 0, -1],
            max: [3, 5, 4],
            children: vec![],
            spawners: Default::default(),
            entities: vec![],
        };
        assert_eq!(p.turned(Turn(0)), [-2, -1, 3, 4]);
        // (x, z) -> (z, -x): corners (-1, 2) and (4, -3).
        assert_eq!(p.turned(Turn(1)), [-1, -3, 4, 2]);
        assert_eq!(p.turned(Turn(2)), [-3, -4, 2, 1]);
        assert!(touches_chunk(0, 0, [31, 31, 40, 40]));
        assert!(!touches_chunk(0, 0, [32, 0, 40, 10]));
        assert!(touches_chunk(-1, 0, [-40, 0, -32, 10]));
        assert!(intersects([0, 0, 0, 2, 2, 2], [2, 2, 2, 3, 3, 3]));
        assert!(!intersects([0, 0, 0, 2, 2, 2], [3, 0, 0, 4, 2, 2]));
    }
}
