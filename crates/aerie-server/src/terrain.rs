//! The built world's terrain. With the game's world generator running
//! (`Real`, started at start-up), every section comes from it: the same
//! world as the official server's for the seed (spec 40). Without it, Aerie's
//! own stand-in: rolling hills from value noise, grass over dirt over stone
//! over bedrock, and oak trees, flat around the spawn.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use crate::chunk::{SIZE, Section, index};

/// Sections a column of the built world has (320 blocks).
pub const SECTIONS: i32 = 10;

/// Generated sections by (seed, cx, cy, cz), kept for the server's
/// lifetime.
type Sections = Mutex<HashMap<(u64, i32, i32, i32), Cached>>;

fn sections() -> &'static Sections {
    static CACHE: OnceLock<Sections> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Columns being made, and a signal when one is done.
type Making = (
    Mutex<std::collections::HashSet<(i32, i32)>>,
    std::sync::Condvar,
);

/// The game's world generator, on threads of their own (it keeps state that
/// cannot be shared): they make whole columns of sections into the section
/// cache, each column once.
pub struct Real {
    requests: Mutex<mpsc::Sender<(i32, i32)>>,
    seed: u64,
    making: Arc<Making>,
    /// Where players first appear: the world's first spawn point and its
    /// yaw.
    pub spawn: ([f64; 3], f32),
}

static REAL: OnceLock<Arc<Real>> = OnceLock::new();

/// The running world generator, once started.
pub fn real() -> Option<&'static Arc<Real>> {
    REAL.get()
}

/// What the generator needs to know of a block: light passes through it,
/// and the faces it needs support on (face, whether each requirement turns
/// with the block).
pub type BlockFacts = (bool, Vec<(i32, Vec<bool>)>);

struct Facts(HashMap<String, BlockFacts>);

impl crate::worldgen::caves::BlockInfo for Facts {
    fn transparent(&self, block: u16) -> bool {
        self.get(block).is_some_and(|f| f.0)
    }

    fn needs_support(&self, block: u16, rotation: u8, down: bool) -> bool {
        let Some(f) = self.get(block) else {
            return false;
        };
        let target = if down {
            aerie_protocol::proto::BlockNeighbor::DOWN.0
        } else {
            aerie_protocol::proto::BlockNeighbor::UP.0
        };
        if rotation == 0 {
            return f.1.iter().any(|(face, _)| *face == target);
        }
        let (yaw, pitch, roll) = crate::support::rotation(rotation as i32);
        f.1.iter().any(|(face, reqs)| {
            reqs.iter().any(|&turns| {
                let to = if turns {
                    crate::support::DIRS
                        .get(*face as usize)
                        .and_then(|&d| {
                            let t = crate::support::rotate(d, yaw, pitch, roll);
                            crate::support::DIRS.iter().position(|x| *x == t)
                        })
                        .map_or(*face, |i| i as i32)
                } else {
                    *face
                };
                to == target
            })
        })
    }
}

impl Facts {
    fn get(&self, block: u16) -> Option<&BlockFacts> {
        self.0
            .get(&crate::worldgen::blocks::block_name(block).to_lowercase())
    }
}

