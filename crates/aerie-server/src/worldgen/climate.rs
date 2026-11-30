//! The climate map: which zone colour a position has.
//!
//! Three noises give continent, temperature and intensity. Temperature and
//! intensity index a 512 x 512 chart where each climate type owns the
//! pixels nearest its points (children subdivide their parent's region);
//! the chart also stores how far each pixel is from the edge of its region
//! (the "fade"). The continent value decides land, shore, shallow ocean,
//! ocean or island. Each combination maps to a colour, and colours map to
//! zones. A few unique zones (the spawn) are placed by searching rings
//! around an origin for the best-scoring climate, and override the colour
//! within their radius.

use anyhow::{Result, anyhow};

use super::java::{self, Lcg, floor};
use super::load::{Node, SeedPath, json_f64};
use super::noise::{Found, Grid, Points, Prop, Warp};

pub const IS_OCEAN: i32 = i32::MIN;
pub const IS_SHORE: i32 = 1 << 30;
pub const IS_ISLAND: i32 = 1 << 29;
pub const TYPE_MASK: i32 = (1 << 29) - 1;
const RESOLUTION: usize = 512;

/// The colours of one climate type for each kind of ground.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub land: i32,
    pub shore: i32,
    pub ocean: i32,
    pub shallow: i32,
}

#[derive(Clone, Debug)]
pub struct ClimateType {
    pub name: String,
    pub color: Colors,
    pub island: Colors,
    /// (temperature, intensity, modifier) points in the chart.
    pub points: Vec<(f64, f64, f64)>,
    pub children: Vec<ClimateType>,
}

pub fn hex_color(s: &str) -> Result<i32> {
    let t = s.replace('#', "").replace("0x", "");
    let v = i64::from_str_radix(&t, 16).map_err(|_| anyhow!("bad colour {s}"))?;
    Ok((v as i32) & 0xFF_FFFF)
}

fn read_colors(n: &Node, parent: Option<&Colors>) -> Result<Colors> {
    let c = |k: &str, d: i32| -> Result<i32> {
        match n.get(k)? {
            Some(v) => hex_color(v.as_str()?),
            None => Ok(d),
        }
    };
    Ok(Colors {
        land: c("Color", -1)?,
        shore: c("Shore", parent.map_or(-1, |p| p.shore))?,
        ocean: c("Ocean", parent.map_or(-1, |p| p.ocean))?,
        shallow: c("ShallowOcean", parent.map_or(-1, |p| p.shallow))?,
    })
}

fn read_type(n: &Node, parent: Option<&ClimateType>) -> Result<ClimateType> {
    let n = Node::new(n.src, &n.v)?;
    let name = n.req("Name")?.as_str()?.to_string();
    let color = read_colors(&n, parent.map(|p| &p.color))?;
    let island = match n.get("Island")? {
        Some(i) => read_colors(&i, parent.map(|p| &p.island))?,
        None => color,
    };
    let mut points = Vec::new();
    if let Some(ps) = n.get("Points")? {
        for p in ps.array()? {
            let p = Node::new(n.src, &p)?;
            points.push((
                p.f64_or("Temperature", 0.5)?,
                p.f64_or("Intensity", 0.5)?,
                p.f64_or("Modifier", 1.0)?,
            ));
        }
    }
    let me = ClimateType {
        name,
        color,
        island,
        points,
        children: vec![],
    };
    let mut children = Vec::new();
    if let Some(cs) = n.get("Children")? {
        for c in cs.array()? {
            children.push(read_type(&Node::new(n.src, &c)?, Some(&me))?);
        }
    }
    Ok(ClimateType { children, ..me })
}

/// The chart from (temperature, intensity) to climate type and fade.
pub struct Chart {
    width: f64,
    fade_distance: f64,
    /// Climate types by id: parents first, each followed by its
    /// descendants.
    pub types: Vec<ClimateType>,
    table: Vec<i32>,
    fade: Vec<f64>,
}

fn walk<'a>(t: &'a ClimateType, depth: usize, out: &mut Vec<&'a ClimateType>) {
    if depth < 10 {
        out.push(t);
        for c in &t.children {
            walk(c, depth + 1, out);
        }
    }
}

