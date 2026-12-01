//! Creatures appearing around players on their own, and going again
//! (spec 42). The rules and the search are `crate::spawning`; this is the
//! world's side: which chunks are near players, the jobs that place
//! creatures, the counts of what lives where, and the checks that remove
//! creatures.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use aerie_protocol::proto;
use rand::Rng;
use std::sync::atomic::Ordering;

use super::{Ground, Hub, Inner};
use crate::spawning::{self as sp, Body, Cells, Mode};

/// A chunk near a player, with its environments' numbers.
#[derive(Default)]
pub(super) struct Chunk {
    envs: BTreeMap<i32, sp::ChunkEnv>,
    /// World-spawning seconds at its last creature (cooldown).
    last_spawn: Option<f64>,
}

/// A creature the world placed, as the counts know it.
#[derive(Clone, Debug)]
pub(super) struct Tracked {
    pub(super) env: i32,
    /// Its role as the rule names it (lower case).
    pub(super) role: String,
    pub(super) rule: usize,
    /// Seconds to its next despawn check.
    pub(super) check: f32,
    /// The chunk it was last in.
    pub(super) chunk: (i32, i32),
}

/// A job: one creature (and its flock) of one role in one chunk.
struct Job {
    chunk: (i32, i32),
    env: i32,
    role: String,
    rule: usize,
    entry: usize,
    flock: i32,
    ignore_full: bool,
    columns_tested: u32,
    columns_blocked: u32,
    /// The model it places (a random scale, kept for the job).
    model: Option<proto::Model>,
    /// This environment's runs in the chunk's columns.
    runs: Option<sp::EnvRuns>,
}

enum Outcome {
    Success,
    Failed,
    TryAgain,
}

/// The world spawning state (in the world's lock).
#[derive(Default)]
pub(super) struct Spawner {
    envs: BTreeMap<i32, sp::Env>,
    chunks: HashMap<(i32, i32), Chunk>,
    /// Creatures counted per chunk and environment (spread over nearby
    /// chunks), kept while the chunk is loaded and saved with it (spec 47).
    spawned: HashMap<(i32, i32), HashMap<i32, f64>>,
    jobs: Vec<Job>,
    tracked: HashMap<i32, Tracked>,
    actual: i32,
    expected: f64,
    unspawnable: bool,
    queue: VecDeque<(i32, (i32, i32))>,
    /// What each role brings to the search (`None`: it cannot be placed).
    facts: HashMap<String, Option<sp::Facts>>,
    moon: Option<i32>,
    /// Seconds of world spawning so far.
    clock: f64,
    /// Terrain read by the jobs.
    cache: Cache,
    /// The players as the hot chunks were last worked out from (chunk,
    /// loaded and hot radius), and ticks since.
    players: Vec<(i32, i32, i32, i32)>,
    since_hot: u32,
    /// Time spent and ticks run, for the log.
    spent: std::time::Duration,
    ticks: u32,
}

impl Spawner {
    fn spawned(&self, chunk: (i32, i32), env: i32) -> f64 {
        self.spawned
            .get(&chunk)
            .and_then(|m| m.get(&env))
            .copied()
            .unwrap_or(0.0)
    }

    fn recalculate_world(&mut self) {
        self.actual = 0;
        self.expected = 0.0;
        for e in self.envs.values() {
            self.actual += e.actual;
            if !e.stats.is_empty() {
                self.expected += e.expected;
            }
        }
    }

    fn update_spawnability(&mut self) {
        self.unspawnable = self.envs.values().all(|e| e.unspawnable);
    }

    /// Counts creatures for an environment and role (a job's reservation
    /// or a new creature).
    fn track(&mut self, book: &sp::Book, env: i32, role: &str, n: i32, moon: i32) {
        let e = self
            .envs
            .entry(env)
            .or_insert_with(|| sp::Env::new(book, env, moon));
        let s = e.stats.entry(role.to_owned()).or_insert_with(|| sp::Stat {
            count_only: true,
            ..Default::default()
        });
        s.actual += n;
        e.actual += n;
        self.actual += n;
    }

    fn untrack(&mut self, env: i32, role: &str, n: i32) {
        let Some(e) = self.envs.get_mut(&env) else {
            return;
        };
        if let Some(s) = e.stats.get_mut(role)
            && s.actual > 0
        {
            s.actual -= n;
            e.actual -= n;
            self.actual -= n;
        }
    }

    /// Spreads `count` (positive: a new creature; negative: one gone) over
    /// the chunk and its neighbours, as far as each has room (or holds).
    fn spread(&mut self, at: (i32, i32), env: i32, count: f64) {
        let mut left = count.abs();
        let adding = count > 0.0;
        let mut order = sp::spiral(at.0, at.1, sp::SPREAD_RADIUS);
        if let Some(e) = self.envs.get(&env) {
            order.extend(e.chunks.iter().copied());
        }
        for c in order {
            if left <= 0.0 {
                break;
            }
            let Some(ce) = self.chunks.get(&c).and_then(|ch| ch.envs.get(&env)) else {
                continue;
            };
            let expected = ce.expected;
            let have = self.spawned(c, env);
            let slot = self.spawned.entry(c).or_default().entry(env).or_insert(0.0);
            if adding {
                if have >= expected {
                    continue;
                }
                let room = expected - have;
                if left > room {
                    left -= room;
                    *slot = expected;
                } else {
                    *slot = have + left;
                    left = 0.0;
                }
            } else {
                if have <= 0.0 {
                    continue;
                }
                if have < left {
                    left -= have;
                    *slot = 0.0;
                } else {
                    *slot = have - left;
                    left = 0.0;
                }
            }
        }
    }
}

