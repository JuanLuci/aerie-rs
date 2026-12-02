//! The living world's rules (spec 50): what blocks do on a random block
//! tick, and how crops grow on tilled soil. Read from the `living` table
//! the assets give (`aerie_assets::registries::living`); the world runs
//! them (`world/living.rs`).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// The table's name among the start-up extras.
pub const TABLE: &str = "living";

/// Cells of a section.
pub const VOLUME: i64 = 32 * 32 * 32;
/// Cells of each section ticked per world tick in turn (every cell once
/// over `VOLUME` ticks).
pub const STABLE_PER_TICK: i64 = 1;
/// Cells of each section ticked per world tick at random.
pub const RANDOM_PER_TICK: usize = 3;

/// What a block does on its random tick.
#[derive(Debug, Clone, PartialEq)]
pub enum Procedure {
    /// Grass: spreads its own block over neighbours carrying a tag, and
    /// turns into `revert` when covered.
    Spread {
        dirs: Vec<[i32; 3]>,
        min_y: i32,
        max_y: i32,
        targets: HashSet<i32>,
        empty_above_target: bool,
        /// Fluids it may lie under (`None`: any).
        fluids: Option<Vec<i32>>,
        light: i32,
        revert: Option<i32>,
    },
    /// Turns into another block.
    Change(i32),
    /// Puts a block (picked by weight) at an offset when that cell is
    /// clear: per state of the ticking block (`default` for none).
    Place {
        offset: [i32; 3],
        rules: Vec<(String, Vec<(i32, f64)>)>,
        empty_target: bool,
    },
}

/// One growth stage of a crop.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    /// Game seconds it lasts (min, max); `None` for the last stage.
    pub duration: Option<(f64, f64)>,
    /// The state of the crop's block it shows (`State` stages) or the
    /// block it becomes (`Block` stages).
    pub show: Show,
    pub sound: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Show {
    State(String),
    Block(i32),
    /// A prefab grown around the crop (a sapling's tree, spec 50).
    Prefab(Box<PrefabStage>),
    /// Copies of the crop (or other blocks) put around it (mushrooms).
    Spread(Box<SpreadStage>),
    /// A stage kind Aerie does not run.
    Other,
}

/// A `Spread` farming stage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpreadStage {
    /// How many times it runs (an integer range, times the spread rate).
    pub executions: (i32, i32),
    /// How much (percent) the spread rate falls for what it puts.
    pub decay: (i32, i32),
    pub behaviours: Vec<Directional>,
}

/// A `Directional` growth behaviour: a block put at a drawn place around.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Directional {
    /// Blocks and weights.
    pub blocks: Vec<(i32, f64)>,
    /// Distance across (an integer range), if it may move across.
    pub horizontal: Option<(i32, i32)>,
    /// Distance up or down, if it may move up or down (else it lands on
    /// the column's top).
    pub vertical: Option<(i32, i32)>,
    /// 1 up, -1 down, 0 either.
    pub direction: i32,
    /// `NeighbourBlockTags` conditions.
    pub conditions: Vec<Condition>,
}

/// A `NeighbourBlockTags` location condition.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    /// -1 below, 1 above, 0 the four sides.
    pub at: i32,
    /// The tag pattern the neighbour's tags match.
    pub pattern: String,
    /// For the sides: how many must match.
    pub support: (i32, i32),
}

/// `IntRange.getInt`: `min` plus the floor of the range's size times
/// `factor`, at most `max`.
pub fn range_int((min, max): (i32, i32), factor: f64) -> i32 {
    let size = (max - min + 1) as f64;
    (min + (size * factor).floor() as i32).min(max)
}

/// A `Prefab` farming stage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PrefabStage {
    /// Prefab paths (under the prefab folder, without `.prefab.json`) and
    /// weights, in file order.
    pub prefabs: Vec<(String, f64)>,
    /// Tags of the blocks it may replace besides empty ones.
    pub replace_tags: Vec<String>,
    /// Prefab rows at or below this y (`TolerateObstructionsBelowY`) are
    /// not checked for obstructions.
    pub below: i32,
    /// Prefab rows at or above this y (`TolerateObstructionsAboveY`)
    /// neither.
    pub above: i32,
}

