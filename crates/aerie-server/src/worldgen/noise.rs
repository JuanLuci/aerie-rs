//! Noise definitions: the functions (simplex, cells, distances, points,
//! constants) and the "properties" built on them (octaves, sums, minimum,
//! maximum, scaling, distortion, formulas...), read from the definition
//! files.
//!
//! A function gives roughly -1..1; a property gives 0..1. Every property
//! leaf carries a seed offset from its seed path ([`SeedPath`]); the world
//! seed is added at evaluation.

use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::java::{self, Text, clamp, fast_round, floor, limit, random2, random3, random4};
use super::load::{Node, SeedPath, json_f64};
use super::simplex;

// Salts a loader appends to the seed path, kept as hash and length.
/// Appended by every noise property definition.
pub const SALT_PROPERTY: Text = Text::known(-1371530879, 14);
/// Appended when a property reads its function.
const SALT_FUNCTION: Text = Text::known(1002549124, 14);
/// Appended by a cell function (its lookup noise sees it).
const SALT_CELL: Text = Text::known(-1126322614, 10);

/// The offset tables of the cell functions, from `worldgen.tsv`.
pub struct Tables {
    pub cell2: Vec<[f64; 2]>,
    pub cell3: Vec<[f64; 3]>,
    pub hex2: Vec<[f64; 2]>,
}

static TABLES: OnceLock<Option<Tables>> = OnceLock::new();

/// Parses the tables `tools/worldgen_tables.py` writes.
pub fn parse_tables(text: &str) -> Option<Tables> {
    let mut cell2 = vec![[0.0; 2]; 256];
    let mut cell3 = vec![[0.0; 3]; 256];
    let (mut n2, mut n3) = (0, 0);
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 4 || line.starts_with('#') {
            continue;
        }
        let i: usize = f[1].parse().ok()?;
        let num = |s: &str| u64::from_str_radix(s, 16).ok().map(f64::from_bits);
        match f[0] {
            "cell2" if i < 256 => {
                cell2[i] = [num(f[2])?, num(f[3])?];
                n2 += 1;
            }
            "cell3" if i < 256 && f.len() >= 5 => {
                cell3[i] = [num(f[2])?, num(f[3])?, num(f[4])?];
                n3 += 1;
            }
            _ => {}
        }
    }
    if n2 != 256 || n3 != 256 {
        return None;
    }
    let hex2 = cell2.iter().map(|v| [v[0] - 0.5, v[1] - 0.5]).collect();
    Some(Tables { cell2, cell3, hex2 })
}

/// The tables built into this server, if `tools/gen.py` wrote them.
pub fn tables() -> Option<&'static Tables> {
    TABLES
        .get_or_init(|| parse_tables(aerie_assets::WORLDGEN_TABLES))
        .as_ref()
}

fn t() -> &'static Tables {
    tables().expect("world generator tables")
}

// ---------------------------------------------------------------------
// Small value types.

/// A number range: one value, a linear range over 0..1, or a piecewise
/// linear curve.
#[derive(Clone, Debug)]
pub enum Range {
    Constant(f64),
    Normal { min: f64, range: f64 },
    Steps { at: Vec<f64>, values: Vec<f64> },
}

impl Range {
    pub fn value(&self, v: f64) -> f64 {
        match self {
            Range::Constant(c) => *c,
            Range::Normal { min, range } => min + range * v,
            Range::Steps { at, values } => {
                if v > at[at.len() - 1] {
                    return values[values.len() - 1];
                }
                let mut min = 0.0;
                for (i, &max) in at.iter().enumerate() {
                    if v < max {
                        if i == 0 {
                            return values[0];
                        }
                        let alpha = (v - min) / (max - min);
                        return values[i - 1] + alpha * (values[i] - values[i - 1]);
                    }
                    min = max;
                }
                0.0
            }
        }
    }

    /// Reads a range: a number, `[a]`, `[min, max]`, `{Min, Max}` or
    /// `{Thresholds, Values}`; `default` when absent.
    pub fn read(n: Option<&Node>, default: (f64, f64)) -> Result<Range> {
        let Some(n) = n else {
            return Ok(if default.0 == default.1 {
                Range::Constant(default.0)
            } else {
                Range::Normal {
                    min: default.0,
                    range: default.1 - default.0,
                }
            });
        };
        match &n.v {
            Value::Null => Range::read(None, default),
            Value::Array(a) => match a.len() {
                1 => Ok(Range::Constant(json_f64(&a[0])?)),
                2 => {
                    let (a, b) = (json_f64(&a[0])?, json_f64(&a[1])?);
                    Ok(Range::Normal {
                        min: a,
                        range: b - a,
                    })
                }
                k => bail!("a range has 1 or 2 values, not {k}"),
            },
            Value::Object(_) => {
                if n.has("Thresholds") && n.has("Values") {
                    let at = n.req("Thresholds")?.array()?;
                    let vals = n.req("Values")?.array()?;
                    let mut a = Vec::new();
                    let mut v = Vec::new();
                    for i in 0..at.len() {
                        a.push(json_f64(&at[i])?);
                        v.push(json_f64(&vals[i])?);
                    }
                    return Ok(Range::Steps { at: a, values: v });
                }
                let min = n.req("Min")?.as_f64()?;
                let max = n.req("Max")?.as_f64()?;
                Ok(Range::Normal {
                    min,
                    range: max - min,
                })
            }
            v => Ok(Range::Constant(json_f64(v)?)),
        }
    }
}

/// A test of a number against one or more closed intervals.
#[derive(Clone, Debug)]
pub enum Threshold {
    Always(bool),
    One(Band),
    Any(Vec<Band>),
}

#[derive(Clone, Copy, Debug)]
pub struct Band {
    pub min: f64,
    pub max: f64,
    half: f64,
}

impl Band {
    pub fn new(min: f64, max: f64) -> Self {
        Self {
            min,
            max,
            half: (max - min) * 0.5,
        }
    }

    pub fn test(&self, d: f64) -> bool {
        self.min <= d && d <= self.max
    }

    /// The band narrowed towards its middle by `factor` (0..1).
    pub fn test_narrowed(&self, d: f64, factor: f64) -> bool {
        let t0 = self.min + self.half * factor;
        let t1 = self.max - self.half * factor;
        t0 <= d && d <= t1
    }
}

impl Threshold {
    pub fn test(&self, d: f64) -> bool {
        match self {
            Threshold::Always(b) => *b,
            Threshold::One(b) => b.test(d),
            Threshold::Any(bs) => bs.iter().any(|b| b.test(d)),
        }
    }

    pub fn test_narrowed(&self, d: f64, factor: f64) -> bool {
        match self {
            Threshold::Always(b) => *b,
            Threshold::One(b) => b.test_narrowed(d, factor),
            Threshold::Any(bs) => bs.iter().any(|b| b.test_narrowed(d, factor)),
        }
    }

    /// Reads a threshold: a number `n` (0..n), `[min, max]` or a list of
    /// such pairs; `default` when absent.
    pub fn read(v: Option<&Value>, default: bool) -> Result<Threshold> {
        match v {
            None | Some(Value::Null) => Ok(Threshold::Always(default)),
            Some(Value::Array(a)) => {
                if a.is_empty() {
                    bail!("a threshold needs at least one entry");
                }
                if a[0].is_array() {
                    let mut out = Vec::new();
                    for e in a {
                        let p = e.as_array().ok_or_else(|| anyhow!("bad threshold"))?;
                        if p.len() != 2 {
                            bail!("threshold entries have two numbers");
                        }
                        out.push(Band::new(json_f64(&p[0])?, json_f64(&p[1])?));
                    }
                    Ok(Threshold::Any(out))
                } else if a.len() != 2 {
                    bail!("threshold entries have two numbers")
                } else {
                    Ok(Threshold::One(Band::new(
                        json_f64(&a[0])?,
                        json_f64(&a[1])?,
                    )))
                }
            }
            Some(v) => Ok(Threshold::One(Band::new(0.0, json_f64(v)?))),
        }
    }
}

// ---------------------------------------------------------------------
// Cells.

/// The nearest (and second nearest) feature point found around a
/// position.
#[derive(Clone, Copy, Debug, Default)]
pub struct Found {
    pub hash: i32,
    pub hash2: i32,
    pub ix: i32,
    pub iy: i32,
    pub iz: i32,
    pub ix2: i32,
    pub iy2: i32,
    pub iz2: i32,
    pub distance: f64,
    pub distance2: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub x2: f64,
    pub y2: f64,
    pub z2: f64,
}

