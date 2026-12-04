//! The built world's terrain. With the game's world generator running
//! (`Real`, started at start-up), every section comes from it: the same
//! world as the official server's for the seed (spec 40). Without it, Aerie's
//! own stand-in: rolling hills from value noise, grass over dirt over stone
//! over bedrock, and oak trees, flat around the spawn.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;

use crate::chunk::{SIZE, Section, index};

/// Sections a column of the built world has (320 blocks).
pub const SECTIONS: i32 = 10;

/// Columns of made terrain kept in memory at most (`--terrain-cache`):
/// beyond it the least recently used column goes (its sections and
/// extras); the game's generator reads it back from the world's files when
/// it is wanted again, the stand-in makes it again.
static CACHE_COLUMNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(512);

/// Sets how many columns of terrain are kept in memory (at least 64).
pub fn set_cache_columns(n: usize) {
    CACHE_COLUMNS.store(n.max(64), std::sync::atomic::Ordering::Relaxed);
}

/// Made sections by (seed, cx, cy, cz), and when each column was last used.
#[derive(Default)]
struct Store {
    sections: HashMap<(u64, i32, i32, i32), Cached>,
    used: HashMap<(u64, i32, i32), u64>,
    clock: u64,
}

impl Store {
    fn touch(&mut self, column: (u64, i32, i32)) {
        self.clock += 1;
        self.used.insert(column, self.clock);
    }

    fn get(&mut self, k: (u64, i32, i32, i32)) -> Option<&Cached> {
        if !self.sections.contains_key(&k) {
            return None;
        }
        self.touch((k.0, k.1, k.3));
        self.sections.get(&k)
    }

    fn insert(&mut self, k: (u64, i32, i32, i32), c: Cached) {
        self.sections.insert(k, c);
        self.touch((k.0, k.1, k.3));
        self.evict();
    }

    /// Drops the least recently used columns beyond the limit.
    fn evict(&mut self) {
        self.evict_to(CACHE_COLUMNS.load(std::sync::atomic::Ordering::Relaxed));
    }

    fn evict_to(&mut self, cap: usize) {
        while self.used.len() > cap {
            let Some((&k, _)) = self.used.iter().min_by_key(|(_, t)| **t) else {
                break;
            };
            self.used.remove(&k);
            self.sections.retain(|s, _| (s.0, s.1, s.3) != k);
            extras_map().lock().unwrap().remove(&k);
        }
    }
}

type Sections = Mutex<Store>;

fn sections() -> &'static Sections {
    static CACHE: OnceLock<Sections> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Whether column (cx, cz) of this seed's terrain is in memory.
pub fn resident(seed: u64, cx: i32, cz: i32) -> bool {
    sections()
        .lock()
        .unwrap()
        .used
        .contains_key(&(seed, cx, cz))
}

/// Drops column (cx, cz) of this seed's terrain from memory (no player
/// has it any more, spec 43). The game's generator reads it back from the
/// world's files when it is wanted again; the stand-in makes it again.
pub fn forget(seed: u64, cx: i32, cz: i32) {
    let mut s = sections().lock().unwrap();
    if s.used.remove(&(seed, cx, cz)).is_some() {
        for cy in 0..SECTIONS {
            s.sections.remove(&(seed, cx, cy, cz));
        }
        extras_map().lock().unwrap().remove(&(seed, cx, cz));
    }
}