impl Real {
    /// Opens the world generator from `Assets.zip` for the seed on
    /// `threads` threads of their own (each with its own copy) and makes it
    /// the world's terrain. `blocks`: per block key (lower case), its id and
    /// facts.
    pub fn start(
        assets: std::path::PathBuf,
        seed: u64,
        blocks: HashMap<String, (i32, BlockFacts)>,
        threads: usize,
        world: Option<&std::path::Path>,
    ) -> anyhow::Result<()> {
        // Made columns are kept with the world, per generator version and
        // seed: a column is made once in the world's life.
        let store = world.map(|w| w.join("terrain").join(format!("v{STORE_VERSION}-{seed}")));
        if let Some(d) = &store {
            std::fs::create_dir_all(d)?;
        }
        let (tx, rx) = mpsc::channel::<(i32, i32)>();
        let rx = Arc::new(Mutex::new(rx));
        let making: Arc<Making> = Arc::default();
        let blocks = Arc::new(blocks);
        let (ready_tx, ready_rx) = mpsc::channel();
        for n in 0..threads.max(1) {
            let (assets, blocks, rx, ready_tx, making, store) = (
                assets.clone(),
                blocks.clone(),
                rx.clone(),
                ready_tx.clone(),
                making.clone(),
                store.clone(),
            );
            std::thread::Builder::new()
                .name(format!("worldgen-{n}"))
                .spawn(move || {
                    let opened =
                        crate::worldgen::World::open(&assets, seed as i64).and_then(|mut w| {
                            let spawn = w
                                .spawn_points()?
                                .first()
                                .map_or(([16.5, 140.0, 16.5], 0.0), |s| (s.at, s.yaw));
                            Ok((w, spawn))
                        });
                    let (mut w, spawn) = match opened {
                        Ok(x) => x,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(spawn));
                    let facts = Facts(
                        blocks
                            .iter()
                            .map(|(k, (_, f))| (k.clone(), f.clone()))
                            .collect(),
                    );
                    // Generator block numbers to the world's block ids.
                    let mut ids: Vec<Option<i32>> = Vec::new();
                    // World block ids to keys, for the files.
                    let mut keys: Vec<String> = Vec::new();
                    for (k, (id, _)) in blocks.iter() {
                        let i = *id as usize;
                        if keys.len() <= i {
                            keys.resize(i + 1, String::new());
                        }
                        keys[i] = k.clone();
                    }
                    let file =
                        |cx: i32, cz: i32| store.as_ref().map(|d| d.join(format!("{cx}.{cz}.bin")));
                    let keep = |cx: i32, cz: i32, packed: Vec<Cached>| {
                        let mut cache = self::sections().lock().unwrap();
                        for (y, c) in packed.into_iter().enumerate() {
                            cache.insert((seed, cx, y as i32, cz), c);
                        }
                    };
                    loop {
                        let next = rx.lock().unwrap().recv();
                        let Ok((cx, cz)) = next else { break };
                        let saved = file(cx, cz)
                            .and_then(|f| std::fs::read(f).ok())
                            .and_then(|b| read_column(&b, |k| blocks.get(k).map(|(id, _)| *id)));
                        if let Some(packed) = saved {
                            keep(cx, cz, packed);
                            making.0.lock().unwrap().remove(&(cx, cz));
                            making.1.notify_all();
                            continue;
                        }
                        let sections = match w.chunk_surface(cx, cz, &facts, None) {
                            Ok(c) => to_sections(&c, |b| {
                                let i = b as usize;
                                if ids.len() <= i {
                                    ids.resize(i + 1, None);
                                }
                                *ids[i].get_or_insert_with(|| {
                                    let name =
                                        crate::worldgen::blocks::block_name(b).to_lowercase();
                                    blocks.get(&name).map_or_else(
                                        || {
                                            tracing::warn!("worldgen: no block id for {name}");
                                            0
                                        },
                                        |(id, _)| *id,
                                    )
                                })
                            }),
                            Err(e) => {
                                tracing::warn!("worldgen: column {cx} {cz}: {e:#}");
                                (0..SECTIONS).map(|_| Section::default()).collect()
                            }
                        };
                        w.forget();
                        let packed: Vec<Cached> = sections.iter().map(pack).collect();
                        if let Some(f) = file(cx, cz) {
                            let bytes = write_column(&packed, |id| {
                                keys.get(id as usize).map_or("", String::as_str)
                            });
                            if let Err(e) = std::fs::write(&f, bytes) {
                                tracing::warn!("worldgen: {}: {e}", f.display());
                            }
                        }
                        keep(cx, cz, packed);
                        making.0.lock().unwrap().remove(&(cx, cz));
                        making.1.notify_all();
                    }
                })?;
        }
        drop(ready_tx);
        let mut spawn = None;
        for _ in 0..threads.max(1) {
            spawn = Some(ready_rx.recv()??);
        }
        let spawn = spawn.expect("one thread at least");
        let _ = REAL.set(Arc::new(Real {
            requests: Mutex::new(tx),
            seed,
            making,
            spawn,
        }));
        Ok(())
    }