impl Chart {
    fn new(
        parents: Vec<ClimateType>,
        children_fade: bool,
        fade_radius: f64,
        fade_distance: f64,
    ) -> Self {
        let n = RESOLUTION;
        let width = n as f64 * (1.0 - f64::EPSILON);
        let mut all = Vec::new();
        for p in &parents {
            walk(p, 0, &mut all);
        }
        let types: Vec<ClimateType> = all.into_iter().cloned().collect();
        let mut chart = Chart {
            width,
            fade_distance,
            types,
            table: vec![-1; n * n],
            fade: vec![-1.0; n * n],
        };
        // Ids are positions in `types`; children are found by walking the
        // same order, so an id is the index of a type's first appearance.
        let ids = chart.id_paths(&parents);
        if !children_fade {
            chart.populate(&parents, &ids, false);
            distance_transform(&chart.table, &mut chart.fade, n, fade_radius);
        }
        chart.populate(&parents, &ids, true);
        if children_fade {
            distance_transform(&chart.table, &mut chart.fade, n, fade_radius);
        }
        chart
    }

    /// For each type (by pointer order of the walk), its id.
    fn id_paths(&self, parents: &[ClimateType]) -> Vec<(*const ClimateType, i32)> {
        let mut all = Vec::new();
        for p in parents {
            walk(p, 0, &mut all);
        }
        all.iter()
            .enumerate()
            .map(|(i, t)| (*t as *const ClimateType, i as i32))
            .collect()
    }

    fn populate(
        &mut self,
        parents: &[ClimateType],
        ids: &[(*const ClimateType, i32)],
        recursive: bool,
    ) {
        let n = RESOLUTION;
        let (w, h) = (self.width, self.width);
        for x in 0..n {
            for y in 0..n {
                let mut selected: Option<&ClimateType> = None;
                let mut climates: &[ClimateType] = parents;
                while !climates.is_empty() {
                    let mut nearest: Option<&ClimateType> = None;
                    let mut min1 = f64::MAX;
                    for c in climates {
                        for &(t, i, m) in &c.points {
                            let dx = x as f64 - t * w;
                            let dy = y as f64 - i * h;
                            let d = (dx * dx + dy * dy) / m;
                            if d < min1 {
                                min1 = d;
                                nearest = Some(c);
                            }
                        }
                    }
                    let Some(c) = nearest else {
                        break;
                    };
                    selected = Some(c);
                    climates = &c.children;
                    if !recursive {
                        break;
                    }
                }
                let id = match selected {
                    None => -1,
                    Some(s) => ids
                        .iter()
                        .find(|(p, _)| *p == s as *const ClimateType)
                        .map_or(-1, |(_, i)| *i),
                };
                self.table[y * n + x] = id;
            }
        }
    }

    pub fn index(&self, t: f64, i: f64) -> usize {
        let cx = floor(t * self.width);
        let cy = floor(i * self.width);
        (cy as i64 * RESOLUTION as i64 + cx as i64) as usize
    }

    pub fn fade_raw(&self, t: f64, i: f64) -> f64 {
        self.fade[self.index(t, i)]
    }
}

/// For every pixel, its distance to the edge of the region of equal value,
/// over `radius`, capped at 1; regions without an edge get 1. Distances
/// walk the 8 neighbours (diagonals cost the square root of 2), visiting
/// pixels in a binary heap order identical to the official server's.
fn distance_transform(src: &[i32], dest: &mut [f64], n: usize, radius: f64) {
    const DX: [i32; 8] = [-1, 1, 0, 0, -1, -1, 1, 1];
    const DY: [i32; 8] = [0, 0, -1, 1, -1, 1, -1, 1];
    let s2 = 2f64.sqrt();
    let cost = [1.0, 1.0, 1.0, 1.0, s2, s2, s2, s2];
    let mut regions: Vec<(i32, Vec<usize>, Vec<usize>)> = Vec::new();
    let mut slot = std::collections::HashMap::new();
    for y in 0..n {
        for x in 0..n {
            let idx = y * n + x;
            let v = src[idx];
            let r = *slot.entry(v).or_insert_with(|| {
                regions.push((v, vec![], vec![]));
                regions.len() - 1
            });
            regions[r].1.push(idx);
            for i in 0..4 {
                let (nx, ny) = (x as i32 + DX[i], y as i32 + DY[i]);
                if nx >= 0
                    && nx < n as i32
                    && ny >= 0
                    && ny < n as i32
                    && src[ny as usize * n + nx as usize] != v
                {
                    regions[r].2.push(idx);
                    break;
                }
            }
        }
    }
    let mut dist = vec![0.0; n * n];
    let mut heap = Heap::default();
    for (id, region, boundary) in &regions {
        if boundary.is_empty() {
            for &i in region {
                dest[i] = 1.0;
            }
            continue;
        }
        dist.iter_mut().for_each(|d| *d = radius);
        for &i in boundary {
            dist[i] = 0.0;
            heap.offer((i, 0.0));
        }
        while let Some((idx, d)) = heap.poll() {
            if d > dist[idx] {
                continue;
            }
            let (cx, cy) = ((idx % n) as i32, (idx / n) as i32);
            for k in 0..8 {
                let (nx, ny) = (cx + DX[k], cy + DY[k]);
                if nx >= 0 && nx < n as i32 && ny >= 0 && ny < n as i32 {
                    let ni = ny as usize * n + nx as usize;
                    if src[ni] == *id {
                        let nd = d + cost[k];
                        if nd < dist[ni] {
                            dist[ni] = nd;
                            heap.offer((ni, nd));
                        }
                    }
                }
            }
        }
        for &i in region {
            dest[i] = java::clamp(dist[i], 0.0, radius) / radius;
        }
    }
}