/// How many columns of terrain are kept in memory at most.
pub fn cache_columns() -> usize {
    CACHE_COLUMNS.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a column of the game's generator carries besides its blocks, as
/// the bytes its packets send: its tints (`SetColumn.tintmap`) and per
/// section its fluids (`SetFluids.data`) and environments
/// (`SetChunkEnvironments.environments`).
pub struct Extras {
    pub tint: Vec<u8>,
    /// `SetColumn.heightmap` (`chunk::heightmap`).
    pub heightmap: Vec<i32>,
    pub fluids: Vec<Vec<u8>>,
    pub envs: Vec<Vec<u8>>,
    /// Per section, the fluid cells left marked after settling (spec 45):
    /// they flow on once the world has the columns around.
    pub ticking: Vec<Vec<u16>>,
    /// The spawn markers and suppressors the column's prefabs placed
    /// (spec 46).
    pub entities: Vec<crate::worldgen::prefabs::Entity>,
    /// Containers its block spawners made with a drop list (spec 21): the
    /// cell and the list.
    pub loot: Vec<([i32; 3], String)>,
}

type ExtrasMap = Mutex<HashMap<(u64, i32, i32), Arc<Extras>>>;

fn extras_map() -> &'static ExtrasMap {
    static MAP: OnceLock<ExtrasMap> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// The tints, fluids and environments of a made column (`None` with the
/// stand-in terrain or before the column is made).
pub fn extras(seed: u64, cx: i32, cz: i32) -> Option<Arc<Extras>> {
    extras_map().lock().unwrap().get(&(seed, cx, cz)).cloned()
}

/// Columns being made, and a signal when one is done.
type Making = (
    Mutex<std::collections::HashSet<(i32, i32)>>,
    std::sync::Condvar,
);

/// The game's world generator, on threads of their own (it keeps state that
/// cannot be shared): they make whole columns into the caches, each column
/// once.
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

/// Ids by name in a registry the server sends.
struct Ids {
    blocks: HashMap<String, i32>,
    /// How each block type may be turned, by name.
    variants: HashMap<String, crate::block_spawners::Variants>,
    fluids: HashMap<String, i32>,
    envs: HashMap<String, i32>,
}

/// A stable hash of bytes (FNV-1a), for the kept columns' folder.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for &b in *p {
            h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// The world generator being opened ahead of [`Real::start`] (`prefetch`):
/// for which game files and seed, and the thread doing it.
type Opening = std::thread::JoinHandle<anyhow::Result<crate::worldgen::World>>;
static OPENING: Mutex<Option<(std::path::PathBuf, u64, Opening)>> = Mutex::new(None);

/// Starts reading the world generator's definitions from `assets` now, on a
/// thread of its own, so it goes on beside the rest of the start-up (the
/// registries, the world's tables) instead of after it: the longest part
/// of a warm start. [`Real::start`] takes it for the same files and seed.
pub fn prefetch(assets: std::path::PathBuf, seed: u64) {
    if let Ok(h) = spawn_open(assets.clone(), seed) {
        *OPENING.lock().unwrap() = Some((assets, seed, h));
    }
}

fn spawn_open(assets: std::path::PathBuf, seed: u64) -> std::io::Result<Opening> {
    std::thread::Builder::new()
        .name("worldgen-open".into())
        .spawn(move || crate::worldgen::World::open(&assets, seed as i64))
}

/// The generator opened ahead for `assets` and `seed`, else one opened now.
fn opening(assets: &std::path::Path, seed: u64) -> std::io::Result<Opening> {
    match OPENING.lock().unwrap().take() {
        Some((a, s, h)) if a == assets && s == seed => Ok(h),
        _ => spawn_open(assets.to_owned(), seed),
    }
}

impl Real {
    /// Opens the world generator from `Assets.zip` for the seed, works it on
    /// `threads` threads of their own (sharing one copy) and makes it
    /// the world's terrain. `registries`: the setup registries the server
    /// sends (block types, fluids and environments give the ids); made
    /// columns are kept in `world`.
    pub fn start(
        assets: std::path::PathBuf,
        seed: u64,
        registries: &[(u32, Vec<u8>)],
        threads: usize,
        world: Option<&std::path::Path>,
        fluid_book: Arc<crate::fluids::Book>,
    ) -> anyhow::Result<()> {
        // Reading the generator's definitions takes the longest: it goes on
        // while the registries are decoded and the block spawners read.
        let opening = opening(&assets, seed)?;
        let payload = |id: u32| {
            registries
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, b)| b.as_slice())
                .unwrap_or_default()
        };
        let (blocks_b, fluids_b, envs_b) = (payload(40), payload(83), payload(61));
        let (block_types, _) = proto::UpdateBlockTypes::decode(blocks_b, 0)?;
        let (fluids, _) = proto::UpdateFluids::decode(fluids_b, 0)?;
        let (envs, _) = proto::UpdateEnvironments::decode(envs_b, 0)?;
        let ids = Arc::new(Ids {
            blocks: block_types
                .block_types
                .iter()
                .flatten()
                .filter_map(|(i, b)| Some((b.name.clone()?, *i)))
                .collect(),
            variants: block_types
                .block_types
                .iter()
                .flatten()
                .filter_map(|(_, b)| {
                    Some((
                        b.name.clone()?,
                        crate::block_spawners::Variants::from_registry(b.variant_rotation.0),
                    ))
                })
                .collect(),
            fluids: fluids
                .fluids
                .iter()
                .flatten()
                .filter_map(|(i, f)| Some((f.id.clone()?, *i)))
                .collect(),
            envs: envs
                .environments
                .iter()
                .flatten()
                .filter_map(|(i, e)| Some((e.id.clone()?, *i)))
                .collect(),
        });
        // Blocks that do not count for a column's height, as the world's
        // rules (`Hub::opaque`).
        let transparent: Arc<std::collections::HashSet<i32>> = Arc::new(
            block_types
                .block_types
                .iter()
                .flatten()
                .filter(|(_, b)| b.opacity == proto::Opacity::TRANSPARENT)
                .map(|(i, _)| *i)
                .collect(),
        );
        let block_types = Arc::new(block_types);
        // The block-spawner tables, for the cells prefabs leave with one.
        let tables = Arc::new(
            crate::block_spawners::Tables::open(&assets).unwrap_or_else(|e| {
                tracing::warn!("block spawners: {e:#}");
                Default::default()
            }),
        );
        // Made columns are kept with the world, per file version, seed and
        // registries (their ids): a column is made once in the world's life.
        let store = world.map(|w| {
            w.join("terrain").join(format!(
                "v{STORE_VERSION}-{seed}-{:016x}",
                fnv(&[blocks_b, fluids_b, envs_b])
            ))
        });
        if let Some(d) = &store {
            std::fs::create_dir_all(d)?;
        }
        // One generator for every thread: each works on a fork of it (with
        // columns of its own).
        let mut base = opening
            .join()
            .map_err(|_| anyhow::anyhow!("opening the world generator panicked"))??;
        let spawn = base
            .spawn_points()?
            .first()
            .map_or(([16.5, 140.0, 16.5], 0.0), |s| (s.at, s.yaw));
        let (tx, rx) = mpsc::channel::<(i32, i32)>();
        let rx = Arc::new(Mutex::new(rx));
        let making: Arc<Making> = Arc::default();
        for n in 0..threads.max(1) {
            let transparent = transparent.clone();
            let fluid_book = fluid_book.clone();
            let (mut w, ids, block_types, rx, making, store, tables) = (
                base.fork(),
                ids.clone(),
                block_types.clone(),
                rx.clone(),
                making.clone(),
                store.clone(),
                tables.clone(),
            );
            std::thread::Builder::new()
                .name(format!("worldgen-{n}"))
                .spawn(move || {
                    let info = crate::worldgen::capture::CapturedInfo::from_registry(&block_types);
                    let mut map = Mapper::default();
                    let file =
                        |cx: i32, cz: i32| store.as_ref().map(|d| d.join(format!("{cx}.{cz}.bin")));
                    loop {
                        let next = rx.lock().unwrap().recv();
                        let Ok((cx, cz)) = next else { break };
                        let made = file(cx, cz)
                            .and_then(|f| std::fs::read(f).ok())
                            .and_then(|b| read_column(&b))
                            .or_else(|| {
                                let column = match w.generate(cx, cz, &info) {
                                    Ok(g) => {
                                        let made = Made {
                                            ids: &ids,
                                            tables: &tables,
                                            seed: seed as i64,
                                            at: (cx, cz),
                                            fluids: &fluid_book,
                                        };
                                        map.column(&g, &made)
                                    }
                                    Err(e) => {
                                        tracing::warn!("worldgen: column {cx} {cz}: {e:#}");
                                        empty_column()
                                    }
                                };
                                w.forget();
                                if let Some(f) = file(cx, cz)
                                    && let Err(e) = std::fs::write(&f, write_column(&column))
                                {
                                    tracing::warn!("worldgen: {}: {e}", f.display());
                                }
                                Some(column)
                            });
                        if let Some((data, mut extras)) = made {
                            // Worked out once here, not at every join.
                            let sections: Vec<Section> = data
                                .iter()
                                .map(|d| {
                                    (!d.is_empty())
                                        .then(|| Section::decode(d).ok())
                                        .flatten()
                                        .unwrap_or_default()
                                })
                                .collect();
                            extras.heightmap = crate::chunk::heightmap(&sections, &|b| {
                                b != 0 && !transparent.contains(&b)
                            });
                            extras_map()
                                .lock()
                                .unwrap()
                                .insert((seed, cx, cz), Arc::new(extras));
                            let mut cache = self::sections().lock().unwrap();
                            for (y, d) in data.into_iter().enumerate() {
                                cache.insert((seed, cx, y as i32, cz), Cached::Encoded(d));
                            }
                        }
                        making.0.lock().unwrap().remove(&(cx, cz));
                        making.1.notify_all();
                    }
                })?;
        }
        drop(base);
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
        if resident(self.seed, cx, cz) {
            return;
        }
        let mut making = self.making.0.lock().unwrap();
        if making.insert((cx, cz)) && self.requests.lock().unwrap().send((cx, cz)).is_err() {
            making.remove(&(cx, cz));
        }
    }

    /// Whether column (cx, cz) is made (in the caches).
    pub fn ready(&self, cx: i32, cz: i32) -> bool {
        resident(self.seed, cx, cz)
    }

    /// Asks for these columns at once (the generator threads share them
    /// out), without waiting.
    pub fn prefetch(&self, columns: &[(i32, i32)]) {
        for &(cx, cz) in columns {
            self.want(cx, cz);
        }
    }

    /// Waits until column (cx, cz) is in the caches.
    fn column(&self, cx: i32, cz: i32) {
        self.want(cx, cz);
        let mut making = self.making.0.lock().unwrap();
        while making.contains(&(cx, cz)) {
            making = self.making.1.wait(making).unwrap();
        }
    }
}