    /// Asks for column (cx, cz) unless it is made or being made.
    fn want(&self, cx: i32, cz: i32) {
        if sections()
            .lock()
            .unwrap()
            .contains_key(&(self.seed, cx, 0, cz))
        {
            return;
        }
        let mut making = self.making.0.lock().unwrap();
        if making.insert((cx, cz)) && self.requests.lock().unwrap().send((cx, cz)).is_err() {
            making.remove(&(cx, cz));
        }
    }

    /// Asks for these columns at once (the generator threads share them
    /// out), without waiting.
    pub fn prefetch(&self, columns: &[(i32, i32)]) {
        for &(cx, cz) in columns {
            self.want(cx, cz);
        }
    }

    /// Waits until column (cx, cz) is in the section cache.
    fn column(&self, cx: i32, cz: i32) {
        self.want(cx, cz);
        let mut making = self.making.0.lock().unwrap();
        while making.contains(&(cx, cz)) {
            making = self.making.1.wait(making).unwrap();
        }
    }
}

/// The version of the kept columns' files: raise it when the generator's
/// output changes, so worlds make their columns again.
const STORE_VERSION: u32 = 1;

/// A column's packed sections as a file: each section's block keys (an
/// empty key is air), then per block its key's index and rotation; all
/// compressed.
fn write_column<'a>(packed: &[Cached], key: impl Fn(i32) -> &'a str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in packed {
        let s = unpack(c);
        let mut names: Vec<i32> = Vec::new();
        let mut idx: Vec<u16> = Vec::with_capacity(s.blocks.len());
        for &b in &s.blocks {
            let i = names.iter().position(|&n| n == b).unwrap_or_else(|| {
                names.push(b);
                names.len() - 1
            });
            idx.push(i as u16);
        }
        out.extend((names.len() as u16).to_le_bytes());
        for &n in &names {
            let k = if n == 0 { "" } else { key(n) };
            out.extend((k.len() as u16).to_le_bytes());
            out.extend(k.as_bytes());
        }
        for i in idx {
            out.extend(i.to_le_bytes());
        }
        for &r in &s.rotations {
            out.push(r as u8);
        }
    }
    zstd::bulk::compress(&out, 3).unwrap_or_default()
}

/// A column's packed sections from its file (`None` when it cannot be
/// read), with block keys turned into this world's ids.
fn read_column(bytes: &[u8], id: impl Fn(&str) -> Option<i32>) -> Option<Vec<Cached>> {
    let raw = zstd::bulk::decompress(bytes, 1 << 24).ok()?;
    let mut at = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> {
        let s = raw.get(at..at + n)?;
        at += n;
        Some(s)
    };
    let mut out = Vec::with_capacity(SECTIONS as usize);
    for _ in 0..SECTIONS {
        let count = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            let len = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
            let k = std::str::from_utf8(take(len)?).ok()?;
            names.push(if k.is_empty() { 0 } else { id(k)? });
        }
        let mut s = Section::default();
        for b in s.blocks.iter_mut() {
            let i = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
            *b = *names.get(i)?;
        }
        for r in s.rotations.iter_mut() {
            *r = take(1)?[0] as i32;
        }
        out.push(pack(&s));
    }
    Some(out)
}

/// A generated chunk's cells as sections of world block ids and rotations.
fn to_sections(c: &crate::worldgen::blocks::Chunk, mut id: impl FnMut(u16) -> i32) -> Vec<Section> {
    let mut out: Vec<Section> = (0..SECTIONS).map(|_| Section::default()).collect();
    for (cy, s) in out.iter_mut().enumerate() {
        for y in 0..SIZE {
            let wy = (cy * SIZE + y) as i32;
            for z in 0..SIZE {
                for x in 0..SIZE {
                    let cell = c.get(x, wy, z);
                    if cell.block != 0 {
                        let i = index(x, y, z);
                        s.blocks[i] = id(cell.block);
                        s.rotations[i] = cell.rotation as i32;
                    }
                }
            }
        }
    }
    out
}

