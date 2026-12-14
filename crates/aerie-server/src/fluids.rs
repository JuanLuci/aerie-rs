//! Fluids that flow (spec 45): how a fluid cell spreads, falls, dries up
//! and meets other fluids, as the official server ticks them.
//!
//! A cell holds a fluid id and a level (4 bits). Source fluids
//! (`Water_Source`, `Lava_Source`) have one level and never dry up; their
//! flowing fluid (`Water`, `Lava`) has eight. Cells are only looked at when
//! they are marked: the same marks as block support checks (spec 10), set
//! around every changed block and by the fluids themselves. A marked fluid
//! cell waits for its turn (its flow rate, staggered by a hash of its
//! position), then is processed once and sleeps until marked again.
//!
//! Two other kinds tick their own way: `Finite` fluids keep their volume
//! (a cell gives levels to its neighbours and below, and loses as many),
//! `Fire` lights the flammable blocks around it and burns the one it is in.
//!
//! This module holds the rules and the step; where the cells live is the
//! [`Cells`] the caller gives: the live world (`world.rs`) or one column
//! being made (the settling pass of new terrain, [`settle_column`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use serde_json::Value;

/// Ticks per second the flow rates count in.
pub const TPS: f32 = 30.0;
/// How far a fluid looks for a drop to flow towards.
const MAX_DROP: i32 = 5;
/// No drop that way.
const NO_PATH: i32 = i32::MAX;
/// A cell that way is not loaded.
const NO_CHUNK: i32 = i32::MAX - 1;
/// The four horizontal neighbours, in the order they are tried.
const SIDES: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// The four diagonal neighbours, before a finite fluid's shuffles.
const DIAGONALS: [(i32, i32); 4] = [(-1, -1), (1, 1), (1, -1), (-1, 1)];
/// How far a finite fluid looks for a drop (one cell).
const FINITE_DROP: i32 = 2;
/// The constant of a cell's turn hash.
const TURN_KEY: i64 = 4030921250;
/// The constant of a finite cell's side order hash.
const FINITE_KEY: i64 = 4032035379;
/// The six neighbours fire lights, in order.
const FIRE_SIDES: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];
/// The settling pass of new terrain runs this many rounds at most.
const SETTLE_ROUNDS: u64 = 100;

/// What one look at a cell decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Look again next tick.
    Continue,
    /// Nothing to do (no fluid there).
    Ignored,
    /// Done until marked again.
    Sleep,
    /// A neighbour's column is not loaded: look again once it is.
    Wait,
}

/// What happens when a fluid flows into another (`Collisions`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Collision {
    /// The block put there (block id), when the cell is empty or soft.
    pub block: Option<i32>,
    /// The sound played there (sound event index).
    pub sound: Option<i32>,
    /// The fluid still flows in afterwards.
    pub place_fluid: bool,
}

/// How a fluid ticks (`Ticker.Type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ticker {
    /// Flows from a source and dries up without one.
    #[default]
    Default,
    /// Keeps its volume: levels move, none are made or lost.
    Finite,
    /// Lights flammable blocks around and burns its own.
    Fire,
    /// A type the server does not know: not ticked.
    Other,
}

/// What a fire fluid does to a block it burns (a `Flammability` setting).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Burn {
    /// The fire's level from which it can burn the block (`BurnLevel`).
    pub level: u8,
    /// The chance, at each turn from that level (`BurnChance`).
    pub chance: f32,
    /// The block put there (`ResultingBlock`, `Empty` by default).
    pub block: Option<i32>,
    /// The state of the burnt block put there (`ResultingState`).
    pub state: Option<String>,
    /// The sound played (`SoundEvent`).
    pub sound: Option<i32>,
    /// The blocks the setting matches (its `TagPattern`).
    pub blocks: HashSet<i32>,
}

/// One fluid's rules (`Server/Item/Block/Fluids`, following `Parent`).
#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    pub key: String,
    /// `MaxFluidLevel` (8 by default).
    pub max_level: u8,
    pub ticker: Ticker,
    /// Seconds between two looks at a cell (`FlowRate`, 0.5).
    pub flow_rate: f32,
    /// It dries up without a source (`CanDemote`, true).
    pub can_demote: bool,
    /// The fluid that keeps it alive (`SupportedBy`).
    pub supported_by: Option<i32>,
    /// The fluid it spreads as (`SpreadFluid`; itself when absent).
    pub spread: Option<i32>,
    /// By the fluid flowed into.
    pub collisions: Vec<(i32, Collision)>,
    /// A fire's flammability settings, in the order they are tried.
    pub burns: Vec<Burn>,
    /// Red, green and blue it gives off (`Light`, from the registry the
    /// server sends; none: 0).
    pub light: [u8; 3],
}

impl Default for Kind {
    fn default() -> Self {
        Kind {
            key: String::new(),
            max_level: 8,
            ticker: Ticker::Default,
            flow_rate: 0.5,
            can_demote: true,
            supported_by: None,
            spread: None,
            collisions: Vec::new(),
            burns: Vec::new(),
            light: [0; 3],
        }
    }
}

impl Kind {
    /// Ticks between two looks at a cell.
    pub fn rate_ticks(&self) -> i64 {
        ((self.flow_rate * TPS).round() as i64).max(1)
    }

    /// The flammability setting that burns a block (none: not flammable).
    pub fn burn(&self, block: i32) -> Option<&Burn> {
        self.burns.iter().find(|b| b.blocks.contains(&block))
    }

    fn collision(&self, other: i32) -> Option<&Collision> {
        self.collisions
            .iter()
            .find(|(f, _)| *f == other)
            .map(|(_, c)| c)
    }
}

/// What the fluid rules need of a block type.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    /// Drawn as a cube (with or without a model).
    pub cube: bool,
    /// `Material` is solid.
    pub solid: bool,
    /// Hitbox asset index.
    pub hitbox: i32,
    /// Gathered as a soft block (a fluid collision may replace it).
    pub soft: bool,
}

/// The fluid rules: every fluid's kind and the block shapes they meet.
#[derive(Clone, Debug, Default)]
pub struct Book {
    kinds: Vec<Option<Kind>>,
    by_key: HashMap<String, i32>,
    shapes: Vec<Shape>,
    /// Hitbox index → its boxes (min x y z, max x y z), unturned.
    boxes: HashMap<i32, Vec<[f32; 6]>>,
    /// Fluids that do not tick (`DisabledFluidTickers`).
    pub disabled: Vec<i32>,
}

const UPDATE_BLOCK_TYPES: u32 = 40;
const UPDATE_BLOCK_HITBOXES: u32 = 41;
const UPDATE_SOUND_EVENTS: u32 = 65;
const UPDATE_FLUIDS: u32 = 83;
/// The extras table of what fire burns (aerie-assets `fluids::fire_table`).
pub const FIRE_TABLE: &str = "fire";

