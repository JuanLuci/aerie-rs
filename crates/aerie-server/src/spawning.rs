//! Creatures appearing in the world on their own (spec 42): the rules,
//! the counting and the search for a place to stand. The hub's side (which
//! chunks are near players, making the creatures, removing them) is in
//! `world::spawns`.
//!
//! Every environment has a spawn density: the creatures it should hold per
//! 1024 *segments*, a segment being one vertical run of that environment in
//! one column of a chunk near a player. The world spawn rules tell which
//! roles live in which environments, with what weight, on what ground, at
//! what time of day and in what light. A *job* tries to place one creature
//! (and its flock) of one role in one chunk; it walks the chunk's columns in
//! a fixed shuffled order, a few per tick, and in each column picks among
//! the open gaps of the environment.

use std::collections::{BTreeMap, HashMap, HashSet};

use rand::Rng;
use serde_json::Value;

/// The name of the start-up table (aerie-assets `world_spawns`).
pub const TABLE: &str = "world_spawns";

/// Segments that make one density unit of creatures.
pub const COLUMNS: f64 = 1024.0;
/// Jobs running at once at most.
pub const MAX_JOBS: usize = 20;
/// Work a job may do per tick (three per column, one per gap tried).
pub const JOB_BUDGET: i32 = 64;
/// Gaps of a column kept for a job to choose from.
const MAX_GAPS: usize = 8;
/// A chunk where a creature was just made gets no new job for this long.
pub const COOLDOWN_SECS: f64 = 1.0;
/// Radius (chunks) over which a new creature's count is spread.
pub const SPREAD_RADIUS: i32 = 3;
/// The hot radius of a player's chunks, at most.
pub const HOT_CHUNKS: i32 = 8;
/// The most creatures the world places (the gameplay configuration's
/// default; no asset changes it).
pub const MAX_ENVIRONMENTAL: i32 = 500;
/// Seconds between a spawned creature's despawn checks.
pub const DESPAWN_CHECK: f32 = 30.0;

// ---- the rules ------------------------------------------------------------

/// How a creature moves when it is placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Walk,
    Wade,
    UnderwaterWalk,
    Dive,
    Fly,
}

impl Mode {
    pub const ALL: [Mode; 5] = [
        Mode::Walk,
        Mode::Wade,
        Mode::UnderwaterWalk,
        Mode::Dive,
        Mode::Fly,
    ];

    fn parse(s: &str) -> Option<Mode> {
        Some(match s.to_ascii_uppercase().as_str() {
            "WALK" => Mode::Walk,
            "WADE" => Mode::Wade,
            "UNDERWATER_WALK" | "UNDERWATERWALK" => Mode::UnderwaterWalk,
            "DIVE" => Mode::Dive,
            "FLY" => Mode::Fly,
            _ => return None,
        })
    }
}

/// How many creatures a flock starts with.
#[derive(Clone, Debug, PartialEq)]
pub enum FlockSize {
    /// The smallest size, then the weight of it and of each size above.
    Weighted { min: i32, weights: Vec<f64> },
    /// Evenly from the first to the second.
    Range(i32, i32),
}

impl FlockSize {
    pub fn parse(v: &Value) -> Option<FlockSize> {
        if let Some(s) = v.get("Size").and_then(Value::as_array) {
            let a = s.first()?.as_f64()? as i32;
            let b = s.get(1).and_then(Value::as_f64).map_or(a, |b| b as i32);
            return Some(FlockSize::Range(a, b));
        }
        let weights: Vec<f64> = v
            .get("SizeWeights")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        Some(FlockSize::Weighted {
            min: v.get("MinSize").and_then(Value::as_f64).unwrap_or(1.0) as i32,
            weights,
        })
    }

    /// A size for a new flock.
    pub fn pick(&self, rng: &mut impl Rng) -> i32 {
        match self {
            FlockSize::Range(a, b) => {
                let lo = (*a).max(1);
                if *b <= lo { lo } else { rng.gen_range(lo..=*b) }
            }
            FlockSize::Weighted { min, weights } => {
                (*min).max(1) + pick_weighted(weights, rng) as i32
            }
        }
    }

    /// The smallest flock it makes.
    pub fn min(&self) -> i32 {
        match self {
            FlockSize::Range(a, _) => *a,
            FlockSize::Weighted { min, .. } => *min,
        }
    }
}

/// An index drawn by weight (the first when all weigh nothing).
pub fn pick_weighted(weights: &[f64], rng: &mut impl Rng) -> usize {
    let total: f64 = weights.iter().sum();
    if total <= 0.0 {
        return 0;
    }
    let mut x = rng.r#gen::<f64>() * total;
    for (i, w) in weights.iter().enumerate() {
        x -= w;
        if x <= 0.0 && *w > 0.0 {
            return i;
        }
    }
    weights.iter().rposition(|w| *w > 0.0).unwrap_or(0)
}

/// One role a rule may place.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub role: String,
    pub weight: f64,
    pub block_set: Option<String>,
    pub fluid_tag: Option<String>,
    pub flock: Option<FlockSize>,
    /// Movement modes and their weights as the rule gives them.
    pub modes: Option<Vec<(Mode, f64)>>,
    pub safe: bool,
}

/// A light range as absolute levels (0 to 15), tested only when it is not
/// the whole range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub min: u8,
    pub max: u8,
}

impl Range {
    fn from_percent(v: &Value) -> Option<Range> {
        let a = v.as_array()?;
        let abs = |p: f64| (p * 0.15).round().clamp(0.0, 15.0) as u8;
        let r = Range {
            min: abs(a.first()?.as_f64()?),
            max: abs(a.get(1)?.as_f64()?),
        };
        (r.min > 0 || r.max < 15).then_some(r)
    }

    pub fn test(&self, v: u8) -> bool {
        v >= self.min && v <= self.max
    }
}

/// The light a rule asks for (`None`: any).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Light {
    /// The brighter of the sky light (scaled by the sunlight) and the
    /// block light.
    pub light: Option<Range>,
    pub sky: Option<Range>,
    /// The sky light scaled by the time of day.
    pub sun: Option<Range>,
    pub red: Option<Range>,
    pub green: Option<Range>,
    pub blue: Option<Range>,
}

impl Light {
    pub fn any(&self) -> bool {
        self.light.is_some()
            || self.sky.is_some()
            || self.sun.is_some()
            || self.red.is_some()
            || self.green.is_some()
            || self.blue.is_some()
    }

    /// Whether a cell with this sky light and block light (red, green,
    /// blue) passes, at this sunlight factor.
    pub fn test(&self, sky: u8, block: [u8; 3], sunlight: f64) -> bool {
        let sun = (sky as f64 * sunlight) as u8;
        let total = sun.max(block[0].max(block[1]).max(block[2]));
        let ok = |r: &Option<Range>, v: u8| r.is_none_or(|r| r.test(v));
        ok(&self.light, total)
            && ok(&self.sky, sky)
            && ok(&self.sun, sun)
            && ok(&self.red, block[0])
            && ok(&self.green, block[1])
            && ok(&self.blue, block[2])
    }
}

/// A time window: hours as fractions of the day, and moon phases.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub day: [f64; 2],
    pub moon: [i32; 2],
}

impl Window {
    const ALWAYS: Window = Window {
        day: [0.0, f64::MAX],
        moon: [0, i32::MAX],
    };