impl Found {
    pub fn empty() -> Self {
        Self {
            distance: f64::INFINITY,
            distance2: f64::INFINITY,
            ..Default::default()
        }
    }

    fn register(&mut self, hash: i32, ix: i32, iy: i32, iz: i32, d: f64, p: [f64; 3]) {
        if d < self.distance {
            self.hash = hash;
            self.ix = ix;
            self.iy = iy;
            self.iz = iz;
            self.distance = d;
            self.x = p[0];
            self.y = p[1];
            self.z = p[2];
        }
    }

    fn register2(&mut self, hash: i32, ix: i32, iy: i32, iz: i32, d: f64, p: [f64; 3]) {
        if d < self.distance {
            self.distance2 = self.distance;
            self.x2 = self.x;
            self.y2 = self.y;
            self.z2 = self.z;
            self.ix2 = self.ix;
            self.iy2 = self.iy;
            self.iz2 = self.iz;
            self.hash2 = self.hash;
            self.distance = d;
            self.x = p[0];
            self.y = p[1];
            self.z = p[2];
            self.ix = ix;
            self.iy = iy;
            self.iz = iz;
            self.hash = hash;
        } else if d < self.distance2 {
            self.distance2 = d;
            self.x2 = p[0];
            self.y2 = p[1];
            self.z2 = p[2];
            self.ix2 = ix;
            self.iy2 = iy;
            self.iz2 = iz;
            self.hash2 = hash;
        }
    }
}

/// How the distance to a feature point is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Euclidean,
    Manhattan,
    Natural,
    Max,
}

impl Metric {
    fn parse(s: &str) -> Result<Metric> {
        Ok(match s {
            "EUCLIDEAN" => Metric::Euclidean,
            "MANHATTAN" => Metric::Manhattan,
            "NATURAL" => Metric::Natural,
            "MAX" => Metric::Max,
            _ => bail!("unknown distance mode {s}"),
        })
    }

    fn d2(self, dx: f64, dy: f64) -> f64 {
        match self {
            Metric::Euclidean => dx * dx + dy * dy,
            Metric::Manhattan => dx.abs() + dy.abs(),
            Metric::Natural => dx.abs() + dy.abs() + dx * dx + dy * dy,
            Metric::Max => java_max(dx.abs(), dy.abs()),
        }
    }

    fn d3(self, dx: f64, dy: f64, dz: f64) -> f64 {
        match self {
            Metric::Euclidean => dx * dx + dy * dy + dz * dz,
            Metric::Manhattan => dx.abs() + dy.abs() + dz.abs(),
            Metric::Natural => dx.abs() + dy.abs() + dz.abs() + dx * dx + dy * dy + dz * dz,
            Metric::Max => java_max(dx.abs(), java_max(dy.abs(), dz.abs())),
        }
    }
}

fn java_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a >= b {
        a
    } else {
        b
    }
}

/// Decides which cell points count and how far they are: the measure,
/// how far points move inside their cell (jitter), and optional rules
/// that skip cells, keep only some, or stretch distances per cell.
#[derive(Clone)]
pub struct Points {
    pub metric: Metric,
    pub stretch: Option<Range>,
    pub density: Option<Threshold>,
    pub skip: Option<(bool, i32, i32)>,
    pub jitter: [f64; 3],
}

impl Points {
    pub fn plain(metric: Metric) -> Self {
        Self {
            metric,
            stretch: None,
            density: None,
            skip: None,
            jitter: [1.0; 3],
        }
    }

    fn keeps(&self, hash: i32, cx: i32, cy: i32) -> bool {
        if let Some((checker, mask, mid)) = self.skip {
            let (x0, y0) = (cx & mask, cy & mask);
            let keep = (x0 == 0 && y0 == 0) || (checker && x0 == mid && y0 == mid);
            if !keep {
                return false;
            }
        }
        if let Some(d) = &self.density {
            if !d.test(random2(hash as i64, -1694747730)) {
                return false;
            }
        }
        true
    }

    fn dist2(&self, hash: i32, dx: f64, dy: f64) -> f64 {
        let mut d = self.metric.d2(dx, dy);
        if let Some(r) = &self.stretch {
            d *= r.value(random2(hash as i64, 1495661265));
        }
        d
    }

    fn dist3(&self, hash: i32, dx: f64, dy: f64, dz: f64) -> f64 {
        let mut d = self.metric.d3(dx, dy, dz);
        if let Some(r) = &self.stretch {
            d *= r.value(random2(hash as i64, 1495661265));
        }
        d
    }