/// A made column: each section's `SetChunk.data` (empty for air) and its
/// extras.
type Column = (Vec<Vec<u8>>, Extras);

fn empty_column() -> Column {
    let none = |n: usize| (0..n).map(|_| vec![0u8, 0]).collect::<Vec<_>>();
    (
        (0..SECTIONS).map(|_| Vec::new()).collect(),
        Extras {
            tint: crate::chunk::tintmap(&[0; 1024]),
            heightmap: vec![i32::MIN; 1024],
            fluids: none(SECTIONS as usize),
            envs: none(SECTIONS as usize),
            ticking: vec![Vec::new(); SECTIONS as usize],
            entities: Vec::new(),
            loot: Vec::new(),
        },
    )
}

/// The generator's own numbers for blocks, fluids and environments turned
/// into the server's registry ids (remembered).
#[derive(Default)]
struct Mapper {
    blocks: Vec<Option<i32>>,
    fluids: Vec<Option<i32>>,
    envs: Vec<Option<i32>>,
}

fn lookup(
    memo: &mut Vec<Option<i32>>,
    n: u16,
    name: impl Fn(u16) -> String,
    ids: &HashMap<String, i32>,
    what: &str,
) -> i32 {
    let i = n as usize;
    if memo.len() <= i {
        memo.resize(i + 1, None);
    }
    *memo[i].get_or_insert_with(|| {
        let k = name(n);
        ids.get(&k).copied().unwrap_or_else(|| {
            tracing::warn!("worldgen: no {what} id for {k}");
            0
        })
    })
}

