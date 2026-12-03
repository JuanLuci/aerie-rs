//! The official world generator, rebuilt from the generation data in the
//! player's assets (spec 40). So far: the random numbers and noises, the
//! climate and zone map, biomes, the terrain height of every column, and
//! block population (filling, layers, covers).

// Solid (3D) noise and a few helpers are only used by caves and ores,
// the next steps of spec 40.
#![allow(dead_code)]

pub mod blocks;
pub mod capture;
pub mod caves;
pub mod climate;
pub mod finish;
pub mod fx;
pub mod java;
pub mod load;
pub mod noise;
pub mod placement;
pub mod prefabs;
pub mod simplex;
pub mod uniques;
pub mod zones;

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, bail};

pub use zones::{Column, Generator, Mix, Seeded};

/// A loaded generator and the unique zones placed for one seed. The
/// generator, the placement and the prefabs are shared by every
/// [`World::fork`]; only the remembered columns are a world's own, so
/// threads can each work on a fork with one copy of the generator.
pub struct World {
    pub wg: std::sync::Arc<Generator>,
    pub seeded: std::sync::Arc<Seeded>,
    pub prefabs: std::sync::Arc<prefabs::Store>,
    columns: fx::FxMap<(i32, i32), Column>,
    /// Columns worked out by any fork, kept between chunks (neighbouring
    /// chunks need many of the same ones).
    kept: std::sync::Arc<KeptColumns>,
    /// The unique prefabs, once found (shared by the forks).
    uniques: std::sync::Arc<std::sync::OnceLock<Vec<uniques::Placed>>>,
}

impl World {
    /// Loads the default world's generator from `Assets.zip` and places it
    /// for a world seed (the low 32 bits of the configured seed).
    pub fn open(assets: &Path, seed: i64) -> Result<World> {
        if noise::tables().is_none() {
            bail!(
                "the world generator tables are missing: run tools/gen.py (or tools/worldgen_tables.py)"
            );
        }
        // The prefab index and the fluid levels are read on threads of their
        // own while the generator's definitions are: they share nothing but
        // the zip (each opens its own), and neither names a block or fluid
        // (so the ids the generator gives them keep their order).
        let (wg, prefabs) = std::thread::scope(|s| -> Result<_> {
            let prefabs = s.spawn(|| prefabs::Store::open(assets));
            let levels = s.spawn(|| finish::read_fluid_levels(assets));
            let src = load::Source::open(assets)?;
            let levels = levels
                .join()
                .map_err(|_| anyhow::anyhow!("reading the fluid levels panicked"))??;
            blocks::set_fluid_levels(&levels);
            let wg = Generator::read(&src)?;
            let prefabs = prefabs
                .join()
                .map_err(|_| anyhow::anyhow!("reading the prefab index panicked"))??;
            Ok((wg, prefabs))
        })?;
        let seeded = wg.seeded(seed as i32);
        let prefabs = std::sync::Arc::new(prefabs);
        Ok(World {
            wg: std::sync::Arc::new(wg),
            seeded: std::sync::Arc::new(seeded),
            prefabs,
            columns: Default::default(),
            kept: std::sync::Arc::new(KeptColumns::new()),
            uniques: Default::default(),
        })
    }

    /// Another handle on the same generator, with columns of its own (for
    /// another thread).
    pub fn fork(&self) -> World {
        World {
            wg: self.wg.clone(),
            seeded: self.seeded.clone(),
            prefabs: self.prefabs.clone(),
            columns: Default::default(),
            kept: self.kept.clone(),
            uniques: self.uniques.clone(),
        }
    }

    pub fn seed(&self) -> i32 {
        self.seeded.seed
    }