    fn parse(v: &Value) -> Window {
        let mut w = Window::ALWAYS;
        if let Some(a) = v.get("DayTimeRange").and_then(Value::as_array)
            && a.len() == 2
        {
            w.day = [
                a[0].as_f64().unwrap_or(0.0) / 24.0,
                a[1].as_f64().unwrap_or(24.0) / 24.0,
            ];
        }
        if let Some(a) = v.get("MoonPhaseRange").and_then(Value::as_array)
            && a.len() == 2
        {
            w.moon = [
                a[0].as_i64().unwrap_or(0) as i32,
                a[1].as_i64().unwrap_or(i32::MAX as i64) as i32,
            ];
        }
        w
    }

    /// Whether the clock is in the window: `time` is the day progress
    /// (scaled to the day and night parts when the rule says so), `moon`
    /// the moon phase of `phases`.
    pub fn contains(&self, time: f64, moon: i32, phases: i32) -> bool {
        let within = |v: f64, a: f64, b: f64| v >= a && v <= b;
        let t = if self.day[0] > self.day[1] {
            within(time, self.day[0], 1.0) || within(time, 0.0, self.day[1])
        } else {
            within(time, self.day[0], self.day[1])
        };
        let (a, b) = (self.moon[0] as f64, self.moon[1] as f64);
        let m = moon as f64;
        let mp = if a <= b {
            within(m, a, b)
        } else {
            within(m, a, phases as f64) || within(m, 0.0, b)
        };
        t && mp
    }
}

/// A world spawn rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub key: String,
    pub envs: Vec<String>,
    pub npcs: Vec<Entry>,
    pub window: Window,
    /// The day range counts the day and night parts by their share.
    pub scaled: bool,
    pub light: Light,
    pub despawn: Option<Window>,
    /// Weight factor per moon phase (beyond the list: nothing).
    pub moon_weights: Option<Vec<f64>>,
}

impl Rule {
    pub fn parse(key: &str, v: &Value) -> Rule {
        let s = |n: &Value, k: &str| n.get(k).and_then(Value::as_str).map(str::to_owned);
        let npcs = v
            .get("NPCs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|n| {
                Some(Entry {
                    role: s(n, "Id")?,
                    weight: n.get("Weight").and_then(Value::as_f64).unwrap_or(0.0),
                    block_set: s(n, "SpawnBlockSet"),
                    fluid_tag: s(n, "SpawnFluidTag"),
                    // A named flock is looked up later; an inline one is
                    // read now.
                    flock: n
                        .get("Flock")
                        .filter(|f| f.is_object())
                        .and_then(FlockSize::parse),
                    modes: n.get("MovementModes").and_then(Value::as_object).map(|m| {
                        m.iter()
                            .filter_map(|(k, w)| Some((Mode::parse(k)?, w.as_f64()?)))
                            .collect()
                    }),
                    safe: n
                        .get("EnableSafeSpawning")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                })
            })
            .collect();
        let mut light = Light::default();
        if let Some(m) = v.get("LightRanges").and_then(Value::as_object) {
            for (k, r) in m {
                let r = Range::from_percent(r);
                match k.as_str() {
                    "Light" => light.light = r,
                    "SkyLight" => light.sky = r,
                    "Sunlight" => light.sun = r,
                    "RedLight" => light.red = r,
                    "GreenLight" => light.green = r,
                    "BlueLight" => light.blue = r,
                    _ => {}
                }
            }
        }
        Rule {
            key: key.to_owned(),
            envs: v
                .get("Environments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect(),
            npcs,
            window: Window::parse(v),
            scaled: v
                .get("ScaleDayTimeRange")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            light,
            despawn: v
                .get("Despawn")
                .filter(|d| d.is_object())
                .map(Window::parse),
            moon_weights: v
                .get("MoonPhaseWeightModifiers")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()),
        }
    }

    /// The weight factor of the moon phase.
    pub fn moon_factor(&self, phase: i32) -> f64 {
        match &self.moon_weights {
            None => 1.0,
            Some(w) => usize::try_from(phase)
                .ok()
                .and_then(|i| w.get(i))
                .copied()
                .unwrap_or(0.0),
        }
    }
}

/// The world spawning tables.
#[derive(Default)]
pub struct Book {
    /// Environment index → (key, density).
    pub envs: BTreeMap<i32, (String, f64)>,
    pub rules: Vec<Rule>,
    /// Environment index → the rules that name it.
    pub by_env: HashMap<i32, Vec<usize>>,
    /// Flock definitions, by lower-case key.
    pub flocks: HashMap<String, FlockSize>,
    pub block_sets: HashMap<String, HashSet<i32>>,
    pub fluid_tags: HashMap<String, HashSet<i32>>,
}

impl Book {
    pub fn parse(table: &str) -> Book {
        let mut b = Book::default();
        let mut named_flocks: Vec<(usize, usize, String)> = Vec::new();
        let mut raw_rules: Vec<(String, Value)> = Vec::new();
        for line in table.lines() {
            let mut it = line.splitn(3, ' ');
            match (it.next(), it.next(), it.next()) {
                (Some("E"), Some(i), Some(rest)) => {
                    let mut r = rest.rsplitn(2, ' ');
                    let (Some(d), Some(name)) = (r.next(), r.next()) else {
                        continue;
                    };
                    if let (Ok(i), Ok(d)) = (i.parse(), d.parse()) {
                        b.envs.insert(i, (name.to_owned(), d));
                    }
                }
                (Some("S"), Some(k), Some(j)) => {
                    if let Ok(v) = serde_json::from_str(j) {
                        raw_rules.push((k.to_owned(), v));
                    }
                }
                (Some("F"), Some(k), Some(j)) => {
                    if let Some(f) = serde_json::from_str(j)
                        .ok()
                        .as_ref()
                        .and_then(FlockSize::parse)
                    {
                        b.flocks.insert(k.to_lowercase(), f);
                    }
                }
                (Some("B"), Some(k), rest) => {
                    let ids = rest
                        .unwrap_or("")
                        .split(' ')
                        .filter_map(|x| x.parse().ok())
                        .collect();
                    b.block_sets.insert(k.to_owned(), ids);
                }
                (Some("T"), Some(k), rest) => {
                    let ids = rest
                        .unwrap_or("")
                        .split(' ')
                        .filter_map(|x| x.parse().ok())
                        .collect();
                    b.fluid_tags.insert(k.to_owned(), ids);
                }
                _ => {}
            }
        }
        let env_index: HashMap<String, i32> = b
            .envs
            .iter()
            .map(|(i, (n, _))| (n.to_lowercase(), *i))
            .collect();
        for (k, v) in raw_rules {
            let rule = Rule::parse(&k, &v);
            let r = b.rules.len();
            for (e, n) in v
                .get("NPCs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                if let Some(f) = n.get("Flock").and_then(Value::as_str) {
                    named_flocks.push((r, e, f.to_lowercase()));
                }
            }
            for e in &rule.envs {
                if let Some(&i) = env_index.get(&e.to_lowercase()) {
                    b.by_env.entry(i).or_default().push(r);
                }
            }
            b.rules.push(rule);
        }
        for (r, e, f) in named_flocks {
            let size = b.flocks.get(&f).cloned();
            if let Some(entry) = b.rules[r].npcs.get_mut(e) {
                entry.flock = size;
            }
        }
        b
    }

    pub fn density(&self, env: i32) -> f64 {
        self.envs.get(&env).map_or(0.0, |e| e.1)
    }

    pub fn env_name(&self, env: i32) -> &str {
        self.envs.get(&env).map_or("?", |e| e.0.as_str())
    }

    /// The roles the rules place in an environment, each with the first
    /// rule (and entry) that names it there.
    pub fn roles_for(&self, env: i32) -> Vec<(String, usize, usize)> {
        let mut out: Vec<(String, usize, usize)> = Vec::new();
        for &r in self.by_env.get(&env).into_iter().flatten() {
            for (e, n) in self.rules[r].npcs.iter().enumerate() {
                if !out.iter().any(|(k, _, _)| k.eq_ignore_ascii_case(&n.role)) {
                    out.push((n.role.clone(), r, e));
                }
            }
        }
        out
    }
}