/// A block's farming settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Farming {
    pub sets: HashMap<String, Vec<Stage>>,
    pub start: Option<String>,
    pub after_harvest: Option<String>,
    pub modifiers: Vec<String>,
    /// Tilled soil: its lifetime in game seconds and what it turns into.
    pub soil: Option<((f64, f64), Option<i32>)>,
}

/// A growth modifier.
#[derive(Debug, Clone, PartialEq)]
pub enum Modifier {
    Fertilizer(f64),
    Water {
        factor: f64,
        fluids: Vec<i32>,
        /// The weathers that water it as rain (keys).
        weathers: Vec<String>,
    },
    Light {
        factor: f64,
        /// Red, green, blue ranges.
        artificial: [(f64, f64); 3],
        sun: (f64, f64),
        both: bool,
    },
}

#[derive(Default)]
pub struct Book {
    pub ticks: HashMap<i32, Procedure>,
    pub farming: HashMap<i32, Farming>,
    /// Blocks with a tilled soil state.
    pub soil: HashSet<i32>,
    /// Blocks with a crop state.
    pub crops: HashSet<i32>,
    pub modifiers: HashMap<String, Modifier>,
    /// Blocks carrying each tag a prefab stage may replace (`MT` lines).
    pub mask_tags: HashMap<String, HashSet<i32>>,
    /// Blocks matching each tag pattern spread conditions name (`PT`).
    pub patterns: HashMap<String, HashSet<i32>>,
}

fn int_range(v: Option<&Value>) -> Option<(i32, i32)> {
    let a = v?.as_array()?;
    let n = |i: usize| a.get(i).and_then(Value::as_i64).map(|v| v as i32);
    let min = n(0)?;
    Some((min, n(1).unwrap_or(min)))
}