/// Block ids the generator uses (from the BlockTypes registry).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bedrock: i32,
    pub stone: i32,
    pub dirt: i32,
    pub grass: i32,
    pub trunk: i32,
    pub leaves: i32,
}

impl Palette {
    /// The ids by key; `None` if the registry lacks one of them.
    pub fn new(id: impl Fn(&str) -> Option<i32>) -> Option<Self> {
        let first = |keys: &[&str]| keys.iter().find_map(|k| id(k));
        Some(Self {
            bedrock: first(&["Rock_Bedrock", "Rock_Stone"])?,
            stone: first(&["Rock_Stone"])?,
            dirt: first(&["Soil_Dirt"])?,
            grass: first(&["Soil_Grass"])?,
            trunk: first(&["Wood_Oak_Trunk"])?,
            leaves: first(&["Plant_Leaves_Oak", "Plant_Leaves_Apple", "Plant_Leaves_Ash"])?,
        })
    }
}

#[derive(Clone)]
pub struct Generator {
    pub seed: u64,
    pub palette: Palette,
}

/// The ground height at the spawn (blocks 0..=64 are solid there).
pub const SPAWN_GROUND: i32 = 64;
/// Radius of the flat area around the spawn column (16, 16).
const FLAT: f64 = 12.0;

fn hash(seed: u64, x: i64, z: i64) -> u64 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (z as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    h
}

fn unit(seed: u64, x: i64, z: i64) -> f64 {
    (hash(seed, x, z) >> 11) as f64 / (1u64 << 53) as f64
}

/// Smooth value noise in 0..1 with cells of `cell` blocks.
fn value(seed: u64, x: f64, z: f64, cell: f64) -> f64 {
    let (fx, fz) = (x / cell, z / cell);
    let (x0, z0) = (fx.floor(), fz.floor());
    let (tx, tz) = (fx - x0, fz - z0);
    let s = |t: f64| t * t * (3.0 - 2.0 * t);
    let (sx, sz) = (s(tx), s(tz));
    let v = |dx: i64, dz: i64| unit(seed, x0 as i64 + dx, z0 as i64 + dz);
    let a = v(0, 0) + (v(1, 0) - v(0, 0)) * sx;
    let b = v(0, 1) + (v(1, 1) - v(0, 1)) * sx;
    a + (b - a) * sz
}

impl Generator {
    /// Height of the grass block in column (x, z).
    pub fn height(&self, x: i32, z: i32) -> i32 {
        let (fx, fz) = (x as f64, z as f64);
        let hills =
            value(self.seed, fx, fz, 48.0) * 18.0 + value(self.seed ^ 1, fx, fz, 16.0) * 5.0;
        let h = 58.0 + hills;
        // Flat near the spawn, blending out to the hills.
        let d = ((fx - 16.0).powi(2) + (fz - 16.0).powi(2)).sqrt();
        let t = ((d - FLAT) / FLAT).clamp(0.0, 1.0);
        (SPAWN_GROUND as f64 * (1.0 - t) + h * t).round() as i32
    }

    /// A tree stands on (x, z): about one column in 90, not near the spawn.
    fn tree_at(&self, x: i32, z: i32) -> bool {
        let d2 = (x - 16).pow(2) + (z - 16).pow(2);
        d2 > 100 && hash(self.seed ^ 7, x as i64, z as i64) % 90 == 0
    }