// ---- what a role brings to the search ------------------------------------

/// A motion controller kind of a role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controller {
    Walk,
    Fly,
    Dive,
}

/// What the search needs to know of a role.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub controllers: Vec<Controller>,
    pub breathes_air: bool,
    pub breathes_water: bool,
    /// A flying controller's lowest height over the ground.
    pub fly_min_height: f64,
    /// A diving controller's swim depth (-1 to 1, relative to the eyes).
    pub swim_depth: f64,
    /// The roles of a flock's other members, picked at random or in turn.
    pub flock_types: Vec<String>,
    pub flock_types_random: bool,
}

impl Default for Facts {
    fn default() -> Self {
        Facts {
            controllers: Vec::new(),
            breathes_air: true,
            breathes_water: false,
            fly_min_height: 1.0,
            swim_depth: 0.4,
            flock_types: Vec::new(),
            flock_types_random: false,
        }
    }
}

impl Facts {
    /// From a role's behaviour tree (its motion controllers and breathing).
    pub fn from_tree(tree: &Value) -> Facts {
        let mut f = Facts::default();
        for c in tree
            .get("MotionControllerList")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match c.get("Type").and_then(Value::as_str) {
                Some("Walk") => f.controllers.push(Controller::Walk),
                Some("Fly") => {
                    f.controllers.push(Controller::Fly);
                    if let Some(h) = c.get("MinHeightOverGround").and_then(Value::as_f64) {
                        f.fly_min_height = h;
                    }
                }
                Some("Dive") => {
                    f.controllers.push(Controller::Dive);
                    if let Some(d) = c.get("SwimDepth").and_then(Value::as_f64) {
                        f.swim_depth = d;
                    }
                }
                _ => {}
            }
        }
        if let Some(b) = tree.get("BreathesInAir").and_then(Value::as_bool) {
            f.breathes_air = b;
        }
        if let Some(b) = tree.get("BreathesInWater").and_then(Value::as_bool) {
            f.breathes_water = b;
        }
        f.flock_types = tree
            .get("FlockSpawnTypes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        f.flock_types_random = tree
            .get("FlockSpawnTypesRandom")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        f
    }

    fn controller_for(&self, m: Mode) -> Option<Controller> {
        let want = match m {
            Mode::Walk | Mode::Wade | Mode::UnderwaterWalk => Controller::Walk,
            Mode::Dive => Controller::Dive,
            Mode::Fly => Controller::Fly,
        };
        self.controllers.contains(&want).then_some(want)
    }

    /// The weight of each movement mode for a rule's entry (`None`: none
    /// can be used): the entry's own weights, else 1 for each default mode
    /// of the role's controllers; modes no controller supports, and (with
    /// safe spawning) modes the role could not breathe in, weigh nothing.
    pub fn mode_weights(&self, entry: &Entry) -> Option<[f64; 5]> {
        let mut supported = HashSet::new();
        let mut defaults = HashSet::new();
        let mut safe = HashSet::new();
        for c in &self.controllers {
            match c {
                Controller::Walk => {
                    supported.extend([Mode::Walk, Mode::Wade, Mode::UnderwaterWalk]);
                    if self.breathes_air {
                        defaults.insert(Mode::Walk);
                        safe.extend([Mode::Walk, Mode::Wade]);
                    }
                    if self.breathes_water {
                        if !self.breathes_air {
                            defaults.insert(Mode::UnderwaterWalk);
                        }
                        safe.insert(Mode::UnderwaterWalk);
                    }
                }
                Controller::Fly => {
                    supported.insert(Mode::Fly);
                    defaults.insert(Mode::Fly);
                    if self.breathes_air {
                        safe.insert(Mode::Fly);
                    }
                }
                Controller::Dive => {
                    supported.insert(Mode::Dive);
                    defaults.insert(Mode::Dive);
                    if self.breathes_water {
                        safe.insert(Mode::Dive);
                    }
                }
            }
        }
        let mut w = [0.0; 5];
        match &entry.modes {
            Some(m) if !m.is_empty() => {
                for (mode, x) in m {
                    w[*mode as usize] = *x;
                }
            }
            _ => {
                for m in &defaults {
                    w[*m as usize] = 1.0;
                }
            }
        }
        for m in Mode::ALL {
            if !supported.contains(&m) || (entry.safe && !safe.contains(&m)) {
                w[m as usize] = 0.0;
            }
        }
        w.iter().any(|x| *x != 0.0).then_some(w)
    }
}

// ---- columns and environments ---------------------------------------------

/// One vertical run of an environment in a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub env: i32,
    pub min: i32,
    pub max: i32,
}

fn varint(b: &[u8], p: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    for shift in (0..35).step_by(7) {
        let x = *b.get(*p)?;
        *p += 1;
        v |= ((x & 127) as u32) << shift;
        if x & 128 == 0 {
            return Some(v);
        }
    }
    None
}

/// Calls `f(column, run)` for every environment run of a chunk's columns
/// (index z * 32 + x), from its sections' environment data bottom first
/// (`SetChunkEnvironments` form, `chunk::environments_data`; an unreadable
/// section counts as environment 0). A run going on across sections is
/// one.
pub fn for_each_run(sections: &[&[u8]], mut f: impl FnMut(usize, Run)) {
    let mut cur: Vec<Option<Run>> = vec![None; 1024];
    let mut add =
        |col: usize, env: i32, min: i32, max: i32, f: &mut dyn FnMut(usize, Run)| match &mut cur
            [col]
        {
            Some(r) if r.env == env && r.max + 1 == min => r.max = max,
            slot => {
                if let Some(r) = slot.take() {
                    f(col, r);
                }
                *slot = Some(Run { env, min, max });
            }
        };
    for (cy, data) in sections.iter().enumerate() {
        let base = cy as i32 * 32;
        let mut parsed: Vec<(usize, i32, i32, i32)> = Vec::with_capacity(1024);
        let ok = (|| -> Option<()> {
            let mut p = 1;
            if *data.first()? == 0 {
                let id = varint(data, &mut p)? as i32;
                for col in 0..1024 {
                    parsed.push((col, id, base, base + 31));
                }
                return Some(());
            }
            for col in 0..1024 {
                let n = *data.get(p)? as usize + 1;
                let tops = data.get(p + 1..p + n)?;
                p += n;
                let mut bottom = 0i32;
                for i in 0..n {
                    let id = varint(data, &mut p)? as i32;
                    let top = if i + 1 < n { tops[i] as i32 } else { 31 };
                    parsed.push((col, id, base + bottom, base + top));
                    bottom = top + 1;
                }
            }
            Some(())
        })();
        if ok.is_none() {
            parsed.clear();
            for col in 0..1024 {
                parsed.push((col, 0, base, base + 31));
            }
        }
        for (col, env, lo, hi) in parsed {
            add(col, env, lo, hi, &mut f);
        }
    }
    for (col, r) in cur.into_iter().enumerate() {
        if let Some(r) = r {
            f(col, r);
        }
    }
}