/// A binary min-heap by distance that breaks ties exactly as the
/// standard library heap of the official server does.
#[derive(Default)]
struct Heap {
    q: Vec<(usize, f64)>,
}

impl Heap {
    fn offer(&mut self, e: (usize, f64)) {
        let mut k = self.q.len();
        self.q.push(e);
        while k > 0 {
            let parent = (k - 1) >> 1;
            let p = self.q[parent];
            if e.1 >= p.1 {
                break;
            }
            self.q[k] = p;
            k = parent;
        }
        self.q[k] = e;
    }

    fn poll(&mut self) -> Option<(usize, f64)> {
        if self.q.is_empty() {
            return None;
        }
        let result = self.q[0];
        let x = self.q.pop().unwrap();
        let n = self.q.len();
        if n > 0 {
            let mut k = 0;
            let half = n >> 1;
            while k < half {
                let mut child = 2 * k + 1;
                let mut c = self.q[child];
                let right = child + 1;
                if right < n && c.1 > self.q[right].1 {
                    child = right;
                    c = self.q[child];
                }
                if x.1 <= c.1 {
                    break;
                }
                self.q[k] = c;
                k = child;
            }
            self.q[k] = x;
        }
        Some(result)
    }
}

/// How well a climate value fits a target: within `radius` it scores
/// `1 - distance / radius`, weighted.
#[derive(Clone, Copy, Debug)]
pub struct Aim {
    pub value: f64,
    pub radius: f64,
    pub weight: f64,
}

impl Aim {
    const ANY: Aim = Aim {
        value: 0.0,
        radius: 1.0,
        weight: 0.0,
    };

    fn score(&self, v: f64) -> f64 {
        let dif = self.radius.min((v - self.value).abs());
        1.0 - dif / self.radius
    }

    fn test(&self, v: f64) -> bool {
        (v - self.value).abs() <= self.radius
    }
}

/// A zone placed once per world (the spawn), relative to its parent.
#[derive(Clone, Debug)]
pub struct UniqueEntry {
    pub zone: String,
    pub parent: String,
    pub color: i32,
    pub radius: i32,
    pub origin: (i32, i32),
    pub min_distance: i32,
    pub max_distance: i32,
    pub rule: [Aim; 4],
}

/// The climate part of the world's mask.
pub struct Climate {
    pub warp: Warp,
    grid: Option<(i32, f64, Grid, Points)>,
    pub continent: Prop,
    pub temperature: Prop,
    pub intensity: Prop,
    /// Land, island, beach size, shallow ocean size.
    thresholds: [f64; 4],
    pub chart: Chart,
    pub uniques: Vec<UniqueEntry>,
}