    fn eval2(
        &self,
        x: f64,
        y: f64,
        hash: i32,
        cx: i32,
        cy: i32,
        p: [f64; 2],
        f: &mut Found,
        second: bool,
    ) {
        if !self.keeps(hash, cx, cy) {
            return;
        }
        let d = self.dist2(hash, p[0] - x, p[1] - y);
        if second {
            f.register2(hash, cx, cy, 0, d, [p[0], p[1], 0.0]);
        } else {
            f.register(hash, cx, cy, 0, d, [p[0], p[1], 0.0]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval3(
        &self,
        x: f64,
        y: f64,
        z: f64,
        hash: i32,
        c: [i32; 3],
        p: [f64; 3],
        f: &mut Found,
        second: bool,
    ) {
        // Skipping applies to flat grids only: solid points are never kept.
        if self.skip.is_some() {
            return;
        }
        if let Some(d) = &self.density {
            if !d.test(random2(hash as i64, -1694747730)) {
                return;
            }
        }
        let d = self.dist3(hash, p[0] - x, p[1] - y, p[2] - z);
        if second {
            f.register2(hash, c[0], c[1], c[2], d, p);
        } else {
            f.register(hash, c[0], c[1], c[2], d, p);
        }
    }

    /// Reads the point rules of a cell definition.
    pub fn read(n: &Node, metric: Option<Metric>) -> Result<Points> {
        let metric = match metric {
            Some(m) => m,
            None => Metric::parse(&n.str_or("DistanceMode", "EUCLIDEAN")?)?,
        };
        let stretch = match n.get("DistanceRange")? {
            None => None,
            Some(r) => Some(Range::read(Some(&r), (0.0, 0.0))?),
        };
        let density = match n.get("Density")? {
            None => None,
            Some(d) => Some(Threshold::read(Some(&d.v), true)?),
        };
        let skip_count = n.i32_or("Skip", 0)?;
        let skip = if skip_count > 0 {
            let interval = ((skip_count.max(0) + 1) as u32).next_power_of_two() as i32;
            let checker = match n.str_or("SkipMode", "CHECKERBOARD")?.as_str() {
                "CHECKERBOARD" => true,
                "GRID" => false,
                m => bail!("unknown skip mode {m}"),
            };
            Some((checker, interval - 1, interval >> 1))
        } else {
            None
        };
        Ok(Points {
            metric,
            stretch,
            density,
            skip,
            jitter: read_jitter(n)?,
        })
    }
}

pub fn read_jitter(n: &Node) -> Result<[f64; 3]> {
    let d = n.f64_or("Jitter", 1.0)?;
    Ok([
        n.f64_or("JitterX", d)?,
        n.f64_or("JitterY", d)?,
        n.f64_or("JitterZ", d)?,
    ])
}

fn cell_hash2(seed: i32, cx: i32, cy: i32) -> i32 {
    java::mix(java::mix3(seed as i64, cx as i64, cy as i64)) as i32
}

fn cell_hash3(seed: i32, cx: i32, cy: i32, cz: i32) -> i32 {
    java::mix(java::mix4(seed as i64, cx as i64, cy as i64, cz as i64)) as i32
}

/// The hash the hexagonal grid uses for its cells.
fn hex_hash(seed: i32, x: i32, y: i32) -> i32 {
    const BIT: i32 = -1255572915;
    let mut h = x.wrapping_add(y.wrapping_mul(198491317));
    h = h.wrapping_mul(BIT);
    h = h.wrapping_add(seed);
    h ^= h >> 8;
    h = h.wrapping_sub(1255572915);
    h ^= h << 8;
    h = h.wrapping_mul(BIT);
    h ^ (h >> 8)
}

const SQRT3: f64 = 1.7320508075688772;

fn hex_scale() -> f64 {
    (SQRT3 + 1.5) / 2.0
}

/// The grid feature points sit on.
#[derive(Clone)]
pub enum Grid {
    /// One point per square cell.
    Square,
    /// One point per hexagonal cell.
    Hex,
    /// No cells: the position itself is the point.
    Direct,
    /// Distance to the border between the nearest cell and its neighbours.
    Border(Box<Grid>, Box<Points>, Option<Threshold>),
}

impl Grid {
    pub fn scale(&self, v: f64) -> f64 {
        match self {
            Grid::Hex => v * hex_scale(),
            Grid::Border(g, ..) => g.scale(v),
            _ => v,
        }
    }

    pub fn inv_scale(&self, v: f64) -> f64 {
        match self {
            Grid::Hex => v / hex_scale(),
            Grid::Border(g, ..) => g.inv_scale(v),
            _ => v,
        }
    }

    pub fn cell2(&self, x: f64, y: f64) -> (i32, i32) {
        match self {
            Grid::Hex => (
                fast_round((SQRT3 / 3.0) * x + -0.3333333333333333 * y) as i32,
                fast_round(0.6666666666666666 * y) as i32,
            ),
            Grid::Border(g, ..) => g.cell2(x, y),
            _ => (floor(x), floor(y)),
        }
    }

    fn point2(&self, seed: i32, cx: i32, cy: i32, pts: &Points) -> (i32, [f64; 2]) {
        match self {
            Grid::Hex => {
                let h = hex_hash(seed, cx, cy);
                let v = t().hex2[(h & 0xFF) as usize];
                let px = cx as f64 + v[0] * pts.jitter[0];
                let py = cy as f64 + v[1] * pts.jitter[1];
                (h, [SQRT3 * px + (SQRT3 / 2.0) * py, 1.5 * py])
            }
            _ => {
                let h = cell_hash2(seed, cx, cy);
                let v = t().cell2[(h & 0xFF) as usize];
                (
                    h,
                    [
                        cx as f64 + v[0] * pts.jitter[0],
                        cy as f64 + v[1] * pts.jitter[1],
                    ],
                )
            }
        }
    }

    fn visit2(
        &self,
        seed: i32,
        x: f64,
        y: f64,
        cx: i32,
        cy: i32,
        pts: &Points,
        f: &mut Found,
        second: bool,
    ) {
        let (h, p) = self.point2(seed, cx, cy, pts);
        pts.eval2(x, y, h, cx, cy, p, f, second);
    }

    /// The nearest point around cell (cx, cy).
    pub fn nearest2(
        &self,
        seed: i32,
        x: f64,
        y: f64,
        cx: i32,
        cy: i32,
        pts: &Points,
        f: &mut Found,
    ) {
        match self {
            Grid::Square => {
                for yy in cy - 1..=cy + 1 {
                    for xx in cx - 1..=cx + 1 {
                        self.visit2(seed, x, y, xx, yy, pts, f, false);
                    }
                }
            }
            Grid::Hex => {
                for (dx, dy) in HEX_NEAR {
                    self.visit2(seed, x, y, cx + dx, cy + dy, pts, f, false);
                }
                f.distance *= 0.3333333333333333;
            }
            Grid::Direct => {
                f.x = x;
                f.y = y;
            }
            Grid::Border(..) => self.transition2(seed, x, y, cx, cy, pts, f),
        }
    }

    /// The nearest two points around cell (cx, cy).
    pub fn transition2(
        &self,
        seed: i32,
        x: f64,
        y: f64,
        cx: i32,
        cy: i32,
        pts: &Points,
        f: &mut Found,
    ) {
        match self {
            Grid::Square => {
                for yy in cy - 1..=cy + 1 {
                    for xx in cx - 1..=cx + 1 {
                        self.visit2(seed, x, y, xx, yy, pts, f, true);
                    }
                }
            }
            Grid::Hex => {
                for (dx, dy) in HEX_NEAR {
                    self.visit2(seed, x, y, cx + dx, cy + dy, pts, f, true);
                }
                if pts.jitter[0] > 0.5 {
                    for (dx, dy) in [(-2, -1), (-2, 0), (-2, 1), (2, 0), (2, -1), (2, 1)] {
                        self.visit2(seed, x, y, cx + dx, cy + dy, pts, f, true);
                    }
                }
                if pts.jitter[1] > 0.5 {
                    for (dx, dy) in [(-1, -2), (0, -2), (1, -2), (-1, 2), (0, 2), (1, 2)] {
                        self.visit2(seed, x, y, cx + dx, cy + dy, pts, f, true);
                    }
                }
                f.distance *= 0.3333333333333333;
                f.distance2 *= 0.3333333333333333;
            }
            Grid::Direct => {}
            Grid::Border(inner, border, density) => {
                let cell_pts = Points {
                    jitter: border.jitter,
                    ..Points::plain(Metric::Euclidean)
                };
                inner.nearest2(seed, x, y, cx, cy, &cell_pts, f);
                let kept = match density {
                    None => true,
                    Some(d) => d.test(random2(f.hash as i64, -1694747730)),
                };
                if !kept {
                    f.distance = 0.0;
                    return;
                }
                let (ox, oy) = (f.ix, f.iy);
                f.ix2 = ox;
                f.iy2 = oy;
                f.x2 = f.x;
                f.y2 = f.y;
                f.distance = f64::INFINITY;
                f.distance2 = f64::INFINITY;
                let rx = if border.jitter[0] > 0.5 { 2 } else { 1 };
                let ry = if border.jitter[1] > 0.5 { 2 } else { 1 };
                for yy in oy - ry..=oy + ry {
                    for xx in ox - rx..=ox + rx {
                        let (_, p) = inner.point2(seed, xx, yy, border);
                        if xx == f.ix2 && yy == f.iy2 {
                            continue;
                        }
                        let d = border_distance(x, y, f.x2, f.y2, p[0], p[1]);
                        if d < f.distance {
                            f.distance2 = f.distance;
                            f.distance = d;
                        } else if d < f.distance2 {
                            f.distance2 = d;
                        }
                    }
                }
            }
        }
    }

    /// The points of the cells in `cells` (x0, y0, x1, y1) that the rules
    /// keep; a hexagonal grid keeps only those inside `bounds`.
    pub fn collect(
        &self,
        seed: i32,
        cells: (i32, i32, i32, i32),
        bounds: (f64, f64, f64, f64),
        pts: &Points,
        f: &mut impl FnMut(f64, f64),
    ) {
        let (x0, y0, x1, y1) = cells;
        match self {
            Grid::Hex => {
                let (x0, y0, x1, y1) = (x0 - 1, y0 - 1, x1 + 1, y1 + 1);
                let height = y1 - y0;
                let width = x1 - x0 + (height >> 1);
                for dy in 0..=height {
                    let cy = y0 + dy;
                    let start = x0 - (dy >> 1);
                    for dx in 0..=width {
                        let cx = start + dx;
                        let (h, p) = self.point2(seed, cx, cy, pts);
                        if p[0] >= bounds.0
                            && p[0] <= bounds.2
                            && p[1] >= bounds.1
                            && p[1] <= bounds.3
                            && pts.keeps(h, cx, cy)
                        {
                            f(p[0] / hex_scale(), p[1] / hex_scale());
                        }
                    }
                }
            }
            _ => {
                for cy in y0..=y1 {
                    for cx in x0..=x1 {
                        let (h, p) = self.point2(seed, cx, cy, pts);
                        if pts.keeps(h, cx, cy) {
                            f(p[0], p[1]);
                        }
                    }
                }
            }
        }
    }

    fn visit3(
        &self,
        seed: i32,
        x: f64,
        y: f64,
        z: f64,
        c: [i32; 3],
        pts: &Points,
        f: &mut Found,
        second: bool,
    ) -> Result<()> {
        match self {
            Grid::Square => {
                let h = cell_hash3(seed, c[0], c[1], c[2]);
                let v = t().cell3[(h & 0xFF) as usize];
                let p = [
                    c[0] as f64 + v[0] * pts.jitter[0],
                    c[1] as f64 + v[1] * pts.jitter[1],
                    c[2] as f64 + v[2] * pts.jitter[2],
                ];
                pts.eval3(x, y, z, h, c, p, f, second);
                Ok(())
            }
            _ => bail!("this grid has no solid form"),
        }
    }

    pub fn nearest3(
        &self,
        seed: i32,
        p: [f64; 3],
        c: [i32; 3],
        pts: &Points,
        f: &mut Found,
        second: bool,
    ) {
        match self {
            Grid::Direct => {
                if !second {
                    f.x = p[0];
                    f.y = p[1];
                    f.z = p[2];
                }
            }
            _ => {
                for xx in c[0] - 1..=c[0] + 1 {
                    for yy in c[1] - 1..=c[1] + 1 {
                        for zz in c[2] - 1..=c[2] + 1 {
                            // Solid noise is only defined on square grids; the
                            // others never reach here (checked when loading).
                            let _ =
                                self.visit3(seed, p[0], p[1], p[2], [xx, yy, zz], pts, f, second);
                        }
                    }
                }
            }
        }
    }
}

const HEX_NEAR: [(i32, i32); 9] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (0, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// Squared distance from (x, y) to the line halfway between `origin` and
/// `point`.
fn border_distance(x: f64, y: f64, ox: f64, oy: f64, px: f64, py: f64) -> f64 {
    let ax = (px + ox) * 0.5;
    let ay = (py + oy) * 0.5;
    let nx = -(py - oy);
    let ny = px - ox;
    let bx = ax + nx;
    let by = ay + ny;
    let (dx0, dy0, dx1, dy1) = (x - ax, y - ay, bx - ax, by - ay);
    let mut t = dx0 * dx1 + dy0 * dy1;
    t /= dx1 * dx1 + dy1 * dy1;
    let qx = ax + t * dx1;
    let qy = ay + t * dy1;
    let (ex, ey) = (x - qx, y - qy);
    ex * ex + ey * ey
}

// ---------------------------------------------------------------------
// Functions.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellMode {
    Value,
    Lookup,
    Distance,
}

#[derive(Clone, Copy, Debug)]
pub enum Pair {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
}

impl Pair {
    fn eval(self, d: f64, d2: f64) -> f64 {
        match self {
            Pair::Add => d + d2,
            Pair::Sub => d2 - d,
            Pair::Mul => d * d2,
            Pair::Div => d / d2,
            Pair::Min => d,
            Pair::Max => d2,
        }
    }
}

/// A noise function of (seed, seed offset, position), about -1..1.
#[derive(Clone)]
pub enum Func {
    Simplex,
    Open,
    Constant(f64),
    /// Lines along a unit grid: 1 inside a cell, falling to -1 over the
    /// given thickness at its edges.
    Lines([f64; 3]),
    /// Distance to a point, -1 inside the inner radius, 1 outside the
    /// outer, squared-distance ramp between.
    Point {
        at: [f64; 3],
        inner2: f64,
        outer2: f64,
        inv: f64,
    },
    Cell {
        grid: Grid,
        points: Box<Points>,
        mode: CellMode,
        lookup: Option<Box<Prop>>,
    },
    Distance {
        grid: Grid,
        points: Box<Points>,
        pair: Pair,
    },
}

impl Func {
    pub fn get2(&self, seed: i32, off: i32, x: f64, y: f64) -> f64 {
        match self {
            Func::Simplex => simplex::simplex2(off, x, y),
            Func::Open => simplex::open2(off, x, y),
            Func::Constant(v) => *v,
            Func::Lines(th) => {
                let d = edge(1.0, x - floor(x) as f64, th[0]);
                let d = edge(d, y - floor(y) as f64, th[1]);
                d * 2.0 - 1.0
            }
            Func::Point {
                at,
                inner2,
                outer2,
                inv,
            } => {
                let (dx, dy) = (x - at[0], y - at[1]);
                let d2 = dx * dx + dy * dy;
                if d2 <= *inner2 {
                    -1.0
                } else if d2 >= *outer2 {
                    1.0
                } else {
                    -1.0 + 2.0 * (d2 - inner2) * inv
                }
            }
            Func::Cell {
                grid,
                points,
                mode,
                lookup,
            } => {
                let x = grid.scale(x);
                let y = grid.scale(y);
                let (cx, cy) = grid.cell2(x, y);
                let mut f = Found::empty();
                grid.nearest2(off, x, y, cx, cy, points, &mut f);
                let v = match mode {
                    CellMode::Value => random3(off as i64, f.ix as i64, f.iy as i64),
                    CellMode::Distance => f.distance.sqrt(),
                    CellMode::Lookup => match lookup {
                        Some(l) => l.get2(seed, grid.inv_scale(f.x), grid.inv_scale(f.y)),
                        None => 0.0,
                    },
                };
                limit(v) * 2.0 - 1.0
            }
            Func::Distance { grid, points, pair } => {
                let x = grid.scale(x);
                let y = grid.scale(y);
                let (cx, cy) = grid.cell2(x, y);
                let mut f = Found::empty();
                grid.transition2(off, x, y, cx, cy, points, &mut f);
                let d = f.distance.sqrt();
                let d2 = f.distance2.sqrt();
                limit(pair.eval(d, d2)) * 2.0 - 1.0
            }
        }
    }

    pub fn get3(&self, seed: i32, off: i32, x: f64, y: f64, z: f64) -> f64 {
        match self {
            Func::Simplex => simplex::simplex3(off, x, y, z),
            Func::Open => simplex::open3(off, x, y, z),
            Func::Constant(v) => *v,
            Func::Lines(th) => {
                let d = edge(1.0, x - floor(x) as f64, th[0]);
                let d = edge(d, y - floor(y) as f64, th[1]);
                let d = edge(d, z - floor(z) as f64, th[2]);
                d * 2.0 - 1.0
            }
            Func::Point {
                at,
                inner2,
                outer2,
                inv,
            } => {
                let (dx, dy, dz) = (x - at[0], y - at[1], at[2] - z);
                let d2 = dx * dx + dy * dy + dz * dz;
                if d2 <= *inner2 {
                    -1.0
                } else if d2 >= *outer2 {
                    1.0
                } else {
                    -1.0 + 2.0 * (d2 - inner2) * inv
                }
            }
            Func::Cell {
                grid,
                points,
                mode,
                lookup,
            } => {
                let p = [grid.scale(x), grid.scale(y), grid.scale(z)];
                let c = [floor(p[0]), floor(p[1]), floor(p[2])];
                let mut f = Found::empty();
                grid.nearest3(off, p, c, points, &mut f, false);
                let v = match mode {
                    CellMode::Value => random4(off as i64, f.ix as i64, f.iy as i64, f.iz as i64),
                    CellMode::Distance => f.distance.sqrt(),
                    CellMode::Lookup => match lookup {
                        Some(l) => l.get3(
                            seed,
                            grid.inv_scale(f.x),
                            grid.inv_scale(f.y),
                            grid.inv_scale(f.z),
                        ),
                        None => 0.0,
                    },
                };
                limit(v) * 2.0 - 1.0
            }
            Func::Distance { grid, points, pair } => {
                let p = [grid.scale(x), grid.scale(y), grid.scale(z)];
                let c = [floor(p[0]), floor(p[1]), floor(p[2])];
                let mut f = Found::empty();
                grid.nearest3(off, p, c, points, &mut f, true);
                let d = f.distance.sqrt();
                let d2 = f.distance2.sqrt();
                limit(pair.eval(d, d2)) * 2.0 - 1.0
            }
        }
    }
}

/// Lowers `d` to the distance (over `th`) of the fraction `f` from the
/// nearer edge, when within `th` of one.
fn edge(d: f64, f: f64, th: f64) -> f64 {
    let t = if f < th {
        f / th
    } else if f > 1.0 - th {
        (1.0 - f) / th
    } else {
        return d;
    };
    if t < d { t } else { d }
}

// ---------------------------------------------------------------------
// Properties.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Octaves {
    /// Each octave at `lacunarity` times the frequency, `persistence` times
    /// the weight, summed.
    Fbm,
    Billow,
    Rigid,
    /// Octaves at doubling frequencies, averaged by their weights.
    OldSchool,
    Min,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formula {
    Normal,
    Inverted,
    Squared,
    InvertedSquared,
    Sqrt,
    InvertedSqrt,
    Ridged,
    InvertedRidged,
    RidgedSqrt,
    InvertedRidgedSqrt,
    RidgedFix,
    InvertedRidgedFix,
    RidgedSqrtFix,
    InvertedRidgedSqrtFix,
    RidgedSquaredFix,
    InvertedRidgedSquaredFix,
}

impl Formula {
    fn parse(s: &str) -> Result<Formula> {
        use Formula::*;
        Ok(match s {
            "NORMAL" => Normal,
            "INVERTED" => Inverted,
            "SQUARED" => Squared,
            "INVERTED_SQUARED" => InvertedSquared,
            "SQRT" => Sqrt,
            "INVERTED_SQRT" => InvertedSqrt,
            "RIDGED" => Ridged,
            "INVERTED_RIDGED" => InvertedRidged,
            "RIDGED_SQRT" => RidgedSqrt,
            "INVERTED_RIDGED_SQRT" => InvertedRidgedSqrt,
            "RIDGED_FIX" => RidgedFix,
            "INVERTED_RIDGED_FIX" => InvertedRidgedFix,
            "RIDGED_SQRT_FIX" => RidgedSqrtFix,
            "INVERTED_RIDGED_SQRT_FIX" => InvertedRidgedSqrtFix,
            "RIDGED_SQUARED_FIX" => RidgedSquaredFix,
            "INVERTED_RIDGED_SQUARED_FIX" => InvertedRidgedSquaredFix,
            _ => bail!("unknown formula {s}"),
        })
    }

    pub fn eval(self, n: f64) -> f64 {
        use Formula::*;
        match self {
            Normal => n,
            Inverted => 1.0 - n,
            Squared => n * n,
            InvertedSquared => 1.0 - n * n,
            Sqrt => n.sqrt(),
            InvertedSqrt => 1.0 - n.sqrt(),
            Ridged => (n - 0.5).abs(),
            InvertedRidged => 1.0 - (n - 0.5).abs(),
            RidgedSqrt => (n - 0.5).abs().sqrt(),
            InvertedRidgedSqrt => 1.0 - (n - 0.5).abs().sqrt(),
            RidgedFix => (n * 2.0 - 1.0).abs(),
            InvertedRidgedFix => 1.0 - (n * 2.0 - 1.0).abs(),
            RidgedSqrtFix => (n * 2.0 - 1.0).abs().sqrt(),
            InvertedRidgedSqrtFix => 1.0 - (n * 2.0 - 1.0).abs().sqrt(),
            RidgedSquaredFix => {
                let v = (n * 2.0 - 1.0).abs();
                v * v
            }
            InvertedRidgedSquaredFix => {
                let v = (n * 2.0 - 1.0).abs();
                1.0 - v * v
            }
        }
    }
}

/// A rotation by pitch and yaw (degrees in the files), through the fast
/// sine table.
#[derive(Clone, Debug)]
pub struct Rotation {
    m: [f64; 9],
    origin: Option<[f64; 3]>,
}

impl Rotation {
    pub fn new(pitch: f64, yaw: f64, origin: Option<[f64; 3]>) -> Self {
        let sy = crate::trig::sin(yaw as f32) as f64;
        let cy = crate::trig::cos(yaw as f32) as f64;
        let sp = crate::trig::sin(pitch as f32) as f64;
        let cp = crate::trig::cos(pitch as f32) as f64;
        let p = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
        let y = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
        let mut m = [0.0; 9];
        for r in 0..3 {
            for c in 0..3 {
                m[r * 3 + c] = p[r][0] * y[0][c] + p[r][1] * y[1][c] + p[r][2] * y[2][c];
            }
        }
        Self { m, origin }
    }

    /// `None` when the definition rotates by nothing.
    pub fn read(n: &Node) -> Result<Option<Rotation>> {
        // Degrees to radians through a single-precision factor.
        let deg = (std::f64::consts::PI / 180.0) as f32 as f64;
        let pitch = if n.has("Pitch") {
            n.req("Pitch")?.as_f64()? * deg
        } else {
            0.0
        };
        let yaw = if n.has("Yaw") {
            n.req("Yaw")?.as_f64()? * deg
        } else {
            0.0
        };
        if pitch == 0.0 && yaw == 0.0 {
            return Ok(None);
        }
        let o = [
            n.f64_or("OriginX", 0.0)?,
            n.f64_or("OriginY", 0.0)?,
            n.f64_or("OriginZ", 0.0)?,
        ];
        let origin = (o != [0.0; 3]).then_some(o);
        Ok(Some(Rotation::new(pitch, yaw, origin)))
    }

    pub fn x2(&self, x: f64, y: f64) -> f64 {
        x * self.m[0] + y * self.m[2]
    }

    pub fn y2(&self, x: f64, y: f64) -> f64 {
        x * self.m[6] + y * self.m[8]
    }

    pub fn r3(&self, x: f64, y: f64, z: f64) -> [f64; 3] {
        let m = &self.m;
        [
            x * m[0] + y * m[1] + z * m[2],
            x * m[3] + y * m[4] + z * m[5],
            x * m[6] + y * m[7] + z * m[8],
        ]
    }

    /// As a coordinate distortion: around the origin when one is set.
    pub fn move2(&self, x: f64, y: f64) -> (f64, f64) {
        match self.origin {
            None => (self.x2(x, y), self.y2(x, y)),
            Some(o) => {
                let (dx, dy) = (x - o[0], y - o[1]);
                (o[0] + self.x2(dx, dy), o[1] + self.y2(dx, dy))
            }
        }
    }

    pub fn move3(&self, x: f64, y: f64, z: f64) -> [f64; 3] {
        match self.origin {
            None => self.r3(x, y, z),
            Some(o) => {
                let r = self.r3(x - o[0], y - o[1], z - o[2]);
                [o[0] + r[0], o[1] + r[1], o[2] + r[2]]
            }
        }
    }
}

/// Moves positions by noise (each axis by a sum of noises times their
/// amplitudes), then optionally rotates them.
#[derive(Clone)]
pub struct Warp {
    pub x: Vec<(Prop, f64)>,
    pub y: Vec<(Prop, f64)>,
    pub z: Vec<(Prop, f64)>,
    pub rotation: Option<Rotation>,
}

impl Warp {
    pub fn none() -> Self {
        Self {
            x: vec![],
            y: vec![],
            z: vec![],
            rotation: None,
        }
    }

    fn sum2(list: &[(Prop, f64)], seed: i32, x: f64, y: f64) -> f64 {
        let mut o = 0.0;
        for (p, a) in list {
            o += (p.get2(seed, x, y) * 2.0 - 1.0) * a;
        }
        o
    }

    fn sum3(list: &[(Prop, f64)], seed: i32, x: f64, y: f64, z: f64) -> f64 {
        let mut o = 0.0;
        for (p, a) in list {
            o += (p.get3(seed, x, y, z) * 2.0 - 1.0) * a;
        }
        o
    }

    pub fn x2(&self, seed: i32, x: f64, y: f64) -> f64 {
        match &self.rotation {
            None => x + Warp::sum2(&self.x, seed, x, y),
            Some(r) => {
                let (rx, ry) = r.move2(x, y);
                rx + Warp::sum2(&self.x, seed, rx, ry)
            }
        }
    }

    pub fn y2(&self, seed: i32, x: f64, y: f64) -> f64 {
        match &self.rotation {
            None => y + Warp::sum2(&self.y, seed, x, y),
            Some(r) => {
                let (rx, ry) = r.move2(x, y);
                ry + Warp::sum2(&self.y, seed, rx, ry)
            }
        }
    }

    pub fn p3(&self, seed: i32, x: f64, y: f64, z: f64) -> [f64; 3] {
        let [x, y, z] = match &self.rotation {
            None => [x, y, z],
            Some(r) => r.move3(x, y, z),
        };
        [
            x + Warp::sum3(&self.x, seed, x, y, z),
            y + Warp::sum3(&self.y, seed, x, y, z),
            z + Warp::sum3(&self.z, seed, x, y, z),
        ]
    }

    /// Reads `{"Generators": [...], "Rotate": ...}` (absent: no warp).
    pub fn read(seed: SeedPath, n: Option<&Node>) -> Result<Warp> {
        let Some(n) = n else {
            return Ok(Warp::none());
        };
        if n.v.is_null() {
            return Ok(Warp::none());
        }
        let gens = n.req("Generators")?.array()?;
        let axis = |name: &str| -> Result<Vec<(Prop, f64)>> {
            let mut out = Vec::new();
            for (i, g) in gens.iter().enumerate() {
                let node = Node::new(n.src, g)?;
                let p = Prop::read(seed.alternate(&format!(".{name}-Noise#{i}")), &node)?;
                let amp = json_f64(node.raw("Amplitude"))?;
                out.push((p, amp));
            }
            Ok(out)
        };
        let (x, y, z) = (axis("X")?, axis("Y")?, axis("Z")?);
        let rotation = match n.get("Rotate")? {
            None => None,
            Some(r) => Rotation::read(&r)?,
        };
        if rotation.is_some() {
            bail!("rotated warps are not supported yet");
        }
        Ok(Warp { x, y, z, rotation })
    }
}

/// A noise property: 0..1 (mostly) at a position.
#[derive(Clone)]
pub enum Prop {
    Single {
        off: i32,
        f: Box<Func>,
    },
    Octaves {
        off: i32,
        f: Box<Func>,
        mode: Octaves,
        octaves: i32,
        lacunarity: f64,
        persistence: f64,
    },
    Max(Vec<Prop>),
    Min(Vec<Prop>),
    Sum(Vec<(Prop, f64)>),
    Multiply(Vec<Prop>),
    Scale(Box<Prop>, [f64; 3]),
    Offset(Box<Prop>, [f64; 3]),
    Formula(Box<Prop>, Formula),
    Normalize(Box<Prop>, f64, f64),
    Invert(Box<Prop>),
    Distort(Box<Prop>, Box<Warp>),
    Rotate(Box<Prop>, Rotation),
    Curve(Box<Prop>, f64, f64),
    Blend {
        alpha: Box<Prop>,
        noises: Vec<Prop>,
        at: Vec<f64>,
        inv: Vec<f64>,
    },
    Gradient {
        p: Box<Prop>,
        mode: u8,
        distance: f64,
        inv: f64,
    },
}

impl Prop {
    pub fn get2(&self, seed: i32, x: f64, y: f64) -> f64 {
        match self {
            Prop::Single { off, f } => {
                limit(f.get2(seed, seed.wrapping_add(*off), x, y) * 0.5 + 0.5)
            }
            Prop::Octaves {
                off,
                f,
                mode,
                octaves,
                lacunarity,
                persistence,
            } => octaves2(
                *mode,
                f,
                seed,
                seed.wrapping_add(*off),
                x,
                y,
                *octaves,
                *lacunarity,
                *persistence,
            ),
            Prop::Max(ps) => {
                let mut v = ps[0].get2(seed, x, y);
                for p in &ps[1..] {
                    if v > 0.999999 {
                        return 1.0;
                    }
                    let d = p.get2(seed, x, y);
                    if v < d {
                        v = d;
                    }
                }
                v
            }
            Prop::Min(ps) => {
                let mut v = ps[0].get2(seed, x, y);
                for p in &ps[1..] {
                    if v < 1.0E-5 {
                        return 0.0;
                    }
                    let d = p.get2(seed, x, y);
                    if v > d {
                        v = d;
                    }
                }
                v
            }
            Prop::Sum(es) => {
                let mut v = 0.0;
                for (p, f) in es {
                    v += p.get2(seed, x, y) * f;
                }
                limit(v)
            }
            Prop::Multiply(ps) => {
                let mut v = ps[0].get2(seed, x, y);
                for p in &ps[1..] {
                    v *= p.get2(seed, x, y);
                }
                v
            }
            Prop::Scale(p, s) => p.get2(seed, x * s[0], y * s[1]),
            Prop::Offset(p, o) => p.get2(seed, x + o[0], y + o[1]),
            Prop::Formula(p, f) => f.eval(p.get2(seed, x, y)),
            Prop::Normalize(p, min, range) => limit((p.get2(seed, x, y) - min) / range),
            Prop::Invert(p) => 1.0 - p.get2(seed, x, y),
            Prop::Distort(p, w) => p.get2(seed, w.x2(seed, x, y), w.y2(seed, x, y)),
            Prop::Rotate(p, r) => p.get2(seed, r.x2(x, y), r.y2(x, y)),
            Prop::Curve(p, a, b) => curve(p.get2(seed, x, y), *a, *b),
            Prop::Blend {
                alpha,
                noises,
                at,
                inv,
            } => {
                if noises.is_empty() {
                    return 0.0;
                }
                let a = alpha.get2(seed, x, y);
                if a <= at[0] {
                    return noises[0].get2(seed, x, y);
                }
                if a >= at[at.len() - 1] {
                    return noises[noises.len() - 1].get2(seed, x, y);
                }
                for i in 1..noises.len() {
                    if a <= at[i] {
                        let t = (a - at[i - 1]) * inv[i];
                        let lo = noises[i - 1].get2(seed, x, y);
                        let hi = noises[i].get2(seed, x, y);
                        return java::lerp(lo, hi, t);
                    }
                }
                0.0
            }
            Prop::Gradient {
                p,
                mode,
                distance,
                inv,
            } => {
                let v = p.get2(seed, x, y);
                let s = p.get2(seed, x, y + distance);
                let e = p.get2(seed, x + distance, y);
                let (dx, dy) = (e - v, s - v);
                match mode {
                    0 => clamp((dx * dx + dy * dy).sqrt() * inv, 0.0, 1.0),
                    1 => {
                        let pi = std::f64::consts::PI as f32;
                        let a = java::atan2(dy as f32, dx as f32);
                        let a = (a + pi) / (std::f64::consts::TAU as f32);
                        let a = a + 0.125;
                        (if a > 1.0 { a - 1.0 } else { a }) as f64
                    }
                    _ => {
                        (java::atan2(dy as f32, dx as f32).abs() / std::f64::consts::PI as f32)
                            as f64
                    }
                }
            }
        }
    }

    pub fn get3(&self, seed: i32, x: f64, y: f64, z: f64) -> f64 {
        match self {
            Prop::Single { off, f } => {
                limit(f.get3(seed, seed.wrapping_add(*off), x, y, z) * 0.5 + 0.5)
            }
            Prop::Octaves {
                off,
                f,
                mode,
                octaves,
                lacunarity,
                persistence,
            } => octaves3(
                *mode,
                f,
                seed,
                seed.wrapping_add(*off),
                [x, y, z],
                *octaves,
                *lacunarity,
                *persistence,
            ),
            Prop::Max(ps) => {
                let mut v = ps[0].get3(seed, x, y, z);
                for p in &ps[1..] {
                    if v > 0.999999 {
                        return 1.0;
                    }
                    let d = p.get3(seed, x, y, z);
                    if v < d {
                        v = d;
                    }
                }
                v
            }
            Prop::Min(ps) => {
                let mut v = ps[0].get3(seed, x, y, z);
                for p in &ps[1..] {
                    if v < 1.0E-5 {
                        return 0.0;
                    }
                    let d = p.get3(seed, x, y, z);
                    if v > d {
                        v = d;
                    }
                }
                v
            }
            Prop::Sum(es) => {
                let mut v = 0.0;
                for (p, f) in es {
                    v += p.get3(seed, x, y, z) * f;
                }
                limit(v)
            }
            Prop::Multiply(ps) => {
                let mut v = ps[0].get3(seed, x, y, z);
                for p in &ps[1..] {
                    v *= p.get3(seed, x, y, z);
                }
                v
            }
            Prop::Scale(p, s) => p.get3(seed, x * s[0], y * s[1], z * s[2]),
            Prop::Offset(p, o) => p.get3(seed, x + o[0], y + o[1], z + o[2]),
            Prop::Formula(p, f) => f.eval(p.get3(seed, x, y, z)),
            Prop::Normalize(p, min, range) => limit((p.get3(seed, x, y, z) - min) / range),
            Prop::Invert(p) => 1.0 - p.get3(seed, x, y, z),
            Prop::Distort(p, w) => {
                let q = w.p3(seed, x, y, z);
                p.get3(seed, q[0], q[1], q[2])
            }
            Prop::Rotate(p, r) => {
                let q = r.r3(x, y, z);
                p.get3(seed, q[0], q[1], q[2])
            }
            Prop::Curve(p, a, b) => curve(p.get3(seed, x, y, z), *a, *b),
            Prop::Blend {
                alpha,
                noises,
                at,
                inv,
            } => {
                if noises.is_empty() {
                    return 0.0;
                }
                let a = alpha.get3(seed, x, y, z);
                if a <= at[0] {
                    return noises[0].get3(seed, x, y, z);
                }
                if a >= at[at.len() - 1] {
                    return noises[noises.len() - 1].get3(seed, x, y, z);
                }
                for i in 1..noises.len() {
                    if a <= at[i] {
                        let t = (a - at[i - 1]) * inv[i];
                        let lo = noises[i - 1].get3(seed, x, y, z);
                        let hi = noises[i].get3(seed, x, y, z);
                        return java::lerp(lo, hi, t);
                    }
                }
                0.0
            }
            // Only defined flat.
            Prop::Gradient { .. } => f64::NAN,
        }
    }

    /// Reads a noise property definition under seed path `seed`.
    pub fn read(seed: SeedPath, n: &Node) -> Result<Prop> {
        let n = Node::new(n.src, &n.v)?;
        let seed = seed.append(SALT_PROPERTY);
        let ty = if n.has("Type") {
            Some(n.req("Type")?.as_str()?.to_string())
        } else {
            None
        };
        let list = |key: &str| -> Result<Vec<Prop>> {
            let Some(arr) = n.get(key)? else {
                bail!("a combined noise needs {key}");
            };
            let Value::Array(a) = &arr.v else {
                return Ok(vec![]);
            };
            let mut out = Vec::new();
            for (i, e) in a.iter().enumerate() {
                out.push(Prop::read(
                    seed.append_str(&format!("-#{i}")),
                    &Node::new(n.src, e)?,
                )?);
            }
            Ok(out)
        };
        let child = |key: &str| -> Result<Prop> { Prop::read(seed, &n.req(key)?) };
        let mut p = match ty.as_deref() {
            Some("MAX") => Prop::Max(list("Noise")?),
            Some("MIN") => Prop::Min(list("Noise")?),
            Some("SUM") => {
                let ps = list("Noise")?;
                if !n.has("Factors") {
                    bail!("a sum needs Factors");
                }
                let k = ps.len();
                let factors: Vec<f64> = match &n.req("Factors")?.v {
                    Value::Null => vec![1.0 / k as f64; k],
                    Value::Array(a) => (0..k).map(|i| json_f64(&a[i])).collect::<Result<_>>()?,
                    _ => vec![0.0; k],
                };
                Prop::Sum(ps.into_iter().zip(factors).collect())
            }
            Some("SCALE") => {
                let s = n.req("Scale")?.as_f64()?;
                Prop::Scale(Box::new(child("Noise")?), [s; 3])
            }
            Some("FORMULA") => {
                let f = Formula::parse(n.req("Formula")?.as_str()?)?;
                Prop::Formula(Box::new(child("Noise")?), f)
            }
            Some("MULTIPLY") => Prop::Multiply(list("Noise")?),
            Some("DISTORTED") => {
                let inner = child("Noise")?;
                let w = Warp::read(seed, Some(&n.req("Randomizer")?))?;
                Prop::Distort(Box::new(inner), Box::new(w))
            }
            Some("NORMALIZE") => {
                let inner = child("Noise")?;
                let r = Range::read(Some(&n.req("Range")?), (0.0, 0.0))?;
                let (a, b) = (r.value(0.0), r.value(1.0));
                Prop::Normalize(Box::new(inner), a, b - a)
            }
            Some("INVERT") => Prop::Invert(Box::new(child("Noise")?)),
            Some("OFFSET") => {
                let inner = child("Noise")?;
                Prop::Offset(Box::new(inner), read_offset(&n)?)
            }
            Some("ROTATE") => {
                let inner = child("Noise")?;
                match Rotation::read(&n.req("Rotate")?)? {
                    Some(r) => Prop::Rotate(Box::new(inner), r),
                    None => Prop::Rotate(Box::new(inner), Rotation::new(0.0, 0.0, None)),
                }
            }
            Some("GRADIENT") => {
                let inner = child("Noise")?;
                read_gradient(&n, inner)?
            }
            Some("CURVE") => {
                let inner = child("Noise")?;
                read_curve(&n, inner)?
            }
            Some("BLEND") => {
                let alpha = Prop::read(seed, &n.req("Alpha")?)?;
                let arr = n
                    .get("Noise")?
                    .map(|a| a.array())
                    .transpose()?
                    .unwrap_or_default();
                let mut noises = Vec::new();
                for e in &arr {
                    noises.push(Prop::read(seed, &Node::new(n.src, e)?)?);
                }
                let at: Vec<f64> = n
                    .get("Thresholds")?
                    .map(|a| a.array())
                    .transpose()?
                    .unwrap_or_default()
                    .iter()
                    .map(json_f64)
                    .collect::<Result<_>>()?;
                if at.len() != noises.len() {
                    bail!("a blend needs one threshold per noise");
                }
                let mut inv = vec![0.0; at.len()];
                for i in 1..at.len() {
                    if at[i] <= at[i - 1] {
                        bail!("blend thresholds must rise");
                    }
                    inv[i] = 1.0 / (at[i] - at[i - 1]);
                }
                Prop::Blend {
                    alpha: Box::new(alpha),
                    noises,
                    at,
                    inv,
                }
            }
            Some(t) => bail!("unknown noise type {t}"),
            None => {
                let f = read_func(seed, &n)?;
                let off = seed_value(seed, &n)?;
                if n.has("Octaves") {
                    let mode = match n.str_or("FractalMode", "FBM")?.as_str() {
                        "FBM" => Octaves::Fbm,
                        "BILLOW" => Octaves::Billow,
                        "MULTI_RIGID" => Octaves::Rigid,
                        "OLDSCHOOL" => Octaves::OldSchool,
                        "MIN" => Octaves::Min,
                        "MAX" => Octaves::Max,
                        m => bail!("unknown fractal mode {m}"),
                    };
                    Prop::Octaves {
                        off,
                        f: Box::new(f),
                        mode,
                        octaves: n.req("Octaves")?.as_i32()?,
                        lacunarity: n.f64_or("Lacunarity", 2.0)?,
                        persistence: n.f64_or("Persistence", 0.5)?,
                    }
                } else {
                    Prop::Single {
                        off,
                        f: Box::new(f),
                    }
                }
            }
        };
        let ty = ty.as_deref();
        if ty != Some("FORMULA") && n.has("Formula") {
            p = Prop::Formula(Box::new(p), Formula::parse(n.req("Formula")?.as_str()?)?);
        }
        if ty != Some("CURVE") && n.has("Curve") {
            p = read_curve(&n.req("Curve")?, p)?;
        }
        if ty != Some("SCALE") && n.has("Scale") {
            let s = n.req("Scale")?.as_f64()?;
            p = Prop::Scale(Box::new(p), [s; 3]);
        }
        if ty != Some("NORMALIZE") && ty != Some("GRADIENT") && n.has("Normalize") {
            let r = Range::read(Some(&n.req("Normalize")?), (0.0, 0.0))?;
            let (a, b) = (r.value(0.0), r.value(1.0));
            p = Prop::Normalize(Box::new(p), a, b - a);
        }
        if ty != Some("OFFSET")
            && (n.has("Offset") || n.has("OffsetX") || n.has("OffsetY") || n.has("OffsetZ"))
        {
            p = Prop::Offset(Box::new(p), read_offset(&n)?);
        }
        if ty != Some("ROTATE") && (n.has("Pitch") || n.has("Yaw")) {
            if let Some(r) = Rotation::read(&n)? {
                p = Prop::Rotate(Box::new(p), r);
            }
        }
        if ty != Some("GRADIENT") && n.has("Gradient") {
            p = read_gradient(&n.req("Gradient")?, p)?;
        }
        Ok(p)
    }
}

fn read_offset(n: &Node) -> Result<[f64; 3]> {
    let o = n.f64_or("Offset", 0.0)?;
    Ok([
        n.f64_or("OffsetX", o)?,
        n.f64_or("OffsetY", o)?,
        n.f64_or("OffsetZ", o)?,
    ])
}

fn read_curve(n: &Node, p: Prop) -> Result<Prop> {
    let a = clamp(n.f64_or("A", 2.0)?, 0.0, 10.0);
    let b = clamp(n.f64_or("B", -2.0)?, -a, 10.0);
    Ok(Prop::Curve(Box::new(p), a, b))
}

fn curve(v: f64, a: f64, b: f64) -> f64 {
    let o = 1.0 - v;
    1.0 - o.powf(a + b * o)
}

fn read_gradient(n: &Node, p: Prop) -> Result<Prop> {
    let mode = match n.str_or("Mode", "MAGNITUDE")?.as_str() {
        "MAGNITUDE" => 0,
        "ANGLE" => 1,
        "ANGLE_ABS" => 2,
        m => bail!("unknown gradient mode {m}"),
    };
    let distance = n.f64_or("Distance", 5.0)?;
    let norm = n.f64_or("Normalize", 0.1)?;
    Ok(Prop::Gradient {
        p: Box::new(p),
        mode,
        distance,
        inv: 1.0 / distance / norm,
    })
}

/// The seed offset of a noise: from its path, or from its own `Seed`
/// text appended to the path's original text.
pub fn seed_value(seed: SeedPath, n: &Node) -> Result<i32> {
    if n.has("Seed") {
        let s = n.req("Seed")?;
        let text = match &s.v {
            Value::String(t) => t.clone(),
            v => v.to_string(),
        };
        Ok(seed.with_seed(&text).value())
    } else {
        Ok(seed.value())
    }
}

#[allow(clippy::too_many_arguments)]
fn octaves2(
    mode: Octaves,
    f: &Func,
    seed: i32,
    off: i32,
    mut x: f64,
    mut y: f64,
    octaves: i32,
    lac: f64,
    pers: f64,
) -> f64 {
    let mut off = off;
    match mode {
        Octaves::Fbm => {
            let mut sum = f.get2(seed, off, x, y);
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum += f.get2(seed, off, x, y) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::Billow => {
            let mut sum = f.get2(seed, off, x, y).abs() * 2.0 - 1.0;
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum += (f.get2(seed, off, x, y).abs() * 2.0 - 1.0) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::Rigid => {
            let mut sum = 1.0 - f.get2(seed, off, x, y).abs();
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum -= (1.0 - f.get2(seed, off, x, y).abs()) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::OldSchool => {
            let mut max_amp = 0.0;
            let mut amp = 1.0;
            let mut freq: i32 = 1;
            let mut sum = 0.0;
            let seed = seed.wrapping_sub(1);
            for _ in 0..octaves {
                sum += f.get2(seed, off, x * freq as f64, y * freq as f64) * amp;
                off = off.wrapping_add(1);
                max_amp += amp;
                amp *= pers;
                freq = freq.wrapping_shl(1);
            }
            sum /= max_amp;
            sum *= 0.5;
            sum + 0.5
        }
        Octaves::Min | Octaves::Max => {
            let mut v = f.get2(seed, off, x, y);
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                off = off.wrapping_add(1);
                let d = f.get2(seed, off, x, y);
                if (mode == Octaves::Min && d < v) || (mode == Octaves::Max && d > v) {
                    v = d;
                }
            }
            limit(v * 0.5 + 0.5)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn octaves3(
    mode: Octaves,
    f: &Func,
    seed: i32,
    off: i32,
    p: [f64; 3],
    octaves: i32,
    lac: f64,
    pers: f64,
) -> f64 {
    let [mut x, mut y, mut z] = p;
    let mut off = off;
    match mode {
        Octaves::Fbm => {
            let mut sum = f.get3(seed, off, x, y, z);
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                z *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum += f.get3(seed, off, x, y, z) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::Billow => {
            let mut sum = f.get3(seed, off, x, y, z).abs() * 2.0 - 1.0;
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                z *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum += (f.get3(seed, off, x, y, z).abs() * 2.0 - 1.0) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::Rigid => {
            let mut sum = 1.0 - f.get3(seed, off, x, y, z).abs();
            let mut amp = 1.0;
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                z *= lac;
                amp *= pers;
                off = off.wrapping_add(1);
                sum -= (1.0 - f.get3(seed, off, x, y, z).abs()) * amp;
            }
            limit(sum * 0.5 + 0.5)
        }
        Octaves::OldSchool => {
            let mut max_amp = 0.0;
            let mut amp = 1.0;
            let mut freq: i32 = 1;
            let mut sum = 0.0;
            let seed = seed.wrapping_sub(1);
            for _ in 0..octaves {
                let q = freq as f64;
                sum += f.get3(seed, off, x * q, y * q, z * q) * amp;
                off = off.wrapping_add(1);
                max_amp += amp;
                amp *= pers;
                freq = freq.wrapping_shl(1);
            }
            sum /= max_amp;
            sum *= 0.5;
            sum + 0.5
        }
        Octaves::Min | Octaves::Max => {
            // The official octaves of these two modes leave depth unscaled.
            let mut v = f.get3(seed, off, x, y, z);
            for _ in 1..octaves {
                x *= lac;
                y *= lac;
                off = off.wrapping_add(1);
                let d = f.get3(seed, off, x, y, z);
                if (mode == Octaves::Min && d < v) || (mode == Octaves::Max && d > v) {
                    v = d;
                }
            }
            limit(v * 0.5 + 0.5)
        }
    }
}

/// Reads the noise function of a property (its `NoiseType`).
fn read_func(seed: SeedPath, n: &Node) -> Result<Func> {
    let seed = seed.append(SALT_FUNCTION);
    let ty = n.req("NoiseType")?.as_str()?.to_string();
    Ok(match ty.as_str() {
        "SIMPLEX" => Func::Simplex,
        "OLD_SIMPLEX" => Func::Open,
        "CONSTANT" => Func::Constant(n.f64_or("Value", 0.5)?),
        "GRID" => {
            let d = n.f64_or("Thickness", f64::NAN)?;
            let x = n.f64_or("ThicknessX", d)?;
            let y = n.f64_or("ThicknessY", d)?;
            let z = n.f64_or("ThicknessZ", if d.is_nan() { 0.0 } else { d })?;
            if x.is_nan() || y.is_nan() {
                bail!("a grid noise needs its thickness");
            }
            Func::Lines([x, y, z])
        }
        "POINT" => {
            let inner = n.f64_or("InnerRadius", 0.0)?;
            let outer = n.f64_or("OuterRadius", 0.0)?;
            let (inner2, outer2) = (inner * inner, outer * outer);
            let range = outer2 - inner2;
            Func::Point {
                at: [
                    n.f64_or("X", 0.0)?,
                    n.f64_or("Y", 0.0)?,
                    n.f64_or("Z", 0.0)?,
                ],
                inner2,
                outer2,
                inv: if range == 0.0 { 1.0 } else { 1.0 / range },
            }
        }
        "CELL" => {
            let seed = seed.append(SALT_CELL);
            let grid = read_grid(n, false)?;
            let points = Points::read(n, None)?;
            let mode = match n.str_or("CellMode", "CELL_VALUE")?.as_str() {
                "CELL_VALUE" => CellMode::Value,
                "NOISE_LOOKUP" => CellMode::Lookup,
                "DISTANCE" => CellMode::Distance,
                m => bail!("unsupported cell mode {m}"),
            };
            let lookup = match n.get("NoiseLookup")? {
                Some(l) => Some(Box::new(Prop::read(seed, &l)?)),
                None => None,
            };
            Func::Cell {
                grid,
                points: Box::new(points),
                mode,
                lookup,
            }
        }
        "DISTANCE" => {
            let border = match n.str_or("Measurement", "CENTRE_DISTANCE")?.as_str() {
                "CENTRE_DISTANCE" => false,
                "BORDER_DISTANCE" => true,
                m => bail!("unknown measurement {m}"),
            };
            let grid = read_grid(n, border)?;
            let points = Points::read(n, None)?;
            let pair = match n.str_or("Distance2Mode", "SUB")?.as_str() {
                "ADD" => Pair::Add,
                "SUB" => Pair::Sub,
                "MUL" => Pair::Mul,
                "DIV" => Pair::Div,
                "MIN" => Pair::Min,
                "MAX" => Pair::Max,
                m => bail!("unknown distance pair mode {m}"),
            };
            Func::Distance {
                grid,
                points: Box::new(points),
                pair,
            }
        }
        t => bail!("unsupported noise type {t}"),
    })
}

/// The grid of a cell definition (`CellType`), possibly measured to the
/// borders between cells.
pub fn read_grid(n: &Node, border: bool) -> Result<Grid> {
    let base = match n.str_or("CellType", "SQUARE")?.as_str() {
        "SQUARE" => Grid::Square,
        "HEX" => Grid::Hex,
        c => bail!("unknown cell type {c}"),
    };
    if !border {
        return Ok(base);
    }
    let mut border_pts = Points::plain(Metric::Euclidean);
    border_pts.jitter = read_jitter(n)?;
    let density = match n.get("Density")? {
        None => None,
        Some(d) => Some(Threshold::read(Some(&d.v), true)?),
    };
    Ok(Grid::Border(Box::new(base), Box::new(border_pts), density))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas() {
        assert_eq!(Formula::Inverted.eval(0.25), 0.75);
        assert_eq!(Formula::RidgedFix.eval(0.25), 0.5);
        assert_eq!(Formula::InvertedRidgedSquaredFix.eval(0.25), 0.75);
    }

    #[test]
    fn ranges_and_thresholds() {
        let r = Range::Steps {
            at: vec![0.5, 1.0],
            values: vec![10.0, 20.0],
        };
        assert_eq!(r.value(0.25), 10.0);
        assert_eq!(r.value(0.75), 15.0);
        assert_eq!(r.value(2.0), 20.0);
        let t = Threshold::read(Some(&serde_json::json!([0.2, 0.4])), true).unwrap();
        assert!(t.test(0.3) && !t.test(0.5));
        assert!(!t.test_narrowed(0.21, 0.5));
    }
}