/// One environment's runs in a chunk's columns: (column, min, max),
/// sorted by column, and where each column's runs start.
#[derive(Clone, Debug, Default)]
pub struct EnvRuns {
    runs: Vec<(u16, i32, i32)>,
    starts: Vec<u32>,
}

impl EnvRuns {
    pub fn new(sections: &[&[u8]], env: i32) -> EnvRuns {
        let mut runs = Vec::new();
        for_each_run(sections, |col, r| {
            if r.env == env {
                runs.push((col as u16, r.min, r.max));
            }
        });
        runs.sort_by_key(|r| (r.0, r.1));
        let mut starts = vec![0u32; 1025];
        for r in &runs {
            starts[r.0 as usize + 1] += 1;
        }
        for i in 1..1025 {
            starts[i] += starts[i - 1];
        }
        EnvRuns { runs, starts }
    }

    /// The runs (min, max) of a column.
    pub fn column(&self, col: usize) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.runs[self.starts[col] as usize..self.starts[col + 1] as usize]
            .iter()
            .map(|r| (r.1, r.2))
    }
}

/// A set of a chunk's 1024 columns (index z * 32 + x).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mask([u64; 16]);

impl Mask {
    pub fn get(&self, i: usize) -> bool {
        self.0[i >> 6] >> (i & 63) & 1 != 0
    }
    pub fn set(&mut self, i: usize) {
        self.0[i >> 6] |= 1 << (i & 63);
    }
    pub fn clear(&mut self, i: usize) {
        self.0[i >> 6] &= !(1 << (i & 63));
    }
    pub fn count(&self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }
    /// The first set column at or after `i`.
    fn next_set(&self, i: usize) -> Option<usize> {
        let mut w = i >> 6;
        let mut bits = self.0[w] & (!0u64 << (i & 63));
        loop {
            if bits != 0 {
                return Some(w * 64 + bits.trailing_zeros() as usize);
            }
            w += 1;
            if w == 16 {
                return None;
            }
            bits = self.0[w];
        }
    }
    /// The last set column at or before `i`.
    fn prev_set(&self, i: usize) -> Option<usize> {
        let mut w = i >> 6;
        let mut bits = self.0[w] & (!0u64 >> (63 - (i & 63)));
        loop {
            if bits != 0 {
                return Some(w * 64 + 63 - bits.leading_zeros() as usize);
            }
            if w == 0 {
                return None;
            }
            w -= 1;
            bits = self.0[w];
        }
    }
    /// The first clear column at or after `i` (1024 when none).
    fn next_clear(&self, i: usize) -> usize {
        Mask(self.0.map(|w| !w)).next_set(i).unwrap_or(1024)
    }
    /// The last clear column at or before `i` (`None`: none).
    fn prev_clear(&self, i: usize) -> Option<usize> {
        Mask(self.0.map(|w| !w)).prev_set(i)
    }
}

/// `java.util.Random`, for a chunk's fixed column order.
#[derive(Clone, Debug)]
pub struct JavaRandom(u64);

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        JavaRandom((seed as u64 ^ 0x5DEE_CE66D) & ((1 << 48) - 1))
    }
    fn next(&mut self, bits: u32) -> i32 {
        self.0 = (self.0.wrapping_mul(0x5DEE_CE66D).wrapping_add(0xB)) & ((1 << 48) - 1);
        (self.0 >> (48 - bits)) as i32
    }
    pub fn next_int(&mut self, bound: i32) -> i32 {
        if bound & (bound - 1) == 0 {
            return ((bound as i64 * self.next(31) as i64) >> 31) as i32;
        }
        loop {
            let bits = self.next(31);
            let val = bits % bound;
            if bits - val + (bound - 1) >= 0 {
                return val;
            }
        }
    }
}

/// A chunk's columns of one environment in a fixed shuffled order: each
/// column is visited once before any is visited again, columns at the
/// edge of a stretch of the environment are avoided when they can be.
#[derive(Clone, Debug)]
pub struct Columns {
    pub initial: Mask,
    left: Mask,
    seed: i64,
    random: JavaRandom,
    saved: u32,
}

impl Columns {
    pub fn new(initial: Mask, cx: i32, cz: i32) -> Self {
        let seed = (cx as i64 * 151 + cz as i64) * 131;
        Columns {
            initial,
            left: Mask::default(),
            seed,
            random: JavaRandom::new(seed),
            saved: 0,
        }
    }

    fn reset(&mut self) {
        self.random = JavaRandom::new(self.seed);
        self.left = self.initial;
    }

    /// The next column (index z * 32 + x).
    pub fn next(&mut self) -> usize {
        if self.left.is_empty() {
            self.reset();
        }
        if self.left.is_empty() {
            return 0;
        }
        let index = self.random.next_int(1024) as usize;
        let (mut start, end);
        if self.left.get(index) {
            start = self.left.prev_clear(index).map_or(0, |c| c + 1);
            end = self.left.next_clear(index) - 1;
        } else {
            let before = self.left.prev_set(index);
            let after = self.left.next_set(index);
            match (before, after) {
                (Some(b), a) if a.is_none_or(|a| index - b <= a - index) => {
                    end = b;
                    start = self.left.prev_clear(b).map_or(0, |c| c + 1);
                }
                (_, Some(a)) => {
                    start = a;
                    end = self.left.next_clear(a) - 1;
                }
                _ => return 0,
            }
        }
        let range = end - start + 1;
        if range > 3 {
            start += 1 + self.random.next_int(range as i32 - 2) as usize;
        } else if range > 1 {
            start += self.random.next_int(range as i32) as usize;
        }
        self.left.clear(start);
        start
    }

    pub fn save(&mut self) {
        self.saved = self.left.count();
    }

    /// Whether every column was visited since `save`.
    pub fn back_at_saved(&self) -> bool {
        self.left.count() == self.saved
    }
}

// ---- the search in one column --------------------------------------------

/// What the search reads of the world.
pub trait Cells {
    /// Block id and rotation.
    fn block(&self, x: i32, y: i32, z: i32) -> (i32, i32);
    /// Fluid id (0: none).
    fn fluid(&self, x: i32, y: i32, z: i32) -> i32;
    /// Whether a block stops movement (its material is solid).
    fn solid(&self, id: i32) -> bool;
    /// A block's hit box (block-local min x y z, max x y z) for a rotation.
    fn bounds(&self, id: i32, rot: i32) -> [f64; 6];
    /// Whether a block hurts what touches it.
    fn damaging(&self, _id: i32) -> bool {
        false
    }
    /// The highest block of the column that is not transparent, if any.
    fn top(&self, x: i32, z: i32) -> Option<i32>;
}

/// An open gap of a column: its lowest open cell above the ground below,
/// and the part of it in the searched range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    pub floor: i32,
    pub bottom: i32,
    pub top: i32,
    /// Where a body may be, from the ground's surface to the ceiling's.
    pub min_y: f64,
    pub max_y: f64,
}