/// What making a column needs besides the generator's output.
struct Made<'a> {
    ids: &'a Ids,
    tables: &'a crate::block_spawners::Tables,
    seed: i64,
    /// The column (cx, cz).
    at: (i32, i32),
    /// The fluid rules, to settle the column's fluids (spec 45).
    fluids: &'a crate::fluids::Book,
}

impl Made<'_> {
    /// The block-spawner cells of a generated column resolved, by cell
    /// index: the block id and rotation each becomes (spec 40). A cell
    /// whose table or block is unknown stays as the generator left it.
    fn spawned(
        &self,
        g: &crate::worldgen::Generated,
    ) -> HashMap<usize, (i32, u8, [i32; 3], Option<String>)> {
        let s = SIZE as i32;
        let variants = |name: &str| {
            self.ids
                .variants
                .get(name)
                .copied()
                .unwrap_or(crate::block_spawners::Variants::None)
        };
        let mut out = HashMap::new();
        for (at, table) in &g.spawners {
            let i = *at as i32;
            let pos = [
                self.at.0 * s + i % s,
                i / (s * s),
                self.at.1 * s + i / s % s,
            ];
            let spawner = g.cells[*at].rotation;
            let Some((e, rotation)) = self
                .tables
                .resolve(table, pos, self.seed, spawner, variants)
            else {
                tracing::warn!("worldgen: no block spawner table {table} at {pos:?}");
                continue;
            };
            let Some(&id) = self.ids.blocks.get(&e.block) else {
                tracing::warn!("worldgen: no block id for {} (spawner at {pos:?})", e.block);
                continue;
            };
            out.insert(*at, (id, rotation, pos, e.droplist.clone()));
        }
        out
    }
}