impl Climate {
    /// Reads `Mask.json` (and the files it names).
    pub fn read(seed: SeedPath, n: &Node) -> Result<Climate> {
        let warp = Warp::read(seed, n.get("Randomizer")?.as_ref())?;
        let noise = n.req("Noise")?;
        let grid = match noise.get("Grid")? {
            None => None,
            Some(g) => {
                let off = super::noise::seed_value(seed, &g)?;
                let scale = g.f64_or("Scale", 1.0)?;
                let j = g.f64_or("Jitter", 0.8)?;
                let mut pts = Points::plain(super::noise::Metric::Euclidean);
                pts.jitter = [j; 3];
                Some((off, scale, Grid::Square, pts))
            }
        };
        let continent = Prop::read(seed, &noise.req("Continent")?)?;
        let temperature = Prop::read(seed, &noise.req("Temperature")?)?;
        let intensity = Prop::read(seed, &noise.req("Intensity")?)?;
        let th = noise.req("Thresholds")?;
        let thresholds = [
            th.f64_or("Land", 0.5)?,
            th.f64_or("Island", 0.8)?,
            th.f64_or("BeachSize", 0.05)?,
            th.f64_or("ShallowOceanSize", 0.15)?,
        ];
        let c = n.req("Climate")?;
        let children_fade = match c.str_or("FadeMode", "CHILDREN")?.as_str() {
            "CHILDREN" => true,
            "PARENTS" => false,
            m => anyhow::bail!("unknown fade mode {m}"),
        };
        let mut parents = Vec::new();
        if let Some(cs) = c.get("Climates")? {
            for t in cs.array()? {
                parents.push(read_type(&Node::new(n.src, &t)?, None)?);
            }
        }
        let chart = Chart::new(
            parents,
            children_fade,
            c.f64_or("FadeRadius", 50.0)?,
            c.f64_or("FadeDistance", 100.0)?,
        );
        let mut uniques = Vec::new();
        if let Some(us) = n.get("UniqueZones")? {
            for u in us.array()? {
                let u = Node::new(n.src, &u)?;
                let rule = u.req("Rule")?;
                let aim = |k: &str| -> Result<Aim> {
                    match rule.get(k)? {
                        None => Ok(Aim::ANY),
                        Some(a) => Ok(Aim {
                            value: json_f64(a.raw("Target"))?,
                            radius: json_f64(a.raw("Radius"))?,
                            weight: json_f64(a.raw("Weight"))?,
                        }),
                    }
                };
                uniques.push(UniqueEntry {
                    zone: u.req("Name")?.as_str()?.to_string(),
                    parent: u.str_or("Parent", "")?,
                    color: hex_color(u.req("Color")?.as_str()?)?,
                    radius: u.i32_or("Radius", 8)?,
                    origin: (u.i32_or("OriginX", 8)?, u.i32_or("OriginY", 8)?),
                    min_distance: u.i32_or("MinDistance", 100)?,
                    max_distance: u.i32_or("Distance", 5000)?,
                    rule: [
                        aim("Continent")?,
                        aim("Temperature")?,
                        aim("Intensity")?,
                        aim("Fade")?,
                    ],
                });
            }
        }
        Ok(Climate {
            warp,
            grid,
            continent,
            temperature,
            intensity,
            thresholds,
            chart,
            uniques,
        })
    }

    fn flags(&self, v: f64) -> i32 {
        let [land, island, beach, shallow] = self.thresholds;
        let land_shore_inner = land - beach;
        let island_shore_inner = island + beach;
        let land_shallow_outer = land + shallow;
        let island_shallow_outer = island - shallow * 0.5;
        let is_land = v <= land_shallow_outer;
        let is_island = v >= island_shallow_outer;
        let is_ocean = v > land && v < island;
        let is_shore = (is_land && v > land_shore_inner) || (is_island && v < island_shore_inner);
        let mut f = 0;
        if is_ocean {
            f |= IS_OCEAN;
        }
        if is_shore {
            f |= IS_SHORE;
        }
        if is_island {
            f |= IS_ISLAND;
        }
        f
    }

    /// The climate colour and fade at an already warped position, ignoring
    /// unique zones.
    pub fn sample(&self, seed: i32, x: f64, y: f64) -> (i32, f64) {
        let (px, py) = match &self.grid {
            None => (x, y),
            Some((off, scale, grid, pts)) => {
                let (sx, sy) = (x * scale, y * scale);
                let mut f = Found::empty();
                f.distance = f64::MAX;
                f.distance2 = f64::MAX;
                grid.nearest2(
                    seed.wrapping_add(*off),
                    sx,
                    sy,
                    floor(sx),
                    floor(sy),
                    pts,
                    &mut f,
                );
                (f.x * (1.0 / scale), f.y * (1.0 / scale))
            }
        };
        let c = self.continent.get2(seed, x, y);
        let t = self.temperature.get2(seed, px, py);
        let i = self.intensity.get2(seed, px, py);
        let idx = self.chart.index(t, i);
        let fade = self.chart.fade[idx] * self.chart.fade_distance;
        let id = self.chart.table[idx] | self.flags(c);
        (color_of(id, &self.chart), fade)
    }