/// Terrain the jobs read, kept between ticks: the generated sections
/// (block id in the low 24 bits, rotation above), their fluids, and per
/// tick the columns' extras.
#[derive(Default)]
pub(super) struct Cache {
    sections: HashMap<(i32, i32, i32), Option<std::sync::Arc<[u32]>>>,
    fluids: HashMap<(i32, i32, i32), Option<std::sync::Arc<[u16]>>>,
    order: VecDeque<(i32, i32, i32)>,
    extras: HashMap<(i32, i32), Option<std::sync::Arc<crate::terrain::Extras>>>,
    /// The section read last (most reads follow one column).
    last: Option<((i32, i32, i32), Option<std::sync::Arc<[u32]>>)>,
}

/// Sections (and their fluids) kept decoded at most.
const CACHED_SECTIONS: usize = 32;

impl Cache {
    fn extras(
        &mut self,
        seed: u64,
        cx: i32,
        cz: i32,
    ) -> Option<std::sync::Arc<crate::terrain::Extras>> {
        self.extras
            .entry((cx, cz))
            .or_insert_with(|| {
                crate::terrain::resident(seed, cx, cz)
                    .then(|| crate::terrain::extras(seed, cx, cz))
                    .flatten()
            })
            .clone()
    }

    fn remember(&mut self, k: (i32, i32, i32)) {
        if self.order.contains(&k) {
            return;
        }
        self.order.push_back(k);
        while self.order.len() > CACHED_SECTIONS {
            if let Some(old) = self.order.pop_front() {
                self.sections.remove(&old);
                self.fluids.remove(&old);
                if self.last.as_ref().is_some_and(|l| l.0 == old) {
                    self.last = None;
                }
            }
        }
    }
}

/// The world as the search reads it: blocks as they are now (changed ones
/// first, else the generated terrain), fluids and heights from the
/// generated terrain.
pub(super) struct World<'a> {
    g: &'a Inner,
    gen_: &'a crate::terrain::Generator,
    rules: &'a crate::support::Rules,
    seed: u64,
    cache: RefCell<Cache>,
}

impl<'a> World<'a> {
    /// The world as it is now, with nothing read yet.
    pub(super) fn new(
        g: &'a Inner,
        gen_: &'a crate::terrain::Generator,
        rules: &'a crate::support::Rules,
        seed: u64,
    ) -> Self {
        World {
            g,
            gen_,
            rules,
            seed,
            cache: RefCell::new(Cache::default()),
        }
    }
}

/// A cell of a column whose terrain is not in memory: treated as solid,
/// never read (reading would make the column now).
const UNLOADED: i32 = -1;

impl Cells for World<'_> {
    fn block(&self, x: i32, y: i32, z: i32) -> (i32, i32) {
        if let Some(&b) = self.g.placed.get(&(x, y, z)) {
            return (b, self.g.rot_at((x, y, z)));
        }
        if !(0..crate::terrain::SECTIONS * 32).contains(&y) {
            return (0, 0);
        }
        let (cx, cy, cz) = (x >> 5, y >> 5, z >> 5);
        let i = crate::chunk::index((x & 31) as usize, (y & 31) as usize, (z & 31) as usize);
        let unpack = |v: u32| ((v & 0xFF_FFFF) as i32, (v >> 24) as i32);
        let mut c = self.cache.borrow_mut();
        if let Some((k, sec)) = &c.last
            && *k == (cx, cy, cz)
        {
            return sec.as_ref().map_or((0, 0), |s| unpack(s[i]));
        }
        if !c.sections.contains_key(&(cx, cy, cz)) {
            if c.extras(self.seed, cx, cz).is_none() {
                return (UNLOADED, 0);
            }
            let sec = match self.gen_.encoded(cx, cy, cz) {
                None => return (UNLOADED, 0),
                Some(None) => None,
                Some(Some(d)) => crate::chunk::Section::decode(&d).ok().map(|s| {
                    s.blocks
                        .iter()
                        .zip(&s.rotations)
                        .map(|(&b, &r)| (b as u32 & 0xFF_FFFF) | (r as u32) << 24)
                        .collect::<std::sync::Arc<[u32]>>()
                }),
            };
            c.sections.insert((cx, cy, cz), sec);
            c.remember((cx, cy, cz));
        }
        let sec = c.sections[&(cx, cy, cz)].clone();
        let out = sec.as_ref().map_or((0, 0), |s| unpack(s[i]));
        c.last = Some(((cx, cy, cz), sec));
        out
    }
    fn fluid(&self, x: i32, y: i32, z: i32) -> i32 {
        if !(0..crate::terrain::SECTIONS * 32).contains(&y) {
            return 0;
        }
        let key = (x >> 5, y >> 5, z >> 5);
        let mut c = self.cache.borrow_mut();
        if !c.fluids.contains_key(&key) {
            let sec = c
                .extras(self.seed, key.0, key.2)
                .and_then(|ex| crate::chunk::fluid_ids(ex.fluids.get(key.1 as usize)?))
                .map(|ids| {
                    ids.iter()
                        .map(|&f| f as u16)
                        .collect::<std::sync::Arc<[u16]>>()
                });
            c.fluids.insert(key, sec);
            c.remember(key);
        }
        c.fluids[&key].as_ref().map_or(0, |s| {
            s[crate::chunk::index((x & 31) as usize, (y & 31) as usize, (z & 31) as usize)] as i32
        })
    }
    fn solid(&self, id: i32) -> bool {
        id == UNLOADED || (id != 0 && self.rules.block(id).is_some_and(|b| b.solid))
    }
    fn bounds(&self, id: i32, rot: i32) -> [f64; 6] {
        let mut o = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
        for b in self
            .rules
            .hit_boxes(id, rot)
            .unwrap_or_else(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
        {
            for i in 0..3 {
                o[i] = o[i].min(b[i]);
                o[i + 3] = o[i + 3].max(b[i + 3]);
            }
        }
        o
    }
    fn top(&self, x: i32, z: i32) -> Option<i32> {
        if let Some(&t) = self.g.tops.get(&(x, z)) {
            return (t != i32::MIN).then_some(t);
        }
        let ex = self.cache.borrow_mut().extras(self.seed, x >> 5, z >> 5)?;
        let t = *ex.heightmap.get(((z & 31) * 32 + (x & 31)) as usize)?;
        (t != i32::MIN).then_some(t)
    }
}