/// The open gaps of column (x, z) between `lo` and `hi` that are taller
/// than `threshold` cells, a random choice of at most eight over the
/// column's calls (`seen` counts the gaps offered so far). False when the
/// range has no open cell at all.
#[allow(clippy::too_many_arguments)]
pub fn sample_gaps<C: Cells>(
    c: &C,
    x: i32,
    z: i32,
    lo: i32,
    hi: i32,
    threshold: i32,
    rng: &mut impl Rng,
    seen: &mut usize,
    out: &mut Vec<Gap>,
) -> bool {
    let lo = lo.max(0);
    let hi = hi.min(319);
    if hi < lo {
        return false;
    }
    let mut open = false;
    let mut offer = |floor: i32, ceiling: i32, out: &mut Vec<Gap>| {
        let bottom = floor.max(lo);
        let top = (ceiling - 1).min(hi);
        if top - bottom + 1 <= threshold {
            return;
        }
        *seen += 1;
        let seen = *seen;
        let g = Gap {
            floor,
            bottom,
            top,
            min_y: 0.0,
            max_y: 0.0,
        };
        if out.len() < MAX_GAPS {
            out.push(g);
        } else {
            let slot = rng.gen_range(0..seen);
            if slot < MAX_GAPS {
                out[slot] = g;
            }
        }
    };
    let Some(top) = c.top(x, z) else {
        return false;
    };
    // Above the highest block: one gap open to the sky.
    if top < hi {
        open = true;
        offer(top + 1, hi + 1, out);
    }
    let scan_to = hi.min(top);
    let mut run: Option<i32> = None;
    let mut ground_known = false;
    let ground_below = |from: i32| (0..=from).rev().find(|&y| c.solid(c.block(x, y, z).0));
    for y in lo..=scan_to {
        if c.solid(c.block(x, y, z).0) {
            if let Some(start) = run.take() {
                let floor = if ground_known {
                    Some(start)
                } else {
                    ground_below(start - 1).map(|g| g + 1)
                };
                if let Some(f) = floor {
                    offer(f, y, out);
                }
            }
            ground_known = true;
        } else if run.is_none() {
            open = true;
            run = Some(y);
        }
    }
    if let Some(start) = run {
        let floor = if ground_known {
            Some(start)
        } else {
            ground_below(start - 1).map(|g| g + 1)
        };
        if let Some(f) = floor {
            offer(f, scan_to + 1, out);
        }
    }
    open
}

/// Works out where a body may be in each gap (the ground's top to the
/// ceiling's bottom) and drops the gaps too short for `min_height`.
pub fn bound_gaps<C: Cells>(c: &C, x: i32, z: i32, min_height: f64, gaps: &mut Vec<Gap>) {
    gaps.retain_mut(|g| {
        let mut min_y = g.bottom as f64;
        let ground = g.floor - 1;
        if ground == g.bottom - 1 {
            let (id, rot) = c.block(x, ground, z);
            if id == 0 || !c.solid(id) {
                return false;
            }
            min_y = ground as f64 + c.bounds(id, rot)[4];
        }
        let ceiling = g.top + 1;
        let (id, rot) = c.block(x, ceiling, z);
        let max_y = if id == 0 || !c.solid(id) || ceiling > 319 {
            ceiling as f64
        } else {
            ceiling as f64 + c.bounds(id, rot)[1]
        };
        if max_y - min_y < min_height {
            return false;
        }
        g.min_y = min_y;
        g.max_y = max_y;
        true
    });
}

/// The creature's box and eyes.
#[derive(Clone, Copy, Debug)]
pub struct Body {
    /// Min x y z, max x y z, from its feet.
    pub hitbox: [f64; 6],
    pub eye: f64,
}

impl Body {
    /// The tallest gap it needs.
    pub fn min_span(&self) -> f64 {
        self.hitbox[4] - self.hitbox[1] + 0.2
    }
    /// Gaps of this many cells or fewer are not even looked at.
    pub fn threshold(&self) -> i32 {
        ((self.min_span() - 2.0).floor() as i32).max(0)
    }
}

/// A place the search settled on in one gap.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub ground: i32,
    pub ground_block: i32,
    /// The highest fluid cell of the gap (`None`: dry), and the first dry
    /// cell above it.
    pub water: Option<i32>,
    pub air: Option<i32>,
    pub y_min: f64,
    pub span: (f64, f64),
}

/// The gap's ground, water and where a body would stand on the ground.
pub fn spot<C: Cells>(c: &C, x: i32, z: i32, g: &Gap) -> Spot {
    let ground = g.floor - 1;
    let mut water = (g.floor..=g.top).rev().find(|&y| c.fluid(x, y, z) != 0);
    if water == Some(g.top) {
        let mut w = g.top;
        while w < 319 && c.fluid(x, w + 1, z) != 0 && !c.solid(c.block(x, w + 1, z).0) {
            w += 1;
        }
        water = Some(w);
    }
    let air = match water {
        Some(w) => {
            let (b, _) = c.block(x, w + 1, z);
            ((b == 0 || !c.solid(b)) && c.fluid(x, w + 1, z) == 0).then_some(w + 1)
        }
        None => Some(ground + 1),
    };
    let (id, rot) = c.block(x, ground, z);
    Spot {
        ground,
        ground_block: id,
        water,
        air,
        y_min: ground as f64 + c.bounds(id, rot)[4],
        span: (g.min_y, g.max_y),
    }
}

/// Collision materials a placed body may not touch.
pub const EMPTY: u8 = 1;
pub const FLUID: u8 = 2;
pub const SOLID: u8 = 4;
pub const DAMAGE: u8 = 16;

/// Whether the body at `at` (its feet) overlaps no cell of the given
/// materials: a solid block whose box it enters, a fluid, an empty cell.
pub fn fits<C: Cells>(c: &C, body: &Body, at: [f64; 3], invalid: u8) -> bool {
    let e = 1e-5;
    let lo = [
        at[0] + body.hitbox[0] + e,
        at[1] + body.hitbox[1] + e,
        at[2] + body.hitbox[2] + e,
    ];
    let hi = [
        at[0] + body.hitbox[3] - e,
        at[1] + body.hitbox[4] - e,
        at[2] + body.hitbox[5] - e,
    ];
    for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
        for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
            for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                let (id, rot) = c.block(x, y, z);
                let mut material = EMPTY;
                if id != 0 && c.solid(id) {
                    let b = c.bounds(id, rot);
                    let overlaps = lo[0] < x as f64 + b[3]
                        && hi[0] > x as f64 + b[0]
                        && lo[1] < y as f64 + b[4]
                        && hi[1] > y as f64 + b[1]
                        && lo[2] < z as f64 + b[5]
                        && hi[2] > z as f64 + b[2];
                    if overlaps {
                        material = SOLID;
                    }
                }
                if material == EMPTY && c.fluid(x, y, z) != 0 {
                    material = FLUID;
                }
                if id != 0 && c.damaging(id) {
                    material |= DAMAGE;
                }
                if material & invalid != 0 {
                    return false;
                }
            }
        }
    }
    true
}