    /// The block at (x, y, z) of the world.
    pub fn block(&self, x: i32, y: i32, z: i32) -> i32 {
        if real().is_some() {
            let s = SIZE as i32;
            let sec = self.section(x.div_euclid(s), y.div_euclid(s), z.div_euclid(s));
            return sec.blocks[index(
                x.rem_euclid(s) as usize,
                y.rem_euclid(s) as usize,
                z.rem_euclid(s) as usize,
            )];
        }
        let p = &self.palette;
        let h = self.height(x, z);
        if y == 0 {
            return p.bedrock;
        }
        if y <= h {
            return if y == h {
                p.grass
            } else if y >= h - 3 {
                p.dirt
            } else {
                p.stone
            };
        }
        // Trees: a trunk of 5 and a round crown of leaves around its top.
        for tx in x - 2..=x + 2 {
            for tz in z - 2..=z + 2 {
                if !self.tree_at(tx, tz) {
                    continue;
                }
                let base = self.height(tx, tz);
                let top = base + 5;
                if tx == x && tz == z && y > base && y <= top {
                    return p.trunk;
                }
                let (dx, dy, dz) = (x - tx, y - top, z - tz);
                if (-1..=2).contains(&dy)
                    && dx * dx + dy * dy + dz * dz <= 5
                    && !(dx == 0 && dz == 0 && dy <= 0)
                {
                    return p.leaves;
                }
            }
        }
        0
    }

    /// Section (cx, cy, cz).
    pub fn section(&self, cx: i32, cy: i32, cz: i32) -> Section {
        let cache = sections();
        let key = (self.seed, cx, cy, cz);
        if let Some(c) = cache.lock().unwrap().get(&key) {
            return unpack(c);
        }
        if let Some(r) = real() {
            if !(0..SECTIONS).contains(&cy) {
                return Section::default();
            }
            // The generator makes whole columns into the cache.
            r.column(cx, cz);
            return cache
                .lock()
                .unwrap()
                .get(&key)
                .map(unpack)
                .unwrap_or_default();
        }
        let s = self.make_section(cx, cy, cz);
        cache.lock().unwrap().insert(key, pack(&s));
        s
    }

    fn make_section(&self, cx: i32, cy: i32, cz: i32) -> Section {
        let mut s = Section::default();
        let (bx, by, bz) = (cx * SIZE as i32, cy * SIZE as i32, cz * SIZE as i32);
        for z in 0..SIZE {
            for x in 0..SIZE {
                let (wx, wz) = (bx + x as i32, bz + z as i32);
                // Nothing above the highest leaf of any tree nearby.
                let ceiling = self.height(wx, wz) + 8;
                for y in 0..SIZE {
                    let wy = by + y as i32;
                    if wy > ceiling {
                        break;
                    }
                    let b = self.block(wx, wy, wz);
                    if b != 0 {
                        s.blocks[index(x, y, z)] = b;
                    }
                }
            }
        }
        s
    }
}

/// A generated section as the cache keeps it: one id for a uniform section,
/// else its distinct ids and one byte per block (the generator uses a few ids).
enum Cached {
    Uniform(i32),
    Mixed {
        palette: Vec<i32>,
        idx: Box<[u8]>,
        /// The blocks' rotations, when any is turned.
        rotations: Option<Box<[u8]>>,
    },
    /// More than 256 kinds of block: as it is.
    Full(Box<[i32]>, Box<[i32]>),
}

fn pack(s: &Section) -> Cached {
    let first = s.blocks[0];
    let turned = s.rotations.iter().any(|&r| r != 0);
    if !turned && s.blocks.iter().all(|&b| b == first) {
        return Cached::Uniform(first);
    }
    let mut palette = Vec::new();
    let mut idx = Vec::with_capacity(s.blocks.len());
    for &b in &s.blocks {
        let pos = match palette.iter().position(|&x| x == b) {
            Some(i) => i,
            None if palette.len() == 256 => {
                return Cached::Full(s.blocks.clone().into(), s.rotations.clone().into());
            }
            None => {
                let i = palette.len();
                palette.push(b);
                i
            }
        };
        idx.push(pos as u8);
    }
    Cached::Mixed {
        palette,
        idx: idx.into_boxed_slice(),
        rotations: turned.then(|| s.rotations.iter().map(|&r| r as u8).collect()),
    }
}