impl Book {
    /// The rules from the registries the server sends, the fluid
    /// definitions (key → JSON) of the assets and what fire burns
    /// ([`FIRE_TABLE`]).
    pub fn new(registries: &[(u32, Vec<u8>)], defs: &HashMap<String, Value>, fire: &str) -> Self {
        let mut b = Book::default();
        let mut sounds: HashMap<String, i32> = HashMap::new();
        let mut blocks: HashMap<String, i32> = HashMap::new();
        for (id, payload) in registries {
            match *id {
                UPDATE_BLOCK_TYPES => {
                    if let Ok((m, _)) = proto::UpdateBlockTypes::decode(payload, 0) {
                        for (i, t) in m.block_types.into_iter().flatten() {
                            let Ok(u) = usize::try_from(i) else { continue };
                            if b.shapes.len() <= u {
                                b.shapes.resize(u + 1, Shape::default());
                            }
                            b.shapes[u] = Shape {
                                cube: matches!(
                                    t.draw_type,
                                    proto::DrawType::CUBE | proto::DrawType::CUBE_WITH_MODEL
                                ),
                                solid: t.material == proto::BlockMaterial::SOLID,
                                hitbox: t.hitbox,
                                soft: t.gathering.as_ref().is_some_and(|g| g.soft.is_some()),
                            };
                            if let Some(n) = t.name {
                                blocks.insert(n, i);
                            }
                        }
                    }
                }
                UPDATE_BLOCK_HITBOXES => {
                    if let Ok((m, _)) = proto::UpdateBlockHitboxes::decode(payload, 0) {
                        for (i, hs) in m.block_base_hitboxes.into_iter().flatten() {
                            b.boxes.insert(
                                i,
                                hs.iter()
                                    .map(|h| [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z])
                                    .collect(),
                            );
                        }
                    }
                }
                UPDATE_SOUND_EVENTS => {
                    if let Ok((m, _)) = proto::UpdateSoundEvents::decode(payload, 0) {
                        for (i, s) in m.sound_events.into_iter().flatten() {
                            if let Some(n) = s.id {
                                sounds.insert(n, i);
                            }
                        }
                    }
                }
                UPDATE_FLUIDS => {
                    if let Ok((m, _)) = proto::UpdateFluids::decode(payload, 0) {
                        for (i, f) in m.fluids.into_iter().flatten() {
                            if let Some(k) = f.id {
                                b.by_key.insert(k.to_lowercase(), i);
                                let Ok(u) = usize::try_from(i) else { continue };
                                if b.kinds.len() <= u {
                                    b.kinds.resize(u + 1, None);
                                }
                                b.kinds[u] = Some(Kind {
                                    key: k,
                                    max_level: f.max_fluid_level.clamp(0, 15) as u8,
                                    light: f.light.as_ref().map_or([0; 3], |l| {
                                        [l.red as u8, l.green as u8, l.blue as u8]
                                    }),
                                    ..Kind::default()
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let fluid_id = |k: &str| b.by_key.get(&k.to_lowercase()).copied();
        let mut kinds = b.kinds.clone();
        for kind in kinds.iter_mut().flatten() {
            if defs.contains_key(&kind.key) {
                let light = kind.light;
                *kind = resolve(&kind.key, defs, kind.max_level, &fluid_id, &blocks, &sounds);
                kind.light = light;
            }
        }
        b.kinds = kinds;
        // `C fluid burnLevel burnChance block|- state|- sound|- block…`
        for line in fire.lines() {
            let mut w = line.split_whitespace();
            if w.next() != Some("C") {
                continue;
            }
            let (Some(f), Some(level), Some(chance), Some(block), Some(state), Some(sound)) =
                (w.next(), w.next(), w.next(), w.next(), w.next(), w.next())
            else {
                continue;
            };
            let Some(kind) = fluid_id(f)
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| b.kinds.get_mut(i)?.as_mut())
            else {
                continue;
            };
            let dash = |s: &str| (s != "-").then(|| s.to_owned());
            let block_id = |k: &str| {
                if k == "Empty" {
                    Some(0)
                } else {
                    blocks.get(k).copied()
                }
            };
            kind.burns.push(Burn {
                level: level.parse::<i64>().unwrap_or(1).clamp(0, 255) as u8,
                chance: chance.parse().unwrap_or(0.1),
                block: dash(block).and_then(|k| block_id(&k)),
                state: dash(state),
                sound: dash(sound).and_then(|k| sounds.get(&k).copied()),
                blocks: w.filter_map(|k| blocks.get(k).copied()).collect(),
            });
        }
        b
    }

    /// A book of these kinds only (by id), for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn of_kinds(kinds: Vec<Option<Kind>>) -> Book {
        let by_key = kinds
            .iter()
            .enumerate()
            .filter_map(|(i, k)| Some((k.as_ref()?.key.to_lowercase(), i as i32)))
            .collect();
        Book {
            kinds,
            by_key,
            ..Book::default()
        }
    }

    /// Red, green and blue a fluid gives off (spec 38).
    pub fn light(&self, id: i32) -> [u8; 3] {
        self.kind(id).map_or([0; 3], |k| k.light)
    }

    pub fn kind(&self, id: i32) -> Option<&Kind> {
        self.kinds.get(usize::try_from(id).ok()?)?.as_ref()
    }

    /// A fluid id by key (any case).
    pub fn id(&self, key: &str) -> Option<i32> {
        self.by_key.get(&key.to_lowercase()).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    fn shape(&self, block: i32) -> Shape {
        usize::try_from(block)
            .ok()
            .and_then(|i| self.shapes.get(i))
            .copied()
            .unwrap_or_default()
    }

    /// Drawn as a cube: fluids neither stay in it nor flow over it.
    pub fn is_solid(&self, block: i32) -> bool {
        self.shape(block).cube
    }

    /// A solid cube: a fluid placed in it is removed.
    pub fn is_fully_solid(&self, block: i32) -> bool {
        let s = self.shape(block);
        s.solid && s.cube
    }

    /// Whether a block stops fluid crossing its face towards (ox, oz), from
    /// its hitbox (a thin wall stops it on its full side only).
    pub fn blocks_fluid_from(&self, block: i32, rot: i32, ox: i32, oz: i32, filler: i32) -> bool {
        let s = self.shape(block);
        if !s.solid {
            return false;
        }
        if s.cube {
            return true;
        }
        let Some(base) = self.boxes.get(&s.hitbox) else {
            return true;
        };
        let unit = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let base: &[[f32; 6]] = if base.is_empty() { &[unit] } else { base };
        let protrudes = base.iter().any(|b| {
            b[0] < 0.0 || b[1] < 0.0 || b[2] < 0.0 || b[3] > 1.0 || b[4] > 1.0 || b[5] > 1.0
        });
        let boxes: Vec<[f64; 6]> = base.iter().map(|b| turn(b, rot)).collect();
        let mut bb = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
        for b in &boxes {
            for a in 0..3 {
                bb[a] = bb[a].min(b[a]);
                bb[a + 3] = bb[a + 3].max(b[a + 3]);
            }
        }
        if !protrudes && filler == 0 {
            let (w, h, d) = (bb[3] - bb[0], bb[4] - bb[1], bb[5] - bb[2]);
            if h <= 0.9 {
                return false;
            }
            if w < 0.6 && d > 0.9 {
                // A wall along z.
                return ox != 0 && if ox > 0 { bb[0] < 0.1 } else { bb[3] > 0.9 };
            }
            if w > 0.9 && d < 0.6 {
                // A wall along x.
                return oz != 0 && if oz > 0 { bb[2] < 0.1 } else { bb[5] > 0.9 };
            }
            if boxes.len() > 1 {
                let mut total = 0.0;
                for b in &boxes {
                    let (bw, bh, bd) = (b[3] - b[0], b[4] - b[1], b[5] - b[2]);
                    total += if ox > 0 && b[0] < 0.1 || ox < 0 && b[3] > 0.9 {
                        bh * bd
                    } else if oz > 0 && b[2] < 0.1 || oz < 0 && b[5] > 0.9 {
                        bh * bw
                    } else {
                        0.0
                    };
                }
                return total > 0.9;
            }
            let cover = if ox > 0 && bb[0] < 0.1 || ox < 0 && bb[3] > 0.9 {
                h * d
            } else if oz > 0 && bb[2] < 0.1 || oz < 0 && bb[5] > 0.9 {
                h * w
            } else {
                0.0
            };
            return cover > 0.9;
        }
        // A part of a bigger block: the boxes within this part's cell.
        let f = unpack_filler(filler);
        let mut most: f64 = 0.0;
        for b in &boxes {
            let lo = |a: usize| b[a].max(f[a] as f64);
            let hi = |a: usize| b[a + 3].min(f[a] as f64 + 1.0);
            let (w, h, d) = (hi(0) - lo(0), hi(1) - lo(1), hi(2) - lo(2));
            if w <= 0.0 || h <= 0.0 || d <= 0.0 {
                continue;
            }
            let cover = if ox != 0 {
                h * d
            } else if oz != 0 {
                h * w
            } else {
                0.0
            };
            most = most.max(cover);
        }
        most > 0.9
    }
}

/// A hitbox box turned by a rotation index (about the cell's centre).
fn turn(b: &[f32; 6], rot: i32) -> [f64; 6] {
    let (yaw, pitch, roll) = crate::support::rotation(rot);
    let mut out = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
    for corner in 0..8 {
        let p = [
            if corner & 1 == 0 { b[0] } else { b[3] },
            if corner & 2 == 0 { b[1] } else { b[4] },
            if corner & 4 == 0 { b[2] } else { b[5] },
        ];
        let q = crate::support::rotate_f([p[0] - 0.5, p[1] - 0.5, p[2] - 0.5], yaw, pitch, roll);
        for a in 0..3 {
            out[a] = out[a].min((q[a] + 0.5) as f64);
            out[a + 3] = out[a + 3].max((q[a] + 0.5) as f64);
        }
    }
    out
}

/// A packed part offset (5 bits each: x, z, y) as x, y, z.
fn unpack_filler(v: i32) -> [i32; 3] {
    let sign = |n: i32| if n & 16 != 0 { n | -32 } else { n };
    [sign(v & 31), sign(v >> 10 & 31), sign(v >> 5 & 31)]
}

/// A fluid definition's field, following `Parent` (`Ticker` fields are
/// looked up inside each definition's `Ticker`).
fn inherited<'a>(
    key: &str,
    defs: &'a HashMap<String, Value>,
    get: impl Fn(&'a Value) -> Option<&'a Value>,
) -> Option<&'a Value> {
    let mut k = key.to_owned();
    for _ in 0..32 {
        let d = defs.get(&k)?;
        if let Some(v) = get(d) {
            return Some(v);
        }
        k = d.get("Parent")?.as_str()?.to_owned();
    }
    None
}

fn resolve(
    key: &str,
    defs: &HashMap<String, Value>,
    max_level: u8,
    fluid_id: &dyn Fn(&str) -> Option<i32>,
    blocks: &HashMap<String, i32>,
    sounds: &HashMap<String, i32>,
) -> Kind {
    let t = |f: &'static str| inherited(key, defs, move |d| d.get("Ticker")?.get(f));
    let ticker = match t("Type").and_then(Value::as_str) {
        None | Some("Default") => Ticker::Default,
        Some("Finite") => Ticker::Finite,
        Some("Fire") => Ticker::Fire,
        Some(_) => Ticker::Other,
    };
    let mut collisions = Vec::new();
    if let Some(m) = t("Collisions").and_then(Value::as_object) {
        for (other, c) in m {
            let Some(other) = fluid_id(other) else {
                continue;
            };
            collisions.push((
                other,
                Collision {
                    block: c
                        .get("BlockToPlace")
                        .and_then(Value::as_str)
                        .and_then(|b| blocks.get(b).copied()),
                    sound: c
                        .get("SoundEvent")
                        .and_then(Value::as_str)
                        .and_then(|s| sounds.get(s).copied()),
                    place_fluid: c
                        .get("PlaceFluid")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                },
            ));
        }
    }
    Kind {
        key: key.to_owned(),
        max_level,
        ticker,
        flow_rate: t("FlowRate").and_then(Value::as_f64).unwrap_or(0.5) as f32,
        can_demote: t("CanDemote").and_then(Value::as_bool).unwrap_or(true),
        supported_by: t("SupportedBy").and_then(Value::as_str).and_then(fluid_id),
        spread: t("SpreadFluid").and_then(Value::as_str).and_then(fluid_id),
        collisions,
        burns: Vec::new(),
        light: [0; 3],
    }
}

/// The fluid definitions of `Assets.zip` (key → JSON).
pub fn read_defs(zip: &std::path::Path) -> anyhow::Result<HashMap<String, Value>> {
    use std::io::Read;
    const DIR: &str = "Server/Item/Block/Fluids/";
    let file = std::fs::File::open(zip)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
    let mut defs = HashMap::new();
    // The names from the central directory (no reading); only the fluids'
    // files are opened (opening every entry reads each one's header: tens
    // of seconds on a phone).
    let wanted: Vec<String> = zip
        .file_names()
        .filter(|n| {
            n.strip_prefix(DIR)
                .and_then(|n| n.strip_suffix(".json"))
                .is_some_and(|n| !n.contains('/'))
        })
        .map(str::to_owned)
        .collect();
    for full in wanted {
        let name = full[DIR.len()..full.len() - ".json".len()].to_owned();
        let mut e = zip.by_name(&full)?;
        let mut data = Vec::new();
        e.read_to_end(&mut data)?;
        defs.insert(name, crate::worldgen::load::parse_lenient(&data)?);
    }
    Ok(defs)
}

/// Where fluid cells are read and written. `None` from a read: the cell's
/// column (or section) is not loaded.
pub trait Cells {
    /// Block id, rotation index and filler.
    fn block(&self, x: i32, y: i32, z: i32) -> Option<(i32, i32, i32)>;
    /// Fluid id and level.
    fn fluid(&self, x: i32, y: i32, z: i32) -> Option<(i32, u8)>;
    /// Sets a cell's fluid (a level of 0 or fluid 0 empties it); whether it
    /// changed.
    fn set_fluid(&mut self, x: i32, y: i32, z: i32, id: i32, level: u8) -> bool;
    /// Marks a cell to be looked at.
    fn mark(&mut self, x: i32, y: i32, z: i32);
    /// Puts a block (a fluid collision's).
    fn set_block(&mut self, x: i32, y: i32, z: i32, id: i32);
    /// Plays a sound at a block.
    fn sound(&mut self, _index: i32, _x: i32, _y: i32, _z: i32) {}
    /// A number in 0..1 for a fire's burn chance.
    fn chance(&mut self) -> f32 {
        0.0
    }
    /// A fire burns the block of a cell: `block` goes in (keeping the old
    /// one's rotation), unless only a state is given with `Empty`; then
    /// the old block's `state` (when it has one).
    fn burn(&mut self, x: i32, y: i32, z: i32, block: Option<i32>, state: Option<&str>) {
        if let Some(b) = block
            && (state.is_none() || b != 0)
        {
            self.set_block(x, y, z, b);
        }
    }
}

/// The stagger of a cell's looks: the official server's position hash.
pub fn cell_hash(x: i32, y: i32, z: i32) -> i64 {
    position_hash(x, y, z, TURN_KEY)
}

/// The official server's hash of a position mixed with a constant.
fn position_hash(x: i32, y: i32, z: i32, key: i64) -> i64 {
    fn h(v: i64) -> i64 {
        let v = ((v as u64 >> 30) as i64 ^ v).wrapping_mul(-4658895280553007687);
        let v = ((v as u64 >> 27) as i64 ^ v).wrapping_mul(-7723592293110705685);
        (v as u64 >> 31) as i64 ^ v
    }
    let (l1, l2, l3, l4) = (x as i64, y as i64, z as i64, key);
    let a = ((h(l1) as u64 >> 30) as i64 ^ l1).wrapping_mul(-4658895280553007687);
    let a = ((h(l2) as u64 >> 27) as i64 ^ a).wrapping_mul(-7723592293110705685);
    let a = ((h(l3) as u64 >> 30) as i64 ^ a).wrapping_mul(-6389720478792763523);
    h((h(l4) as u64 >> 31) as i64 ^ a)
}

/// Marks the 3×3×3 around a cell.
fn mark_around(c: &mut dyn Cells, x: i32, y: i32, z: i32) {
    for dy in -1..=1 {
        for dz in -1..=1 {
            for dx in -1..=1 {
                c.mark(x + dx, y + dy, z + dz);
            }
        }
    }
}

/// Ticks from `tick` until a cell's next turn (0: this tick).
pub fn turn_in(kind: &Kind, tick: u64, x: i32, y: i32, z: i32) -> u64 {
    let n = kind.rate_ticks();
    (-(cell_hash(x, y, z).wrapping_add(tick as i64) % n)).rem_euclid(n) as u64
}

/// One tick's look at a marked cell: a fluid in a solid cube goes at
/// once; otherwise the cell is processed on its turn and waits until then.
pub fn tick(book: &Book, c: &mut dyn Cells, tick: u64, x: i32, y: i32, z: i32) -> Strategy {
    let Some((id, _)) = c.fluid(x, y, z) else {
        return Strategy::Ignored;
    };
    if id == 0 || book.disabled.contains(&id) {
        return Strategy::Ignored;
    }
    let Some(kind) = book.kind(id) else {
        return Strategy::Ignored;
    };
    if kind.ticker == Ticker::Other {
        return Strategy::Ignored;
    }
    let block = c.block(x, y, z).map_or(0, |b| b.0);
    // Fire stays in a solid block (it burns it).
    if kind.ticker != Ticker::Fire && book.is_fully_solid(block) {
        c.set_fluid(x, y, z, 0, 0);
        mark_around(c, x, y, z);
        return Strategy::Sleep;
    }
    let turn = cell_hash(x, y, z).wrapping_add(tick as i64) % kind.rate_ticks();
    if turn != 0 {
        return Strategy::Continue;
    }
    process(book, c, tick, x, y, z)
}

enum Alive {
    Fed,
    Demote,
    Wait,
}

/// Processes a fluid cell now: it spreads, or dries up a level. `tick`
/// orders a finite fluid's sides.
pub fn process(book: &Book, c: &mut dyn Cells, tick: u64, x: i32, y: i32, z: i32) -> Strategy {
    let Some((id, level)) = c.fluid(x, y, z) else {
        return Strategy::Wait;
    };
    let Some(kind) = book.kind(id) else {
        return Strategy::Ignored;
    };
    // Finite fluids and fire never dry up.
    match kind.ticker {
        Ticker::Finite => return finite(book, c, kind, id, level, tick, x, y, z),
        Ticker::Fire => return fire(c, kind, id, level, x, y, z),
        Ticker::Other => return Strategy::Ignored,
        Ticker::Default => {}
    }
    match alive(book, c, kind, id, level, x, y, z) {
        Alive::Fed => spread(book, c, kind, id, level, x, y, z),
        Alive::Demote => {
            if level == 1 {
                c.set_fluid(x, y, z, 0, 0);
            } else {
                let l = if level == 0 { kind.max_level } else { level };
                c.set_fluid(x, y, z, id, l.saturating_sub(1));
            }
            mark_around(c, x, y, z);
            Strategy::Sleep
        }
        Alive::Wait => Strategy::Wait,
    }
}

#[allow(clippy::too_many_arguments)]
fn alive(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    level: u8,
    x: i32,
    y: i32,
    z: i32,
) -> Alive {
    if !kind.can_demote {
        return Alive::Fed;
    }
    let support = kind.supported_by;
    let Some((above, _)) = c.fluid(x, y + 1, z) else {
        return Alive::Wait;
    };
    if above == id || Some(above) == support {
        return Alive::Fed;
    }
    let (this, this_rot, this_filler) = c.block(x, y, z).unwrap_or((0, 0, 0));
    let mut unloaded = false;
    for (ox, oz) in SIDES {
        let (bx, bz) = (x + ox, z + oz);
        let (Some((other, other_level)), Some((b, rot, filler))) =
            (c.fluid(bx, y, bz), c.block(bx, y, bz))
        else {
            unloaded = true;
            continue;
        };
        let open = || {
            !book.blocks_fluid_from(b, rot, ox, oz, filler)
                && !book.blocks_fluid_from(this, this_rot, -ox, -oz, this_filler)
        };
        if support.is_some() && Some(other) == support {
            if open() {
                return Alive::Fed;
            }
        } else if other != 0 && other == id && other_level > level && open() {
            return Alive::Fed;
        }
    }
    if unloaded { Alive::Wait } else { Alive::Demote }
}

#[allow(clippy::too_many_arguments)]
fn spread(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    level: u8,
    x: i32,
    y: i32,
    z: i32,
) -> Strategy {
    let (Some((below, below_level)), Some((below_block, _, _))) =
        (c.fluid(x, y - 1, z), c.block(x, y - 1, z))
    else {
        return Strategy::Wait;
    };
    let spread_id = kind.spread.unwrap_or(id);
    let max_of = |f: i32| book.kind(f).map_or(8, |k| k.max_level);
    if book.is_solid(below_block) || below != 0 && below != spread_id && below == id {
        // On the ground (or on itself): sideways.
        if below != 0 && below == spread_id {
            return Strategy::Sleep;
        }
        if level == 1 && kind.max_level != 1 {
            return Strategy::Sleep;
        }
        let offsets = spread_offsets(book, c, kind, id, x, y, z, &SIDES, MAX_DROP);
        if offsets == NO_CHUNK {
            return Strategy::Wait;
        }
        let child = if spread_id != id {
            max_of(spread_id) as i32 - 1
        } else {
            level as i32 - 1
        };
        let (src, src_rot, src_filler) = c.block(x, y, z).unwrap_or((0, 0, 0));
        for (i, (ox, oz)) in SIDES.into_iter().enumerate() {
            if offsets != 0 && offsets & (1 << i) == 0 {
                continue;
            }
            if book.blocks_fluid_from(src, src_rot, -ox, -oz, src_filler) {
                continue;
            }
            let (bx, bz) = (x + ox, z + oz);
            let (Some((other, other_level)), Some((b, rot, filler))) =
                (c.fluid(bx, y, bz), c.block(bx, y, bz))
            else {
                return Strategy::Wait;
            };
            if book.blocks_fluid_from(b, rot, ox, oz, filler) {
                continue;
            }
            if other != 0 && other != spread_id {
                match kind.collision(other) {
                    None => continue,
                    Some(cfg) => {
                        if collide(book, c, cfg, bx, y, bz) {
                            continue;
                        }
                    }
                }
            }
            if other != spread_id || (other_level as i32) < child {
                if child <= 0 {
                    c.set_fluid(bx, y, bz, 0, 0);
                } else {
                    c.set_fluid(bx, y, bz, spread_id, child as u8);
                    c.mark(bx, y, bz);
                }
            }
        }
        return Strategy::Sleep;
    }
    // Over a drop: down.
    if let Some(cfg) = kind.collision(below)
        && !collide(book, c, cfg, x, y - 1, z)
    {
        return Strategy::Continue;
    }
    if (below == 0 && !book.is_solid(below_block)
        || below == spread_id && below_level < max_of(below))
        && c.set_fluid(x, y - 1, z, spread_id, max_of(spread_id))
    {
        c.mark(x, y - 1, z);
    }
    Strategy::Sleep
}

/// A fluid meets another at (x, y, z): the collision's block (where the
/// cell is empty or soft) and sound. Whether the fluid stays out.
fn collide(book: &Book, c: &mut dyn Cells, cfg: &Collision, x: i32, y: i32, z: i32) -> bool {
    if let Some(b) = cfg.block {
        let here = c.block(x, y, z).map_or(0, |b| b.0);
        if here == 0 || book.shape(here).soft {
            c.set_block(x, y, z, b);
            mark_around(c, x, y, z);
            c.set_fluid(x, y, z, 0, 0);
        }
    }
    if let Some(s) = cfg.sound {
        c.sound(s, x, y, z);
    }
    !cfg.place_fluid
}

/// Which of `sides` a fluid spreads to: those with the nearest drop
/// closer than `reach` (bits in `sides` order), 0 when none has one, or
/// [`NO_CHUNK`].
#[allow(clippy::too_many_arguments)]
fn spread_offsets(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    x: i32,
    y: i32,
    z: i32,
    sides: &[(i32, i32); 4],
    reach: i32,
) -> i32 {
    let mut shortest = NO_PATH;
    let mut offsets = 0;
    for (i, &(ox, oz)) in sides.iter().enumerate() {
        let d = distance_to_drop(book, c, kind, id, x, y, z, ox, oz, reach);
        if d == NO_CHUNK {
            return NO_CHUNK;
        }
        if d < shortest {
            offsets = 0;
            shortest = d;
        }
        if d <= shortest && d != NO_PATH {
            offsets |= 1 << i;
        }
    }
    offsets
}

#[allow(clippy::too_many_arguments)]
fn distance_to_drop(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    x: i32,
    y: i32,
    z: i32,
    ox: i32,
    oz: i32,
    reach: i32,
) -> i32 {
    let support = kind.supported_by;
    // The official walk reads the row below from the starting column's
    // section when the row below is in another section and the walk has
    // left the starting chunk: the cell at the same place within it.
    let below_elsewhere = (y - 1).div_euclid(32) != y.div_euclid(32);
    for i in 1..reach {
        let (bx, bz) = (x + ox * i, z + oz * i);
        let moved = bx.div_euclid(32) != x.div_euclid(32) || bz.div_euclid(32) != z.div_euclid(32);
        let (ux, uz) = if below_elsewhere && moved {
            (
                x.div_euclid(32) * 32 + bx.rem_euclid(32),
                z.div_euclid(32) * 32 + bz.rem_euclid(32),
            )
        } else {
            (bx, bz)
        };
        let (Some((other, _)), Some((b, _, _)), Some((under, _, _))) = (
            c.fluid(bx, y, bz),
            c.block(bx, y, bz),
            c.block(ux, y - 1, uz),
        ) else {
            return NO_CHUNK;
        };
        if other != 0 && (other != id || Some(other) == support || support.is_none())
            || other == 0 && book.is_solid(b)
        {
            break;
        }
        if !book.is_solid(under) {
            return i;
        }
    }
    NO_PATH
}

// ---------------------------------------------------------------------
// Finite fluids

/// A finite fluid's side orders: 16 pairs (sides, then diagonals), each
/// shuffled from the one before with `java.util.Random(51966)` as the
/// official server shuffles them when it starts. The last pair leaves
/// [`SIDES`] in its first order, so the other fluids keep theirs.
fn finite_orders() -> &'static [[[(i32, i32); 4]; 2]; 16] {
    static ORDERS: OnceLock<[[[(i32, i32); 4]; 2]; 16]> = OnceLock::new();
    ORDERS.get_or_init(|| {
        let mut rng = crate::spawning::JavaRandom::new(51966);
        let mut lists = [SIDES, DIAGONALS];
        let mut out = [[[(0, 0); 4]; 2]; 16];
        for pair in &mut out {
            for (k, list) in lists.iter_mut().enumerate() {
                // `Collections.shuffle` on a short list.
                for i in (2..=4).rev() {
                    let j = rng.next_int(i as i32) as usize;
                    list.swap(i - 1, j);
                }
                pair[k] = *list;
            }
        }
        out
    })
}

/// The highest cell of a finite fluid's column above (x, y, z): up while
/// the cell is full and the one above holds the same fluid.
fn top_of(c: &dyn Cells, kind: &Kind, id: i32, x: i32, y: i32, z: i32) -> i32 {
    let mut top = y;
    loop {
        match (c.fluid(x, top, z), c.fluid(x, top + 1, z)) {
            (Some((_, l)), Some((above, _))) if l == kind.max_level && above == id => top += 1,
            _ => return top,
        }
    }
}

/// A finite fluid's turn: it falls into the cell below as far as that
/// has room (taking the levels from the top of its column), or else gives
/// a level to each neighbour lower than itself by two or more (sides
/// first, then diagonals), and loses as many from the top of its column.
#[allow(clippy::too_many_arguments)]
fn finite(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    level: u8,
    tick: u64,
    x: i32,
    y: i32,
    z: i32,
) -> Strategy {
    let (Some((below, below_level)), Some((below_block, _, _))) =
        (c.fluid(x, y - 1, z), c.block(x, y - 1, z))
    else {
        return Strategy::Wait;
    };
    if (below == id || below == 0) && !book.is_solid(below_block) {
        let top = top_of(c, kind, id, x, y, z);
        let top_level = c.fluid(x, top, z).map_or(0, |f| f.1) as i32;
        let moved = top_level.min(kind.max_level as i32 - below_level as i32);
        if moved > 0 {
            let filled = if below == 0 {
                moved
            } else {
                below_level as i32 + moved
            };
            c.set_fluid(x, y - 1, z, id, filled as u8);
            mark_around(c, x, y - 1, z);
            let changed = c.set_fluid(x, top, z, id, (top_level - moved) as u8);
            mark_around(c, x, top, z);
            if changed {
                return Strategy::Continue;
            }
        }
    }
    finite_sideways(book, c, kind, id, level, tick, x, y, z)
}

#[allow(clippy::too_many_arguments)]
fn finite_sideways(
    book: &Book,
    c: &mut dyn Cells,
    kind: &Kind,
    id: i32,
    level: u8,
    tick: u64,
    x: i32,
    y: i32,
    z: i32,
) -> Strategy {
    if level == 1 {
        return Strategy::Sleep;
    }
    let pick = position_hash(x, y, z, FINITE_KEY)
        .wrapping_add(tick as i64)
        .rem_euclid(16) as usize;
    let mut left = level as i32;
    for sides in &finite_orders()[pick] {
        // A side not loaded reads as a bit mask too ([`NO_CHUNK`]: every
        // side but the first), as on the official server.
        let offsets = spread_offsets(book, c, kind, id, x, y, z, sides, FINITE_DROP);
        let downhill = offsets != 0;
        for (i, &(ox, oz)) in sides.iter().enumerate() {
            if left == 1 {
                break;
            }
            if downhill && offsets & (1 << i) == 0 {
                continue;
            }
            match finite_to(book, c, id, level, x, y, z, ox, oz) {
                Some(true) => left -= 1,
                Some(false) => return Strategy::Wait,
                None => {}
            }
        }
        if downhill {
            break;
        }
    }
    if left == level as i32 {
        return Strategy::Sleep;
    }
    if drain_top(c, kind, id, x, y, z, level as i32 - left) {
        Strategy::Continue
    } else {
        Strategy::Wait
    }
}

/// One level to the neighbour at (ox, oz): `Some(true)` given,
/// `Some(false)` its column is not loaded, `None` not given.
#[allow(clippy::too_many_arguments)]
fn finite_to(
    book: &Book,
    c: &mut dyn Cells,
    id: i32,
    level: u8,
    x: i32,
    y: i32,
    z: i32,
    ox: i32,
    oz: i32,
) -> Option<bool> {
    if ox != 0 && oz != 0 {
        // A diagonal passes unless both cells beside it are solid. The
        // official server finds a beside cell of another section by its
        // block coordinates taken as a section's, which finds none: a
        // diagonal past a section's edge never passes.
        let section = |bx: i32, bz: i32| (bx.div_euclid(32), bz.div_euclid(32));
        if section(x + ox, z) != section(x, z) || section(x, z + oz) != section(x, z) {
            return None;
        }
        let a = c.block(x + ox, y, z).map_or(0, |b| b.0);
        let b = c.block(x, y, z + oz).map_or(0, |b| b.0);
        if a != 0 && b != 0 && book.is_solid(a) && book.is_solid(b) {
            return None;
        }
    }
    let (bx, bz) = (x + ox, z + oz);
    let (Some((other, other_level)), Some((block, _, _))) =
        (c.fluid(bx, y, bz), c.block(bx, y, bz))
    else {
        return Some(false);
    };
    if book.is_solid(block) {
        return None;
    }
    if other == 0 || other == id && (other_level as i32) < level as i32 - 1 {
        let to = if other == id { other_level + 1 } else { 1 };
        if c.set_fluid(bx, y, bz, id, to) {
            mark_around(c, bx, y, bz);
            return Some(true);
        }
    }
    None
}

/// Takes `levels` from the top of a finite fluid's column; false when a
/// cell could not be changed (or read).
fn drain_top(c: &mut dyn Cells, kind: &Kind, id: i32, x: i32, y: i32, z: i32, levels: i32) -> bool {
    let top = top_of(c, kind, id, x, y, z);
    let Some((_, top_level)) = c.fluid(x, top, z) else {
        return false;
    };
    let top_level = top_level as i32;
    if top_level >= levels {
        mark_around(c, x, top, z);
        return c.set_fluid(x, top, z, id, (top_level - levels) as u8);
    }
    // More than the top cell holds: down the column. A cell left with
    // levels keeps them all (as on the official server).
    let (mut at, mut levels, mut changed) = (top, levels, true);
    while levels > 0 {
        let Some((_, l)) = c.fluid(x, at, z) else {
            return false;
        };
        let taken = (l as i32).min(levels);
        if taken == l as i32 {
            changed &= c.set_fluid(x, at, z, 0, 0);
        } else {
            changed &= c.set_fluid(x, at, z, id, l);
            mark_around(c, x, at, z);
        }
        levels -= taken;
        at -= 1;
    }
    changed
}

// ---------------------------------------------------------------------
// Fire

/// A fire's turn: it grows a level (to its full level), lights every
/// flammable empty cell beside, above and below it (at level 1, marked),
/// then goes when its own block is not flammable, or may burn it.
#[allow(clippy::too_many_arguments)]
fn fire(c: &mut dyn Cells, kind: &Kind, id: i32, level: u8, x: i32, y: i32, z: i32) -> Strategy {
    let spread = kind.spread.unwrap_or(id);
    let here = c.block(x, y, z).map_or(0, |b| b.0);
    let mut level = level;
    if level < kind.max_level {
        level += 1;
        c.set_fluid(x, y, z, id, level);
    }
    for (ox, oy, oz) in FIRE_SIDES {
        let (bx, by, bz) = (x + ox, y + oy, z + oz);
        match (c.fluid(bx, by, bz), c.block(bx, by, bz)) {
            (Some((0, _)), Some((b, _, _))) => {
                if kind.burn(b).is_some() {
                    c.set_fluid(bx, by, bz, spread, 1);
                    c.mark(bx, by, bz);
                }
            }
            (Some(_), Some(_)) => {}
            // Above the top or below the bottom of the world: nothing.
            _ if oy != 0 => {}
            _ => return Strategy::Wait,
        }
    }
    let Some(burn) = kind.burn(here) else {
        c.set_fluid(x, y, z, 0, 0);
        return Strategy::Sleep;
    };
    if level < burn.level || c.chance() >= burn.chance {
        return Strategy::Continue;
    }
    if burn.block.is_some() || burn.state.is_some() {
        c.burn(x, y, z, burn.block, burn.state.as_deref());
        mark_around(c, x, y, z);
    }
    if let Some(s) = burn.sound {
        c.sound(s, x, y, z);
    }
    c.set_fluid(x, y, z, 0, 0);
    Strategy::Sleep
}

// ---------------------------------------------------------------------
// Settling new terrain

/// One column being made: its sections' blocks and fluids, for the
/// settling pass. Cells outside it read as not loaded.
pub struct Column<'a> {
    pub cx: i32,
    pub cz: i32,
    pub blocks: &'a mut [crate::chunk::Section],
    /// Fluid ids and levels per section.
    pub fluids: &'a mut [(Vec<i32>, Vec<u8>)],
    /// Marked cells per section, for the next round.
    marks: Vec<BTreeSet<usize>>,
}

impl Column<'_> {
    fn at(&self, x: i32, y: i32, z: i32) -> Option<(usize, usize)> {
        if x.div_euclid(32) != self.cx || z.div_euclid(32) != self.cz || y < 0 {
            return None;
        }
        let cy = (y / 32) as usize;
        if cy >= self.blocks.len() {
            return None;
        }
        Some((
            cy,
            crate::chunk::index(
                x.rem_euclid(32) as usize,
                (y % 32) as usize,
                z.rem_euclid(32) as usize,
            ),
        ))
    }
}

impl Cells for Column<'_> {
    fn block(&self, x: i32, y: i32, z: i32) -> Option<(i32, i32, i32)> {
        let (cy, i) = self.at(x, y, z)?;
        let s = &self.blocks[cy];
        Some((s.blocks[i], s.rotations[i], s.fillers[i]))
    }
    fn fluid(&self, x: i32, y: i32, z: i32) -> Option<(i32, u8)> {
        let (cy, i) = self.at(x, y, z)?;
        let f = &self.fluids[cy];
        Some((f.0[i], f.1[i]))
    }
    fn set_fluid(&mut self, x: i32, y: i32, z: i32, id: i32, level: u8) -> bool {
        let Some((cy, i)) = self.at(x, y, z) else {
            return false;
        };
        let (id, level) = normal(id, level);
        let f = &mut self.fluids[cy];
        let changed = f.0[i] != id || f.1[i] != level;
        f.0[i] = id;
        f.1[i] = level;
        changed
    }
    fn mark(&mut self, x: i32, y: i32, z: i32) {
        if let Some((cy, i)) = self.at(x, y, z) {
            self.marks[cy].insert(i);
        }
    }
    fn set_block(&mut self, x: i32, y: i32, z: i32, id: i32) {
        if let Some((cy, i)) = self.at(x, y, z) {
            let s = &mut self.blocks[cy];
            s.blocks[i] = id;
            s.rotations[i] = 0;
            s.fillers[i] = 0;
        }
    }
}

/// A fluid id and level as a cell keeps them: a level of 0 empties it,
/// an empty cell has level 0, levels keep 4 bits.
pub fn normal(id: i32, level: u8) -> (i32, u8) {
    let level = level & 15;
    if level == 0 || id == 0 {
        (0, 0)
    } else {
        (id, level)
    }
}

/// Settles the fluids of a newly made column as the official server does
/// before it is first used: fluids in cubes go, the fluids that can move
/// are marked, then up to 100 rounds process the marked cells (within the
/// column only). Returns the cells left marked per section (they flow on
/// once the world has the columns around).
pub fn settle_column(
    book: &Book,
    cx: i32,
    cz: i32,
    blocks: &mut [crate::chunk::Section],
    fluids: &mut [(Vec<i32>, Vec<u8>)],
) -> Vec<Vec<u16>> {
    let n = blocks.len().min(fluids.len());
    let mut col = Column {
        cx,
        cz,
        blocks: &mut blocks[..n],
        fluids: &mut fluids[..n],
        marks: vec![BTreeSet::new(); n],
    };
    for cy in 0..n {
        if col.fluids[cy].0.iter().all(|&f| f == 0) {
            continue;
        }
        discover(book, &mut col, cy);
    }
    let mut waiting = vec![BTreeSet::new(); n];
    let mut round = 0u64;
    while col.marks.iter().any(|m| !m.is_empty()) && round <= SETTLE_ROUNDS {
        let now: Vec<BTreeSet<usize>> = col.marks.iter_mut().map(std::mem::take).collect();
        for (cy, cells) in now.into_iter().enumerate() {
            for i in cells {
                let (x, y, z) = (
                    cx * 32 + (i & 31) as i32,
                    cy as i32 * 32 + (i >> 10) as i32,
                    cz * 32 + ((i >> 5) & 31) as i32,
                );
                if col.fluids[cy].0[i] == 0 {
                    continue;
                }
                match process(book, &mut col, round, x, y, z) {
                    Strategy::Continue => {
                        col.marks[cy].insert(i);
                    }
                    Strategy::Wait => {
                        waiting[cy].insert(i);
                    }
                    _ => {}
                }
            }
        }
        round += 1;
    }
    col.marks
        .into_iter()
        .zip(waiting)
        .map(|(m, w)| m.union(&w).map(|&i| i as u16).collect())
        .collect()
}

/// Marks the fluids of a new section that can move: flowing fluids, and
/// sources with room beside or below (or on the column's edge). Fluids in
/// cubes and unknown fluids go.
fn discover(book: &Book, col: &mut Column, cy: usize) {
    for i in 0..crate::chunk::VOLUME {
        let id = col.fluids[cy].0[i];
        if id == 0 {
            continue;
        }
        let Some(kind) = book.kind(id) else {
            col.fluids[cy].0[i] = 0;
            col.fluids[cy].1[i] = 0;
            continue;
        };
        if book.is_solid(col.blocks[cy].blocks[i]) {
            col.fluids[cy].0[i] = 0;
            col.fluids[cy].1[i] = 0;
            continue;
        }
        if !kind.can_demote {
            let (lx, ly, lz) = ((i & 31) as i32, (i >> 10) as i32, ((i >> 5) & 31) as i32);
            let open = |c: &Column, x: i32, y: i32, z: i32, cy: usize| {
                let j = crate::chunk::index(x as usize, y as usize, z as usize);
                c.fluids[cy].0[j] != id && !book.is_solid(c.blocks[cy].blocks[j])
            };
            let mut can = lx == 0
                || lx == 31
                || lz == 0
                || lz == 31
                || open(col, lx - 1, ly, lz, cy)
                || open(col, lx + 1, ly, lz, cy)
                || open(col, lx, ly, lz - 1, cy)
                || open(col, lx, ly, lz + 1, cy);
            if !can {
                if ly > 0 {
                    can = open(col, lx, ly - 1, lz, cy);
                } else if cy > 0 {
                    can = open(col, lx, 31, lz, cy - 1);
                }
                // The bottom of the world holds fluids up.
            }
            if !can {
                continue;
            }
        }
        col.marks[cy].insert(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: i32 = 1;
    const FENCE: i32 = 2;
    const COBBLE: i32 = 3;
    const WATER_SOURCE: i32 = 1;
    const WATER: i32 = 2;
    const LAVA_SOURCE: i32 = 3;
    const LAVA: i32 = 4;
    const WATER_FINITE: i32 = 5;
    const FIRE: i32 = 6;
    const WOOD: i32 = 4;
    const ASH: i32 = 5;

    /// Water and lava as the game's assets define them; stone, a thin
    /// fence along x and cobble.
    fn book() -> Book {
        let coll = |f: i32, b: i32| {
            (
                f,
                Collision {
                    block: Some(b),
                    sound: Some(9),
                    place_fluid: false,
                },
            )
        };
        let water_source = Kind {
            key: "Water_Source".into(),
            max_level: 1,
            can_demote: false,
            spread: Some(WATER),
            collisions: vec![coll(LAVA, COBBLE), coll(LAVA_SOURCE, COBBLE)],
            ..Kind::default()
        };
        let water = Kind {
            key: "Water".into(),
            max_level: 8,
            can_demote: true,
            supported_by: Some(WATER_SOURCE),
            ..water_source.clone()
        };
        let lava_source = Kind {
            key: "Lava_Source".into(),
            max_level: 1,
            can_demote: false,
            flow_rate: 2.0,
            spread: Some(LAVA),
            collisions: vec![coll(WATER, COBBLE), coll(WATER_SOURCE, STONE)],
            ..Kind::default()
        };
        let lava = Kind {
            key: "Lava".into(),
            max_level: 8,
            can_demote: true,
            supported_by: Some(LAVA_SOURCE),
            ..lava_source.clone()
        };
        let water_finite = Kind {
            key: "Water_Finite".into(),
            ticker: Ticker::Finite,
            ..water.clone()
        };
        // Wood burns from level 2 into ash; leaves at once into nothing.
        let fire = Kind {
            key: "Fire".into(),
            max_level: 4,
            ticker: Ticker::Fire,
            flow_rate: 1.0,
            burns: vec![Burn {
                level: 2,
                chance: 1.0,
                block: Some(ASH),
                state: None,
                sound: Some(7),
                blocks: [WOOD].into(),
            }],
            ..Kind::default()
        };
        let mut b = Book {
            kinds: vec![
                None,
                Some(water_source),
                Some(water),
                Some(lava_source),
                Some(lava),
                Some(water_finite),
                Some(fire),
            ],
            ..Book::default()
        };
        for (i, k) in b.kinds.iter().enumerate() {
            if let Some(k) = k {
                b.by_key.insert(k.key.to_lowercase(), i as i32);
            }
        }
        let cube = Shape {
            cube: true,
            solid: true,
            hitbox: 0,
            soft: false,
        };
        b.shapes = vec![
            Shape::default(),
            cube,
            Shape {
                cube: false,
                solid: true,
                hitbox: 5,
                soft: false,
            },
            cube,
            cube,
            cube,
        ];
        b.boxes.insert(5, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 0.2]]);
        b
    }

    /// A small world: stone floor at y = 0 over x, z in -20..36; nothing is
    /// loaded outside it.
    #[derive(Default)]
    struct W {
        blocks: HashMap<(i32, i32, i32), i32>,
        fluids: HashMap<(i32, i32, i32), (i32, u8)>,
        marks: BTreeSet<(i32, i32, i32)>,
        sounds: Vec<(i32, i32, i32, i32)>,
    }

    impl W {
        fn floor() -> W {
            let mut w = W::default();
            for x in -20..36 {
                for z in -20..36 {
                    w.blocks.insert((x, 0, z), STONE);
                }
            }
            w
        }
        fn inside(x: i32, y: i32, z: i32) -> bool {
            (-20..36).contains(&x) && (-20..36).contains(&z) && (0..8).contains(&y)
        }
        /// Runs ticks until nothing is marked (or `max` ticks).
        fn run(&mut self, book: &Book, from: u64, max: u64) -> u64 {
            let mut t = from;
            while !self.marks.is_empty() && t < from + max {
                let now = std::mem::take(&mut self.marks);
                for (x, y, z) in now {
                    if tick(book, self, t, x, y, z) == Strategy::Continue {
                        self.marks.insert((x, y, z));
                    }
                }
                t += 1;
            }
            t
        }
        fn at(&self, x: i32, y: i32, z: i32) -> (i32, u8) {
            self.fluids.get(&(x, y, z)).copied().unwrap_or((0, 0))
        }
    }

    impl Cells for W {
        fn block(&self, x: i32, y: i32, z: i32) -> Option<(i32, i32, i32)> {
            W::inside(x, y, z).then(|| (self.blocks.get(&(x, y, z)).copied().unwrap_or(0), 0, 0))
        }
        fn fluid(&self, x: i32, y: i32, z: i32) -> Option<(i32, u8)> {
            W::inside(x, y, z).then(|| self.at(x, y, z))
        }
        fn set_fluid(&mut self, x: i32, y: i32, z: i32, id: i32, level: u8) -> bool {
            let v = normal(id, level);
            let old = self.at(x, y, z);
            if v == (0, 0) {
                self.fluids.remove(&(x, y, z));
            } else {
                self.fluids.insert((x, y, z), v);
            }
            old != v
        }
        fn mark(&mut self, x: i32, y: i32, z: i32) {
            self.marks.insert((x, y, z));
        }
        fn set_block(&mut self, x: i32, y: i32, z: i32, id: i32) {
            self.blocks.insert((x, y, z), id);
        }
        fn sound(&mut self, index: i32, x: i32, y: i32, z: i32) {
            self.sounds.push((index, x, y, z));
        }
    }

    #[test]
    fn the_hash_matches_the_official_one() {
        // The official mixing steps, worked out on a Java VM.
        assert_eq!(cell_hash(0, 0, 0), 4300806699753992506);
        assert_eq!(cell_hash(8010, 121, 8010), -2789885145945455187);
        assert_eq!(cell_hash(-5, 70, -123456), 3606774258255968624);
        // Java's remainder keeps the sign: a negative hash has its turn
        // when the tick makes the sum a multiple.
        assert_eq!(cell_hash(8010, 121, 8010) % 15, -12);
    }

    #[test]
    fn flow_rates_in_ticks() {
        let b = book();
        assert_eq!(b.kind(WATER).unwrap().rate_ticks(), 15);
        assert_eq!(b.kind(LAVA).unwrap().rate_ticks(), 60);
    }

    #[test]
    fn a_source_on_flat_ground_spreads_seven_cells() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(8, 1, 8, WATER_SOURCE, 1);
        w.mark(8, 1, 8);
        w.run(&b, 0, 2000);
        assert_eq!(w.at(8, 1, 8), (WATER_SOURCE, 1));
        // Levels drop by one per cell, Manhattan distance.
        for (d, l) in [(1, 7), (2, 6), (3, 5), (6, 2), (7, 1)] {
            assert_eq!(w.at(8 + d, 1, 8), (WATER, l), "{d}");
            assert_eq!(w.at(8, 1, 8 - d), (WATER, l), "{d}");
        }
        assert_eq!(w.at(9, 1, 9), (WATER, 6));
        assert_eq!(w.at(16, 1, 8), (0, 0));
        assert!(w.fluids.len() == 1 + 2 * 7 * 8, "{}", w.fluids.len());
    }

    #[test]
    fn water_falls_full_and_flows_towards_the_nearest_drop() {
        let b = book();
        let mut w = W::floor();
        // A hole at (11, 0, 8): three cells east of the source.
        w.blocks.remove(&(11, 0, 8));
        w.blocks.insert((11, -1, 8), STONE);
        w.set_fluid(8, 1, 8, WATER_SOURCE, 1);
        w.mark(8, 1, 8);
        w.run(&b, 0, 15);
        // Only towards the hole.
        assert_eq!(w.at(9, 1, 8), (WATER, 7));
        assert_eq!(w.at(7, 1, 8), (0, 0));
        assert_eq!(w.at(8, 1, 9), (0, 0));
    }

    #[test]
    fn flowing_water_dries_up_when_its_source_goes() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(8, 1, 8, WATER_SOURCE, 1);
        w.mark(8, 1, 8);
        let t = w.run(&b, 0, 3000);
        w.set_fluid(8, 1, 8, 0, 0);
        mark_around(&mut w, 8, 1, 8);
        w.run(&b, t, 6000);
        assert!(w.fluids.is_empty(), "{:?}", w.fluids);
    }

