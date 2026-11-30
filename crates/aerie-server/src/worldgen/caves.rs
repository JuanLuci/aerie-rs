//! Caves: networks of shapes grown from entry points, carved into the
//! block columns (ore veins are caves too: short shapes filled with ore).
//!
//! Each cave type of a zone scatters entry points on a grid. Where a point
//! falls in that zone and passes the type's noise mask and height rule, a
//! cave grows from the ground height there: an entry node, then children
//! chosen at random (direction, length, radius, depth), each a shape (a
//! tapered pipe or cylinder, an ellipsoid, or an empty line that only moves
//! the next node). A chunk then fills the cells of every node overlapping
//! it with the node's filling (air, ore...), under the type's block mask,
//! and puts the node's covers on the floors and ceilings it made.

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::blocks::{Cell, Chunk, Mask, parse_block, parse_cells};
use super::java::{self, Lcg, Text, floor};
use super::load::{Node, SeedPath, Source, json_f32, json_f64};
use super::noise::{Prop, Range};
use super::placement::{height_rule, pick_weighted, read_keys, resolve_keys};
use super::prefabs::{Paste, Store, Turn, paste};
use super::zones::{Curve, HEIGHT, PointGen};

const SALT_CAVES: Text = Text::known(2003130424, 14);
const SALT_TYPE: Text = Text::known(-1366669643, 9);
const SALT_NODE: Text = Text::known(-2122979146, 14);
const SALT_COVER: Text = Text::known(537249880, 19);
/// The name prefix of an entry node written inside its cave type.
const NAME_ENTRY: Text = Text::known(1032600700, 9);
/// The name prefix of a child node written inside its parent.
const NAME_CHILD: Text = Text::known(-1529146624, 14);
const SALT_PREFABS: Text = Text::known(1012043010, 20);
const SALT_PREFAB_ENTRY: Text = Text::known(-2071809677, 16);
const SALT_PREFAB_CONFIG: Text = Text::known(141884001, 17);

/// Properties of blocks the carving needs.
pub trait BlockInfo {
    /// Light passes through (plants): not the ground for surface limits.
    fn transparent(&self, block: u16) -> bool;
    /// Needs support from below (`down`) or above.
    fn needs_support(&self, block: u16, rotation: u8, down: bool) -> bool;
    /// A full cube: water does not fill its cell.
    fn solid(&self, block: u16) -> bool;
    /// A block type the registry has.
    fn known(&self, block: u16) -> bool;
}

/// A float range picked at random (in degrees in the files, radians here
/// when `rad`).
#[derive(Clone, Copy, Debug)]
struct FRange {
    min: f32,
    range: f32,
    constant: bool,
}

impl FRange {
    fn read(n: Option<&Node>, d: (f32, f32), rad: bool) -> Result<FRange> {
        let conv = |v: f32| {
            if rad {
                v * (std::f64::consts::PI / 180.0) as f32
            } else {
                v
            }
        };
        let pair = |a: f32, b: f32, one: bool| FRange {
            min: conv(a),
            range: if one { 0.0 } else { conv(b) - conv(a) },
            constant: one,
        };
        let Some(n) = n else {
            return Ok(pair(d.0, d.1, d.0 == d.1));
        };
        match &n.v {
            Value::Null => Ok(pair(d.0, d.1, d.0 == d.1)),
            Value::Array(a) if a.len() == 1 => Ok(pair(json_f32(&a[0])?, 0.0, true)),
            Value::Array(a) if a.len() == 2 => Ok(pair(json_f32(&a[0])?, json_f32(&a[1])?, false)),
            Value::Object(_) => Ok(pair(
                json_f32(n.raw("Min"))?,
                json_f32(n.raw("Max"))?,
                false,
            )),
            v => Ok(pair(json_f32(v)?, 0.0, true)),
        }
    }

    fn get(&self, r: &mut Lcg) -> f32 {
        if self.constant {
            self.min
        } else {
            self.min + self.range * r.next_float()
        }
    }
}