/// Where in the spot a creature moving this way may be placed (its feet's
/// y), if anywhere.
pub fn place<C: Cells>(
    c: &C,
    x: i32,
    z: i32,
    s: &Spot,
    body: &Body,
    facts: &Facts,
    mode: Mode,
    safe: bool,
) -> Option<f64> {
    let inside = |y: f64| y >= s.span.0 && y < s.span.1;
    let at = |y: f64| [x as f64 + 0.5, y, z as f64 + 0.5];
    let min_y = body.hitbox[1];
    match facts.controller_for(mode)? {
        Controller::Walk => {
            // On the ground (or on what stands in the cell above it).
            if s.water.is_none() && c.fluid(x, s.ground, z) != 0 {
                return None;
            }
            let mut y = s.y_min - min_y;
            let cell = s.y_min.floor() as i32;
            if cell != s.ground {
                let (id, rot) = c.block(x, cell, z);
                if id != 0 && c.solid(id) && c.fluid(x, cell, z) == 0 {
                    y = cell as f64 + c.bounds(id, rot)[4] - min_y;
                } else if id != 0 && c.solid(id) {
                    return None;
                }
            }
            if !inside(y) {
                return None;
            }
            let touching = s.water.is_some();
            let invalid = match mode {
                Mode::Walk => {
                    if touching {
                        return None;
                    }
                    20 + 10
                }
                Mode::Wade => {
                    if !touching || !breathes(s, y, body, !safe || facts.breathes_air, false) {
                        return None;
                    }
                    20
                }
                _ => {
                    if !touching || !breathes(s, y, body, false, !safe || facts.breathes_water) {
                        return None;
                    }
                    21
                }
            };
            fits(c, body, at(y), invalid).then_some(y)
        }
        Controller::Fly => {
            let air = s.air?;
            if s.water.is_some() {
                return None;
            }
            let lowest = air as f64 - min_y;
            let highest = s.span.1 - body.hitbox[4];
            if highest < lowest {
                return None;
            }
            let y = (lowest + facts.fly_min_height.max(0.0)).min(highest);
            if !inside(y) {
                return None;
            }
            fits(c, body, at(y), 22).then_some(y)
        }
        Controller::Dive => {
            let water = s.water?;
            let rel = if facts.swim_depth < 0.0 {
                body.eye + (body.hitbox[1] - body.eye) * -facts.swim_depth
            } else {
                body.eye + (body.hitbox[4] - body.eye) * facts.swim_depth
            };
            let depth_needed = (rel - body.hitbox[1]).ceil().max(0.0) as i32;
            if water - s.ground - 1 < depth_needed {
                return None;
            }
            let body_y = (water - depth_needed) as f64;
            if !inside(body_y) {
                return None;
            }
            let y = body_y - min_y;
            fits(c, body, at(y), 20).then_some(y)
        }
    }
}

/// Whether a creature standing at `y` can breathe: in air its eyes must be
/// above the water, in water below the air.
fn breathes(s: &Spot, y: f64, body: &Body, air: bool, water: bool) -> bool {
    if air && water {
        return true;
    }
    if air {
        return match s.water {
            None => true,
            Some(w) => (w + 1) as f64 - y < body.eye,
        };
    }
    if water {
        return match s.air {
            None => true,
            Some(a) => y + body.eye < a as f64,
        };
    }
    false
}

/// Whether the ground (and the water over it) suits an entry.
pub fn ground_ok<C: Cells>(c: &C, book: &Book, entry: &Entry, x: i32, z: i32, s: &Spot) -> bool {
    if let Some(set) = &entry.block_set {
        match book.block_sets.get(set) {
            Some(ids) if ids.contains(&s.ground_block) => {}
            _ => return false,
        }
    }
    if let (Some(w), Some(tag)) = (s.water, &entry.fluid_tag) {
        let f = c.fluid(x, w, z);
        return book.fluid_tags.get(tag).is_some_and(|t| t.contains(&f));
    }
    true
}

// ---- the counts -----------------------------------------------------------

/// One role's numbers in an environment.
#[derive(Clone, Debug, Default)]
pub struct Stat {
    pub rule: usize,
    pub entry: usize,
    pub expected: f64,
    pub actual: i32,
    pub unspawnable: bool,
    /// Counted only (a creature of a role no rule places here).
    pub count_only: bool,
}

/// An environment's numbers over the chunks near players.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub density: f64,
    pub segments: i64,
    pub expected: f64,
    pub actual: i32,
    pub stats: BTreeMap<String, Stat>,
    pub chunks: Vec<(i32, i32)>,
    pub fully_populated: bool,
    pub unspawnable: bool,
    sum_weights: f64,
}

impl Env {
    pub fn new(book: &Book, env: i32, moon: i32) -> Env {
        let mut e = Env {
            density: book.density(env),
            fully_populated: true,
            ..Default::default()
        };
        for (role, r, i) in book.roles_for(env) {
            e.stats.insert(
                role.to_lowercase(),
                Stat {
                    rule: r,
                    entry: i,
                    ..Default::default()
                },
            );
        }
        e.recalculate(book, moon);
        e.unspawnable = e.stats.is_empty();
        e
    }

    pub fn has_roles(&self) -> bool {
        self.stats.values().any(|s| !s.count_only)
    }

    pub fn weight(book: &Book, s: &Stat, moon: i32) -> f64 {
        if s.count_only {
            return 0.0;
        }
        let r = &book.rules[s.rule];
        r.npcs[s.entry].weight * r.moon_factor(moon)
    }

    pub fn adjust_segments(&mut self, d: i64) {
        self.segments += d;
        self.expected = self.segments as f64 * self.density / COLUMNS;
    }

    /// Each role's share of the expected count, by weight.
    pub fn recalculate(&mut self, book: &Book, moon: i32) {
        self.sum_weights = self
            .stats
            .values()
            .map(|s| Env::weight(book, s, moon))
            .sum();
        self.update_expected(book, moon);
    }

    pub fn update_expected(&mut self, book: &Book, moon: i32) {
        let per = if self.sum_weights == 0.0 {
            0.0
        } else {
            self.expected / self.sum_weights
        };
        self.actual = 0;
        for s in self.stats.values_mut() {
            s.expected = Env::weight(book, s, moon) * per;
            self.actual += s.actual;
        }
    }

    pub fn spawn_weight(&self) -> f64 {
        (self.expected - self.actual as f64).max(0.0)
    }

    pub fn reset_unspawnable(&mut self) {
        self.unspawnable = !self.has_roles();
        for s in self.stats.values_mut() {
            s.unspawnable = false;
        }
    }
}

/// A chunk's numbers for one environment.
#[derive(Clone, Debug)]
pub struct ChunkEnv {
    pub segments: i32,
    pub expected: f64,
    pub columns: Columns,
    pub unspawnable: HashSet<String>,
    pub roles: usize,
    pub processed_unspawnable: bool,
    /// Columns whose runs have no open cell at all (the search skips
    /// them, still counting them as visited).
    pub closed: Mask,
    /// Per role: columns where every gap stood on ground it refuses.
    pub refused: HashMap<String, Mask>,
}

impl ChunkEnv {
    pub fn weight(&self, spawned: f64) -> f64 {
        (self.expected - spawned).max(0.0)
    }
    pub fn full(&self, spawned: f64) -> bool {
        self.expected <= spawned
    }
    pub fn all_unspawnable(&self) -> bool {
        self.unspawnable.len() >= self.roles
    }
}