    /// Finds where the unique zones go for a world seed: each entry
    /// searches rings around its origin (its parent's position, else
    /// (0, 0)) for the first ring holding a good enough climate.
    pub fn place_uniques(&self, seed: i32) -> Vec<(usize, (i32, i32))> {
        let mut placed: Vec<Option<(i32, i32)>> = vec![None; self.uniques.len()];
        let mut by_name: std::collections::HashMap<&str, (i32, i32)> = Default::default();
        let mut order = Vec::new();
        for _ in 0..10 {
            if by_name.len() >= self.uniques.len() {
                break;
            }
            for (i, e) in self.uniques.iter().enumerate() {
                if placed[i].is_some() {
                    continue;
                }
                let origin = if e.parent.is_empty() {
                    Some((0, 0))
                } else {
                    by_name.get(e.parent.as_str()).copied()
                };
                let Some(o) = origin else {
                    continue;
                };
                let p = self.search(seed, o.0 + e.origin.0, o.1 + e.origin.1, e);
                placed[i] = Some(p);
                order.push(i);
                by_name.insert(&e.zone, p);
            }
        }
        order
            .into_iter()
            .filter_map(|i| Some((i, placed[i]?)))
            .collect()
    }

    fn search(&self, seed: i32, cx: i32, cy: i32, e: &UniqueEntry) -> (i32, i32) {
        let mut best = 0.0;
        let mut pos = (cx, cy);
        let radius = e.max_distance.min(10000);
        let mut rng = Lcg::new(java::mix2(seed as i64, 1659788403585));
        let tau = std::f64::consts::TAU;
        let mut r = e.min_distance;
        while r <= radius {
            let steps = (tau * r as f64 / 100.0).floor() as i32;
            let inc = tau / steps as f64;
            let off = tau * rng.next_double();
            for i in 0..steps {
                let t = i as f64 * inc + off;
                let x = cx + (t.cos() * r as f64) as i32;
                let y = cy + (t.sin() * r as f64) as i32;
                let score = self.score(seed, x, y, &e.rule);
                if score > best {
                    pos = (x, y);
                    best = score;
                }
            }
            if best >= 0.75 {
                break;
            }
            r += 100;
        }
        pos
    }

    fn score(&self, seed: i32, x: i32, y: i32, rule: &[Aim; 4]) -> f64 {
        let (x, y) = (x as f64, y as f64);
        let c = self.continent.get2(seed, x, y);
        if !rule[0].test(c) {
            return 0.0;
        }
        let t = self.temperature.get2(seed, x, y);
        if !rule[1].test(t) {
            return 0.0;
        }
        let i = self.intensity.get2(seed, x, y);
        if !rule[2].test(i) {
            return 0.0;
        }
        let f = self.chart.fade_raw(t, i);
        if !rule[3].test(f) {
            return 0.0;
        }
        let vals = [c, t, i, f];
        let mut sum = 0.0;
        let mut weight = 0.0;
        for k in 0..4 {
            weight += rule[k].weight;
        }
        for k in 0..4 {
            sum += rule[k].score(vals[k]) * rule[k].weight;
        }
        sum / weight
    }
}

/// The colour of a climate id with its ground flags.
pub fn color_of(id: i32, chart: &Chart) -> i32 {
    let flags = id & !TYPE_MASK;
    let Some(t) = chart.types.get((id & TYPE_MASK) as usize) else {
        return -1;
    };
    match flags {
        IS_OCEAN => t.color.ocean,
        x if x == IS_OCEAN | IS_SHORE => t.color.shallow,
        x if x == IS_OCEAN | IS_SHORE | IS_ISLAND => t.island.shallow,
        IS_ISLAND => t.island.land,
        IS_SHORE => t.color.shore,
        x if x == IS_SHORE | IS_ISLAND => t.island.shore,
        _ => t.color.land,
    }
}

/// Unique zones placed for one seed: colour, radius and centre.
#[derive(Clone, Debug)]
pub struct Placed {
    pub zone: String,
    pub color: i32,
    pub radius: i32,
    pub at: (i32, i32),
}

impl Placed {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let dx = x.wrapping_sub(self.at.0);
        let dy = y.wrapping_sub(self.at.1);
        let r = self.radius;
        dx >= -r && dy >= -r && dx <= r && dy <= r && dx * dx + dy * dy <= r * r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_orders_like_a_binary_heap() {
        let mut h = Heap::default();
        for (i, d) in [3.0, 1.0, 2.0, 1.0, 0.5].into_iter().enumerate() {
            h.offer((i, d));
        }
        let order: Vec<f64> = std::iter::from_fn(|| h.poll().map(|e| e.1)).collect();
        assert_eq!(order, vec![0.5, 1.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn fade_grows_into_regions() {
        let n = 8;
        let src: Vec<i32> = (0..n * n).map(|i| if i % n < 4 { 0 } else { 1 }).collect();
        let mut fade = vec![-1.0; n * n];
        distance_transform(&src, &mut fade, n, 2.0);
        assert_eq!(fade[3], 0.0);
        assert_eq!(fade[2], 0.5);
        assert_eq!(fade[0], 1.0);
    }
}