impl Mapper {
    fn column(&mut self, g: &crate::worldgen::Generated, made: &Made) -> Column {
        use crate::worldgen::blocks::{block_name, env_name, fluid_name};
        let ids = made.ids;
        let spawned = made.spawned(g);
        let mut made_sections = Vec::with_capacity(SECTIONS as usize);
        let mut fluids = Vec::with_capacity(SECTIONS as usize);
        let mut envs = Vec::with_capacity(SECTIONS as usize);
        let volume = SIZE * SIZE * SIZE;
        for cy in 0..SECTIONS as usize {
            let mut s = Section::default();
            let mut fl = vec![0i32; volume];
            let mut lv = vec![0u8; volume];
            let mut en = vec![0i32; volume];
            for y in 0..SIZE {
                for z in 0..SIZE {
                    for x in 0..SIZE {
                        let at = ((cy * SIZE + y) * SIZE + z) * SIZE + x;
                        let c = g.cells[at];
                        let i = index(x, y, z);
                        if let Some(&(id, rotation, ..)) = spawned.get(&at) {
                            // A block spawner: the block it becomes, whole.
                            s.blocks[i] = id;
                            s.rotations[i] = rotation as i32;
                        } else {
                            if c.block != 0 {
                                s.blocks[i] = lookup(
                                    &mut self.blocks,
                                    c.block,
                                    block_name,
                                    &ids.blocks,
                                    "block",
                                );
                            }
                            s.rotations[i] = c.rotation as i32;
                            s.fillers[i] = c.filler as i32;
                        }
                        if c.fluid != 0 {
                            fl[i] =
                                lookup(&mut self.fluids, c.fluid, fluid_name, &ids.fluids, "fluid");
                        }
                        lv[i] = c.level;
                        en[i] = lookup(
                            &mut self.envs,
                            g.env[at],
                            env_name,
                            &ids.envs,
                            "environment",
                        );
                    }
                }
            }
            made_sections.push(s);
            fluids.push((fl, lv));
            envs.push(crate::chunk::environments_data(&en));
        }
        // The fluids settle before the column is first used (spec 45).
        let ticking = if fluids.iter().any(|(f, _)| f.iter().any(|&f| f != 0)) {
            crate::fluids::settle_column(
                made.fluids,
                made.at.0,
                made.at.1,
                &mut made_sections,
                &mut fluids,
            )
        } else {
            vec![Vec::new(); SECTIONS as usize]
        };
        (
            made_sections
                .iter()
                .map(|s| s.encode().unwrap_or_default())
                .collect(),
            Extras {
                tint: crate::chunk::tintmap(&g.tints),
                heightmap: Vec::new(),
                fluids: fluids
                    .iter()
                    .map(|(f, l)| crate::chunk::fluids_data(f, l))
                    .collect(),
                envs,
                ticking,
                entities: g.entities.clone(),
                loot: {
                    let loot: Vec<([i32; 3], String)> = spawned
                        .values()
                        .filter_map(|(_, _, pos, d)| Some((*pos, d.clone()?)))
                        .collect();
                    for (p, d) in &loot {
                        tracing::debug!("worldgen: container with {d} at {p:?}");
                    }
                    loot
                },
            },
        )
    }
}