fn unpack(c: &Cached) -> Section {
    let mut s = Section::default();
    match c {
        Cached::Uniform(b) => {
            if *b != 0 {
                s.blocks.fill(*b);
            }
        }
        Cached::Mixed {
            palette,
            idx,
            rotations,
        } => {
            for (dst, &i) in s.blocks.iter_mut().zip(idx.iter()) {
                *dst = palette[i as usize];
            }
            if let Some(r) = rotations {
                for (dst, &v) in s.rotations.iter_mut().zip(r.iter()) {
                    *dst = v as i32;
                }
            }
        }
        Cached::Full(b, r) => {
            s.blocks.copy_from_slice(b);
            s.rotations.copy_from_slice(r);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generator() -> Generator {
        Generator {
            seed: 42,
            palette: Palette {
                bedrock: 1,
                stone: 2,
                dirt: 3,
                grass: 4,
                trunk: 5,
                leaves: 6,
            },
        }
    }

    #[test]
    fn spawn_is_flat_and_on_grass() {
        let g = generator();
        assert_eq!(g.height(16, 16), SPAWN_GROUND);
        assert_eq!(g.block(16, SPAWN_GROUND, 16), 4);
        assert_eq!(g.block(16, SPAWN_GROUND + 1, 16), 0);
        assert_eq!(g.block(16, 0, 16), 1);
    }

    #[test]
    fn hills_and_trees_exist() {
        let g = generator();
        let hs: Vec<i32> = (0..200).map(|i| g.height(200 + i, -150)).collect();
        assert!(
            hs.iter().max().unwrap() - hs.iter().min().unwrap() > 4,
            "{hs:?}"
        );
        let trees = (-100..100)
            .flat_map(|x| (-100..100).map(move |z| (x, z)))
            .filter(|&(x, z)| g.tree_at(x, z))
            .count();
        assert!(trees > 100, "{trees}");
        // Sections agree with blocks.
        let s = g.section(3, 2, -2);
        assert_eq!(s.blocks[index(5, 1, 7)], g.block(96 + 5, 65, -64 + 7));
    }

    #[test]
    fn section_cache_returns_equal_sections() {
        let g = generator();
        let first = g.section(1, 2, 3);
        let second = g.section(1, 2, 3);
        let direct = g.make_section(1, 2, 3);
        assert_eq!(first.blocks, second.blocks);
        assert_eq!(first.blocks, direct.blocks);
    }

    /// A column written to its file reads back the same, keys turned into
    /// ids; an unknown key makes it unreadable (made again).
    #[test]
    fn kept_columns_read_back() {
        let g = generator();
        let mut column: Vec<Section> = (0..SECTIONS).map(|cy| g.make_section(0, cy, 0)).collect();
        column[2].rotations[5] = 3;
        let packed: Vec<Cached> = column.iter().map(pack).collect();
        let key =
            |id: i32| ["", "bedrock", "stone", "dirt", "grass", "trunk", "leaves"][id as usize];
        let bytes = write_column(&packed, key);
        let ids = |k: &str| (1..7).find(|&i| key(i) == k);
        let back = read_column(&bytes, ids).unwrap();
        for (a, b) in column.iter().zip(back.iter().map(unpack)) {
            assert_eq!(a.blocks, b.blocks);
            assert_eq!(a.rotations, b.rotations);
        }
        assert!(read_column(&bytes, |k| (k != "stone").then_some(1)).is_none());
    }

    #[test]
    fn packed_sections_unpack_to_the_same_blocks() {
        let g = generator();
        let mixed = g.make_section(0, 2, 0);
        assert!(matches!(pack(&mixed), Cached::Mixed { .. }));
        assert_eq!(unpack(&pack(&mixed)), mixed);
        let air = Section::default();
        assert!(matches!(pack(&air), Cached::Uniform(0)));
        assert_eq!(unpack(&pack(&air)), air);
    }
}