    #[test]
    fn a_solid_cube_put_in_water_removes_it_at_once() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(3, 1, 3, WATER, 5);
        w.blocks.insert((3, 1, 3), STONE);
        // Not its turn: still removed.
        let t = (0..15u64)
            .find(|t| cell_hash(3, 1, 3).wrapping_add(*t as i64) % 15 != 0)
            .unwrap();
        assert_eq!(tick(&b, &mut w, t, 3, 1, 3), Strategy::Sleep);
        assert_eq!(w.at(3, 1, 3), (0, 0));
        assert!(w.marks.contains(&(4, 2, 4)));
    }

    #[test]
    fn a_thin_wall_holds_water_on_its_full_side() {
        let b = book();
        // A thin wall on the north face (z 0 to 0.2, full width): it stops
        // flow across that face only.
        assert!(b.blocks_fluid_from(FENCE, 0, 0, 1, 0));
        assert!(!b.blocks_fluid_from(FENCE, 0, 0, -1, 0));
        assert!(!b.blocks_fluid_from(FENCE, 0, 1, 0, 0));
        // Turned a quarter, it stands on an x face.
        assert!(!b.blocks_fluid_from(FENCE, 1, 0, 1, 0));
        assert!(b.blocks_fluid_from(STONE, 0, 1, 0, 0));
        assert!(!b.blocks_fluid_from(0, 0, 1, 0, 0));
    }

    #[test]
    fn water_flowing_into_lava_makes_cobble_with_a_sound() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(8, 1, 8, WATER_SOURCE, 1);
        w.set_fluid(9, 1, 8, LAVA, 3);
        w.mark(8, 1, 8);
        w.run(&b, 0, 15);
        assert_eq!(w.blocks.get(&(9, 1, 8)), Some(&COBBLE));
        assert_eq!(w.at(9, 1, 8), (0, 0));
        assert!(w.sounds.contains(&(9, 9, 1, 8)));
    }

    #[test]
    fn unloaded_neighbours_make_it_wait() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(-19, 1, 5, WATER_SOURCE, 1);
        assert_eq!(process(&b, &mut w, 0, -19, 1, 5), Strategy::Wait);
    }

    #[test]
    fn finite_side_orders_match_the_official_shuffles() {
        let o = finite_orders();
        // Worked out on a Java VM: `Collections.shuffle` of the two lists
        // in turn, sixteen times, with `new Random(51966)`.
        assert_eq!(o[0][0], [(0, -1), (0, 1), (-1, 0), (1, 0)]);
        assert_eq!(o[0][1], [(1, 1), (1, -1), (-1, 1), (-1, -1)]);
        assert_eq!(o[6][0], [(1, 0), (0, 1), (0, -1), (-1, 0)]);
        assert_eq!(o[9][1], [(-1, 1), (1, -1), (1, 1), (-1, -1)]);
        // The last shuffles leave both lists as they started.
        assert_eq!(o[15][0], SIDES);
        assert_eq!(o[15][1], DIAGONALS);
    }

    fn volume(w: &W, id: i32) -> u32 {
        w.fluids
            .values()
            .filter(|f| f.0 == id)
            .map(|f| f.1 as u32)
            .sum()
    }

    #[test]
    fn a_finite_fluid_on_flat_ground_keeps_its_volume() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(8, 1, 8, WATER_FINITE, 8);
        w.mark(8, 1, 8);
        w.run(&b, 0, 2000);
        assert_eq!(volume(&w, WATER_FINITE), 8);
        // A level to each side and three diagonals; one left in the middle.
        assert_eq!(w.fluids.len(), 8, "{:?}", w.fluids);
        assert!(w.fluids.values().all(|f| *f == (WATER_FINITE, 1)));
        for (dx, dz) in SIDES {
            assert_eq!(w.at(8 + dx, 1, 8 + dz), (WATER_FINITE, 1));
        }
        assert!(w.marks.is_empty());
    }

    #[test]
    fn a_finite_fluid_falls_whole_into_the_cell_below() {
        let b = book();
        let mut w = W::floor();
        w.set_fluid(8, 3, 8, WATER_FINITE, 5);
        w.mark(8, 3, 8);
        // Its first turn moves all five levels down one cell.
        let t = (0..15u64)
            .find(|t| cell_hash(8, 3, 8).wrapping_add(*t as i64) % 15 == 0)
            .unwrap();
        assert_eq!(tick(&b, &mut w, t, 8, 3, 8), Strategy::Continue);
        assert_eq!(w.at(8, 3, 8), (0, 0));
        assert_eq!(w.at(8, 2, 8), (WATER_FINITE, 5));
        w.run(&b, t + 1, 3000);
        assert_eq!(volume(&w, WATER_FINITE), 5);
        assert_eq!(w.at(8, 2, 8), (0, 0));
        assert!(w.fluids.keys().all(|p| p.1 == 1));
    }

    #[test]
    fn a_finite_fluid_fills_a_hole_from_the_top_of_its_column() {
        let b = book();
        let mut w = W::floor();
        // A one-cell pit at (8, 1, 8), walled in on its sides, under a
        // column of two full cells.
        for x in 7..=9 {
            for z in 7..=9 {
                if (x, z) != (8, 8) {
                    w.blocks.insert((x, 1, z), STONE);
                }
            }
        }
        w.set_fluid(8, 2, 8, WATER_FINITE, 8);
        w.set_fluid(8, 3, 8, WATER_FINITE, 8);
        w.mark(8, 2, 8);
        let t = (0..15u64)
            .find(|t| cell_hash(8, 2, 8).wrapping_add(*t as i64) % 15 == 0)
            .unwrap();
        // The pit is filled from the column's top, not from the cell above it.
        assert_eq!(tick(&b, &mut w, t, 8, 2, 8), Strategy::Continue);
        assert_eq!(w.at(8, 1, 8), (WATER_FINITE, 8));
        assert_eq!(w.at(8, 2, 8), (WATER_FINITE, 8));
        assert_eq!(w.at(8, 3, 8), (0, 0));
        w.run(&b, t + 1, 3000);
        assert_eq!(volume(&w, WATER_FINITE), 16);
        assert_eq!(w.at(8, 1, 8), (WATER_FINITE, 8));
    }

    #[test]
    fn fire_lights_flammable_blocks_and_burns_its_own() {
        let b = book();
        let mut w = W::floor();
        // A row of wood with fire in its west end; stone does not burn.
        for x in 4..=6 {
            w.blocks.insert((x, 1, 8), WOOD);
        }
        w.set_fluid(4, 1, 8, FIRE, 1);
        w.mark(4, 1, 8);
        w.run(&b, 0, 4000);
        // Every wood block burnt to ash, with a sound each; no fire left.
        for x in 4..=6 {
            assert_eq!(w.blocks.get(&(x, 1, 8)), Some(&ASH), "{x}");
        }
        assert_eq!(w.sounds.iter().filter(|s| s.0 == 7).count(), 3);
        assert!(w.fluids.is_empty(), "{:?}", w.fluids);
        assert_eq!(w.blocks.get(&(4, 0, 8)), Some(&STONE));
    }

    #[test]
    fn fire_grows_a_level_a_turn_until_it_can_burn() {
        let b = book();
        let mut w = W::floor();
        w.blocks.insert((8, 1, 8), WOOD);
        w.set_fluid(8, 1, 8, FIRE, 1);
        // In a solid block it is not put out; on its turn it grows to 2,
        // then burns (its chance is 1).
        let rate = b.kind(FIRE).unwrap().rate_ticks();
        let t = (0..rate as u64)
            .find(|t| cell_hash(8, 1, 8).wrapping_add(*t as i64) % rate == 0)
            .unwrap();
        if t > 0 {
            assert_eq!(tick(&b, &mut w, t - 1, 8, 1, 8), Strategy::Continue);
            assert_eq!(w.at(8, 1, 8), (FIRE, 1));
        }
        assert_eq!(tick(&b, &mut w, t, 8, 1, 8), Strategy::Sleep);
        assert_eq!(w.blocks.get(&(8, 1, 8)), Some(&ASH));
        assert_eq!(w.at(8, 1, 8), (0, 0));
        // Fire on a block that does not burn goes out on its turn.
        w.set_fluid(8, 1, 8, FIRE, 3);
        assert_eq!(process(&b, &mut w, t, 8, 1, 8), Strategy::Sleep);
        assert_eq!(w.at(8, 1, 8), (0, 0));
    }

    #[test]
    fn settling_a_column_spreads_its_sources_and_keeps_edges_marked() {
        let b = book();
        let mut blocks = vec![crate::chunk::Section::default(); 2];
        let mut fluids = vec![(vec![0; crate::chunk::VOLUME], vec![0; crate::chunk::VOLUME]); 2];
        for x in 0..32 {
            for z in 0..32 {
                blocks[0].blocks[crate::chunk::index(x, 0, z)] = STONE;
            }
        }
        // A source in the middle and one on the edge; water in a cube goes.
        fluids[0].0[crate::chunk::index(16, 1, 16)] = WATER_SOURCE;
        fluids[0].1[crate::chunk::index(16, 1, 16)] = 1;
        fluids[0].0[crate::chunk::index(0, 1, 5)] = WATER_SOURCE;
        fluids[0].1[crate::chunk::index(0, 1, 5)] = 1;
        fluids[0].0[crate::chunk::index(3, 0, 3)] = WATER;
        fluids[0].1[crate::chunk::index(3, 0, 3)] = 8;
        let left = settle_column(&b, 0, 0, &mut blocks, &mut fluids);
        let f = |x, y, z| {
            let i = crate::chunk::index(x, y, z);
            (fluids[0].0[i], fluids[0].1[i])
        };
        assert_eq!(f(16, 1, 23), (WATER, 1));
        assert_eq!(f(16, 1, 24), (0, 0));
        assert_eq!(f(3, 0, 3), (0, 0));
        // The edge source waits for the column west of it.
        assert!(left[0].contains(&(crate::chunk::index(0, 1, 5) as u16)));
    }
}