/// A range picked with a draw only when it is not a single value.
fn range_draw(r: &Range, rng: &mut Lcg) -> f64 {
    match r {
        Range::Constant(c) => *c,
        r => r.value(rng.next_double()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ShapeKind {
    Line,
    /// Pipe (rounded ends) or cylinder (flat ends).
    Tube {
        rounded: bool,
    },
    Ellipsoid,
    /// A prefab pasted whole.
    Prefab,
    Unsupported,
}

/// The prefabs of a prefab-shaped node.
struct PrefabShape {
    keys: Vec<String>,
    /// The files the keys name, in order, once resolved.
    paths: OnceLock<Vec<String>>,
    mask: Option<BlockMask>,
}

impl PrefabShape {
    fn paths(&self, store: &Store) -> Result<&Vec<String>> {
        if let Some(p) = self.paths.get() {
            return Ok(p);
        }
        let list: Vec<String> = self.keys.iter().flat_map(|k| store.resolve(k)).collect();
        if list.is_empty() {
            bail!("no prefab found for {:?}", self.keys);
        }
        Ok(self.paths.get_or_init(|| list))
    }
}

struct ShapeGen {
    kind: ShapeKind,
    prefab: Option<PrefabShape>,
    radius: Range,
    radius_xyz: [Range; 3],
    middle: Option<Range>,
    length: Range,
    inherit: bool,
}

/// A cave node's shape in the world.
#[derive(Clone)]
enum Shape {
    Line {
        o: [f64; 3],
        v: [f64; 3],
    },
    Tube {
        o: [f64; 3],
        v: [f64; 3],
        r1: f64,
        r2: f64,
        rm: f64,
        rounded: bool,
        low: [i32; 3],
        high: [i32; 3],
    },
    Ellipsoid {
        o: [f64; 3],
        r: [f64; 3],
        low: [i32; 3],
        high: [i32; 3],
    },
    /// A prefab: its anchor at `o`, turned.
    Prefab {
        o: [f64; 3],
        path: String,
        prefab: std::sync::Arc<super::prefabs::Prefab>,
        turn: Turn,
        low: [i32; 3],
        high: [i32; 3],
    },
}

/// A position turned around the vertical axis by quarter turns (as
/// prefab blocks turn).
fn turn_xz(t: Turn, v: [f64; 3]) -> [f64; 3] {
    let (x, z) = (v[0], v[2]);
    match t.0 & 3 {
        0 => [x, v[1], z],
        1 => [z, v[1], -x],
        2 => [-x, v[1], -z],
        _ => [-z, v[1], x],
    }
}

/// The yaw (radians) of a quarter turn.
fn turn_yaw(t: Turn) -> f32 {
    match t.0 & 3 {
        0 => 0.0,
        1 => (-std::f64::consts::PI / 2.0) as f32,
        2 => (-std::f64::consts::PI) as f32,
        _ => (-std::f64::consts::PI * 3.0 / 2.0) as f32,
    }
}

/// The first and last row a prefab column holds (relative to the
/// anchor), for the column at (x, z) once turned by `t`: the column the
/// unturned prefab has at `t` applied to (x, z).
fn prefab_column(p: &super::prefabs::Prefab, t: Turn, x: i32, z: i32) -> Option<(i32, i32)> {
    let (qx, qz) = (t.x(x, z), t.z(x, z));
    let mut r: Option<(i32, i32)> = None;
    for &(cx, cy, cz, _) in &p.cells {
        if cx == qx && cz == qz {
            r = Some(r.map_or((cy, cy), |(a, b)| (a.min(cy), b.max(cy))));
        }
    }
    r
}

impl Shape {
    fn end(&self) -> [f64; 3] {
        match self {
            Shape::Prefab { o, .. } => *o,
            Shape::Line { o, v } | Shape::Tube { o, v, .. } => {
                [o[0] + v[0], o[1] + v[1], o[2] + v[2]]
            }
            Shape::Ellipsoid { o, low, .. } => [o[0], low[1] as f64, o[2]],
        }
    }

    fn bounds(&self) -> Option<([i32; 3], [i32; 3])> {
        match self {
            Shape::Line { .. } => None,
            Shape::Tube { low, high, .. }
            | Shape::Ellipsoid { low, high, .. }
            | Shape::Prefab { low, high, .. } => Some((*low, *high)),
        }
    }

    fn tube_radius(t: f64, r1: f64, r2: f64, rm: f64) -> f64 {
        if t < 0.5 {
            (rm - r1) * 2.0 * t + r1
        } else {
            (r2 - rm) * 2.0 * (t - 0.5) + rm
        }
    }

    /// A point given as fractions of the shape (where children attach).
    fn anchor(&self, a: [f64; 3]) -> [f64; 3] {
        match self {
            Shape::Prefab { low, high, .. } => {
                let f =
                    |i: usize| floor((high[i] - low[i]) as f64 * a[i] + low[i] as f64) as f64 + 0.5;
                [f(0), f(1), f(2)]
            }
            Shape::Line { o, v } => [o[0] + v[0] * a[0], o[1] + v[1] * a[0], o[2] + v[2] * a[0]],
            Shape::Tube {
                o, v, r1, r2, rm, ..
            } => {
                let t = a[0];
                let r = Shape::tube_radius(t, *r1, *r2, *rm);
                let p = [o[0] + v[0] * t, o[1] + v[1] * t, o[2] + v[2] * t];
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                let (nx, ny, nz) = (v[0] / len, v[1] / len, v[2] / len);
                let fv = 2.0 * a[1] - 1.0;
                let fh = 2.0 * a[2] - 1.0;
                radial(p, [r, r, r], [-ny * fv - nz * fh, nx * fv, nx * fh])
            }
            Shape::Ellipsoid { o, r, .. } => radial(
                *o,
                *r,
                [a[0] * 2.0 - 1.0, a[1] * 2.0 - 1.0, a[2] * 2.0 - 1.0],
            ),
        }
    }

    fn replaces(&self, t: &CaveType, seed: i32, x: f64, z: f64, y: i32) -> bool {
        match self {
            Shape::Line { .. } | Shape::Prefab { .. } => false,
            Shape::Tube {
                o,
                v,
                r1,
                r2,
                rm,
                rounded,
                ..
            } => {
                let yf = y as f64;
                let mut s = (x - o[0]) * v[0] + (yf - o[1]) * v[1] + (z - o[2]) * v[2];
                s /= v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
                let (p, r) = if s < 0.0 || s > 1.0 {
                    if !rounded {
                        return false;
                    }
                    if s < 0.0 {
                        (*o, *r1)
                    } else {
                        ([o[0] + v[0], o[1] + v[1], o[2] + v[2]], *r2)
                    }
                } else {
                    (
                        [o[0] + v[0] * s, o[1] + v[1] * s, o[2] + v[2] * s],
                        Shape::tube_radius(s, *r1, *r2, *rm),
                    )
                };
                let r = r * t.height_factor(seed, x, z, floor(p[1])) as f64;
                let (dx, dy, dz) = (p[0] - x, p[1] - yf, p[2] - z);
                dx * dx + dy * dy + dz * dz < r * r
            }
            Shape::Ellipsoid { o, r, .. } => {
                let fx = (x - o[0]) / r[0];
                let fy = (y as f64 - o[1]) / r[1];
                let fz = (z - o[2]) / r[2];
                let f = t.height_factor(seed, x, z, y) as f64;
                fx * fx + fy * fy + fz * fz <= f * f
            }
        }
    }
}

impl Shape {
    /// The row under the lowest cell the shape takes in a column (-1 if
    /// none): the first taken row from the bottom of the box (for an
    /// ellipsoid, below its centre).
    fn floor_at(&self, t: &CaveType, seed: i32, x: f64, z: f64) -> i32 {
        match self {
            Shape::Line { .. } => -1,
            Shape::Prefab {
                o, prefab, turn, ..
            } => prefab_column(prefab, *turn, (x - o[0]) as i32, (z - o[2]) as i32)
                .map_or(-1, |c| c.0),
            Shape::Tube { low, high, .. } => (low[1]..high[1])
                .find(|&y| self.replaces(t, seed, x, z, y))
                .map_or(-1, |y| y - 1),
            Shape::Ellipsoid { o, low, .. } => {
                let mut y = low[1];
                while (y as f64) < o[1] {
                    if self.replaces(t, seed, x, z, y) {
                        return y - 1;
                    }
                    y += 1;
                }
                -1
            }
        }
    }

    /// The row over the highest cell the shape takes in a column (-1 if
    /// none), searched from the top of the box down (for an ellipsoid,
    /// above its centre).
    fn ceiling_at(&self, t: &CaveType, seed: i32, x: f64, z: f64) -> i32 {
        let (high, stop) = match self {
            Shape::Line { .. } => return -1,
            Shape::Prefab {
                o, prefab, turn, ..
            } => {
                return prefab_column(prefab, *turn, (x - o[0]) as i32, (z - o[2]) as i32)
                    .map_or(-1, |c| c.1);
            }
            Shape::Tube { low, high, .. } => (high[1], low[1] as f64),
            Shape::Ellipsoid { o, high, .. } => (high[1], o[1]),
        };
        let mut y = high;
        while (y as f64) > stop {
            if self.replaces(t, seed, x, z, y) {
                return y + 1;
            }
            y -= 1;
        }
        -1
    }
}

fn radial(p: [f64; 3], r: [f64; 3], t: [f64; 3]) -> [f64; 3] {
    let len2 = t[0] * t[0] + t[1] * t[1] + t[2] * t[2];
    if len2 == 0.0 {
        return p;
    }
    let inv = (1.0 / len2).sqrt();
    let d = [
        t[0].abs() * r[0] * inv,
        t[1].abs() * r[1] * inv,
        t[2].abs() * r[2] * inv,
    ];
    [p[0] + d[0] * t[0], p[1] + d[1] * t[1], p[2] + d[2] * t[2]]
}

fn ceil(d: f64) -> i32 {
    let i = d as i32;
    if (i as f64) >= d { i } else { i + 1 }
}

#[derive(Clone, Copy)]
enum Orient {
    Keep,
    Add(FRange),
    Set(FRange),
}

impl Orient {
    fn apply(&self, current: f32, r: &mut Lcg) -> f32 {
        match self {
            Orient::Keep => current,
            Orient::Add(a) => current + a.get(r),
            Orient::Set(s) => s.get(r),
        }
    }
}

struct ChildEntry {
    /// (node index, weight)
    types: Vec<(usize, f64)>,
    anchor: [f64; 3],
    offset: [f64; 3],
    limit: Option<Range>,
    repeat: Range,
    pitch: Orient,
    yaw: Orient,
    chance: f64,
    /// Turns a prefab child may take (on top of a prefab parent's).
    turns: Vec<Turn>,
    yaw_mode: YawMode,
}

/// How a child's yaw starts from a prefab parent's turn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum YawMode {
    /// The parent's yaw.
    Node,
    /// The parent's yaw plus its turn's.
    Sum,
    /// The parent's turn's yaw.
    Prefab,
}

impl YawMode {
    fn combine(self, parent: f32, turn: Option<Turn>) -> f32 {
        match (self, turn) {
            (YawMode::Sum, Some(t)) => parent + turn_yaw(t),
            (YawMode::Prefab, Some(t)) => turn_yaw(t),
            _ => parent,
        }
    }
}

struct CoverEntry {
    /// (cell, offset, weight)
    parts: Vec<(Cell, i32, f64)>,
    height: Option<Curve>,
    mask: Mask,
    density: Option<f64>,
    /// `None`: anything but air.
    parents: Option<Vec<(u16, u16)>>,
    ceiling: bool,
}

/// Where a cave prefab stands in its node's column.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Placement {
    /// Hanging from the row above the shape.
    Ceiling,
    /// On the row under the shape.
    Floor,
    /// At the middle height of the node's box.
    Middle,
}

/// Prefabs a node scatters inside itself (stalactites, rocks).
struct PrefabEntry {
    /// (key, weight given in the file)
    keys: Vec<(String, Option<f64>)>,
    /// (path, weight) and their sum, once resolved.
    list: OnceLock<(Vec<(String, f64)>, f64)>,
    turns: Vec<Turn>,
    placement: Placement,
    mask: Option<BlockMask>,
    iterations: Range,
    displacement: Option<Range>,
    map: Mask,
    height: Option<Curve>,
}

impl PrefabEntry {
    fn read(seed: SeedPath, e: &Node, supported: &mut bool) -> Result<PrefabEntry> {
        let prefab = e
            .get("Prefab")?
            .ok_or_else(|| anyhow!("a cave prefab entry needs Prefab"))?;
        let keys = read_keys(e, &prefab)?;
        let seed = seed.append(SALT_PREFAB_CONFIG);
        let empty = Value::Object(Default::default());
        let c = match e.get("Config")? {
            Some(c) => c,
            None => Node::new(e.src, &empty)?,
        };
        if c.has("BiomeMask") {
            // Biome masks of cave prefabs: not built yet.
            *supported = false;
        }
        let turns = match c.get("Rotations")? {
            None => (0..4).map(Turn).collect(),
            Some(r) => match &r.v {
                Value::Array(a) => {
                    if a.is_empty() {
                        bail!("an empty list of rotations");
                    }
                    a.iter()
                        .map(|t| Turn::parse(t.as_str().unwrap_or_default()))
                        .collect::<Result<Vec<_>>>()?
                }
                Value::String(t) => vec![Turn::parse(t)?],
                v => bail!("bad rotations {v}"),
            },
        };
        let placement = match c.str_or("Placement", "DEFAULT")?.as_str() {
            "CEILING" => Placement::Ceiling,
            "FLOOR" => Placement::Floor,
            "DEFAULT" => Placement::Middle,
            p => bail!("bad cave prefab placement {p}"),
        };
        Ok(PrefabEntry {
            keys,
            list: OnceLock::new(),
            turns,
            placement,
            mask: match c.get("Mask")? {
                Some(m) if !m.v.is_null() => Some(BlockMask::read(&m)?),
                _ => None,
            },
            iterations: Range::read(c.get("Iterations")?.as_ref(), (5.0, 5.0))?,
            displacement: match c.get("Displacement")? {
                Some(d) => Some(Range::read(Some(&d), (0.0, 0.0))?),
                None => None,
            },
            map: Mask::read(seed, c.get("NoiseMask")?.as_ref())?,
            height: match c.get("HeightThreshold")? {
                Some(h) => Some(Curve::read(seed, &h)?),
                None => None,
            },
        })
    }

    fn list(&self, store: &Store) -> Result<&(Vec<(String, f64)>, f64)> {
        if let Some(l) = self.list.get() {
            return Ok(l);
        }
        let list = resolve_keys(store, &self.keys)?;
        let sum = list.iter().fold(0.0, |a, e| a + e.1);
        Ok(self.list.get_or_init(|| (list, sum)))
    }
}

struct NodeType {
    /// (cell, weight)
    fillings: Vec<(Cell, f64)>,
    shape: ShapeGen,
    height: Option<Curve>,
    child_count: Option<Range>,
    covers: Vec<CoverEntry>,
    priority: i32,
    children: Vec<ChildEntry>,
    prefabs: Vec<PrefabEntry>,
    /// Its own environment (else the cave type's).
    env: Option<u16>,
}

/// Picks among weighted things: no draw when there is one.
fn pick<T: Copy>(list: &[(T, f64)], r: &mut Lcg) -> T {
    if list.len() == 1 {
        return list[0].0;
    }
    let sum = list.iter().fold(0.0, |a, e| a + e.1);
    let mut left = r.next_double().min(0.99999) * sum;
    for e in list {
        left -= e.1;
        if left <= 9.99999999995449E-6 {
            return e.0;
        }
    }
    list[list.len() - 1].0
}

/// A height rule: the curve's value at a cell against a hash of it.
fn height_ok(c: &Option<Curve>, seed: i32, x: i32, y: i32, z: i32) -> bool {
    let Some(c) = c else {
        return true;
    };
    let t = c.at(
        seed,
        x as f64,
        z as f64,
        y,
        c.context(seed, x as f64, z as f64),
    ) as f64;
    t >= java::random4(seed as i64, x as i64, y as i64, z as i64)
}

/// The block mask of a cave type: which blocks it may replace, by what it
/// puts there.
pub struct BlockMask {
    default: MaskRule,
    /// Rules by what is put (block, fluid); one rule shared by every block
    /// its entry names.
    specific: Vec<((u16, u16), std::sync::Arc<MaskRule>)>,
}

/// A mask names exact block types (the state variants of a block are other
/// blocks to it): block names are kept as their interned numbers, equal
/// exactly when the names are.
struct MaskRule {
    match_empty: bool,
    /// (block and fluid, or any; replace).
    entries: Vec<(Option<(u16, u16)>, bool)>,
}

impl MaskRule {
    fn replaces(&self, block: u16, fluid: u16) -> bool {
        for (what, replace) in &self.entries {
            if what.is_none_or(|(b, f)| f == fluid && b == block) {
                return *replace;
            }
        }
        self.match_empty && (block == 0 || fluid == 0)
    }

    fn read(arr: &[Value]) -> Result<MaskRule> {
        let n = arr.len();
        let mut slots: Vec<Option<(Option<(u16, u16)>, bool)>> = vec![None; n];
        let (mut head, mut tail) = (0, n);
        for e in arr {
            match e {
                Value::Object(o) => {
                    let replace = o.get("Replace").and_then(Value::as_bool).unwrap_or(true);
                    let c = parse_cells(e)?.into_iter().next().unwrap_or_default();
                    slots[head] = Some((Some((c.block, c.fluid)), replace));
                    head += 1;
                }
                Value::String(s) => {
                    let (replace, name) = match s.strip_prefix('!') {
                        Some(r) => (false, r),
                        None => (true, s.as_str()),
                    };
                    if name == "*" {
                        if tail < n {
                            for i in tail..n {
                                slots[i - 1] = slots[i].take();
                            }
                        }
                        slots[n - 1] = Some((None, replace));
                        tail -= 1;
                    } else {
                        let block = super::blocks::block_id(name);
                        slots[head] = Some((Some((block, 0)), replace));
                        head += 1;
                    }
                }
                _ => bail!("bad block mask entry {e}"),
            }
        }
        Ok(MaskRule {
            match_empty: false,
            entries: slots.into_iter().flatten().collect(),
        })
    }
}

impl BlockMask {
    /// Reads a block mask: `Default` rules and rules `Specific` to what is
    /// put.
    pub fn read(m: &Node) -> Result<BlockMask> {
        let default = match m.get("Default")? {
            Some(d) => MaskRule::read(&d.array()?)?,
            None => BlockMask::allow().default,
        };
        let mut specific = Vec::new();
        if let Some(sp) = m.get("Specific")? {
            for s in sp.array()? {
                let s = Node::new(m.src, &s)?;
                let rule = std::sync::Arc::new(MaskRule::read(&s.req("Rule")?.array()?)?);
                for c in parse_cells(&s.req("Block")?.v)? {
                    specific.push(((c.block, c.fluid), rule.clone()));
                }
            }
        }
        Ok(BlockMask { default, specific })
    }

    fn allow() -> BlockMask {
        BlockMask {
            default: MaskRule {
                match_empty: true,
                entries: vec![],
            },
            specific: vec![],
        }
    }

    pub fn replaces(&self, cur: Cell, next: Cell) -> bool {
        self.specific
            .iter()
            .find(|((b, f), _)| *f == next.fluid && *b == next.block)
            .map_or(&self.default, |(_, r)| r)
            .replaces(cur.block, cur.fluid)
    }
}

/// Where a cave may grow, by the biome under a node's start or end: bits
/// 1 (grow there), 2 (carve and place prefabs there) and 4 (keep trying
/// the next children when it may not grow).
struct BiomeFlags {
    /// Biome ids where it grows (`None`: everywhere).
    generate: Option<Vec<i32>>,
    /// Biome ids where it is carved (`None`: everywhere).
    populate: Option<Vec<i32>>,
    /// The bits before the two lists: 4, or 0 with `Terminate`.
    default: i32,
}

impl BiomeFlags {
    fn eval(&self, id: i32) -> i32 {
        let mut out = self.default;
        if self.generate.as_ref().is_none_or(|g| g.contains(&id)) {
            out |= 1;
        }
        if self.populate.as_ref().is_none_or(|p| p.contains(&id)) {
            out |= 2;
        }
        out
    }

    fn read(n: &Node, zones: &[super::zones::Zone], zi: usize) -> Result<Option<BiomeFlags>> {
        let list = |k: &str| -> Result<Option<Vec<i32>>> {
            let Some(v) = n.get(k)? else {
                return Ok(None);
            };
            let Value::Array(a) = &v.v else {
                return Ok(None);
            };
            let mut ids = Vec::new();
            for r in a {
                let rule = super::uniques::BiomeRule::parse(r.as_str().unwrap_or_default())?;
                let zone = match &rule.zone {
                    Some(name) => zones
                        .iter()
                        .find(|z| z.name == *name)
                        .ok_or_else(|| anyhow!("no zone {name}"))?,
                    None => &zones[zi],
                };
                let mut found = false;
                for (i, b) in zone.biomes.iter().enumerate() {
                    if rule.tile.is_some_and(|t| t != (i < zone.tiles)) {
                        continue;
                    }
                    if rule.name == "*" || b.name == rule.name {
                        found = true;
                        ids.push(b.id);
                    }
                }
                if !found {
                    bail!("no biome {} in {}", rule.name, zone.name);
                }
            }
            // An empty list allows everything.
            Ok((!ids.is_empty()).then_some(ids))
        };
        let generate = list("Generate")?;
        let populate = list("Populate")?;
        if generate.is_none() && populate.is_none() {
            return Ok(None);
        }
        let terminate = n.raw("Terminate").as_bool().unwrap_or(false);
        Ok(Some(BiomeFlags {
            generate,
            populate,
            default: if terminate { 0 } else { 4 },
        }))
    }
}

pub struct CaveType {
    pub name: String,
    biome_mask: Option<BiomeFlags>,
    nodes: Vec<NodeType>,
    entry: usize,
    yaw: FRange,
    pitch: FRange,
    depth: FRange,
    factors: Curve,
    points: PointGen,
    mask: BlockMask,
    map: Mask,
    height: Option<Curve>,
    fixed_entry: Option<(Range, Option<Prop>)>,
    fluid: (Cell, i32),
    surface_limited: bool,
    /// Its prefabs paste as submerged.
    submerge: bool,
    /// The environment of the cells it carves (nodes may have their own).
    env: Option<u16>,
    pub max_size: f64,
    /// Everything in it is something Aerie can build yet.
    pub supported: bool,
}

impl CaveType {
    fn height_factor(&self, seed: i32, x: f64, z: f64, y: i32) -> f32 {
        self.factors
            .at(seed, x, z, y, self.factors.context(seed, x, z))
    }

    fn filling(&self, node: &NodeType, y: i32, r: &mut Lcg) -> Cell {
        if self.fluid.1 >= y {
            self.fluid.0
        } else {
            pick(&node.fillings, r)
        }
    }
}

/// Counters behind the names given to nodes written inline.
#[derive(Default)]
pub struct Names {
    entry: u32,
    child: u32,
}

struct Loader<'a> {
    src: &'a Source,
    dir: String,
    seed: SeedPath,
    by_name: HashMap<String, usize>,
    nodes: Vec<Option<NodeType>>,
    supported: bool,
}