    /// The generator with this world's remembered columns.
    pub fn lookup(&mut self) -> Lookup<'_> {
        Lookup {
            wg: &self.wg,
            seeded: &self.seeded,
            columns: &mut self.columns,
            kept: &self.kept,
        }
    }

    /// Zone, biome and height noise of a column (remembered).
    pub fn column(&mut self, x: i32, z: i32) -> Result<Column> {
        self.lookup().column(x, z)
    }

    /// The biomes around a column, for its height.
    pub fn mix(&mut self, x: i32, z: i32) -> Result<Mix> {
        self.lookup().mix(x, z)
    }

    /// The terrain height of a column: its topmost solid row.
    pub fn height(&mut self, x: i32, z: i32) -> Result<i32> {
        self.lookup().height(x, z)
    }

    /// The chunk after block population, caves and the biomes' surface
    /// prefabs (`only`: just these cave types, as `zone#index`).
    pub fn chunk_surface(
        &mut self,
        cx: i32,
        cz: i32,
        info: &dyn caves::BlockInfo,
        only: Option<&[String]>,
    ) -> Result<blocks::Chunk> {
        let mut out = self.chunk_caves(cx, cz, info, only)?;
        let store = self.prefabs.clone();
        let placed = self.unique_prefabs()?;
        let near: Vec<placement::Exclusion> = placed
            .iter()
            .map(|p| placement::Exclusion {
                x: p.at[0],
                z: p.at[2],
                priority: p.priority,
            })
            .collect();
        let mut lk = self.lookup();
        lk.surface_prefabs(&store, cx, cz, &mut out, &near)?;
        lk.paste_uniques(&store, &placed, cx, cz, &mut out)?;
        Ok(out)
    }

    /// Chunk (cx, cz) as the world gets it: blocks (with rotations and
    /// fillers) and fluids (with levels) after block population, caves,
    /// prefabs and water; the environment of each cell; the tint of each
    /// column. `info` gives the block properties the generator needs (see
    /// `capture::CapturedInfo::from_registry`).
    pub fn generate(&mut self, cx: i32, cz: i32, info: &dyn caves::BlockInfo) -> Result<Generated> {
        let mut out = self.chunk_surface(cx, cz, info, None)?;
        self.finish(cx, cz, &mut out, info)?;
        let seed = self.seed();
        let mut raw = Vec::with_capacity(40 * 40);
        for dx in -finish::TINT_RADIUS..32 + finish::TINT_RADIUS {
            for dz in -finish::TINT_RADIUS..32 + finish::TINT_RADIUS {
                let (x, z) = (cx * 32 + dx, cz * 32 + dz);
                let c = self.column(x, z)?;
                raw.push(self.wg.biome(&c).blocks.tint.get(seed, x, z));
            }
        }
        let w = 32 + 2 * finish::TINT_RADIUS;
        let tints = finish::tints(|dx, dz| {
            raw[((dx + finish::TINT_RADIUS) * w + dz + finish::TINT_RADIUS) as usize]
        });
        let mut spawners: Vec<(usize, String)> = out.spawners.into_iter().collect();
        spawners.sort();
        Ok(Generated {
            cells: out.cells,
            env: out.env,
            tints,
            spawners,
            entities: out.entities,
        })
    }

    /// The last step: each biome's water.
    fn finish(
        &mut self,
        cx: i32,
        cz: i32,
        out: &mut blocks::Chunk,
        info: &dyn caves::BlockInfo,
    ) -> Result<()> {
        let mut cols = Vec::with_capacity(32 * 32);
        for lx in 0..32 {
            for lz in 0..32 {
                cols.push(self.column(cx * 32 + lx, cz * 32 + lz)?);
            }
        }
        let wg = &self.wg;
        finish::water(
            self.seeded.seed,
            out,
            (cx, cz),
            |lx, lz| &wg.biome(&cols[lx * 32 + lz]).blocks,
            info,
        );
        Ok(())
    }

    /// The unique prefabs of the world (found once).
    pub fn unique_prefabs(&mut self) -> Result<Vec<uniques::Placed>> {
        if let Some(u) = self.uniques.get() {
            return Ok(u.clone());
        }
        let store = self.prefabs.clone();
        let u = self.lookup().unique_prefabs(&store)?;
        Ok(self.uniques.get_or_init(|| u).clone())
    }

    /// Where players spawn: the spawn points the unique prefabs give, in
    /// the order the seed shuffles them.
    pub fn spawn_points(&mut self) -> Result<Vec<uniques::Spawn>> {
        let placed = self.unique_prefabs()?;
        Ok(uniques::spawn_points(&self.wg, self.seed(), &placed))
    }

    pub fn zone_name(&self, c: &Column) -> &str {
        &self.wg.zones[c.zone].name
    }

    pub fn biome_name(&self, c: &Column) -> &str {
        &self.wg.biome(c).name
    }

    /// The blocks of chunk (cx, cz) after block population (filling,
    /// layers, covers).
    pub fn chunk_blocks(&mut self, cx: i32, cz: i32) -> Result<blocks::Chunk> {
        let mut mixes = Vec::with_capacity(32 * 32);
        let mut cols = Vec::with_capacity(32 * 32);
        for lx in 0..32 {
            for lz in 0..32 {
                let (x, z) = (cx * 32 + lx, cz * 32 + lz);
                mixes.push(self.mix(x, z)?);
                cols.push(self.column(x, z)?);
            }
        }
        let wg = &self.gen_ref();
        let seed = self.seeded.seed;
        let mut out = blocks::Chunk::new();
        for lx in 0..32 {
            for lz in 0..32 {
                let (x, z) = (cx * 32 + lx as i32, cz * 32 + lz as i32);
                let env = wg.biome(&cols[lx * 32 + lz]).blocks.envs.get(seed, x, z);
                out.set_env_column(lx, lz, env);
            }
        }
        blocks::populate(
            seed,
            cx,
            cz,
            &mut out,
            |lx, lz| {
                let i = lx * 32 + lz;
                let m = &mixes[i];
                blocks::ColumnPlan {
                    blocks: &wg.biome(&cols[i]).blocks,
                    x: cx * 32 + lx as i32,
                    z: cz * 32 + lz as i32,
                    noise: m.noise(),
                    lowest: m.lowest(wg),
                    highest: m.highest(wg),
                }
            },
            |lx, lz, y| {
                mixes[lx * 32 + lz].threshold(wg, seed, cx * 32 + lx as i32, cz * 32 + lz as i32, y)
            },
        );
        Ok(out)
    }

    /// The chunk after block population and the caves Aerie builds
    /// (`only`: just these cave types, as `zone#index`).
    pub fn chunk_caves(
        &mut self,
        cx: i32,
        cz: i32,
        info: &dyn caves::BlockInfo,
        only: Option<&[String]>,
    ) -> Result<blocks::Chunk> {
        let mut out = self.chunk_blocks(cx, cz)?;
        let wg = self.wg.clone();
        let caves = &wg.caves;
        let names: Vec<String> = self.wg.zones.iter().map(|z| z.name.clone()).collect();
        let seed = self.seed();
        let store = self.prefabs.clone();
        let failed = std::cell::RefCell::new(None);
        let carved;
        {
            let cell = std::cell::RefCell::new(&mut *self);
            let mut zone_at = |x: i32, z: i32| -> usize {
                let r = cell.borrow_mut().column(x, z);
                match r {
                    Ok(c) => c.zone,
                    Err(e) => {
                        *failed.borrow_mut() = Some(e);
                        usize::MAX
                    }
                }
            };
            let mut height =
                |x: i32, z: i32| -> i32 { cell.borrow_mut().height(x, z).unwrap_or(0) };
            let mut biome = |x: i32, z: i32| -> i32 {
                let mut w = cell.borrow_mut();
                match w.column(x, z) {
                    Ok(c) => w.wg.biome(&c).id,
                    Err(e) => {
                        *failed.borrow_mut() = Some(e);
                        -1
                    }
                }
            };
            let filter = |zi: usize, ti: usize| {
                only.is_none_or(|o| o.iter().any(|s| *s == format!("{}#{ti}", names[zi])))
            };
            carved = caves.carve(
                seed,
                cx,
                cz,
                &mut out,
                info,
                &mut zone_at,
                &mut height,
                &filter,
                &mut biome,
                &store,
            );
        }
        carved?;
        if let Some(e) = failed.into_inner() {
            return Err(e);
        }
        Ok(out)
    }

    /// The cave types Aerie builds, as `zone#index`.
    pub fn supported_caves(&self) -> Vec<String> {
        let c = Some(&self.wg.caves);
        let mut out = Vec::new();
        for (zi, types) in c
            .as_ref()
            .map(|c| &c.zones)
            .into_iter()
            .flatten()
            .enumerate()
        {
            for (ti, t) in types.iter().enumerate() {
                if t.supported {
                    out.push(format!("{}#{ti}", self.wg.zones[zi].name));
                }
            }
        }
        out
    }

    fn gen_ref(&self) -> &Generator {
        &self.wg
    }

    /// Forgets remembered columns (they take memory).
    pub fn forget(&mut self) {
        self.columns.clear();
    }
}