/// Calls `f(column, run)` for every environment run of a chunk's
/// columns; false when its terrain is not in memory.
fn chunk_runs(seed: u64, cx: i32, cz: i32, f: impl FnMut(usize, sp::Run)) -> bool {
    let Some(ex) = crate::terrain::extras(seed, cx, cz) else {
        return false;
    };
    let sections: Vec<&[u8]> = ex.envs.iter().map(Vec::as_slice).collect();
    sp::for_each_run(&sections, f);
    true
}

/// A uniformly random yaw.
fn random_yaw(rng: &mut impl Rng) -> f32 {
    rng.gen_range(0.0..std::f32::consts::TAU)
}

impl Hub {
    /// The world spawning tables (aerie-assets `world_spawns`).
    pub fn with_spawns(mut self, table: &str) -> Self {
        self.spawn_book = sp::Book::parse(table);
        self
    }

    /// Whether creatures appear on their own (on unless the server was
    /// started with `--no-npc-spawning`).
    pub fn with_npc_spawning(self, on: bool) -> Self {
        self.npc_spawning.store(on, Ordering::Relaxed);
        self
    }

    /// `/spawning enable|disable|stats [--environments] [--verbose]`: world
    /// spawning switched on or off, or its numbers written to the log.
    pub(super) fn spawning_command(&self, id: i32, args: &[&str]) {
        use crate::messages::Msg;
        match args.first().copied() {
            Some("enable") | Some("disable") => {
                let on = args[0] == "enable";
                self.npc_spawning.store(on, Ordering::Relaxed);
                let key = if on {
                    "server.commands.spawning.enabled"
                } else {
                    "server.commands.spawning.disabled"
                };
                self.tell_msg(id, Msg::key(key).text("worldName", "default"));
            }
            Some("stats") => {
                if args.contains(&"--environments") {
                    let verbose = args.contains(&"--verbose");
                    let g = self.inner.lock().unwrap();
                    for line in self.spawning_stats(&g.spawner, verbose) {
                        tracing::info!("{line}");
                    }
                }
                self.tell_msg(id, Msg::key("server.commands.spawning.stats.results"));
            }
            _ => self.tell(id, "That form of the command is not available in Aerie yet"),
        }
    }

    /// The numbers `/spawning stats --environments` logs: per environment
    /// near players its expected and actual creatures, segments and the
    /// sum of its chunks' shares, per role the same, then the totals.
    fn spawning_stats(&self, s: &Spawner, verbose: bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut filtered = 0;
        for (env, e) in &s.envs {
            if !verbose && (!e.has_roles() || e.expected == 0.0) {
                filtered += 1;
                continue;
            }
            let chunks: f64 = e
                .chunks
                .iter()
                .filter_map(|c| s.chunks.get(c)?.envs.get(env))
                .map(|ce| ce.expected)
                .sum();
            out.push(format!(
                "Environment: {:<30} Exp {:6.2} Act {:4} Blk {} Chunk exp: {:6.2}",
                self.spawn_book.env_name(*env),
                e.expected,
                e.actual,
                e.segments,
                chunks
            ));
            for (role, st) in &e.stats {
                let name = if st.count_only {
                    role.as_str()
                } else {
                    self.spawn_book.rules[st.rule].npcs[st.entry].role.as_str()
                };
                out.push(format!(
                    "        NPC: {:<30} Exp {:6.2} Act {:4} | Spwnbl {}",
                    name, st.expected, st.actual, !st.unspawnable
                ));
            }
        }
        out.push(format!(
            "Total: Exp {:.2} Act {} Tracked {} Unspawnable {} Chunks {} Filtered empty envs {} Active Jobs {}",
            s.expected,
            s.actual,
            s.tracked.len(),
            s.unspawnable,
            s.chunks.len(),
            filtered,
            s.jobs.len()
        ));
        out
    }

    /// What the search knows of a role (`None`: it cannot be placed: no
    /// such role, no model or no behaviour).
    fn spawn_facts(&self, s: &mut Spawner, role: &str) -> Option<sp::Facts> {
        let key = role.to_lowercase();
        if let Some(f) = s.facts.get(&key) {
            return f.clone();
        }
        let f = self
            .npc_book
            .role(role)
            .filter(|r| self.npc_book.scale_range(r).is_some())
            .and_then(|_| self.npc_book.brain_facts(role))
            .filter(|f| !f.controllers.is_empty());
        s.facts.insert(key, f.clone());
        f
    }