impl Loader<'_> {
    fn named(&mut self, name: &str, names: &mut Names) -> Result<usize> {
        if let Some(&i) = self.by_name.get(name) {
            return Ok(i);
        }
        let path = format!("{}{}.node.json", self.dir, name.replace('.', "/"));
        let v = self.src.json(&path)?;
        self.load(Text::of(name), Some(name), &v, names)
    }

    fn load(
        &mut self,
        name: Text,
        key: Option<&str>,
        v: &Value,
        names: &mut Names,
    ) -> Result<usize> {
        let n = Node::new(self.src, v)?;
        let seed = self.seed.append(SALT_NODE).append(name);
        let fillings = match n.get("Filling")? {
            None => vec![(Cell::default(), 1.0)],
            Some(f) => match &f.v {
                Value::Null => vec![(Cell::default(), 1.0)],
                Value::Object(_) => {
                    let types = parse_cells(&f.req("Types")?.v)?;
                    let w = f.req("Weight")?.array()?;
                    types
                        .into_iter()
                        .zip(w.iter())
                        .map(|(c, w)| Ok((c, json_f64(w)?)))
                        .collect::<Result<_>>()?
                }
                Value::Array(_) => parse_cells(&f.v)?.into_iter().map(|c| (c, 1.0)).collect(),
                Value::String(s) => vec![(parse_block(s)?, 1.0)],
                v => bail!("bad filling {v}"),
            },
        };
        let kind = match n.get("Type")? {
            None => ShapeKind::Tube { rounded: true },
            Some(t) => match t.as_str()?.to_uppercase().as_str() {
                "PIPE" => ShapeKind::Tube { rounded: true },
                "CYLINDER" => ShapeKind::Tube { rounded: false },
                "ELLIPSOID" => ShapeKind::Ellipsoid,
                "EMPTY_LINE" => ShapeKind::Line,
                "PREFAB" => ShapeKind::Prefab,
                _ => ShapeKind::Unsupported,
            },
        };
        if kind == ShapeKind::Unsupported {
            self.supported = false;
        }
        let r = |k: &str, d: (f64, f64)| -> Result<Range> { Range::read(n.get(k)?.as_ref(), d) };
        let default_radius = if kind == ShapeKind::Ellipsoid {
            5.0
        } else {
            3.0
        };
        let radius = r("Radius", (default_radius, default_radius))?;
        let axis = |k: &str| -> Result<Range> {
            if n.has(k) {
                r(k, (5.0, 5.0))
            } else {
                r("Radius", (5.0, 5.0))
            }
        };
        let prefab = if kind == ShapeKind::Prefab {
            let p = n.req("Prefab")?;
            let keys = match &p.v {
                Value::Array(a) => a
                    .iter()
                    .map(|k| k.as_str().unwrap_or_default().to_string())
                    .collect(),
                v => vec![v.as_str().unwrap_or_default().to_string()],
            };
            Some(PrefabShape {
                keys,
                paths: OnceLock::new(),
                mask: match n.get("Mask")? {
                    Some(m) if !m.v.is_null() => Some(BlockMask::read(&m)?),
                    _ => None,
                },
            })
        } else {
            None
        };
        let shape = ShapeGen {
            kind,
            prefab,
            radius_xyz: if kind == ShapeKind::Ellipsoid {
                [axis("RadiusX")?, axis("RadiusY")?, axis("RadiusZ")?]
            } else {
                [
                    Range::Constant(0.0),
                    Range::Constant(0.0),
                    Range::Constant(0.0),
                ]
            },
            radius,
            middle: if n.has("MiddleRadius") {
                Some(r("MiddleRadius", (0.0, 0.0))?)
            } else {
                None
            },
            length: if kind == ShapeKind::Line {
                r("Length", (0.0, 0.0))?
            } else {
                r("Length", (5.0, 15.0))?
            },
            inherit: match n.get("InheritParentRadius")? {
                Some(b) => b.v.as_bool().unwrap_or(true),
                None => true,
            },
        };
        let height = match n.get("HeightThreshold")? {
            Some(h) => Some(Curve::read(seed, &h)?),
            None => None,
        };
        let child_count = if n.has("ChildCountBounds") {
            Some(r("ChildCountBounds", (0.0, 0.0))?)
        } else {
            None
        };
        let mut covers = Vec::new();
        if let Some(c) = n.get("Cover")? {
            match &c.v {
                Value::Array(a) => {
                    for (i, e) in a.iter().enumerate() {
                        covers.push(read_cover(
                            seed.append_str(&format!("-cover#{i}")),
                            &Node::new(self.src, e)?,
                        )?);
                    }
                }
                _ => covers.push(read_cover(seed, &c)?),
            }
        }
        let mut prefabs = Vec::new();
        if let Some(c) = n.get("Prefabs")?
            && !c.v.is_null()
        {
            let pseed = seed.append(SALT_PREFABS);
            for (i, e) in c.req("Entries")?.array()?.iter().enumerate() {
                let e = Node::new(self.src, e)?;
                let eseed = pseed.append_str(&format!("-{i}")).append(SALT_PREFAB_ENTRY);
                prefabs.push(
                    PrefabEntry::read(eseed, &e, &mut self.supported)
                        .map_err(|err| anyhow!("cave prefab entry {i}: {err:#}"))?,
                );
            }
        }
        let idx = self.nodes.len();
        self.nodes.push(Some(NodeType {
            fillings,
            shape,
            height,
            child_count,
            covers,
            priority: n.i32_or("Priority", 0)?,
            children: vec![],
            prefabs,
            env: super::blocks::read_env(&n)?,
        }));
        if let Some(k) = key {
            self.by_name.insert(k.to_string(), idx);
        }
        let mut children = Vec::new();
        if let Some(c) = n.get("Children")? {
            let list = match &c.v {
                Value::Array(a) => a.clone(),
                v => vec![v.clone()],
            };
            for e in &list {
                let e = Node::new(self.src, e)?;
                children.push(self.child(&e, names)?);
            }
        }
        self.nodes[idx].as_mut().unwrap().children = children;
        Ok(idx)
    }

    fn child(&mut self, e: &Node, names: &mut Names) -> Result<ChildEntry> {
        let node_v = e.req("Node")?;
        let mut types = Vec::new();
        let resolve = |this: &mut Self, v: &Value, names: &mut Names| -> Result<usize> {
            match v {
                Value::Object(_) => {
                    let name = NAME_CHILD.then_str(&names.child.to_string());
                    names.child += 1;
                    this.load(name, None, v, names)
                }
                Value::String(s) => this.named(s, names),
                v => bail!("bad cave node {v}"),
            }
        };
        match &node_v.v {
            Value::Array(a) => {
                let w = match e.get("Weights")? {
                    Some(w) => Some(w.array()?),
                    None => None,
                };
                for (i, v) in a.iter().enumerate() {
                    let v = e.src.resolve(v)?;
                    let idx = resolve(self, &v, names)?;
                    let weight = w.as_ref().map_or(Ok(1.0), |w| json_f64(&w[i]))?;
                    types.push((idx, weight));
                }
            }
            v => types.push((resolve(self, v, names)?, 1.0)),
        }
        let vec3 = |k: &str| -> Result<[f64; 3]> {
            match e.get(k)? {
                None => Ok([0.0; 3]),
                Some(a) => {
                    let a = a.array()?;
                    Ok([json_f64(&a[0])?, json_f64(&a[1])?, json_f64(&a[2])?])
                }
            }
        };
        let orient = |add: &str, set: &str| -> Result<Orient> {
            if e.has(add) {
                Ok(Orient::Add(FRange::read(
                    e.get(add)?.as_ref(),
                    (0.0, 0.0),
                    true,
                )?))
            } else if e.has(set) {
                Ok(Orient::Set(FRange::read(
                    e.get(set)?.as_ref(),
                    (0.0, 0.0),
                    true,
                )?))
            } else {
                Ok(Orient::Keep)
            }
        };
        let turn = |v: &Value| -> Result<Turn> {
            // Numbers are read as their text (90 -> "90").
            let s = match v {
                Value::Number(n) => n.to_string(),
                v => v.as_str().unwrap_or_default().to_string(),
            };
            Turn::parse(&if s.starts_with("ROTATION_") {
                s.to_string()
            } else {
                format!("ROTATION_{s}")
            })
        };
        let turns = match e.get("Rotation")? {
            None => vec![Turn(0)],
            Some(r) => match &r.v {
                Value::Array(a) => a.iter().map(turn).collect::<Result<_>>()?,
                v => vec![turn(v)?],
            },
        };
        let yaw_mode = match e.str_or("YawMode", "NODE")?.as_str() {
            "NODE" => YawMode::Node,
            "SUM" => YawMode::Sum,
            "PREFAB" => YawMode::Prefab,
            m => bail!("bad yaw mode {m}"),
        };
        Ok(ChildEntry {
            types,
            anchor: vec3("Anchor")?,
            offset: vec3("Offset")?,
            limit: if e.has("ChildrenLimit") {
                Some(Range::read(e.get("ChildrenLimit")?.as_ref(), (0.0, 0.0))?)
            } else {
                None
            },
            repeat: if e.has("Repeat") {
                Range::read(e.get("Repeat")?.as_ref(), (0.0, 0.0))?
            } else {
                Range::Constant(1.0)
            },
            pitch: orient("PitchAdd", "PitchSet")?,
            yaw: orient("YawAdd", "YawSet")?,
            chance: e.f64_or("Chance", 1.0)?,
            turns,
            yaw_mode,
        })
    }
}