/// Per column: `x z tint=AARRGGBB:` then runs of equal cells over every
/// row, as `Block[@rotation][^filler][+Fluid~level]/Environment`.
pub fn describe_full(g: &Generated) -> Vec<String> {
    let text = |i: usize| {
        let c = g.cells[i];
        let mut t = blocks::block_name(c.block);
        if c.rotation != 0 {
            t.push_str(&format!("@{}", c.rotation));
        }
        if c.filler != 0 {
            t.push_str(&format!("^{}", c.filler));
        }
        if c.fluid != 0 || c.level != 0 {
            t.push_str(&format!("+{}~{}", blocks::fluid_name(c.fluid), c.level));
        }
        t.push('/');
        t.push_str(&blocks::env_name(g.env[i]));
        t
    };
    let mut lines = Vec::new();
    for x in 0..32 {
        for z in 0..32 {
            let mut s = format!("{x} {z} tint={:08x}:", g.tints[z * 32 + x]);
            let mut prev: Option<String> = None;
            let mut start = 0;
            for y in 0..=zones::HEIGHT as i32 {
                let cur = (y < zones::HEIGHT as i32).then(|| text(blocks::at(x, y, z)));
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

/// A generated chunk.
pub struct Generated {
    /// Every cell, at index `(y * 32 + z) * 32 + x` (`blocks::at`), y from
    /// 0 to 319: block (`blocks::block_name`), rotation index, filler
    /// offset (packed), fluid (`blocks::fluid_name`) and fluid level.
    pub cells: Vec<blocks::Cell>,
    /// The environment of every cell, same index (`blocks::env_name`).
    pub env: Vec<u16>,
    /// The tint of every column, at index `z * 32 + x`, as `0xAARRGGBB`.
    pub tints: Vec<u32>,
    /// The cells a prefab left with a block-spawner table, by index (same
    /// as `cells`) with the table's id, in index order. The world replaces
    /// them when it takes the chunk (`crate::spawners`).
    pub spawners: Vec<(usize, String)>,
    /// The spawn markers and suppressors placed by the prefabs pasted
    /// into the chunk (whose column falls in it), world positions.
    pub entities: Vec<prefabs::Entity>,
}

/// The generator and the columns worked out so far, for lookups that
/// borrow the generator's definitions while remembering columns.
pub struct Lookup<'a> {
    pub wg: &'a Generator,
    pub seeded: &'a Seeded,
    columns: &'a mut fx::FxMap<(i32, i32), Column>,
    kept: &'a KeptColumns,
}

/// Columns kept for every fork, in shards (each with its own lock); a
/// shard holding `KEPT_SHARD` new columns starts afresh, keeping the last
/// lot as old ones (a column found among the old ones is new again).
pub struct KeptColumns {
    shards: Vec<std::sync::Mutex<[fx::FxMap<(i32, i32), Column>; 2]>>,
}

const KEPT_SHARDS: usize = 64;
const KEPT_SHARD: usize = 2048;

impl KeptColumns {
    fn new() -> Self {
        Self {
            shards: (0..KEPT_SHARDS).map(|_| Default::default()).collect(),
        }
    }

    fn shard(&self, x: i32, z: i32) -> &std::sync::Mutex<[fx::FxMap<(i32, i32), Column>; 2]> {
        // Neighbouring 8x8 blocks of columns share a shard.
        let h = ((x >> 3) as u32).wrapping_mul(0x9e37_79b1)
            ^ ((z >> 3) as u32).wrapping_mul(0x85eb_ca6b);
        &self.shards[(h >> 26) as usize % KEPT_SHARDS]
    }

    fn get(&self, x: i32, z: i32) -> Option<Column> {
        let mut s = self.shard(x, z).lock().unwrap();
        if let Some(c) = s[0].get(&(x, z)) {
            return Some(*c);
        }
        let c = s[1].remove(&(x, z))?;
        Self::put(&mut s, x, z, c);
        Some(c)
    }

    fn insert(&self, x: i32, z: i32, c: Column) {
        Self::put(&mut self.shard(x, z).lock().unwrap(), x, z, c);
    }

    fn put(s: &mut [fx::FxMap<(i32, i32), Column>; 2], x: i32, z: i32, c: Column) {
        if s[0].len() >= KEPT_SHARD {
            s[1] = std::mem::take(&mut s[0]);
        }
        s[0].insert((x, z), c);
    }
}

impl Lookup<'_> {
    /// Zone, biome and height noise of a column (remembered).
    pub fn column(&mut self, x: i32, z: i32) -> Result<Column> {
        if let Some(c) = self.columns.get(&(x, z)) {
            return Ok(*c);
        }
        let c = match self.kept.get(x, z) {
            Some(c) => c,
            None => {
                let c = self.wg.column(self.seeded, x, z)?;
                self.kept.insert(x, z, c);
                c
            }
        };
        self.columns.insert((x, z), c);
        Ok(c)
    }

    /// The biomes around a column, for its height.
    pub fn mix(&mut self, x: i32, z: i32) -> Result<Mix> {
        let centre = self.column(x, z)?;
        let r = self.wg.biome(&centre).radius;
        for ix in -r..=r {
            for iz in -r..=r {
                self.column(x + ix, z + iz)?;
            }
        }
        let cols = &self.columns;
        Ok(Mix::around(self.wg, &centre, |ix, iz| {
            cols[&(x + ix, z + iz)]
        }))
    }

    /// The terrain height of a column: its topmost solid row.
    pub fn height(&mut self, x: i32, z: i32) -> Result<i32> {
        let m = self.mix(x, z)?;
        Ok(m.height(self.wg, self.seeded.seed, x, z))
    }
}

/// `aerie-server worldgen ...`: prints what the generator gives, for
/// comparing with the official server.
///
/// ```text
/// worldgen --assets Assets.zip --seed N cols X0 Z0 X1 Z1 [STEP]
/// ```
///
/// One line per column: `x z zone biome noise border height`, the two
/// numbers as the bits of the 64-bit floating point value.
pub fn cli(args: &[String]) -> Result<()> {
    let mut assets = None;
    let mut seed: i64 = 0;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--assets" => assets = it.next().cloned(),
            "--seed" => seed = it.next().map_or(Ok(0), |s| s.parse())?,
            _ => rest.push(a.clone()),
        }
    }
    if rest.first().map(String::as_str) == Some("noise") {
        // Lines `noise KIND SEED X Y [Z]` on stdin, each answered with the
        // bits of the value.
        for line in std::io::stdin().lines() {
            let line = line?;
            let a: Vec<&str> = line.split_whitespace().collect();
            if a.len() < 5 {
                continue;
            }
            let s: i32 = a[2].parse()?;
            let n: Vec<f64> = a[3..].iter().map(|v| v.parse()).collect::<Result<_, _>>()?;
            let v = match (a[1], n.len()) {
                ("simplex2", 2) => simplex::simplex2(s, n[0], n[1]),
                ("open2", 2) => simplex::open2(s, n[0], n[1]),
                ("simplex3", 3) => simplex::simplex3(s, n[0], n[1], n[2]),
                ("open3", 3) => simplex::open3(s, n[0], n[1], n[2]),
                _ => f64::NAN,
            };
            println!("{line} {:x}", v.to_bits());
        }
        return Ok(());
    }
    let Some(assets) = assets else {
        bail!("usage: worldgen --assets Assets.zip --seed N cols X0 Z0 X1 Z1 [STEP]");
    };
    let mut w = World::open(Path::new(&assets), seed)?;
    for u in &w.seeded.uniques {
        eprintln!("unique zone {} at {:?}", u.zone, u.at);
    }
    match rest.first().map(String::as_str) {
        Some("cols") => {
            let n: Vec<i32> = rest[1..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            if n.len() < 4 {
                bail!("cols X0 Z0 X1 Z1 [STEP]");
            }
            let step = n.get(4).copied().unwrap_or(1).max(1);
            let mut x = n[0];
            while x <= n[2] {
                let mut z = n[1];
                while z <= n[3] {
                    let c = w.column(x, z)?;
                    let h = w.height(x, z)?;
                    println!(
                        "{x} {z} {} {} {} {} {h}",
                        w.zone_name(&c),
                        w.biome_name(&c),
                        c.noise.to_bits() as i64,
                        c.border.to_bits() as i64
                    );
                    z += step;
                }
                if w.columns.len() > 2_000_000 {
                    w.forget();
                }
                x += step;
            }
        }
        Some("blocks") => {
            let n: Vec<i32> = rest[1..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            if n.len() < 2 {
                bail!("blocks CX CZ");
            }
            let c = w.chunk_blocks(n[0], n[1])?;
            for l in blocks::describe(&c) {
                println!("{l}");
            }
        }
        Some("layers") => {
            let n: Vec<i32> = rest[1..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            let (x, z) = (n[0], n[1]);
            let c = w.column(x, z)?;
            let s = w.seed();
            for l in blocks::debug_layers(&w.wg.biome(&c).blocks, s, x, z) {
                println!("{l}");
            }
        }
        Some("compare") => {
            // Blocks of every complete chunk of a capture against ours:
            // totals, then the most frequent differences (ours -> theirs).
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("compare CAPTURE"))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            let (mut same, mut differ) = (0u64, 0u64);
            let mut pairs: HashMap<(String, String), u64> = HashMap::new();
            let chunks = cap.columns();
            for &(cx, cz) in &chunks {
                let c = w.chunk_caves(cx, cz, &info, None)?;
                for lx in 0..32 {
                    for lz in 0..32 {
                        for y in 0..zones::HEIGHT as i32 {
                            let ours = blocks::block_name(c.get(lx, y, lz).block);
                            let theirs = cap.name(
                                cap.block(cx * 32 + lx as i32, y, cz * 32 + lz as i32)
                                    .unwrap_or(0),
                            );
                            let theirs = if theirs.is_empty() { "Empty" } else { theirs };
                            if ours == theirs {
                                same += 1;
                            } else {
                                differ += 1;
                                *pairs.entry((ours, theirs.to_string())).or_default() += 1;
                            }
                        }
                    }
                }
                w.forget();
            }
            println!(
                "{} chunks, {same} cells equal, {differ} differ",
                chunks.len()
            );
            let mut v: Vec<_> = pairs.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            for ((a, b), n) in v.iter().take(40) {
                println!("{n:>8} {a} -> {b}");
            }
        }
        Some("captured") => {
            // A captured chunk in the same form as `blocks`.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("captured CAPTURE CX CZ"))?;
            let n: Vec<i32> = rest[2..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let mut c = blocks::Chunk::new();
            for lx in 0..32 {
                for lz in 0..32 {
                    for y in 0..zones::HEIGHT as i32 {
                        let id = cap
                            .block(n[0] * 32 + lx as i32, y, n[1] * 32 + lz as i32)
                            .unwrap_or(0);
                        let name = cap.name(id);
                        if id != 0 && !name.is_empty() && name != "Empty" {
                            let cell = blocks::Cell {
                                block: blocks::block_id(name),
                                ..Default::default()
                            };
                            c.set_block(lx, y, lz, 0, cell);
                        }
                    }
                }
            }
            for l in blocks::describe(&c) {
                println!("{l}");
            }
        }
        Some("caves") => {
            // caves CAPTURE CX CZ: a chunk with the caves Aerie builds; the
            // capture gives block properties. The cave types used go to
            // stderr.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("caves CAPTURE CX CZ"))?;
            let n: Vec<i32> = rest[2..4]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            eprintln!("supported {}", w.supported_caves().join(","));
            let c = w.chunk_caves(n[0], n[1], &info, None)?;
            for l in blocks::describe(&c) {
                println!("{l}");
            }
        }
        Some("surface") => {
            // surface CAPTURE CX,CZ... [zone#i,...]: per chunk, block
            // population, the caves (only those listed, if given), then the
            // biomes' surface prefabs; the capture gives block properties.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("surface CAPTURE CX,CZ... [TYPES]"))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            let mut only: Option<Vec<String>> = None;
            let mut chunks = Vec::new();
            for a in &rest[2..] {
                if a.contains('#') {
                    only = Some(a.split(',').map(String::from).collect());
                } else {
                    let (x, z) = a
                        .split_once(',')
                        .ok_or_else(|| anyhow::anyhow!("chunk as CX,CZ"))?;
                    chunks.push((x.parse::<i32>()?, z.parse::<i32>()?));
                }
            }
            for (cx, cz) in chunks {
                let c = w.chunk_surface(cx, cz, &info, only.as_deref())?;
                println!("chunk {cx} {cz}");
                for l in blocks::describe(&c) {
                    println!("{l}");
                }
                w.forget();
            }
        }
        Some("full") => {
            // full CAPTURE CX,CZ...: per chunk, what `World::generate`
            // gives; per column the tint, then runs of cells as
            // `Block[@rotation][^filler][+Fluid~level]/Environment`.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("full CAPTURE CX,CZ..."))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            for a in &rest[2..] {
                let (x, z) = a
                    .split_once(',')
                    .ok_or_else(|| anyhow::anyhow!("chunk as CX,CZ"))?;
                let (cx, cz) = (x.parse::<i32>()?, z.parse::<i32>()?);
                let g = w.generate(cx, cz, &info)?;
                println!("chunk {cx} {cz}");
                for l in describe_full(&g) {
                    println!("{l}");
                }
                w.forget();
            }
        }
        Some("bench") => {
            // bench CAPTURE CX,CZ...: makes the chunks one after another
            // without writing them; prints the time and a hash of all they
            // hold (blocks, fluids and environments by name, rotations,
            // fillers, levels, tints), to compare two builds.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("bench CAPTURE CX,CZ..."))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            let chunks: Vec<(i32, i32)> = rest[2..]
                .iter()
                .map(|a| {
                    let (x, z) = a.split_once(',').unwrap_or(("0", "0"));
                    (x.parse().unwrap_or(0), z.parse().unwrap_or(0))
                })
                .collect();
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            let mut eat = |b: &[u8]| {
                for &x in b {
                    h = (h ^ x as u64).wrapping_mul(0x0100_0000_01b3);
                }
            };
            let mut names: HashMap<(u8, u16), String> = HashMap::new();
            let mut gen_time = std::time::Duration::ZERO;
            let mut placed = 0;
            for &(cx, cz) in &chunks {
                let t = std::time::Instant::now();
                let g = w.generate(cx, cz, &info)?;
                w.forget();
                gen_time += t.elapsed();
                for (i, c) in g.cells.iter().enumerate() {
                    for (kind, id) in [(0u8, c.block), (1, c.fluid), (2, g.env[i])] {
                        let n = names.entry((kind, id)).or_insert_with(|| match kind {
                            0 => blocks::block_name(id),
                            1 => blocks::fluid_name(id),
                            _ => blocks::env_name(id),
                        });
                        eat(n.as_bytes());
                        eat(&[0]);
                    }
                    eat(&[c.rotation, c.level]);
                    eat(&c.filler.to_le_bytes());
                }
                for t in &g.tints {
                    eat(&t.to_le_bytes());
                }
                placed += g.entities.len();
            }
            println!(
                "{} chunks in {:.3} s ({:.1} ms each), hash {h:016x}",
                chunks.len(),
                gen_time.as_secs_f64(),
                gen_time.as_secs_f64() * 1000.0 / chunks.len().max(1) as f64
            );
            println!("{placed} spawn markers and suppressors placed");
        }
        Some("spawners") => {
            // spawners CAPTURE CX0 CZ0 CX1 CZ1: the block-spawner cells the
            // chunks in the rectangle get, as `x y z rotation table`.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("spawners CAPTURE CX0 CZ0 CX1 CZ1"))?;
            let n: Vec<i32> = rest[2..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            if n.len() < 4 {
                bail!("spawners CAPTURE CX0 CZ0 CX1 CZ1");
            }
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            for cx in n[0]..=n[2] {
                for cz in n[1]..=n[3] {
                    let g = w.generate(cx, cz, &info)?;
                    for (at, table) in &g.spawners {
                        let i = *at as i32;
                        println!(
                            "{} {} {} {} {table}",
                            cx * 32 + i % 32,
                            i / 1024,
                            cz * 32 + i / 32 % 32,
                            g.cells[*at].rotation
                        );
                    }
                    w.forget();
                }
            }
        }
        Some("markers") => {
            // markers CAPTURE CX0 CZ0 CX1 CZ1: the spawn markers and spawn
            // suppressors the chunks in the rectangle get, as `marker|
            // suppression KEY x y z yaw`.
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("markers CAPTURE CX0 CZ0 CX1 CZ1"))?;
            let n: Vec<i32> = rest[2..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            if n.len() < 4 {
                bail!("markers CAPTURE CX0 CZ0 CX1 CZ1");
            }
            let cap = capture::Captured::read(Path::new(dir))?;
            let info = capture::CapturedInfo::new(&cap);
            for cx in n[0]..=n[2] {
                for cz in n[1]..=n[3] {
                    let g = w.generate(cx, cz, &info)?;
                    for e in &g.entities {
                        let (what, key) = match &e.kind {
                            prefabs::EntityKind::Marker(k) => ("marker", k),
                            prefabs::EntityKind::Suppression(k) => ("suppression", k),
                        };
                        println!(
                            "{what} {key} {:.3} {:.3} {:.3} {:.3}",
                            e.pos[0], e.pos[1], e.pos[2], e.yaw
                        );
                    }
                    w.forget();
                }
            }
        }
        Some("caveprefabs") => {
            // caveprefabs ZONE#I X0 Z0 X1 Z1: the caves of one type whose
            // entry points fall in the rectangle, with the prefabs their
            // nodes place.
            let (zone, ti) = rest
                .get(1)
                .and_then(|s| s.split_once('#'))
                .ok_or_else(|| anyhow::anyhow!("caveprefabs ZONE#I X0 Z0 X1 Z1"))?;
            let ti: usize = ti.parse()?;
            let zi =
                w.wg.zones
                    .iter()
                    .position(|z| z.name == zone)
                    .ok_or_else(|| anyhow::anyhow!("no zone {zone}"))?;
            let n: Vec<f64> = rest[2..6]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            let wg = w.wg.clone();
            let caves = &wg.caves;
            let store = w.prefabs.clone();
            let seed = w.seed();
            let r = {
                let cell = std::cell::RefCell::new(&mut w);
                let mut zone_at = |x: i32, z: i32| {
                    cell.borrow_mut()
                        .column(x, z)
                        .map_or(usize::MAX, |c| c.zone)
                };
                let mut height = |x: i32, z: i32| cell.borrow_mut().height(x, z).unwrap_or(0);
                let mut biome = |x: i32, z: i32| {
                    let mut w = cell.borrow_mut();
                    w.column(x, z).map_or(-1, |c| w.wg.biome(&c).id)
                };
                caves.prefabs_in(
                    seed,
                    zi,
                    ti,
                    (n[0], n[1]),
                    (n[2], n[3]),
                    &mut zone_at,
                    &mut height,
                    &mut biome,
                    &store,
                )
            };
            for ((x, z), nodes, list) in r? {
                println!("cave {x} {z} nodes {nodes} prefabs {}", list.len());
                for (path, turn, at) in list {
                    println!("  {path} turn {turn} at {} {} {}", at[0], at[1], at[2]);
                }
            }
        }
        Some("uniques") => {
            // The unique prefabs and the spawn points.
            for p in w.unique_prefabs()? {
                println!(
                    "unique {} at {} {} {} turn {} prefab {} bounds {:?}",
                    p.name, p.at[0], p.at[1], p.at[2], p.turn.0, p.path, p.bounds
                );
            }
            for s in w.spawn_points()? {
                println!(
                    "spawn {:x} {:x} {:x} yaw {:x}",
                    s.at[0].to_bits(),
                    s.at[1].to_bits(),
                    s.at[2].to_bits(),
                    s.yaw.to_bits()
                );
            }
        }
        Some("prefabs") => {
            // prefabs KEY...: the files each key names, in order.
            for k in &rest[1..] {
                println!("key {k}");
                for p in w.prefabs.resolve(k) {
                    println!("{p}");
                }
            }
        }
        Some("paste") => {
            // paste CX CZ PATH,TURN,X,Y,Z,FIT;...: block population, then
            // these prefabs (priority 7, no mask).
            let n: Vec<i32> = rest[1..3]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            let mut c = w.chunk_blocks(n[0], n[1])?;
            for spec in rest[3].split(';') {
                let f: Vec<&str> = spec.split(',').collect();
                let path = w
                    .prefabs
                    .resolve(f[0])
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no prefab {}", f[0]))?;
                let p = w.prefabs.get(&path)?;
                let store = w.prefabs.clone();
                let how = prefabs::Paste {
                    at: [f[2].parse()?, f[3].parse()?, f[4].parse()?],
                    turn: prefabs::Turn::parse(f[1])?,
                    priority: 7,
                    fit: f[5] == "true",
                    mask: None,
                    seed: 12345,
                    spawn: None,
                    env: None,
                };
                let wcell = std::cell::RefCell::new(&mut w);
                let mut h = |x: i32, z: i32| wcell.borrow_mut().height(x, z).unwrap_or(0);
                prefabs::paste(&store, &p, &how, n[0], n[1], &mut c, &mut h)?;
            }
            for l in blocks::describe(&c) {
                println!("{l}");
            }
        }
        Some("heights") => {
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("heights CAPTURE"))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            for (cx, cz) in cap.columns() {
                for lx in 0..32 {
                    for lz in 0..32 {
                        let (x, z) = (cx * 32 + lx, cz * 32 + lz);
                        let h = w.height(x, z)?;
                        // The topmost block the official server sent.
                        let mut top = -1;
                        for y in (0..320).rev() {
                            if cap.block(x, y, z).unwrap_or(0) != 0 {
                                top = y;
                                break;
                            }
                        }
                        let below = |y: i32| cap.name(cap.block(x, y, z).unwrap_or(0)).to_string();
                        println!("{x} {z} {h} {top} {} {}", below(h), below(h + 1));
                    }
                }
                w.forget();
            }
        }
        _ => bail!("unknown worldgen command"),
    }
    Ok(())
}