    /// One tick of world spawning: the chunks near players, the creatures
    /// that went, the despawn checks, new jobs and the jobs' work.
    pub(super) fn spawns_step(&self, g: &mut Inner, ground: &Ground, dt: f32) {
        if self.spawn_book.rules.is_empty() {
            return;
        }
        let Some((_, Some(gen_))) = ground else {
            return;
        };
        if crate::terrain::real().is_none() {
            return;
        }
        let seed = gen_.seed;
        let started = std::time::Instant::now();
        let mut s = std::mem::take(&mut g.spawner);
        s.clock += dt as f64;
        let (scaled, day, sunlight, moon, phases) = {
            let phases = self.time_lengths().2;
            let t = self.time.lock().unwrap();
            (
                t.scaled_time(),
                t.day_progress() as f64,
                t.sunlight_factor(),
                t.moon_phase(phases),
                phases,
            )
        };
        let book = &self.spawn_book;
        if s.moon != Some(moon) {
            s.moon = Some(moon);
            for e in s.envs.values_mut() {
                e.recalculate(book, moon);
            }
            s.recalculate_world();
        }
        // Players: where they are, how far they keep chunks loaded and hot.
        let players: Vec<(i32, i32, i32, i32)> = g
            .players
            .values()
            .filter(|e| e.in_world)
            .filter_map(|e| {
                let p = e.position.as_ref()?;
                let view =
                    crate::visibility::effective_chunks(e.view_chunks, self.max_view_radius())
                        .max(2);
                Some((
                    (p.x.floor() as i32) >> 5,
                    (p.z.floor() as i32) >> 5,
                    view,
                    view.min(sp::HOT_CHUNKS),
                ))
            })
            .collect();
        // The hot chunks are looked at again when a player changes chunk,
        // and every ten ticks (terrain being made becomes hot).
        s.since_hot += 1;
        if players != s.players || s.since_hot >= 10 {
            s.since_hot = 0;
            s.players = players.clone();
            let mut hot = HashSet::new();
            for &(px, pz, _, r) in &players {
                for dx in -r..=r {
                    for dz in -r..=r {
                        if dx * dx + dz * dz <= r * r
                            && crate::terrain::resident(seed, px + dx, pz + dz)
                        {
                            hot.insert((px + dx, pz + dz));
                        }
                    }
                }
            }
            // Chunks no longer hot stop counting.
            let gone: Vec<(i32, i32)> = s
                .chunks
                .keys()
                .filter(|c| !hot.contains(c))
                .copied()
                .collect();
            for c in gone {
                self.stop_chunk(&mut s, c, moon);
            }
            // New hot chunks start.
            let new: Vec<(i32, i32)> = hot
                .iter()
                .filter(|c| !s.chunks.contains_key(c))
                .copied()
                .collect();
            for c in new {
                self.start_chunk(&mut s, seed, c, moon);
            }
            s.recalculate_world();
        }
        // Creatures that went (killed, removed). Those that leave with
        // their chunk are taken off before (`spawn_unload`, spec 47).
        let ids: Vec<i32> = s.tracked.keys().copied().collect();
        for id in ids {
            match g.npcs.get(&id) {
                None => {
                    let t = s.tracked.remove(&id).unwrap();
                    s.untrack(t.env, &t.role, 1);
                    s.spread(t.chunk, t.env, -1.0);
                }
                Some(c) => {
                    let chunk = (
                        (c.position[0].floor() as i32) >> 5,
                        (c.position[2].floor() as i32) >> 5,
                    );
                    if let Some(t) = s.tracked.get_mut(&id) {
                        t.chunk = chunk;
                    }
                }
            }
        }
        // Despawn checks: an overpopulated role, or the rule's despawn time.
        let ids: Vec<i32> = s.tracked.keys().copied().collect();
        for id in ids {
            let Some(t) = s.tracked.get_mut(&id) else {
                continue;
            };
            t.check -= dt;
            if t.check > 0.0 {
                continue;
            }
            t.check = sp::DESPAWN_CHECK;
            let (env, role, rule) = (t.env, t.role.clone(), t.rule);
            let over = s
                .envs
                .get(&env)
                .and_then(|e| e.stats.get(&role))
                .is_some_and(|st| !st.count_only && st.actual as f64 > st.expected * 1.25 + 4.0);
            let r = &book.rules[rule];
            let timed = self.npc_spawning.load(Ordering::Relaxed)
                && r.despawn
                    .as_ref()
                    .is_some_and(|w| w.contains(if r.scaled { scaled } else { day }, moon, phases));
            if over || timed {
                tracing::debug!(
                    "world spawning: {role} despawned ({})",
                    if over { "overpopulation" } else { "time" }
                );
                s.tracked.remove(&id);
                if let Some(c) = g.npcs.get(&id) {
                    let chunk = (
                        (c.position[0].floor() as i32) >> 5,
                        (c.position[2].floor() as i32) >> 5,
                    );
                    s.untrack(env, &role, 1);
                    s.spread(chunk, env, -1.0);
                }
                self.remove_npc(g, id);
            }
        }
        // New jobs.
        let enabled = self.npc_spawning.load(Ordering::Relaxed);
        if enabled
            && !players.is_empty()
            && !s.unspawnable
            && !s.chunks.is_empty()
            && s.actual < sp::MAX_ENVIRONMENTAL
            && s.actual as f64 <= s.expected
        {
            while let Some((env, c)) = s.queue.pop_front() {
                let Some(ce) = s.chunks.get_mut(&c).and_then(|ch| ch.envs.get_mut(&env)) else {
                    continue;
                };
                if ce.processed_unspawnable {
                    continue;
                }
                ce.processed_unspawnable = true;
                let segs = ce.segments as i64;
                if let Some(e) = s.envs.get_mut(&env) {
                    e.adjust_segments(-segs);
                    e.update_expected(book, moon);
                }
                s.recalculate_world();
            }
            let time = |rule: usize| {
                let r = &book.rules[rule];
                r.window
                    .contains(if r.scaled { scaled } else { day }, moon, phases)
            };
            while s.jobs.len() < sp::MAX_JOBS
                && (s.actual as f64) < s.expected.floor()
                && self.new_job(&mut s, &time, moon)
            {}
        }
        // The jobs' work.
        let mut cache = std::mem::take(&mut s.cache);
        cache.extras.clear();
        let world = World {
            g,
            gen_,
            rules: &self.rules,
            seed,
            cache: RefCell::new(cache),
        };
        let mut made = Vec::new();
        let jobs = std::mem::take(&mut s.jobs);
        let mut keep = Vec::new();
        let mut rng = rand::thread_rng();
        for mut job in jobs {
            let outcome = self.run_job(&mut s, &world, &mut job, sunlight, &mut rng, &mut made);
            match outcome {
                Outcome::TryAgain => keep.push(job),
                o => {
                    tracing::debug!(
                        "world spawning: job {} ended ({}) after {} columns, {} blocked",
                        job.role,
                        if matches!(o, Outcome::Success) {
                            "placed"
                        } else {
                            "failed"
                        },
                        job.columns_tested,
                        job.columns_blocked
                    );
                    if matches!(o, Outcome::Success)
                        && let Some(ch) = s.chunks.get_mut(&job.chunk)
                    {
                        ch.last_spawn = Some(s.clock);
                    }
                    s.untrack(job.env, &job.role.to_lowercase(), job.flock);
                }
            }
        }
        s.jobs = keep;
        s.cache = world.cache.into_inner();
        if s.jobs.is_empty() {
            s.cache = Cache::default();
        }
        // The creatures the jobs placed.
        for (job_env, job_role, rule, at, yaw, model, flock) in made {
            self.place_flock(
                g, &mut s, job_env, &job_role, rule, at, yaw, model, flock, moon,
            );
        }
        s.spent += started.elapsed();
        s.ticks += 1;
        if s.ticks >= 30 * 60 {
            tracing::info!(
                "world spawning: {} creatures (expected {:.1}) in {} chunks, {} jobs, {:.0} µs a tick",
                s.actual,
                s.expected,
                s.chunks.len(),
                s.jobs.len(),
                s.spent.as_secs_f64() * 1e6 / s.ticks as f64
            );
            s.spent = Default::default();
            s.ticks = 0;
        }
        g.spawner = s;
    }