fn read_cover(seed: SeedPath, n: &Node) -> Result<CoverEntry> {
    let seed = seed.append(SALT_COVER);
    let types = parse_cells(&n.req("Type")?.v)?;
    let weights: Vec<f64> = match n.get("Weight")? {
        Some(w) => w.array()?.iter().map(json_f64).collect::<Result<_>>()?,
        None => vec![1.0; types.len()],
    };
    let offset = n.i32_or("Offset", 0)?;
    Ok(CoverEntry {
        parts: types
            .into_iter()
            .zip(weights)
            .map(|(c, w)| (c, offset, w))
            .collect(),
        height: match n.get("HeightThreshold")? {
            Some(h) => Some(Curve::read(seed, &h)?),
            None => None,
        },
        mask: Mask::read(seed, n.get("NoiseMask")?.as_ref())?,
        density: if n.has("Density") {
            Some(n.req("Density")?.as_f64()?)
        } else {
            None
        },
        parents: match n.get("Parent")? {
            Some(p) => Some(
                parse_cells(&p.v)?
                    .iter()
                    .map(|c| (c.block, c.fluid))
                    .collect(),
            ),
            None => None,
        },
        ceiling: n.str_or("AnchorType", "FLOOR")? == "CEILING",
    })
}

/// Reads the cave types of a zone (`Zones/<zone>/Cave/Caves.json`).
pub fn read_zone(
    src: &Source,
    zone_seed: SeedPath,
    zones: &[super::zones::Zone],
    zi: usize,
    names: &mut Names,
) -> Result<Vec<CaveType>> {
    let zone = zones[zi].name.as_str();
    let dir = format!("Zones/{zone}/Cave/");
    let path = format!("{dir}Caves.json");
    if !src.exists(&path) {
        return Ok(vec![]);
    }
    let caves = Node::new(src, &*src.json(&path)?)?;
    let seed = zone_seed.append(SALT_CAVES);
    let mut out = Vec::new();
    for t in caves.req("Types")?.array()? {
        let t = Node::new(src, &t)?;
        let name = t.req("Name")?.as_str()?.to_string();
        let tseed = seed.append_str(&format!("-\"{name}\"")).append(SALT_TYPE);
        out.push(
            read_type(src, tseed, &dir, &name, &t, names, zones, zi)
                .map_err(|e| anyhow!("cave type {name}: {e:#}"))?,
        );
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn read_type(
    src: &Source,
    seed: SeedPath,
    dir: &str,
    name: &str,
    t: &Node,
    names: &mut Names,
    zones: &[super::zones::Zone],
    zi: usize,
) -> Result<CaveType> {
    let points = PointGen::read(seed, &t.req("EntryPoints")?)?;
    let mut l = Loader {
        src,
        dir: dir.to_string(),
        seed,
        by_name: HashMap::new(),
        nodes: vec![],
        supported: true,
    };
    let entry_v = t.req("Entry")?;
    let entry = match &entry_v.v {
        Value::Object(_) => {
            let n = NAME_ENTRY.then_str(&names.entry.to_string());
            names.entry += 1;
            l.load(n, None, &entry_v.v, names)?
        }
        Value::String(s) => {
            if s.starts_with("Zones.") {
                // Entries in another zone's folder: not built yet.
                l.supported = false;
                0
            } else {
                l.named(s, names)?
            }
        }
        v => bail!("bad entry {v}"),
    };
    let yaw = FRange::read(t.get("Yaw")?.as_ref(), (-180.0, 180.0), true)?;
    let pitch = FRange::read(t.get("Pitch")?.as_ref(), (-15.0, -15.0), true)?;
    let depth = FRange::read(t.get("Depth")?.as_ref(), (80.0, 80.0), false)?;
    let factors = Curve::read(seed, &t.req("HeightRadiusFactor")?)?;
    let biome_mask = match t.get("BiomeMask")? {
        Some(m) => BiomeFlags::read(&m, zones, zi)?,
        None => None,
    };
    let mask = match t.get("BlockMask")? {
        None => BlockMask::allow(),
        Some(m) => BlockMask::read(&m)?,
    };
    let map = Mask::read(seed, t.get("NoiseMask")?.as_ref())?;
    let height = match t.get("HeightThreshold")? {
        Some(h) => Some(Curve::read(seed, &h)?),
        None => None,
    };
    let fixed_entry = if t.has("FixedEntryHeight") {
        let r = Range::read(t.get("FixedEntryHeight")?.as_ref(), (0.0, 0.0))?;
        let noise = match t.get("FixedEntryHeightNoise")? {
            Some(p) => Some(Prop::read(seed, &p)?),
            None => None,
        };
        Some((r, noise))
    } else {
        None
    };
    let fluid = match t.get("FluidLevel")? {
        None => (Cell::default(), -1),
        Some(f) => {
            let mut c = match f.get("Block")? {
                Some(b) => parse_block(b.as_str()?)?,
                None => Cell::default(),
            };
            if let Some(fl) = f.get("Fluid")? {
                c.fluid = super::blocks::fluid_id(fl.as_str()?);
            }
            (c, f.req("Height")?.as_i32()?)
        }
    };
    let max_size = match t.get("MaximumSize")? {
        Some(m) => m.as_f64()?.trunc(),
        None => floor(points.interval()) as f64,
    };
    let nodes: Vec<NodeType> = l.nodes.into_iter().map(|n| n.unwrap()).collect();
    if nodes.is_empty() {
        l.supported = false;
    }
    Ok(CaveType {
        name: name.to_string(),
        biome_mask,
        nodes,
        entry,
        yaw,
        pitch,
        depth,
        factors,
        points,
        mask,
        map,
        height,
        fixed_entry,
        fluid,
        surface_limited: t.raw("SurfaceLimited").as_bool().unwrap_or(true),
        submerge: t.raw("Submerge").as_bool().unwrap_or(false),
        max_size,
        supported: l.supported,
        env: super::blocks::read_env(t)?,
    })
}

/// One node of a grown cave.
pub struct CaveNode {
    node: usize,
    shape: Shape,
    seed_offset: i32,
    yaw: f32,
    pitch: f32,
    /// The shape's box grown by its prefabs' boxes: (low x, y, z, high
    /// x, y, z).
    bounds: Option<[i32; 6]>,
    prefabs: Vec<CavePrefab>,
}

/// A prefab a node placed.
struct CavePrefab {
    path: String,
    turn: Turn,
    /// Its entry in the node type.
    entry: usize,
    at: [i32; 3],
    /// (low x, low z, high x, high z)
    bounds: [i32; 4],
}

impl CaveNode {
    fn new(node: usize, shape: Shape, seed_offset: i32, yaw: f32, pitch: f32) -> CaveNode {
        // A box that is flat along an axis has no geometry.
        let bounds = shape
            .bounds()
            .filter(|(l, h)| h[0] > l[0] && h[1] > l[1] && h[2] > l[2])
            .map(|(l, h)| [l[0], l[1], l[2], h[0], h[1], h[2]]);
        CaveNode {
            node,
            shape,
            seed_offset,
            yaw,
            pitch,
            bounds,
            prefabs: vec![],
        }
    }
}

/// A random offset between two bounds (no draw when they are equal).
fn between(min: i32, max: i32, r: &mut Lcg) -> i32 {
    if max <= min {
        min
    } else {
        r.next_int(max - min) + min
    }
}

/// A grown cave: its nodes with geometry, by chunk, in carving order.
pub struct Cave {
    nodes: Vec<CaveNode>,
    by_chunk: HashMap<(i32, i32), Vec<usize>>,
}

/// What growing a cave needs from the world: heights and biome checks.
pub trait Ground {
    fn height(&mut self, x: i32, z: i32) -> i32;
}

fn direction(pitch: f32, yaw: f32, l: f64) -> [f64; 3] {
    let (sp, cp) = (crate::trig::sin(pitch), crate::trig::cos(pitch));
    let (sy, cy) = (crate::trig::sin(yaw), crate::trig::cos(yaw));
    [(sp * cy) as f64 * l, cp as f64 * l, (sp * sy) as f64 * l]
}

impl CaveType {
    fn shape(
        &self,
        nt: &NodeType,
        r: &mut Lcg,
        parent: Option<&CaveNode>,
        child: Option<&ChildEntry>,
        origin: [f64; 3],
        yaw: f32,
        pitch: f32,
        store: &Store,
    ) -> Result<Shape> {
        let g = &nt.shape;
        // A prefab parent turns its children's offsets with it.
        let parent_turn = parent.and_then(|p| match &p.shape {
            Shape::Prefab { turn, .. } => Some(*turn),
            _ => None,
        });
        let mut offset = child.map_or([0.0; 3], |c| c.offset);
        if let Some(t) = parent_turn {
            offset = turn_xz(t, offset);
        }
        let with = |o: [f64; 3]| [o[0] + offset[0], o[1] + offset[1], o[2] + offset[2]];
        Ok(match g.kind {
            ShapeKind::Prefab => {
                let ps = g.prefab.as_ref().unwrap();
                let paths = ps.paths(store)?;
                let path = paths[r.next_int(paths.len() as i32) as usize].clone();
                let (o, turn) = match child {
                    None => (origin, Turn(r.next_int(4) as u8)),
                    Some(c) => {
                        let mut t = if c.turns.len() == 1 {
                            c.turns[0]
                        } else {
                            c.turns[r.next_int(c.turns.len() as i32) as usize]
                        };
                        if let Some(pt) = parent_turn {
                            t = t.add(pt);
                        }
                        (with(origin), t)
                    }
                };
                let prefab = store.get(&path)?;
                let sp = store.spread(&path)?;
                let (ax, az) = (turn.x(sp[0], sp[1]), turn.z(sp[0], sp[1]));
                let (bx, bz) = (turn.x(sp[2], sp[3]), turn.z(sp[2], sp[3]));
                let low = [
                    floor(o[0] + ax.min(bx) as f64),
                    floor(o[1] + prefab.min[1] as f64),
                    floor(o[2] + az.min(bz) as f64),
                ];
                let high = [
                    ceil(o[0] + ax.max(bx) as f64),
                    ceil(o[1] + prefab.max[1] as f64),
                    ceil(o[2] + az.max(bz) as f64),
                ];
                Shape::Prefab {
                    o,
                    path,
                    prefab,
                    turn,
                    low,
                    high,
                }
            }
            ShapeKind::Line | ShapeKind::Unsupported => {
                let l = g.length.value(r.next_double());
                Shape::Line {
                    o: origin,
                    v: direction(pitch, yaw, l),
                }
            }
            ShapeKind::Tube { rounded } => {
                let l = g.length.value(r.next_double());
                let v = direction(pitch, yaw, l);
                let r1 = if g.inherit {
                    match parent.map(|p| &p.shape) {
                        Some(Shape::Tube { r2, .. }) => *r2,
                        _ => range_draw(&g.radius, r),
                    }
                } else {
                    g.radius.value(r.next_double())
                };
                let r2 = g.radius.value(r.next_double());
                let mut rm = (r2 - r1) * 0.5 + r1;
                if let Some(m) = &g.middle {
                    rm = m.value(r.next_double());
                }
                let o = with(origin);
                let big = r1.max(r2);
                let low = [
                    floor(o[0].min(o[0] + v[0]) - big),
                    floor(o[1].min(o[1] + v[1]) - big),
                    floor(o[2].min(o[2] + v[2]) - big),
                ];
                let high = [
                    ceil(o[0].max(o[0] + v[0]) + big),
                    ceil(o[1].max(o[1] + v[1]) + big),
                    ceil(o[2].max(o[2] + v[2]) + big),
                ];
                Shape::Tube {
                    o,
                    v,
                    r1,
                    r2,
                    rm,
                    rounded,
                    low,
                    high,
                }
            }
            ShapeKind::Ellipsoid => {
                let rr = [
                    range_draw(&g.radius_xyz[0], r),
                    range_draw(&g.radius_xyz[1], r),
                    range_draw(&g.radius_xyz[2], r),
                ];
                let o = with(origin);
                let low = [
                    floor((o[0] - rr[0]).min(o[0] + rr[0])),
                    floor((o[1] - rr[1]).min(o[1] + rr[1])),
                    floor((o[2] - rr[2]).min(o[2] + rr[2])),
                ];
                let high = [
                    ceil((o[0] - rr[0]).max(o[0] + rr[0])),
                    ceil((o[1] - rr[1]).max(o[1] + rr[1])),
                    ceil((o[2] - rr[2]).max(o[2] + rr[2])),
                ];
                Shape::Ellipsoid {
                    o,
                    r: rr,
                    low,
                    high,
                }
            }
        })
    }

    /// The biome mask's bits for the biome under a point (all when the
    /// type has no mask).
    fn flags(&self, biome: &mut dyn FnMut(i32, i32) -> i32, p: [f64; 3]) -> i32 {
        match &self.biome_mask {
            None => 7,
            Some(m) => m.eval(biome(floor(p[0]), floor(p[2]))),
        }
    }

    /// Grows the cave whose entry point is (x, z), from ground height `y`;
    /// `biome` gives the biome id of a column.
    pub fn grow(
        &self,
        seed: i32,
        x: i32,
        y: i32,
        z: i32,
        store: &Store,
        biome: &mut dyn FnMut(i32, i32) -> i32,
    ) -> Result<Cave> {
        let off = java::mix(java::mix4(seed as i64, x as i64, y as i64, z as i64)) as i32;
        let mut r = Lcg::new(off as i64);
        let oy = match &self.fixed_entry {
            None => y,
            Some((range, noise)) => {
                let v = match noise {
                    Some(p) => p.get2(seed.wrapping_add(off), x as f64, z as f64),
                    None => 0.5,
                };
                floor(range.value(v))
            }
        };
        let mut cave = Cave {
            nodes: vec![],
            by_chunk: HashMap::new(),
        };
        let origin = [x as f64, oy as f64, z as f64];
        let start = self.flags(biome, origin);
        if start & 1 == 0 {
            cave.compile(self);
            return Ok(cave);
        }
        let depth = floor(self.depth.get(&mut r) as f64);
        let nt = &self.nodes[self.entry];
        let yaw = self.yaw.get(&mut r);
        let pitch = self.pitch.get(&mut r);
        let so = r.next_i32();
        let shape = self.shape(nt, &mut r, None, None, origin, yaw, pitch, store)?;
        let end = self.flags(biome, shape.end());
        if end & 1 != 0 {
            let mut node = CaveNode::new(self.entry, shape, seed.wrapping_add(so), yaw, pitch);
            // A node the mask does not let populate still leads on.
            if start & end & 2 == 0 {
                node.bounds = None;
            }
            let idx = cave.add(node);
            self.grow_from(seed, &mut cave, idx, depth, &mut r, store, biome)?;
        }
        cave.compile(self);
        Ok(cave)
    }

    /// Places the prefabs of a child node (with geometry) inside it, with
    /// a random sequence of its own: per entry, a number of tries at random
    /// columns of the node's box (grown by the prefabs placed so far), at
    /// its floor, ceiling or middle height.
    fn place_prefabs(
        &self,
        seed: i32,
        parent: &Shape,
        node: &mut CaveNode,
        store: &Store,
    ) -> Result<()> {
        let nt = &self.nodes[node.node];
        if nt.prefabs.is_empty() {
            return Ok(());
        }
        let mut r = Lcg::new(seed.wrapping_add(node.seed_offset) as i64);
        for (ei, e) in nt.prefabs.iter().enumerate() {
            let tries = floor(e.iterations.value(r.next_double()));
            for _ in 0..tries {
                let Some(b) = node.bounds else {
                    return Ok(());
                };
                let x = between(b[0], b[3], &mut r);
                let z = between(b[2], b[5], &mut r);
                if !e.map.test(seed, x, z) {
                    continue;
                }
                let (xf, zf) = (x as f64, z as f64);
                let base = match e.placement {
                    Placement::Ceiling => node.shape.ceiling_at(self, seed, xf, zf),
                    Placement::Floor => node.shape.floor_at(self, seed, xf, zf),
                    Placement::Middle => ((b[4] - b[1]) as f64 * 0.5 + b[1] as f64) as i32,
                };
                let y = if base == -1 {
                    -1
                } else {
                    let d = match &e.displacement {
                        None => 0.0,
                        Some(range) => range.value(java::random4(
                            seed as i64,
                            x as i64,
                            z as i64,
                            seed.wrapping_add(node.seed_offset) as i64,
                        )),
                    };
                    (base as f64 + d) as i32
                };
                if y == -1
                    || !height_rule(e.height.as_ref(), seed, x, z, y, &mut r)
                    || parent.replaces(self, seed, xf, zf, y)
                {
                    continue;
                }
                let (list, sum) = e.list(store)?;
                let path = pick_weighted(list, *sum, r.next_double())
                    .ok_or_else(|| anyhow!("no cave prefab picked"))?
                    .to_string();
                let turn = e.turns[r.next_int(e.turns.len() as i32) as usize];
                let p = store.get(&path)?;
                let [x0, z0, x1, z1] = p.turned(turn);
                let pb = [x + x0, y + p.min[1], z + z0, x + x1, y + p.max[1], z + z1];
                if let Some(nb) = node.bounds.as_mut() {
                    for k in 0..3 {
                        nb[k] = nb[k].min(pb[k]);
                        nb[k + 3] = nb[k + 3].max(pb[k + 3]);
                    }
                }
                node.prefabs.push(CavePrefab {
                    path,
                    turn,
                    entry: ei,
                    at: [x, y, z],
                    bounds: [pb[0], pb[2], pb[3], pb[5]],
                });
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn grow_from(
        &self,
        seed: i32,
        cave: &mut Cave,
        parent: usize,
        depth: i32,
        r: &mut Lcg,
        store: &Store,
        biome: &mut dyn FnMut(i32, i32) -> i32,
    ) -> Result<()> {
        if depth <= 0 {
            return Ok(());
        }
        let pt = &self.nodes[cave.nodes[parent].node];
        let mut order: Vec<usize> = (0..pt.children.len()).collect();
        if pt.child_count.is_some() && !order.is_empty() {
            for i in (1..order.len()).rev() {
                let j = r.next_int(i as i32 + 1) as usize;
                order.swap(i, j);
            }
        }
        let count = match &pt.child_count {
            None => i32::MAX,
            Some(c) => floor(range_draw(c, r)),
        };
        let mut made = 0;
        for ci in order {
            let ce = &pt.children[ci];
            let repeat = floor(range_draw(&ce.repeat, r));
            for _ in 0..repeat {
                if !(r.next_double() < ce.chance) {
                    continue;
                }
                if made >= count {
                    return Ok(());
                }
                let p = &cave.nodes[parent];
                let parent_turn = match &p.shape {
                    Shape::Prefab { turn, .. } => Some(*turn),
                    _ => None,
                };
                let origin = if ce.anchor == [0.0; 3] {
                    p.shape.end()
                } else {
                    // A turned prefab parent turns the anchor around the
                    // middle of its cell box.
                    let a = match parent_turn {
                        Some(t) if t.0 != 0 => {
                            let v = turn_xz(
                                t,
                                [ce.anchor[0] - 0.5, ce.anchor[1] - 0.5, ce.anchor[2] - 0.5],
                            );
                            [v[0] + 0.5, v[1] + 0.5, v[2] + 0.5]
                        }
                        _ => ce.anchor,
                    };
                    p.shape.anchor(a)
                };
                let ti = pick(&ce.types, r);
                let nt = &self.nodes[ti];
                let at = |v: [f64; 3]| (floor(v[0]), floor(v[1]), floor(v[2]));
                let (ox, oy, oz) = at(origin);
                if !height_ok(&nt.height, seed, ox, oy, oz) {
                    continue;
                }
                let yaw = ce.yaw.apply(ce.yaw_mode.combine(p.yaw, parent_turn), r);
                let pitch = ce.pitch.apply(p.pitch, r);
                let hash = r.next_i32();
                let shape = self.shape(
                    nt,
                    r,
                    Some(&cave.nodes[parent]),
                    Some(ce),
                    origin,
                    yaw,
                    pitch,
                    store,
                )?;
                let (ex, ey, ez) = at(shape.end());
                if !height_ok(&nt.height, seed, ex, ey, ez) {
                    continue;
                }
                let flags = self.flags(biome, shape.end());
                if flags & 1 == 0 {
                    if flags & 4 == 0 {
                        // No more repeats of this child entry.
                        break;
                    }
                    continue;
                }
                let mut node = CaveNode::new(ti, shape, hash, yaw, pitch);
                if flags & 2 == 0 {
                    node.bounds = None;
                }
                if node.bounds.is_some() {
                    self.place_prefabs(seed, &cave.nodes[parent].shape, &mut node, store)?;
                }
                let idx = cave.add(node);
                let mut next = depth - 1;
                if let Some(l) = &ce.limit {
                    let lim = floor(range_draw(l, r));
                    if lim < next {
                        next = lim;
                    }
                }
                self.grow_from(seed, cave, idx, next, r, store, biome)?;
                made += 1;
            }
        }
        Ok(())
    }
}

impl Cave {
    fn add(&mut self, n: CaveNode) -> usize {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    /// Lists, per chunk, the nodes with geometry that reach it, by node
    /// priority (stable).
    fn compile(&mut self, t: &CaveType) {
        for (i, n) in self.nodes.iter().enumerate() {
            let Some(b) = n.bounds else {
                continue;
            };
            for cx in b[0] >> 5..=b[3] >> 5 {
                for cz in b[2] >> 5..=b[5] >> 5 {
                    self.by_chunk.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        for v in self.by_chunk.values_mut() {
            v.sort_by_key(|&i| t.nodes[self.nodes[i].node].priority);
        }
    }

    /// Carves the nodes reaching chunk (cx, cz) into it, then pastes
    /// their prefabs that reach it, node by node.
    #[allow(clippy::too_many_arguments)]
    pub fn carve(
        &self,
        t: &CaveType,
        seed: i32,
        cx: i32,
        cz: i32,
        out: &mut Chunk,
        info: &dyn BlockInfo,
        store: &Store,
    ) -> Result<()> {
        let Some(list) = self.by_chunk.get(&(cx, cz)) else {
            return Ok(());
        };
        for &i in list {
            let n = &self.nodes[i];
            if let Shape::Prefab {
                o, prefab, turn, ..
            } = &n.shape
            {
                // A prefab node is pasted whole: no fill, no covers.
                let ps = t.nodes[n.node].shape.prefab.as_ref().unwrap();
                let mask = ps
                    .mask
                    .as_ref()
                    .map(|m| move |cur: Cell, next: Cell| m.replaces(cur, next));
                let how = Paste {
                    at: [floor(o[0]), floor(o[1]), floor(o[2])],
                    turn: *turn,
                    priority: 8,
                    fit: false,
                    mask: mask.as_ref().map(|m| m as &dyn Fn(Cell, Cell) -> bool),
                    seed: java::mix2(o[0].to_bits() as i64, o[2].to_bits() as i64)
                        .wrapping_mul(1406794441),
                    spawn: None,
                    env: t.nodes[n.node].env.or(t.env),
                };
                paste(store, prefab, &how, cx, cz, out, &mut |_, _| 0)?;
                continue;
            }
            let mut r = Lcg::new(seed.wrapping_add(n.seed_offset) as i64);
            carve_node(t, n, seed, cx, cz, out, info, &mut r);
        }
        for &i in list {
            let n = &self.nodes[i];
            for cp in &n.prefabs {
                if !super::placement::touches_chunk(cx, cz, cp.bounds) {
                    continue;
                }
                let e = &t.nodes[n.node].prefabs[cp.entry];
                let mask = e
                    .mask
                    .as_ref()
                    .map(|m| move |cur: Cell, next: Cell| m.replaces(cur, next));
                let how = Paste {
                    at: cp.at,
                    turn: cp.turn,
                    priority: if t.submerge { 39 } else { 7 },
                    fit: false,
                    mask: mask.as_ref().map(|m| m as &dyn Fn(Cell, Cell) -> bool),
                    seed: java::mix(java::mix2(cp.at[0] as i64, cp.at[2] as i64))
                        .wrapping_mul(-99562191),
                    spawn: None,
                    env: t.env,
                };
                let p = store.get(&cp.path)?;
                paste(store, &p, &how, cx, cz, out, &mut |_, _| 0)?;
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn carve_node(
    t: &CaveType,
    n: &CaveNode,
    seed: i32,
    cx: i32,
    cz: i32,
    out: &mut Chunk,
    info: &dyn BlockInfo,
    r: &mut Lcg,
) {
    let nt = &t.nodes[n.node];
    let env = nt.env.or(t.env);
    let Some((low, high)) = n.shape.bounds() else {
        return;
    };
    let (bx, bz) = (cx * 32, cz * 32);
    for x in low[0].max(bx)..=high[0].min(bx + 31) {
        let lx = (x - bx) as usize;
        for z in low[2].max(bz)..=high[2].min(bz + 31) {
            let lz = (z - bz) as usize;
            let mut top = high[1];
            let mut limited = false;
            if t.surface_limited {
                let h = out.height(lx, lz, info);
                if top >= h {
                    top = h;
                    limited = true;
                }
            }
            let (mut lowest, mut lowest_p) = (i32::MAX, i32::MAX);
            let (mut highest, mut highest_p) = (i32::MIN, i32::MIN);
            for y in low[1]..=top {
                if !n.shape.replaces(t, seed, x as f64, z as f64, y) {
                    continue;
                }
                lowest_p = lowest_p.min(y);
                highest_p = highest_p.max(y);
                let cur = out.get(lx, y, lz);
                if t.surface_limited && cur.block == 0 {
                    continue;
                }
                let fill = t.filling(nt, y, r);
                if t.mask.replaces(cur, fill) {
                    if out.set_block_cave(lx, y, lz, 6, fill) {
                        out.set_env(lx, y, lz, env);
                        lowest = lowest.min(y);
                        highest = highest.max(y);
                    }
                    if out.set_fluid_cave(lx, y, lz, 6, fill.fluid) {
                        out.set_env(lx, y, lz, env);
                        lowest = lowest.min(y);
                        highest = highest.max(y);
                    }
                }
            }
            for c in &nt.covers {
                let (cell, off) = pick_part(&c.parts, r);
                let y = if !c.ceiling {
                    if lowest != i32::MAX && lowest_p == lowest {
                        lowest - 1 + off
                    } else {
                        -1
                    }
                } else if limited {
                    -1
                } else if highest != i32::MIN && highest_p == highest {
                    highest + 1 - off
                } else {
                    -1
                };
                if y < 0 {
                    continue;
                }
                if let Some(d) = c.density {
                    if !(java::random3(seed.wrapping_add(n.seed_offset) as i64, x as i64, z as i64)
                        <= d)
                    {
                        continue;
                    }
                }
                if let Some(h) = &c.height {
                    let v = h.at(
                        seed,
                        x as f64,
                        z as f64,
                        y,
                        h.context(seed, x as f64, z as f64),
                    ) as f64;
                    if !(v > 0.0 && (v >= 1.0 || v > r.next_double())) {
                        continue;
                    }
                }
                if !c.mask.test(seed, x, z) {
                    continue;
                }
                let py = y + if c.ceiling { 1 } else { -1 };
                if !(0..HEIGHT as i32).contains(&py) {
                    continue;
                }
                let p = out.get(lx, py, lz);
                let ok = match &c.parents {
                    None => !(p.block == 0 && p.fluid == 0),
                    Some(ps) => ps.contains(&(p.block, p.fluid)),
                };
                if ok {
                    if out.set_block_cave(lx, y, lz, 5, cell) {
                        out.set_env(lx, y, lz, env);
                    }
                    if out.set_fluid_cave(lx, y, lz, 5, cell.fluid) {
                        out.set_env(lx, y, lz, env);
                    }
                }
            }
            for (y, ceiling) in [
                (lowest.wrapping_sub(1), true),
                (highest.wrapping_add(1), false),
            ] {
                if !(0..HEIGHT as i32).contains(&y) {
                    continue;
                }
                let prio = out.prio(lx, y, lz);
                let drop = prio == 3
                    || (prio == 5 && {
                        let c = out.get(lx, y, lz);
                        info.needs_support(c.block, c.rotation, !ceiling)
                    });
                if drop {
                    let fill = t.filling(nt, y, r);
                    out.override_cell(lx, y, lz, 6, fill);
                }
            }
        }
    }
}

fn pick_part(parts: &[(Cell, i32, f64)], r: &mut Lcg) -> (Cell, i32) {
    let list: Vec<((Cell, i32), f64)> = parts.iter().map(|p| ((p.0, p.1), p.2)).collect();
    pick(&list, r)
}

/// The prefabs a grown cave placed: (path, quarter turns, position).
pub type PlacedPrefabs = Vec<(String, u8, [i32; 3])>;

/// A grown cave as listed: its entry point, how many nodes are carved,
/// and the prefabs it placed.
pub type GrownCave = ((i32, i32), usize, PlacedPrefabs);

/// Grown caves kept at most.
const GROWN: usize = 2048;

/// Turned-down entry points kept at most.
const REJECTED: usize = 32768;

type CaveKey = (usize, usize, i32, i32);

/// Entry points checked so far, with their last use: the cave grown
/// there, or `None` where the point's zone, map or height rule turned it
/// down. Beyond `GROWN` caves (or `REJECTED` turned-down points) the least
/// recently used half goes; checking a point again gives the same answer.
#[derive(Default)]
struct Grown {
    caves: super::fx::FxMap<CaveKey, (Option<std::sync::Arc<Cave>>, u64)>,
    kept: usize,
    clock: u64,
}

impl Grown {
    fn get(&mut self, k: CaveKey) -> Option<Option<std::sync::Arc<Cave>>> {
        self.clock += 1;
        let clock = self.clock;
        self.caves.get_mut(&k).map(|e| {
            e.1 = clock;
            e.0.clone()
        })
    }

    /// Keeps a point's answer (or the one another thread kept first) and
    /// gives it.
    fn insert(
        &mut self,
        k: CaveKey,
        c: Option<std::sync::Arc<Cave>>,
    ) -> Option<std::sync::Arc<Cave>> {
        self.clock += 1;
        let clock = self.clock;
        let kept = match self.caves.entry(k) {
            std::collections::hash_map::Entry::Occupied(e) => e.get().0.clone(),
            std::collections::hash_map::Entry::Vacant(e) => {
                self.kept += usize::from(c.is_some());
                e.insert((c, clock)).0.clone()
            }
        };
        if self.kept > GROWN || self.caves.len() - self.kept > REJECTED {
            self.trim();
        }
        kept
    }

    /// Drops the least recently used half of the caves and of the
    /// turned-down points.
    fn trim(&mut self) {
        let cut =
            |grown: bool,
             caves: &super::fx::FxMap<CaveKey, (Option<std::sync::Arc<Cave>>, u64)>| {
                let mut clocks: Vec<u64> = caves
                    .values()
                    .filter(|e| e.0.is_some() == grown)
                    .map(|e| e.1)
                    .collect();
                if clocks.is_empty() {
                    return 0;
                }
                let mid = clocks.len() / 2;
                *clocks.select_nth_unstable(mid).1
            };
        let (cave_cut, point_cut) = (cut(true, &self.caves), cut(false, &self.caves));
        self.caves.retain(|_, e| {
            if e.0.is_some() {
                e.1 >= cave_cut
            } else {
                e.1 >= point_cut
            }
        });
        self.kept = self.caves.values().filter(|e| e.0.is_some()).count();
    }
}

/// The cave types of all zones, and the caves grown so far.
pub struct Caves {
    /// Per zone, its cave types.
    pub zones: Vec<Vec<CaveType>>,
    /// Caves grown so far, with their last use; beyond `GROWN` the least
    /// recently used go (growing one again gives the same cave).
    grown: std::sync::Mutex<Grown>,
}

impl Caves {
    pub fn new(zones: Vec<Vec<CaveType>>) -> Self {
        Caves {
            zones,
            grown: Default::default(),
        }
    }

    /// The caves of type `ti` of zone `zi` whose entry points fall in a
    /// rectangle (that pass the zone, mask and height rules): their entry
    /// point, how many nodes are carved, and the prefabs their nodes
    /// placed, as (path, turn, position).
    #[allow(clippy::too_many_arguments)]
    pub fn prefabs_in(
        &self,
        seed: i32,
        zi: usize,
        ti: usize,
        low: (f64, f64),
        high: (f64, f64),
        zone_at: &mut dyn FnMut(i32, i32) -> usize,
        height: &mut dyn FnMut(i32, i32) -> i32,
        biome: &mut dyn FnMut(i32, i32) -> i32,
        store: &Store,
    ) -> Result<Vec<GrownCave>> {
        let t = &self.zones[zi][ti];
        let mut points = Vec::new();
        t.points
            .collect(seed, low, high, |x, z| points.push((x, z)));
        let mut out = Vec::new();
        for (px, pz) in points {
            let (x, z) = (floor(px), floor(pz));
            if zone_at(x, z) != zi || !t.map.test(seed, x, z) {
                continue;
            }
            let h = height(x, z);
            if t.height.is_some() && !height_ok(&t.height, seed.wrapping_add(-173220171), x, h, z) {
                continue;
            }
            let cave = t.grow(seed, x, h, z, store, biome)?;
            let list = cave
                .nodes
                .iter()
                .flat_map(|n| n.prefabs.iter().map(|p| (p.path.clone(), p.turn.0, p.at)))
                .collect();
            let carved = cave.nodes.iter().filter(|n| n.bounds.is_some()).count();
            out.push(((x, z), carved, list));
        }
        Ok(out)
    }

    /// Carves every supported cave reaching chunk (cx, cz), zone by zone and
    /// type by type. `zone_at` names the zone of a column, `height` its
    /// ground height.
    #[allow(clippy::too_many_arguments)]
    pub fn carve(
        &self,
        seed: i32,
        cx: i32,
        cz: i32,
        out: &mut Chunk,
        info: &dyn BlockInfo,
        zone_at: &mut dyn FnMut(i32, i32) -> usize,
        height: &mut dyn FnMut(i32, i32) -> i32,
        only: &dyn Fn(usize, usize) -> bool,
        biome: &mut dyn FnMut(i32, i32) -> i32,
        store: &Store,
    ) -> Result<()> {
        for zi in 0..self.zones.len() {
            for ti in 0..self.zones[zi].len() {
                let t = &self.zones[zi][ti];
                if !t.supported || !only(zi, ti) {
                    continue;
                }
                let m = t.max_size;
                let mut points = Vec::new();
                t.points.collect(
                    seed,
                    ((cx * 32) as f64 - m, (cz * 32) as f64 - m),
                    ((cx * 32 + 31) as f64 + m, (cz * 32 + 31) as f64 + m),
                    |x, z| points.push((x, z)),
                );
                for (px, pz) in points {
                    let (x, z) = (floor(px), floor(pz));
                    let t = &self.zones[zi][ti];
                    // Checked points are kept (shared by the threads): the
                    // answer, and the cave grown, are the same whoever
                    // works them out.
                    let key = (zi, ti, x, z);
                    let known = self.grown.lock().unwrap().get(key);
                    let cave = match known {
                        Some(c) => c,
                        None => {
                            let c = if zone_at(x, z) != zi || !t.map.test(seed, x, z) {
                                None
                            } else {
                                let h = height(x, z);
                                if t.height.is_some()
                                    && !height_ok(&t.height, seed.wrapping_add(-173220171), x, h, z)
                                {
                                    None
                                } else {
                                    Some(std::sync::Arc::new(t.grow(seed, x, h, z, store, biome)?))
                                }
                            };
                            self.grown.lock().unwrap().insert(key, c)
                        }
                    };
                    let Some(cave) = cave else {
                        continue;
                    };
                    cave.carve(t, seed, cx, cz, out, info, store)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tubes_round_or_flat_at_their_ends() {
        let mk = |rounded| Shape::Tube {
            o: [0.0, 100.0, 0.0],
            v: [10.0, 0.0, 0.0],
            r1: 2.0,
            r2: 2.0,
            rm: 2.0,
            rounded,
            low: [-2, 98, -2],
            high: [12, 102, 2],
        };
        let t = CaveType {
            name: String::new(),
            biome_mask: None,
            nodes: vec![],
            entry: 0,
            yaw: FRange {
                min: 0.0,
                range: 0.0,
                constant: true,
            },
            pitch: FRange {
                min: 0.0,
                range: 0.0,
                constant: true,
            },
            depth: FRange {
                min: 0.0,
                range: 0.0,
                constant: true,
            },
            factors: Curve::Table {
                values: vec![1.0; HEIGHT],
                lowest_non_one: HEIGHT as i32,
                highest_non_zero: HEIGHT as i32 - 1,
            },
            points: PointGen::empty(),
            mask: BlockMask::allow(),
            map: Mask::Always,
            height: None,
            fixed_entry: None,
            fluid: (Cell::default(), -1),
            surface_limited: false,
            submerge: false,
            max_size: 0.0,
            supported: true,
            env: None,
        };
        assert!(mk(true).replaces(&t, 0, -1.0, 0.0, 100));
        assert!(!mk(false).replaces(&t, 0, -1.0, 0.0, 100));
        assert!(mk(false).replaces(&t, 0, 5.0, 1.0, 100));
    }
}