/// The version of the kept columns' files: raise it when the generator's
/// output changes, so worlds make their columns again.
const STORE_VERSION: u32 = 6;

/// A column as a file: its tint bytes, then per section its block data,
/// fluids, environments and fluid cells left marked (u16 indexes), then
/// the spawn markers and suppressors as text lines (`M|S key x y z yaw`),
/// each with a u32 length; all compressed.
fn write_column(c: &Column) -> Vec<u8> {
    let mut out = Vec::new();
    let mut put = |b: &[u8]| {
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(b);
    };
    put(&c.1.tint);
    for i in 0..SECTIONS as usize {
        put(&c.0[i]);
        put(&c.1.fluids[i]);
        put(&c.1.envs[i]);
        let marks: Vec<u8> = c.1.ticking[i]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        put(&marks);
    }
    let mut ents = String::new();
    for e in &c.1.entities {
        use crate::worldgen::prefabs::EntityKind;
        let (t, k) = match &e.kind {
            EntityKind::Marker(k) => ('M', k),
            EntityKind::Suppression(k) => ('S', k),
        };
        ents += &format!("{t} {k} {} {} {} {}\n", e.pos[0], e.pos[1], e.pos[2], e.yaw);
    }
    put(ents.as_bytes());
    let mut loot = String::new();
    for (p, d) in &c.1.loot {
        loot += &format!("{} {} {} {d}\n", p[0], p[1], p[2]);
    }
    put(loot.as_bytes());
    zstd::bulk::compress(&out, 3).unwrap_or_default()
}

/// A column from its file (`None` when it cannot be read).
fn read_column(bytes: &[u8]) -> Option<Column> {
    let raw = zstd::bulk::decompress(bytes, 1 << 24).ok()?;
    let mut at = 0usize;
    let mut take = || -> Option<Vec<u8>> {
        let n = u32::from_le_bytes(raw.get(at..at + 4)?.try_into().ok()?) as usize;
        let b = raw.get(at + 4..at + 4 + n)?.to_vec();
        at += 4 + n;
        Some(b)
    };
    let tint = take()?;
    let (mut data, mut fluids, mut envs) = (Vec::new(), Vec::new(), Vec::new());
    let mut ticking = Vec::new();
    for _ in 0..SECTIONS {
        data.push(take()?);
        fluids.push(take()?);
        envs.push(take()?);
        ticking.push(
            take()?
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
        );
    }
    let entities = read_entities(&String::from_utf8(take()?).ok()?)?;
    let loot = String::from_utf8(take()?)
        .ok()?
        .lines()
        .filter_map(|l| {
            let mut w = l.splitn(4, ' ');
            let mut n = || w.next()?.parse::<i32>().ok();
            let p = [n()?, n()?, n()?];
            Some((p, w.next()?.to_string()))
        })
        .collect();
    Some((
        data,
        Extras {
            tint,
            heightmap: Vec::new(),
            fluids,
            envs,
            ticking,
            entities,
            loot,
        },
    ))
}