    /// A chunk comes near a player: its environments' segments count.
    fn start_chunk(&self, s: &mut Spawner, seed: u64, c: (i32, i32), moon: i32) {
        let book = &self.spawn_book;
        let mut chunk = Chunk::default();
        let mut masks: BTreeMap<i32, (sp::Mask, i32)> = BTreeMap::new();
        if chunk_runs(seed, c.0, c.1, |col, r| {
            let m = masks.entry(r.env).or_default();
            m.0.set(col);
            m.1 += 1;
        }) {
            for (env, (mask, segments)) in masks {
                let density = book.density(env);
                chunk.envs.insert(
                    env,
                    sp::ChunkEnv {
                        segments,
                        expected: density * segments as f64 / sp::COLUMNS,
                        columns: sp::Columns::new(mask, c.0, c.1),
                        unspawnable: HashSet::new(),
                        roles: book.roles_for(env).len(),
                        processed_unspawnable: false,
                        closed: sp::Mask::default(),
                        refused: HashMap::new(),
                    },
                );
                let e = s
                    .envs
                    .entry(env)
                    .or_insert_with(|| sp::Env::new(book, env, moon));
                e.adjust_segments(segments as i64);
                e.chunks.push(c);
                e.fully_populated = false;
                e.update_expected(book, moon);
                e.reset_unspawnable();
            }
        }
        s.chunks.insert(c, chunk);
        s.unspawnable = false;
    }

    /// A chunk is no longer near a player: its segments stop counting and
    /// its job ends.
    fn stop_chunk(&self, s: &mut Spawner, c: (i32, i32), moon: i32) {
        let Some(chunk) = s.chunks.remove(&c) else {
            return;
        };
        for (env, ce) in chunk.envs {
            if let Some(e) = s.envs.get_mut(&env) {
                if !ce.processed_unspawnable {
                    e.adjust_segments(-(ce.segments as i64));
                }
                e.chunks.retain(|x| *x != c);
                e.update_expected(&self.spawn_book, moon);
            }
        }
        let (ended, kept): (Vec<Job>, Vec<Job>) = std::mem::take(&mut s.jobs)
            .into_iter()
            .partition(|j| j.chunk == c);
        s.jobs = kept;
        for j in ended {
            s.untrack(j.env, &j.role.to_lowercase(), j.flock);
        }
    }