/// A `Spread` stage's settings.
fn spread_stage(st: &Value, block: &impl Fn(&str) -> Option<i32>) -> SpreadStage {
    let arr = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    SpreadStage {
        executions: int_range(st.get("Executions")).unwrap_or((1, 1)),
        decay: int_range(st.get("SpreadDecayPercent")).unwrap_or((0, 0)),
        behaviours: arr(st, "GrowthBehaviours")
            .iter()
            .filter(|b| b.get("Type").and_then(Value::as_str) == Some("Directional"))
            .map(|b| Directional {
                blocks: arr(b, "GrowthBlockTypes")
                    .iter()
                    .filter_map(|e| {
                        let id = block(e.get("BlockType")?.as_str()?)?;
                        Some((id, e.get("Weight").and_then(Value::as_f64).unwrap_or(1.0)))
                    })
                    .collect(),
                horizontal: int_range(b.get("Horizontal")),
                vertical: int_range(b.get("Vertical")),
                direction: match b
                    .get("VerticalDirection")
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("upwards") => 1,
                    Some("downwards") => -1,
                    _ => 0,
                },
                conditions: arr(b, "LocationConditions")
                    .iter()
                    .filter(|c| c.get("Type").and_then(Value::as_str) == Some("NeighbourBlockTags"))
                    .filter_map(|c| {
                        Some(Condition {
                            at: match c
                                .get("NeighbourBlock")?
                                .as_str()?
                                .to_ascii_lowercase()
                                .as_str()
                            {
                                "below" => -1,
                                "above" => 1,
                                _ => 0,
                            },
                            pattern: c.get("TagPattern")?.as_str()?.to_owned(),
                            support: int_range(c.get("Support")).unwrap_or((1, 4)),
                        })
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// A `Prefab` stage's settings.
fn prefab_stage(st: &Value) -> PrefabStage {
    let int = |k: &str| st.get(k).and_then(Value::as_i64).map(|v| v as i32);
    PrefabStage {
        prefabs: st
            .get("Prefabs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let path = p.get("Path")?.as_str()?;
                let path = path.strip_suffix(".prefab.json").unwrap_or(path).to_owned();
                Some((path, p.get("Weight").and_then(Value::as_f64).unwrap_or(1.0)))
            })
            .collect(),
        replace_tags: st
            .get("ReplaceMaskTags")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        below: int("TolerateObstructionsBelowY").unwrap_or(i32::MIN),
        above: int("TolerateObstructionsAboveY").unwrap_or(i32::MAX),
    }
}

fn range(v: Option<&Value>) -> Option<(f64, f64)> {
    let v = v?;
    let min = v.get("Min")?.as_f64()?;
    let max = v.get("Max").and_then(Value::as_f64).unwrap_or(min);
    Some((min, max))
}

impl Book {
    /// From the table's text; `block` and `fluid` give ids by key.
    pub fn new(
        table: &str,
        block: impl Fn(&str) -> Option<i32>,
        fluid: impl Fn(&str) -> Option<i32>,
    ) -> Self {
        let mut b = Book::default();
        let mut targets: HashMap<String, HashSet<i32>> = HashMap::new();
        let mut procs: Vec<(String, Value)> = Vec::new();
        for l in table.lines() {
            let mut w = l.splitn(3, ' ');
            let (Some(kind), Some(key)) = (w.next(), w.next()) else {
                continue;
            };
            let rest = w.next().unwrap_or("");
            let json = || serde_json::from_str::<Value>(rest).ok();
            match kind {
                "R" => {
                    if let Some(v) = json() {
                        procs.push((key.to_owned(), v));
                    }
                }
                "RT" => {
                    targets.insert(key.to_owned(), rest.split(' ').filter_map(&block).collect());
                }
                "PT" => {
                    b.patterns
                        .insert(key.to_owned(), rest.split(' ').filter_map(&block).collect());
                }
                "MT" => {
                    b.mask_tags
                        .insert(key.to_owned(), rest.split(' ').filter_map(&block).collect());
                }
                "F" => {
                    if let (Some(id), Some(v)) = (block(key), json()) {
                        b.farming.insert(id, Self::farming(&v, &block));
                    }
                }
                "E" => {
                    let Some(id) = block(key) else { continue };
                    for c in rest.split(' ') {
                        match c {
                            "TilledSoil" => {
                                b.soil.insert(id);
                            }
                            "FarmingBlock" => {
                                b.crops.insert(id);
                            }
                            _ => {}
                        }
                    }
                }
                "M" => {
                    if let Some(m) = json().and_then(|v| Self::modifier(&v, &fluid)) {
                        b.modifiers.insert(key.to_owned(), m);
                    }
                }
                _ => {}
            }
        }
        for (key, v) in procs {
            let Some(id) = block(&key) else { continue };
            let p = match v.get("Type").and_then(Value::as_str) {
                Some("SpreadTo") => Procedure::Spread {
                    dirs: v
                        .get("SpreadDirections")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .map(|d| {
                                    let c =
                                        |k| d.get(k).and_then(Value::as_i64).unwrap_or(0) as i32;
                                    [c("X"), c("Y"), c("Z")]
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    min_y: v.get("MinY").and_then(Value::as_i64).unwrap_or(0) as i32,
                    max_y: v.get("MaxY").and_then(Value::as_i64).unwrap_or(0) as i32,
                    targets: targets.remove(&key).unwrap_or_default(),
                    empty_above_target: v
                        .get("RequireEmptyAboveTarget")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    fluids: v
                        .get("AllowedAboveFluids")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(|f| if f == "Empty" { Some(0) } else { fluid(f) })
                                .map(|f| f.unwrap_or(i32::MIN))
                                .collect()
                        }),
                    light: v
                        .get("RequiredLightLevel")
                        .and_then(Value::as_i64)
                        .unwrap_or(6) as i32,
                    revert: v
                        .get("RevertBlock")
                        .and_then(Value::as_str)
                        .and_then(&block),
                },
                Some("ChangeIntoBlock") => {
                    match v
                        .get("TargetBlock")
                        .and_then(Value::as_str)
                        .and_then(&block)
                    {
                        Some(t) => Procedure::Change(t),
                        None => continue,
                    }
                }
                Some("PlaceBlock") => {
                    let o = v.get("Offset");
                    let c = |k| {
                        o.and_then(|o| o.get(k))
                            .and_then(Value::as_i64)
                            .unwrap_or(0) as i32
                    };
                    let rules = v
                        .get("Placements")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|r| {
                            let state = r
                                .get("State")
                                .and_then(Value::as_str)
                                .unwrap_or("default")
                                .to_owned();
                            let list = match (r.get("Block"), r.get("Blocks")) {
                                (Some(Value::String(k)), _) => {
                                    block(k).map(|i| vec![(i, 1.0)]).unwrap_or_default()
                                }
                                (_, Some(Value::Array(a))) => a
                                    .iter()
                                    .filter_map(|w| {
                                        let id = block(w.get("Block")?.as_str()?)?;
                                        let wt = w.get("Weight").and_then(Value::as_f64);
                                        Some((id, wt.unwrap_or(1.0)))
                                    })
                                    .collect(),
                                _ => Vec::new(),
                            };
                            (state, list)
                        })
                        .collect();
                    Procedure::Place {
                        offset: [c("X"), c("Y"), c("Z")],
                        rules,
                        empty_target: v
                            .get("RequireEmptyTarget")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                    }
                }
                _ => continue,
            };
            b.ticks.insert(id, p);
        }
        b
    }

    fn farming(v: &Value, block: &impl Fn(&str) -> Option<i32>) -> Farming {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let mut f = Farming {
            start: s("StartingStageSet"),
            after_harvest: s("StageSetAfterHarvest"),
            modifiers: v
                .get("ActiveGrowthModifiers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            ..Default::default()
        };
        if let Some(sets) = v.get("Stages").and_then(Value::as_object) {
            for (name, list) in sets {
                let stages = list
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|st| Stage {
                        duration: range(st.get("Duration")),
                        sound: st
                            .get("SoundEventId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        show: match st.get("Type").and_then(Value::as_str) {
                            Some("BlockState") => Show::State(
                                st.get("State")
                                    .and_then(Value::as_str)
                                    .unwrap_or("default")
                                    .to_owned(),
                            ),
                            Some("BlockType") => {
                                match st.get("Block").and_then(Value::as_str).and_then(block) {
                                    Some(id) => Show::Block(id),
                                    None => Show::Other,
                                }
                            }
                            Some("Prefab") => Show::Prefab(Box::new(prefab_stage(st))),
                            Some("Spread") => Show::Spread(Box::new(spread_stage(st, &block))),
                            _ => Show::Other,
                        },
                    })
                    .collect();
                f.sets.insert(name.clone(), stages);
            }
        }
        if let Some(c) = v.get("SoilConfig")
            && let Some(life) = range(c.get("Lifetime"))
        {
            let target = c.get("TargetBlock").and_then(Value::as_str).and_then(block);
            f.soil = Some((life, target));
        }
        f
    }

    fn modifier(v: &Value, fluid: &impl Fn(&str) -> Option<i32>) -> Option<Modifier> {
        let factor = v.get("Modifier").and_then(Value::as_f64).unwrap_or(0.0);
        Some(match v.get("Type").and_then(Value::as_str)? {
            "Fertilizer" => Modifier::Fertilizer(factor),
            "Water" => Modifier::Water {
                factor,
                fluids: v
                    .get("Fluids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(fluid)
                    .collect(),
                weathers: v
                    .get("Weathers")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            },
            "LightLevel" => {
                let a = v.get("ArtificialLight");
                let ch = |k: &str| range(a.and_then(|a| a.get(k))).unwrap_or((f64::MIN, f64::MAX));
                Modifier::Light {
                    factor,
                    artificial: [ch("Red"), ch("Green"), ch("Blue")],
                    sun: range(v.get("Sunlight")).unwrap_or((0.0, 15.0)),
                    both: v
                        .get("RequireBoth")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                }
            }
            _ => return None,
        })
    }

    /// A block's farming settings, for a crop's state blocks too.
    pub fn farming_of(&self, id: i32, base: Option<i32>) -> Option<&Farming> {
        self.farming
            .get(&id)
            .or_else(|| base.and_then(|b| self.farming.get(&b)))
    }

    /// Whether a block grows (it has stages).
    pub fn grows(&self, id: i32, base: Option<i32>) -> bool {
        self.farming_of(id, base)
            .is_some_and(|f| !f.sets.is_empty())
    }
}

/// The official server's position hash (the mix of 64-bit words it uses
/// for stable random values).
pub fn mix(v: i64) -> i64 {
    let v = ((v as u64 >> 30) as i64 ^ v).wrapping_mul(-4658895280553007687);
    let v = ((v as u64 >> 27) as i64 ^ v).wrapping_mul(-7723592293110705685);
    (v as u64 >> 31) as i64 ^ v
}

/// The hash of four words.
pub fn hash4(a: i64, b: i64, c: i64, d: i64) -> i64 {
    let x = ((mix(a) as u64 >> 30) as i64 ^ a).wrapping_mul(-4658895280553007687);
    let x = ((mix(b) as u64 >> 27) as i64 ^ x).wrapping_mul(-7723592293110705685);
    let x = ((mix(c) as u64 >> 30) as i64 ^ x).wrapping_mul(-6389720478792763523);
    (mix(d) as u64 >> 31) as i64 ^ x
}

/// A stable value in [0, 1] from four words.
pub fn random4(a: i64, b: i64, c: i64, d: i64) -> f64 {
    (mix(hash4(a, b, c, d)) & 0xFFFF_FFFF) as f64 / 4_294_967_295.0
}

/// The cell of a section ticked in turn at world tick `tick`: every cell
/// once over `VOLUME` ticks, in an order of the section's own.
pub fn stable_cell(tick: u64, sec: (i32, i32, i32)) -> usize {
    let tick = tick as i64;
    let base = hash4(tick / VOLUME, sec.0 as i64, sec.1 as i64, sec.2 as i64);
    let step = (base << 1 | 1) & (VOLUME - 1);
    let shift = (base >> 16) & (VOLUME - 1);
    let start = tick % VOLUME * STABLE_PER_TICK;
    (start.wrapping_mul(step).wrapping_add(shift) & (VOLUME - 1)) as usize
}

/// A crop's state (its growth).
#[derive(Debug, Clone, PartialEq)]
pub struct Crop {
    /// The block whose farming settings it follows when its own cell no
    /// longer shows it (a sapling grown into a tree: the trunk replaced it).
    pub farm_block: Option<i32>,
    /// The spread rate (1 unless it was put by another's spread).
    pub spread_rate: f32,
    /// How many times its current spread stage has run.
    pub executions: i32,
    pub set: String,
    /// Stage index plus the part of the stage done.
    pub progress: f32,
    /// Game time of its last tick (seconds).
    pub last: i64,
    pub generation: i32,
    /// Game time of its next tick (seconds).
    pub next: f64,
}

impl Crop {
    pub fn to_text(&self) -> String {
        let mut t = format!(
            "crop {} {} {} {} {}",
            self.set, self.progress, self.last, self.generation, self.next
        );
        if self.farm_block.is_some() || self.spread_rate != 1.0 || self.executions != 0 {
            let farm = self.farm_block.map_or("-".to_owned(), |b| b.to_string());
            t += &format!(" {farm} {} {}", self.spread_rate, self.executions);
        }
        t
    }

    pub fn from_text(l: &str) -> Option<Self> {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w[..] {
            ["crop", set, p, last, g, next, ref more @ ..] => Some(Self {
                farm_block: match more.first() {
                    None | Some(&"-") => None,
                    Some(b) => Some(b.parse().ok()?),
                },
                spread_rate: match more.get(1) {
                    Some(r) => r.parse().ok()?,
                    None => 1.0,
                },
                executions: match more.get(2) {
                    Some(n) => n.parse().ok()?,
                    None => 0,
                },
                set: set.to_owned(),
                progress: p.parse().ok()?,
                last: last.parse().ok()?,
                generation: g.parse().ok()?,
                next: next.parse().ok()?,
            }),
            _ => None,
        }
    }
}

/// Tilled soil's state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Soil {
    pub planted: bool,
    pub fertilized: bool,
    /// Water next to it (or rain) keeps it watered.
    pub external_water: bool,
    /// Game time a watering can's water lasts until (seconds).
    pub watered_until: Option<i64>,
    /// Game time it turns back if nothing is planted (seconds).
    pub decay: Option<i64>,
    /// Game time of its next tick (seconds).
    pub next: Option<f64>,
}

impl Soil {
    pub fn watered(&self, now: i64) -> bool {
        self.external_water || self.watered_until.is_some_and(|t| t > now)
    }

    /// The state its block shows.
    pub fn state(&self, now: i64) -> &'static str {
        match (self.fertilized, self.watered(now)) {
            (true, true) => "Fertilized_Watered",
            (true, false) => "Fertilized",
            (false, true) => "Watered",
            (false, false) => "default",
        }
    }

    pub fn to_text(&self) -> String {
        let o = |v: Option<i64>| v.map_or("-".to_owned(), |t| t.to_string());
        let n = self.next.map_or("-".to_owned(), |t| t.to_string());
        format!(
            "soil {} {} {} {} {} {n}",
            self.planted as u8,
            self.fertilized as u8,
            self.external_water as u8,
            o(self.watered_until),
            o(self.decay)
        )
    }

    pub fn from_text(l: &str) -> Option<Self> {
        let w: Vec<&str> = l.split_whitespace().collect();
        let t = |s: &str| (s != "-").then(|| s.parse().ok()).flatten();
        match w[..] {
            ["soil", p, f, e, wu, d, n] => Some(Self {
                planted: p == "1",
                fertilized: f == "1",
                external_water: e == "1",
                watered_until: t(wu),
                decay: t(d),
                next: (n != "-").then(|| n.parse().ok()).flatten(),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(k: &str) -> Option<i32> {
        match k {
            "Soil_Grass" => Some(10),
            "Soil_Dirt" => Some(11),
            "Soil_Dirt_Wet" => Some(12),
            "Crop" => Some(20),
            "Soil_Mud_Dry" => Some(30),
            _ => None,
        }
    }

    #[test]
    fn grass_spreads_to_its_tag_and_reverts_to_dirt() {
        let t = "R Soil_Grass {\"Type\":\"SpreadTo\",\"AllowedAboveFluids\":[\"Empty\"],\"SpreadDirections\":[{\"X\":1,\"Z\":0}],\"MinY\":-1,\"MaxY\":1,\"RevertBlock\":\"Soil_Dirt\",\"AllowedTag\":\"Spreadable=Grass\"}\nRT Soil_Grass Soil_Dirt Soil_Dirt_Wet\n";
        let b = Book::new(t, ids, |_| None);
        match &b.ticks[&10] {
            Procedure::Spread {
                dirs,
                min_y,
                max_y,
                targets,
                fluids,
                light,
                revert,
                ..
            } => {
                assert_eq!(dirs, &vec![[1, 0, 0]]);
                assert_eq!((*min_y, *max_y, *light), (-1, 1, 6));
                assert!(targets.contains(&11) && targets.contains(&12));
                assert_eq!(fluids, &Some(vec![0]));
                assert_eq!(*revert, Some(11));
            }
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn a_prefab_stage_reads_its_prefabs_and_tolerances() {
        let t = "F Sapling {\"Stages\":{\"Default\":[{\"Type\":\"Prefab\",\"Prefabs\":[{\"Path\":\"Trees/Ash/Stage_0/Ash_001.prefab.json\",\"Weight\":2}],\"ReplaceMaskTags\":[\"Soil\"],\"TolerateObstructionsBelowY\":-1,\"Duration\":{\"Min\":5,\"Max\":6}}]}}\nMT Soil Soil_Dirt Soil_Grass\n";
        let ids = |k: &str| match k {
            "Sapling" => Some(30),
            "Soil_Dirt" => Some(2),
            "Soil_Grass" => Some(3),
            _ => None,
        };
        let b = Book::new(t, ids, |_| None);
        let st = &b.farming[&30].sets["Default"][0];
        assert_eq!(
            st.show,
            Show::Prefab(Box::new(PrefabStage {
                prefabs: vec![("Trees/Ash/Stage_0/Ash_001".into(), 2.0)],
                replace_tags: vec!["Soil".into()],
                below: -1,
                above: i32::MAX,
            }))
        );
        assert_eq!(b.mask_tags["Soil"], HashSet::from([2, 3]));
    }

    #[test]
    fn a_spread_stage_reads_its_behaviours() {
        let t = "F Shroom {\"Stages\":{\"Default\":[{\"Type\":\"Spread\",\"Executions\":[1,3],\"SpreadDecayPercent\":[50,50],\"GrowthBehaviours\":[{\"Type\":\"Directional\",\"GrowthBlockTypes\":[{\"BlockType\":\"Shroom\",\"Weight\":1}],\"Horizontal\":[4,4],\"Vertical\":[0,2],\"LocationConditions\":[{\"Type\":\"NeighbourBlockTags\",\"NeighbourBlock\":\"Below\",\"TagPattern\":\"Soil_Or_Grass\"}]}],\"Duration\":{\"Min\":10,\"Max\":10}}]}}\nPT Soil_Or_Grass Soil_Dirt\n";
        let ids = |k: &str| match k {
            "Shroom" => Some(40),
            "Soil_Dirt" => Some(2),
            _ => None,
        };
        let b = Book::new(t, ids, |_| None);
        let Show::Spread(sp) = &b.farming[&40].sets["Default"][0].show else {
            panic!("not a spread stage");
        };
        assert_eq!((sp.executions, sp.decay), ((1, 3), (50, 50)));
        let d = &sp.behaviours[0];
        assert_eq!(d.blocks, vec![(40, 1.0)]);
        assert_eq!(
            (d.horizontal, d.vertical, d.direction),
            (Some((4, 4)), Some((0, 2)), 0)
        );
        assert_eq!(d.conditions[0].at, -1);
        assert_eq!(b.patterns["Soil_Or_Grass"], HashSet::from([2]));
        // IntRange.getInt: min + floor(size * f), at most max.
        assert_eq!(
            [0.0, 0.34, 0.99, 1.0].map(|f| range_int((1, 3), f)),
            [1, 2, 3, 3]
        );
    }

    #[test]
    fn crops_and_soil_read_their_stages() {
        let t = "F Crop {\"Stages\":{\"Default\":[{\"Duration\":{\"Min\":10,\"Max\":20},\"Type\":\"BlockState\",\"State\":\"default\"},{\"Type\":\"BlockState\",\"State\":\"StageFinal\",\"SoundEventId\":\"S\"}]},\"StartingStageSet\":\"Default\",\"StageSetAfterHarvest\":\"Harvested\",\"ActiveGrowthModifiers\":[\"Water\"]}\nF Soil_Dirt {\"SoilConfig\":{\"Lifetime\":{\"Min\":5,\"Max\":6},\"TargetBlock\":\"Soil_Mud_Dry\"}}\nE Soil_Dirt TilledSoil\nE Crop FarmingBlock\nM Water {\"Type\":\"Water\",\"Modifier\":2.5,\"Fluids\":[\"Water_Source\"],\"Weathers\":[\"Zone1_Rain\"]}\n";
        let b = Book::new(t, ids, |f| (f == "Water_Source").then_some(7));
        let c = &b.farming[&20];
        assert_eq!(c.sets["Default"].len(), 2);
        assert_eq!(c.sets["Default"][0].duration, Some((10.0, 20.0)));
        assert_eq!(c.sets["Default"][1].show, Show::State("StageFinal".into()));
        assert_eq!(c.after_harvest.as_deref(), Some("Harvested"));
        assert_eq!(b.farming[&11].soil, Some(((5.0, 6.0), Some(30))));
        assert!(b.soil.contains(&11) && b.crops.contains(&20));
        assert_eq!(
            b.modifiers["Water"],
            Modifier::Water {
                factor: 2.5,
                fluids: vec![7],
                weathers: vec!["Zone1_Rain".into()],
            }
        );
    }

    #[test]
    fn the_stable_cells_visit_every_cell_once() {
        let mut seen = vec![false; VOLUME as usize];
        for t in 0..VOLUME as u64 {
            let i = stable_cell(t + 3 * VOLUME as u64, (4, 2, -7));
            assert!(!seen[i]);
            seen[i] = true;
        }
    }

    #[test]
    fn states_round_trip_as_text() {
        let c = Crop {
            farm_block: None,
            spread_rate: 1.0,
            executions: 0,
            set: "Default".into(),
            progress: 1.5,
            last: 1234,
            generation: 2,
            next: 99.5,
        };
        assert_eq!(Crop::from_text(&c.to_text()), Some(c.clone()));
        // A tree grown from a sapling keeps the sapling's block.
        let t = Crop {
            farm_block: Some(77),
            ..c
        };
        assert_eq!(Crop::from_text(&t.to_text()), Some(t));
        let s = Soil {
            planted: true,
            fertilized: true,
            external_water: false,
            watered_until: Some(77),
            decay: None,
            next: Some(5.0),
        };
        assert_eq!(Soil::from_text(&s.to_text()), Some(s));
    }

    #[test]
    fn stable_random_values_stay_in_range() {
        for i in 0..100 {
            let r = random4(i, 2, 3, 4);
            assert!((0.0..=1.0).contains(&r));
        }
    }
}