/// The entity lines of a column's file (see `write_column`).
fn read_entities(text: &str) -> Option<Vec<crate::worldgen::prefabs::Entity>> {
    use crate::worldgen::prefabs::{Entity, EntityKind};
    let mut out = Vec::new();
    for l in text.lines() {
        let w: Vec<&str> = l.split(' ').collect();
        let [t, k, x, y, z, yaw] = w[..] else {
            return None;
        };
        let kind = match t {
            "M" => EntityKind::Marker(k.to_owned()),
            "S" => EntityKind::Suppression(k.to_owned()),
            _ => return None,
        };
        out.push(Entity {
            kind,
            pos: [x.parse().ok()?, y.parse().ok()?, z.parse().ok()?],
            yaw: yaw.parse().ok()?,
        });
    }
    Some(out)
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
            return self.cell(x, y, z).0;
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

    /// The block, rotation and filler at (x, y, z) of the world (the stand-in
    /// terrain has neither rotations nor fillers). Recently read sections of
    /// the game's generator are kept decoded per thread.
    pub fn cell(&self, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
        if real().is_none() {
            return (self.block(x, y, z), 0, 0);
        }
        if !(0..SECTIONS * SIZE as i32).contains(&y) {
            return (0, 0, 0);
        }
        let s = SIZE as i32;
        let key = (self.seed, x.div_euclid(s), y.div_euclid(s), z.div_euclid(s));
        let i = index(
            x.rem_euclid(s) as usize,
            y.rem_euclid(s) as usize,
            z.rem_euclid(s) as usize,
        );
        // Recently read sections per thread, read in place from the bytes
        // the cache keeps (a few KB each, not the 384 KB of a decoded one):
        // creatures all over the view each read the cells around them every
        // tick, so the set is large.
        type Seen = std::collections::HashMap<
            (u64, i32, i32, i32),
            (Arc<crate::chunk::PackedSection>, u64),
        >;
        thread_local! {
            static PACKED: std::cell::RefCell<(Seen, usize, u64)> =
                std::cell::RefCell::new((Default::default(), 0, 0));
        }
        /// Bytes of sections kept per thread at most (oldest half dropped
        /// past it).
        const KEEP: usize = 8 << 20;
        let sec = PACKED.with(|p| {
            let (seen, bytes, clock) = &mut *p.borrow_mut();
            *clock += 1;
            if let Some((s, used)) = seen.get_mut(&key) {
                *used = *clock;
                return Some(s.clone());
            }
            let read = || match sections().lock().unwrap().get(key) {
                Some(Cached::Encoded(d)) => Some(d.clone()),
                _ => None,
            };
            // Made already (or read back) by the generator's threads; else
            // the slow path, which waits for it, first.
            let data = read().or_else(|| {
                let _ = self.section(key.1, key.2, key.3);
                read()
            })?;
            let s = Arc::new(crate::chunk::PackedSection::parse(data).ok()?);
            *bytes += s.size();
            seen.insert(key, (s.clone(), *clock));
            if *bytes > KEEP {
                let mut ages: Vec<u64> = seen.values().map(|(_, u)| *u).collect();
                ages.sort_unstable();
                let cut = ages[ages.len() / 2];
                seen.retain(|_, (_, u)| *u > cut);
                *bytes = seen.values().map(|(s, _)| s.size()).sum();
            }
            Some(s)
        });
        match sec {
            Some(s) => {
                let (b, f, r) = s.cell(i);
                (b, r, f)
            }
            // Not the generator's bytes (should not happen with it running):
            // decoded.
            None => {
                let s = self.section(key.1, key.2, key.3);
                (s.blocks[i], s.rotations[i], s.fillers[i])
            }
        }
    }

    /// Section (cx, cy, cz) as `SetChunk.data` (`None` inside for air),
    /// when the game's generator made it and it is still in memory: the
    /// bytes kept, without decoding and encoding them again.
    pub fn encoded(&self, cx: i32, cy: i32, cz: i32) -> Option<Option<Vec<u8>>> {
        match sections().lock().unwrap().get((self.seed, cx, cy, cz))? {
            Cached::Encoded(d) if d.is_empty() => Some(None),
            Cached::Encoded(d) => Some(Some(d.clone())),
            _ => None,
        }
    }

    /// The blocks section (cx, cy, cz) may hold, without decoding it when
    /// the game's generator made it.
    pub fn section_palette(&self, cx: i32, cy: i32, cz: i32) -> Vec<i32> {
        if real().is_some() {
            let data = match sections().lock().unwrap().get((self.seed, cx, cy, cz)) {
                Some(Cached::Encoded(d)) => Some(d.clone()),
                _ => None,
            };
            if let Some(p) = data.and_then(|d| crate::chunk::PackedSection::parse(d).ok()) {
                return p.block_palette().to_vec();
            }
        }
        let mut out: Vec<i32> = self.section(cx, cy, cz).blocks.to_vec();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Section (cx, cy, cz).
    pub fn section(&self, cx: i32, cy: i32, cz: i32) -> Section {
        let cache = sections();
        let key = (self.seed, cx, cy, cz);
        if let Some(c) = cache.lock().unwrap().get(key) {
            return unpack(c);
        }
        if let Some(r) = real() {
            if !(0..SECTIONS).contains(&cy) {
                return Section::default();
            }
            // The generator makes whole columns into the cache (or reads
            // them back); one could go again before it is read here.
            for _ in 0..3 {
                r.column(cx, cz);
                if let Some(c) = cache.lock().unwrap().get(key) {
                    return unpack(c);
                }
            }
            return Section::default();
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
    /// A section of the game's generator, as `SetChunk.data` (empty for
    /// air).
    Encoded(Vec<u8>),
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
        Cached::Encoded(d) => {
            if !d.is_empty()
                && let Ok(d) = Section::decode(d)
            {
                s = d;
            }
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

    /// A column written to its file reads back the same.
    #[test]
    fn kept_columns_read_back() {
        let g = generator();
        let mut s = g.make_section(0, 2, 0);
        s.rotations[5] = 3;
        s.fillers[7] = 33;
        let mut column = empty_column();
        column.0[2] = s.encode().unwrap();
        column.1.envs[4] = crate::chunk::environments_data(&[3; 32768]);
        let back = read_column(&write_column(&column)).unwrap();
        assert_eq!(back.0, column.0);
        assert_eq!(back.1.envs, column.1.envs);
        assert_eq!(back.1.tint, column.1.tint);
        assert_eq!(unpack(&Cached::Encoded(back.0[2].clone())), s);
    }

    /// Beyond the limit the least recently used column goes, all its
    /// sections with it; reading a column makes it recent.
    #[test]
    fn the_least_recently_used_column_goes() {
        let mut st = Store::default();
        for (cx, cy) in [(0, 0), (0, 1), (1, 0), (2, 0)] {
            st.sections.insert((9, cx, cy, 0), Cached::Uniform(cx));
            st.touch((9, cx, 0));
        }
        assert!(st.get((9, 0, 1, 0)).is_some());
        st.evict_to(2);
        assert!(st.sections.contains_key(&(9, 0, 0, 0)) && st.sections.contains_key(&(9, 0, 1, 0)));
        assert!(!st.sections.contains_key(&(9, 1, 0, 0)));
        assert!(st.sections.contains_key(&(9, 2, 0, 0)));
        assert_eq!(st.used.len(), 2);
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