/// The chunks around (cx, cz) out to `radius`, nearest rings first
/// (the centre first).
pub fn spiral(cx: i32, cz: i32, radius: i32) -> Vec<(i32, i32)> {
    let mut out = vec![(cx, cz)];
    for r in 1..=radius {
        // Each ring clockwise from its north-west corner.
        for dx in -r..r {
            out.push((cx + dx, cz - r));
        }
        for dz in -r..r {
            out.push((cx + r, cz + dz));
        }
        for dx in (-r + 1..=r).rev() {
            out.push((cx + dx, cz + r));
        }
        for dz in (-r + 1..=r).rev() {
            out.push((cx - r, cz + dz));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    fn table() -> &'static str {
        concat!(
            "E 0 Unknown 0\n",
            "E 7 Env_Zone1_Plains 0.5\n",
            "E 8 Env_Zone1_Forests 0.9\n",
            "S Plains {\"Environments\":[\"Env_Zone1_Plains\"],\"NPCs\":[",
            "{\"Id\":\"Cow\",\"Weight\":10,\"SpawnBlockSet\":\"Soil\",\"Flock\":\"Group_Small\"},",
            "{\"Id\":\"Fox\",\"Weight\":5,\"SpawnBlockSet\":\"Soil\"}],\"DayTimeRange\":[6,18]}\n",
            "S Night {\"Environments\":[\"Env_Zone1_Plains\",\"Env_Zone1_Forests\"],\"NPCs\":[",
            "{\"Id\":\"Larva_Void\",\"Weight\":20,\"Flock\":{\"Size\":[2,3]}}],",
            "\"Despawn\":{\"DayTimeRange\":[5,19]},\"MoonPhaseWeightModifiers\":[0,0,0,0,0],",
            "\"DayTimeRange\":[19,5],\"LightRanges\":{\"Light\":[0,8]}}\n",
            "F Group_Small {\"Type\":\"Weighted\",\"MinSize\":3,\"SizeWeights\":[60,25,15]}\n",
            "B Soil 3 4 5\n",
            "T Water 6 7\n",
        )
    }

    #[test]
    fn the_rules_are_read() {
        let b = Book::parse(table());
        assert_eq!(b.density(7), 0.5);
        assert_eq!(b.env_name(8), "Env_Zone1_Forests");
        assert_eq!(b.rules.len(), 2);
        let plains = &b.rules[0];
        assert_eq!(plains.window.day, [0.25, 0.75]);
        assert_eq!(
            plains.npcs[0].flock,
            Some(FlockSize::Weighted {
                min: 3,
                weights: vec![60.0, 25.0, 15.0]
            })
        );
        assert_eq!(plains.npcs[1].flock, None);
        let night = &b.rules[1];
        assert_eq!(night.npcs[0].flock, Some(FlockSize::Range(2, 3)));
        assert_eq!(night.light.light, Some(Range { min: 0, max: 1 }));
        assert_eq!(night.despawn.as_ref().unwrap().day[0], 5.0 / 24.0);
        assert_eq!(night.moon_factor(2), 0.0);
        assert_eq!(plains.moon_factor(2), 1.0);
        assert_eq!(b.by_env[&7], vec![0, 1]);
        assert_eq!(b.by_env[&8], vec![1]);
        assert!(b.block_sets["Soil"].contains(&4));
        assert!(b.fluid_tags["Water"].contains(&6));
        let roles: Vec<String> = b.roles_for(7).into_iter().map(|r| r.0).collect();
        assert_eq!(roles, ["Cow", "Fox", "Larva_Void"]);
    }

    #[test]
    fn time_windows_wrap_over_midnight() {
        let b = Book::parse(table());
        let day = &b.rules[0].window;
        assert!(day.contains(0.5, 0, 5));
        assert!(!day.contains(0.8, 0, 5));
        let night = &b.rules[1].window;
        assert!(night.contains(0.9, 3, 5));
        assert!(night.contains(0.1, 3, 5));
        assert!(!night.contains(0.5, 3, 5));
    }

    #[test]
    fn expected_counts_follow_segments_and_weights() {
        let b = Book::parse(table());
        let mut e = Env::new(&b, 7, 0);
        e.adjust_segments(2048);
        e.recalculate(&b, 0);
        assert_eq!(e.expected, 1.0);
        // The night rule weighs nothing at moon phase 0.
        assert!((e.stats["cow"].expected - 10.0 / 15.0).abs() < 1e-9);
        assert_eq!(e.stats["larva_void"].expected, 0.0);
    }

    #[test]
    fn flock_sizes() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        let f = FlockSize::Weighted {
            min: 3,
            weights: vec![60.0, 25.0, 15.0],
        };
        for _ in 0..50 {
            assert!((3..=5).contains(&f.pick(&mut rng)));
        }
        assert_eq!(FlockSize::Range(2, 2).pick(&mut rng), 2);
    }

    #[test]
    fn environment_runs_of_a_column() {
        let mut env = vec![5; 32768];
        // Column (1, 0): environment 9 from y 10 to 20.
        for y in 10..=20 {
            env[crate::chunk::index(1, y, 0)] = 9;
        }
        let s0 = crate::chunk::environments_data(&env);
        let s1 = crate::chunk::environments_data(&vec![5; 32768]);
        let mut all: Vec<(usize, Run)> = Vec::new();
        for_each_run(&[&s0, &s1], |c, r| all.push((c, r)));
        let col = |c: usize| -> Vec<(i32, i32, i32)> {
            let mut v: Vec<_> = all
                .iter()
                .filter(|x| x.0 == c)
                .map(|x| (x.1.env, x.1.min, x.1.max))
                .collect();
            v.sort_by_key(|r| r.1);
            v
        };
        assert_eq!(col(0), [(5, 0, 63)]);
        assert_eq!(col(1), [(5, 0, 9), (9, 10, 20), (5, 21, 63)]);
        let r = EnvRuns::new(&[&s0, &s1], 5);
        assert_eq!(r.column(1).collect::<Vec<_>>(), [(0, 9), (21, 63)]);
        assert_eq!(r.column(2).collect::<Vec<_>>(), [(0, 63)]);
        let nine = EnvRuns::new(&[&s0, &s1], 9);
        assert_eq!(nine.column(1).collect::<Vec<_>>(), [(10, 20)]);
    }

    #[test]
    fn mask_scans() {
        let mut m = Mask::default();
        for i in [3usize, 64, 65, 700] {
            m.set(i);
        }
        assert_eq!(m.next_set(4), Some(64));
        assert_eq!(m.next_set(701), None);
        assert_eq!(m.prev_set(63), Some(3));
        assert_eq!(m.prev_set(2), None);
        assert_eq!(m.next_clear(64), 66);
        assert_eq!(m.prev_clear(65), Some(63));
        assert_eq!(m.next_clear(1023), 1023);
    }

    #[test]
    fn columns_are_each_visited_once_per_round() {
        let mut m = Mask::default();
        for i in 0..1024 {
            if i % 3 != 0 {
                m.set(i);
            }
        }
        let mut c = Columns::new(m, 2, -3);
        c.next();
        c.save();
        let mut n = 0;
        loop {
            let i = c.next();
            assert!(m.get(i));
            n += 1;
            if c.back_at_saved() {
                break;
            }
            assert!(n < 2000);
        }
        // A whole round: every column of the mask once.
        assert_eq!(n, m.count() as usize);
        // The same chunk walks its columns in the same order.
        let mut a = Columns::new(m, 2, -3);
        let mut b2 = Columns::new(m, 2, -3);
        for _ in 0..20 {
            assert_eq!(a.next(), b2.next());
        }
    }

    #[test]
    fn java_random_matches_the_reference_sequence() {
        // new Random(42).nextInt(10) gives 0, 3, 8, 4, 0.
        let mut r = JavaRandom::new(42);
        let v: Vec<i32> = (0..5).map(|_| r.next_int(10)).collect();
        assert_eq!(v, [0, 3, 8, 4, 0]);
        // A chunk's seed, powers of two and other bounds.
        let mut r = JavaRandom::new((2 * 151 - 3) * 131);
        let v: Vec<i32> = (0..3).map(|_| r.next_int(1024)).collect();
        assert_eq!(v, [377, 964, 979]);
        assert_eq!(r.next_int(37), 1);
    }

    /// A column world: grass at y 64 and below (dirt), water from 60 to 64
    /// in column x = 5, a leaf roof at 70 in column x = 7.
    struct Flat;
    const GRASS: i32 = 4;
    const DIRT: i32 = 3;
    const LEAVES: i32 = 9;
    const SLAB: i32 = 10;
    impl Cells for Flat {
        fn block(&self, x: i32, y: i32, _z: i32) -> (i32, i32) {
            if x == 5 {
                return (if y < 60 { DIRT } else { 0 }, 0);
            }
            if x == 7 && y == 70 {
                return (LEAVES, 0);
            }
            if x == 8 && y == 65 {
                return (SLAB, 0);
            }
            (
                match y {
                    ..64 => DIRT,
                    64 => GRASS,
                    _ => 0,
                },
                0,
            )
        }
        fn fluid(&self, x: i32, y: i32, _z: i32) -> i32 {
            if x == 5 && (60..=64).contains(&y) {
                6
            } else {
                0
            }
        }
        fn solid(&self, id: i32) -> bool {
            id != 0
        }
        fn bounds(&self, id: i32, _rot: i32) -> [f64; 6] {
            if id == SLAB {
                [0.0, 0.0, 0.0, 1.0, 0.5, 1.0]
            } else {
                [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
            }
        }
        fn top(&self, x: i32, _z: i32) -> Option<i32> {
            Some(match x {
                5 => 59,
                7 => 70,
                8 => 65,
                _ => 64,
            })
        }
    }

    fn cow() -> Body {
        Body {
            hitbox: [-0.5, 0.0, -0.5, 0.5, 1.4, 0.5],
            eye: 1.2,
        }
    }

    fn walker() -> Facts {
        Facts {
            controllers: vec![Controller::Walk],
            ..Default::default()
        }
    }

    fn gaps(x: i32, lo: i32, hi: i32, body: &Body) -> Vec<Gap> {
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        let mut g = Vec::new();
        sample_gaps(
            &Flat,
            x,
            0,
            lo,
            hi,
            body.threshold(),
            &mut rng,
            &mut 0,
            &mut g,
        );
        bound_gaps(&Flat, x, 0, body.min_span(), &mut g);
        g
    }

    #[test]
    fn a_creature_stands_on_the_grass() {
        let body = cow();
        let g = gaps(0, 30, 200, &body);
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].floor, g[0].bottom, g[0].top), (65, 65, 200));
        assert_eq!((g[0].min_y, g[0].max_y), (65.0, 201.0));
        let s = spot(&Flat, 0, 0, &g[0]);
        assert_eq!(s.ground_block, GRASS);
        assert_eq!(s.water, None);
        let y = place(&Flat, 0, 0, &s, &body, &walker(), Mode::Walk, true);
        assert_eq!(y, Some(65.0));
    }

    #[test]
    fn a_gap_under_a_roof_and_on_a_slab() {
        let body = cow();
        let g = gaps(7, 30, 200, &body);
        // Between the grass and the leaves, and above the leaves.
        let mut floors: Vec<i32> = g.iter().map(|g| g.floor).collect();
        floors.sort();
        assert_eq!(floors, [65, 71]);
        // A slab on the grass: the body stands on the slab's top.
        let g = gaps(8, 30, 200, &body);
        let s = spot(&Flat, 8, 0, &g[0]);
        assert_eq!(s.ground, 65);
        assert_eq!(s.y_min, 65.5);
        let y = place(&Flat, 8, 0, &s, &body, &walker(), Mode::Walk, true);
        assert_eq!(y, Some(65.5));
    }

    #[test]
    fn a_gap_too_short_is_dropped() {
        let tall = Body {
            hitbox: [-0.5, 0.0, -0.5, 0.5, 5.6, 0.5],
            eye: 5.0,
        };
        let g = gaps(7, 30, 69, &tall);
        assert!(g.is_empty());
    }

    #[test]
    fn water_takes_fish_and_refuses_walkers() {
        let body = Body {
            hitbox: [-0.2, 0.0, -0.2, 0.2, 0.4, 0.2],
            eye: 0.2,
        };
        let g = gaps(5, 30, 200, &body);
        assert_eq!(g.len(), 1);
        let s = spot(&Flat, 5, 0, &g[0]);
        assert_eq!(s.water, Some(64));
        assert_eq!(s.air, Some(65));
        assert_eq!(
            place(&Flat, 5, 0, &s, &body, &walker(), Mode::Walk, true),
            None
        );
        let fish = Facts {
            controllers: vec![Controller::Dive],
            breathes_air: false,
            breathes_water: true,
            ..Default::default()
        };
        let y = place(&Flat, 5, 0, &s, &body, &fish, Mode::Dive, true).unwrap();
        assert!((60.0..64.0).contains(&y), "{y}");
        let b = Book::parse(table());
        let mut entry = b.rules[0].npcs[1].clone();
        entry.block_set = None;
        entry.fluid_tag = Some("Water".into());
        assert!(ground_ok(&Flat, &b, &entry, 5, 0, &s));
        // On land, the cow's soil set wants grass or dirt.
        let land = spot(&Flat, 0, 0, &gaps(0, 30, 200, &body)[0]);
        assert!(ground_ok(&Flat, &b, &b.rules[0].npcs[0], 0, 0, &land));
    }

    #[test]
    fn birds_fly_above_the_ground() {
        let body = Body {
            hitbox: [-0.2, 0.0, -0.2, 0.2, 0.5, 0.2],
            eye: 0.3,
        };
        let bird = Facts {
            controllers: vec![Controller::Walk, Controller::Fly],
            fly_min_height: 3.0,
            ..Default::default()
        };
        let w = bird
            .mode_weights(&Entry {
                role: "Crow".into(),
                weight: 1.0,
                block_set: None,
                fluid_tag: None,
                flock: None,
                modes: None,
                safe: true,
            })
            .unwrap();
        assert_eq!(w[Mode::Walk as usize], 1.0);
        assert_eq!(w[Mode::Fly as usize], 1.0);
        assert_eq!(w[Mode::Wade as usize], 0.0);
        let s = spot(&Flat, 0, 0, &gaps(0, 30, 200, &body)[0]);
        assert_eq!(
            place(&Flat, 0, 0, &s, &body, &bird, Mode::Fly, true),
            Some(68.0)
        );
        // A fish's modes: diving only.
        let fish = Facts {
            controllers: vec![Controller::Dive],
            breathes_air: false,
            breathes_water: true,
            ..Default::default()
        };
        let w = fish
            .mode_weights(&Entry {
                role: "Minnow".into(),
                weight: 1.0,
                block_set: None,
                fluid_tag: None,
                flock: None,
                modes: None,
                safe: true,
            })
            .unwrap();
        assert_eq!(w, [0.0, 0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn the_spiral_starts_at_the_centre_and_covers_the_square() {
        let s = spiral(4, -2, 3);
        assert_eq!(s[0], (4, -2));
        assert_eq!(s.len(), 49);
        let set: HashSet<_> = s.iter().collect();
        assert_eq!(set.len(), 49);
        assert!(
            s[1..9]
                .iter()
                .all(|(x, z)| (x - 4).abs() <= 1 && (z + 2).abs() <= 1)
        );
    }

    #[test]
    fn light_ranges() {
        let b = Book::parse(table());
        let l = &b.rules[1].light;
        assert!(l.any());
        assert!(l.test(0, [0; 3], 1.0));
        assert!(!l.test(15, [0; 3], 1.0));
        // At night the sky's light counts for little.
        assert!(l.test(15, [0; 3], 0.0));
    }
}