    /// Starts a job for a role missing somewhere; false when none can
    /// start.
    fn new_job(&self, s: &mut Spawner, time: &dyn Fn(usize) -> bool, moon: i32) -> bool {
        let book = &self.spawn_book;
        let mut rng = rand::thread_rng();
        let mut keys: Vec<Option<i32>> = s.envs.keys().map(|k| Some(*k)).collect();
        let (env, role) = loop {
            // An environment by how many creatures it misses.
            let total: f64 = keys
                .iter()
                .flatten()
                .map(|k| s.envs[k].spawn_weight())
                .sum();
            if total == 0.0 {
                return false;
            }
            let mut x = total * rng.r#gen::<f64>();
            let mut chosen = None;
            for k in keys.iter_mut() {
                let Some(env) = *k else { continue };
                x -= s.envs[&env].spawn_weight();
                if x <= 0.0 {
                    *k = None;
                    chosen = Some(env);
                    break;
                }
            }
            let Some(env) = chosen else {
                return false;
            };
            // A role of it by how many of that role are missing.
            let roles: Vec<(String, f64)> = s.envs[&env]
                .stats
                .iter()
                .map(|(r, st)| (r.clone(), st.clone()))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|(r, st)| {
                    let w = if st.count_only || st.unspawnable || !time(st.rule) {
                        0.0
                    } else {
                        let entry = &book.rules[st.rule].npcs[st.entry];
                        match self.spawn_facts(s, &entry.role) {
                            Some(f) if f.mode_weights(entry).is_some() => {
                                let left = (st.expected - st.actual as f64).max(0.0);
                                let min = entry.flock.as_ref().map_or(1, |f| f.min().max(1));
                                if (left.ceil() as i32) < min {
                                    0.0
                                } else {
                                    left
                                }
                            }
                            _ => 0.0,
                        }
                    };
                    (r, w)
                })
                .collect();
            let weights: Vec<f64> = roles.iter().map(|r| r.1).collect();
            if weights.iter().sum::<f64>() > 0.0 {
                break (env, roles[sp::pick_weighted(&weights, &mut rng)].0.clone());
            }
        };
        let st = s.envs[&env].stats[&role].clone();
        let available = ((st.expected - st.actual as f64).ceil() as i32).max(0);
        if available == 0 {
            return false;
        }
        let Some(chunk) = self.pick_chunk(s, env, &role) else {
            return false;
        };
        let entry = &book.rules[st.rule].npcs[st.entry];
        let flock = entry
            .flock
            .as_ref()
            .map_or(1, |f| f.pick(&mut rng))
            .min(available);
        let ignore_full = s.envs[&env].fully_populated;
        if let Some(ce) = s.chunks.get_mut(&chunk).and_then(|c| c.envs.get_mut(&env)) {
            ce.columns.save();
        }
        s.track(book, env, &role, flock, moon);
        tracing::debug!(
            "world spawning: job {} in {} at chunk {:?} (flock {flock})",
            entry.role,
            book.env_name(env),
            chunk
        );
        s.jobs.push(Job {
            chunk,
            env,
            role: entry.role.clone(),
            rule: st.rule,
            entry: st.entry,
            flock,
            ignore_full,
            columns_tested: 0,
            columns_blocked: 0,
            model: None,
            runs: None,
        });
        true
    }

    /// A chunk of the environment for a job of `role`: by how many
    /// creatures each misses (or evenly once all are full), among those
    /// without a job or a recent creature.
    fn pick_chunk(&self, s: &mut Spawner, env: i32, role: &str) -> Option<(i32, i32)> {
        let was_full = s.envs[&env].fully_populated;
        let chunks = s.envs[&env].chunks.clone();
        let busy: HashSet<(i32, i32)> = s.jobs.iter().map(|j| j.chunk).collect();
        let mut full = true;
        let mut spawnable = false;
        let mut options = Vec::new();
        let clock = s.clock;
        for c in chunks {
            let have = s.spawned(c, env);
            let Some(ch) = s.chunks.get_mut(&c) else {
                continue;
            };
            if ch.last_spawn.is_some_and(|t| clock - t > sp::COOLDOWN_SECS) {
                ch.last_spawn = None;
            }
            let cooling = ch.last_spawn.is_some();
            let Some(ce) = ch.envs.get(&env) else {
                continue;
            };
            full = full && ce.full(have);
            if ce.unspawnable.contains(role) {
                continue;
            }
            spawnable = true;
            let w = if busy.contains(&c) || cooling {
                0.0
            } else if was_full {
                1.0
            } else {
                ce.weight(have)
            };
            options.push((c, w));
        }
        if let Some(e) = s.envs.get_mut(&env) {
            e.fully_populated = full;
        }
        if spawnable {
            let weights: Vec<f64> = options.iter().map(|o| o.1).collect();
            if weights.iter().sum::<f64>() <= 0.0 {
                return None;
            }
            return Some(options[sp::pick_weighted(&weights, &mut rand::thread_rng())].0);
        }
        if let Some(e) = s.envs.get_mut(&env) {
            if let Some(st) = e.stats.get_mut(role) {
                st.unspawnable = true;
            }
            e.unspawnable = e.stats.values().all(|st| st.unspawnable || st.count_only);
        }
        s.update_spawnability();
        None
    }

    /// A tick of a job's search.
    #[allow(clippy::too_many_arguments)]
    fn run_job(
        &self,
        s: &mut Spawner,
        w: &World,
        job: &mut Job,
        sunlight: f64,
        rng: &mut impl Rng,
        made: &mut Vec<Made>,
    ) -> Outcome {
        let book = &self.spawn_book;
        let role_lc = job.role.to_lowercase();
        // The whole world has as many as it should.
        if s.actual as f64 > s.expected {
            return Outcome::Failed;
        }
        let have = s.spawned(job.chunk, job.env);
        let Some(ce) = s.chunks.get(&job.chunk).and_then(|c| c.envs.get(&job.env)) else {
            return Outcome::Failed;
        };
        if ce.all_unspawnable() || (!job.ignore_full && ce.full(have)) {
            return Outcome::Failed;
        }
        let Some(facts) = self.spawn_facts(s, &job.role) else {
            return Outcome::Failed;
        };
        let rule = &book.rules[job.rule];
        let entry = &rule.npcs[job.entry];
        let Some(weights) = facts.mode_weights(entry) else {
            return Outcome::Failed;
        };
        let mode = Mode::ALL[sp::pick_weighted(&weights, rng)];
        if entry.safe
            && match mode {
                Mode::Walk | Mode::Wade | Mode::Fly => !facts.breathes_air,
                Mode::UnderwaterWalk | Mode::Dive => !facts.breathes_water,
            }
        {
            return Outcome::Failed;
        }
        if job.model.is_none() {
            let Some(role) = self.npc_book.role(&job.role) else {
                return Outcome::Failed;
            };
            let Some((min, max)) = self.npc_book.scale_range(role) else {
                return Outcome::Failed;
            };
            let scale = min + (max - min) * rng.r#gen::<f32>();
            job.model = self.npc_model(role, scale);
        }
        let Some(model) = job.model.clone() else {
            return Outcome::Failed;
        };
        let Some(hb) = model.hitbox.as_ref() else {
            return Outcome::Failed;
        };
        let body = Body {
            hitbox: [
                hb.min_x as f64,
                hb.min_y as f64,
                hb.min_z as f64,
                hb.max_x as f64,
                hb.max_y as f64,
                hb.max_z as f64,
            ],
            eye: model.eye_height as f64,
        };
        if job.runs.is_none() {
            let Some(ex) = crate::terrain::extras(w.seed, job.chunk.0, job.chunk.1) else {
                return Outcome::Failed;
            };
            let sections: Vec<&[u8]> = ex.envs.iter().map(Vec::as_slice).collect();
            job.runs = Some(sp::EnvRuns::new(&sections, job.env));
        }
        let mut budget = 0;
        let mut gaps = Vec::new();
        while budget < sp::JOB_BUDGET {
            let Some(ce) = s
                .chunks
                .get_mut(&job.chunk)
                .and_then(|c| c.envs.get_mut(&job.env))
            else {
                return Outcome::Failed;
            };
            let col = ce.columns.next();
            budget += 3;
            let (x, z) = (
                job.chunk.0 * 32 + (col & 31) as i32,
                job.chunk.1 * 32 + (col >> 5) as i32,
            );
            gaps.clear();
            // A column whose every gap stands on ground the role refuses
            // is refused again without looking (the ground does not
            // change with the creature's size or way of moving).
            if ce.refused.get(&role_lc).is_some_and(|m| m.get(col)) {
                budget += 1;
                job.columns_tested += 1;
                job.columns_blocked += 1;
            } else if !ce.closed.get(col) {
                let (mut seen, mut open) = (0, false);
                for (lo, hi) in job.runs.as_ref().unwrap().column(col) {
                    open |= sp::sample_gaps(
                        w,
                        x,
                        z,
                        lo,
                        hi,
                        body.threshold(),
                        rng,
                        &mut seen,
                        &mut gaps,
                    );
                }
                if !open {
                    ce.closed.set(col);
                }
                sp::bound_gaps(w, x, z, body.min_span(), &mut gaps);
                job.columns_tested += 1;
            } else {
                job.columns_tested += 1;
            }
            let (mut tested, mut blocked, mut refused) = (0, 0, 0);
            while !gaps.is_empty() {
                let i = rng.gen_range(0..gaps.len());
                budget += 1;
                tested += 1;
                let spot = sp::spot(w, x, z, &gaps[i]);
                let lit = !rule.light.any() || {
                    let sky = if w.top(x, z).is_none_or(|t| spot.ground > t) {
                        15
                    } else {
                        0
                    };
                    rule.light.test(sky, [0; 3], sunlight)
                };
                if lit {
                    if !sp::ground_ok(w, book, entry, x, z, &spot) {
                        blocked += 1;
                        refused += 1;
                    } else if let Some(y) =
                        sp::place(w, x, z, &spot, &body, &facts, mode, entry.safe)
                    {
                        made.push((
                            job.env,
                            job.role.clone(),
                            job.rule,
                            [x as f64 + 0.5, y, z as f64 + 0.5],
                            random_yaw(rng),
                            model.clone(),
                            job.flock,
                        ));
                        return Outcome::Success;
                    } else {
                        blocked += 1;
                    }
                }
                gaps.swap_remove(i);
            }
            if blocked > 0 && tested == blocked {
                job.columns_blocked += 1;
            }
            let Some(ce) = s
                .chunks
                .get_mut(&job.chunk)
                .and_then(|c| c.envs.get_mut(&job.env))
            else {
                return Outcome::Failed;
            };
            if refused > 0 && refused == tested {
                ce.refused.entry(role_lc.clone()).or_default().set(col);
            }
            if ce.columns.back_at_saved() {
                // A whole round of the chunk's columns: none would take it.
                if job.columns_blocked == job.columns_tested {
                    ce.unspawnable.insert(role_lc.clone());
                    if ce.all_unspawnable() {
                        s.queue.push_back((job.env, job.chunk));
                    }
                }
                return Outcome::Failed;
            }
        }
        Outcome::TryAgain
    }

    /// The creatures a job found room for: the first where it was found,
    /// its flock around it.
    #[allow(clippy::too_many_arguments)]
    fn place_flock(
        &self,
        g: &mut Inner,
        s: &mut Spawner,
        env: i32,
        role_key: &str,
        rule: usize,
        at: [f64; 3],
        yaw: f32,
        model: proto::Model,
        size: i32,
        moon: i32,
    ) {
        let Some(role) = self.npc_book.role(role_key).cloned() else {
            return;
        };
        let mut rng = rand::thread_rng();
        let dir = proto::Direction {
            yaw,
            pitch: 0.0,
            roll: 0.0,
        };
        let min_y = model.hitbox.as_ref().map_or(0.0, |h| h.min_y) as f64;
        let first = self.make_npc(g, role, model, at, dir.clone(), dir, false);
        let lc = role_key.to_lowercase();
        let facts = if size > 1 {
            self.spawn_facts(s, role_key).unwrap_or_default()
        } else {
            sp::Facts::default()
        };
        let members = self.flock_around(g, &facts, role_key, first, at, yaw, min_y, size);
        let chunk = ((at[0].floor() as i32) >> 5, (at[2].floor() as i32) >> 5);
        for m in members {
            s.track(&self.spawn_book, env, &lc, 1, moon);
            s.spread(chunk, env, 1.0);
            s.tracked.insert(
                m,
                Tracked {
                    env,
                    role: lc.clone(),
                    rule,
                    check: rng.gen_range(1.0..5.0),
                    chunk,
                },
            );
        }
    }

    /// The other members of a flock of `size` made around its first
    /// creature `first` (standing at `at`, its box starting `min_y` below
    /// its feet), all joined in one flock; the members, the first first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn flock_around(
        &self,
        g: &mut Inner,
        facts: &sp::Facts,
        role_key: &str,
        first: i32,
        at: [f64; 3],
        yaw: f32,
        min_y: f64,
        size: i32,
    ) -> Vec<i32> {
        let mut rng = rand::thread_rng();
        let mut members = vec![first];
        if size > 1 {
            let ground_y = ((at[1] + min_y + 1e-6).floor()) as f64;
            for i in 1..size {
                let member_role = if facts.flock_types.is_empty() {
                    role_key.to_owned()
                } else if facts.flock_types_random {
                    facts.flock_types[rng.gen_range(0..facts.flock_types.len())].clone()
                } else {
                    facts.flock_types[(i as usize - 1) % facts.flock_types.len()].clone()
                };
                let Some(r) = self.npc_book.role(&member_role).cloned() else {
                    continue;
                };
                let Some((lo, hi)) = self.npc_book.scale_range(&r) else {
                    continue;
                };
                let Some(m) = self.npc_model(&r, lo + (hi - lo) * rng.r#gen::<f32>()) else {
                    continue;
                };
                let my = m.hitbox.as_ref().map_or(0.0, |h| h.min_y) as f64;
                let pos = [
                    at[0] + rng.gen_range(-0.5..0.5),
                    ground_y - my,
                    at[2] + rng.gen_range(-0.5..0.5),
                ];
                let d = proto::Direction {
                    yaw: yaw
                        + rng.gen_range(-std::f32::consts::FRAC_PI_4..std::f32::consts::FRAC_PI_4),
                    pitch: 0.0,
                    roll: 0.0,
                };
                members.push(self.make_npc(g, r, m, pos, d.clone(), d, false));
            }
            if members.len() > 1 {
                g.next_flock += 1;
                let id = g.next_flock;
                let allowed = g
                    .npcs
                    .get(&first)
                    .and_then(|c| c.ai.as_ref())
                    .map(|a| a.flock_roles.clone())
                    .unwrap_or_default();
                let leader = members.iter().copied().find(|m| {
                    g.npcs
                        .get(m)
                        .and_then(|c| c.ai.as_ref())
                        .is_some_and(|a| a.can_lead)
                });
                for m in &members {
                    if let Some(a) = g.npcs.get_mut(m).and_then(|c| c.ai.as_mut()) {
                        a.flock = Some(id);
                    }
                }
                g.npc_flocks.insert(
                    id,
                    crate::npc_ai::Flock {
                        members: members.clone(),
                        leader,
                        allowed,
                        max: usize::MAX,
                    },
                );
            }
        }
        members
    }

    /// A placed creature leaves the world with its chunk (frozen or
    /// unloaded, spec 47): it stops counting for its environment and role;
    /// what the chunks hold stays. Its spawn reference, if it has one.
    pub(super) fn spawn_unload(&self, g: &mut Inner, id: i32) -> Option<Tracked> {
        let t = g.spawner.tracked.remove(&id)?;
        g.spawner.untrack(t.env, &t.role, 1);
        Some(t)
    }

    /// A placed creature comes back with its chunk, under a new id: it
    /// counts for its environment and role again (the chunks' counts came
    /// back with them).
    pub(super) fn spawn_load(&self, g: &mut Inner, id: i32, t: Tracked) {
        let s = &mut g.spawner;
        let moon = s.moon.unwrap_or(0);
        s.track(&self.spawn_book, t.env, &t.role, 1, moon);
        s.tracked.insert(id, t);
    }

    /// A creature's spawn reference, while it is in the world.
    pub(super) fn spawn_ref(g: &Inner, id: i32) -> Option<&Tracked> {
        g.spawner.tracked.get(&id)
    }

    /// The creatures counted against a chunk, by environment.
    pub(super) fn spawn_counts(g: &Inner, c: (i32, i32)) -> Option<&HashMap<i32, f64>> {
        g.spawner.spawned.get(&c)
    }

    /// A chunk is unloaded: its counts leave memory (they are saved with
    /// it).
    pub(super) fn spawn_counts_take(g: &mut Inner, c: (i32, i32)) -> Option<HashMap<i32, f64>> {
        g.spawner.spawned.remove(&c)
    }

    /// A chunk's saved counts come back with it.
    pub(super) fn spawn_counts_put(g: &mut Inner, c: (i32, i32), counts: HashMap<i32, f64>) {
        let m = g.spawner.spawned.entry(c).or_default();
        for (env, n) in counts {
            *m.entry(env).or_insert(0.0) += n;
        }
    }

    /// The chunks that hold counts.
    pub(super) fn spawn_count_chunks(g: &Inner) -> Vec<(i32, i32)> {
        g.spawner.spawned.keys().copied().collect()
    }

    /// Takes a creature out of the world (its flock, then the creature;
    /// viewers are told at the tick's entity updates).
    pub(super) fn remove_npc(&self, g: &mut Inner, id: i32) {
        if let Some(mut c) = g.npcs.remove(&id)
            && let Some(ai) = c.ai.as_mut()
        {
            super::npcs::leave_flock(g, id, ai);
        }
    }
}

/// A creature a job placed: environment, role, rule, where, yaw, model and
/// flock size.
type Made = (i32, String, usize, [f64; 3], f32, proto::Model, i32);
