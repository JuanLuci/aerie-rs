//! Zones and biomes, and the terrain height they give.
//!
//! Each zone has tile biomes, chosen per cell of a jittered grid by weight,
//! and custom biomes that replace a tile biome where their own noise mask
//! passes (rivers, mountains). A biome brings a height noise and a height
//! threshold curve: the ground at a column is the highest `y` whose
//! threshold, averaged over the biomes within a radius of 5 columns, is
//! above the averaged height noise.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::climate::{Climate, Placed};
use super::java::{self, Text, limit};
use super::load::{Node, SeedPath, Source, json_f32, json_i32};
use super::noise::{Found, Grid, Points, Prop, Rotation, Threshold, Warp, read_grid, seed_value};

/// The text every seed path starts from.
pub const SALT_ROOT: Text = Text::known(603639558, 14);
/// Appended for the zone grid.
const SALT_ZONE_GRID: Text = Text::known(-174738883, 21);
/// Appended before a tile biome's name.
const SALT_TILE: Text = Text::known(-508384599, 11);
/// Appended before a custom biome's name (no leading dot).
const SALT_CUSTOM: Text = Text::known(546999291, 10);
/// Appended for a zone's biome grid.
const SALT_BIOME_GRID: Text = Text::known(-344320427, 22);
/// Appended for a custom biome's mask.
const SALT_CUSTOM_MASK: Text = Text::known(-2135206606, 21);
/// Appended for a height threshold curve.
const SALT_THRESHOLD: Text = Text::known(-964631644, 27);
/// Appended for a noise-driven height threshold curve.
const SALT_NOISE_THRESHOLD: Text = Text::known(1494052226, 32);

/// The number of block rows a column has.
pub const HEIGHT: usize = 320;

/// A grid of jittered points, as zones and biomes use to pick per cell.
pub struct PointGen {
    off: i32,
    grid: Grid,
    points: Points,
    scale: Option<f64>,
    warp: Option<Warp>,
    offset: Option<[f64; 3]>,
    rotate: Option<Rotation>,
}

impl PointGen {
    pub fn read(seed: SeedPath, n: &Node) -> Result<PointGen> {
        let off = seed_value(seed, n)?;
        let grid = read_grid(n, false)?;
        let points = Points::read(n, None)?;
        let scale = match n.get("Scale")? {
            Some(s) => Some(s.as_f64()?),
            None => None,
        };
        let warp = match n.get("Randomizer")? {
            Some(r) => Some(Warp::read(seed, Some(&r))?),
            None => None,
        };
        let any = n.has("Offset") || n.has("OffsetX") || n.has("OffsetY") || n.has("OffsetZ");
        let offset = if any {
            let o = n.f64_or("Offset", 0.0)?;
            Some([
                n.f64_or("OffsetX", o)?,
                n.f64_or("OffsetY", o)?,
                n.f64_or("OffsetZ", o)?,
            ])
        } else {
            None
        };
        let rotate = match n.get("Rotate")? {
            Some(r) => Rotation::read(&r)?,
            None => None,
        };
        Ok(PointGen {
            off,
            grid,
            points,
            scale,
            warp,
            offset,
            rotate,
        })
    }

    /// The spacing of the points (1 over the scale).
    pub fn interval(&self) -> f64 {
        1.0 / self.scale.unwrap_or(1.0)
    }

    #[cfg(test)]
    pub fn empty() -> PointGen {
        PointGen {
            off: 0,
            grid: Grid::Square,
            points: Points::plain(super::noise::Metric::Euclidean),
            scale: None,
            warp: None,
            offset: None,
            rotate: None,
        }
    }

    /// The points of every cell over a rectangle (cells cut by its edge
    /// included on a square grid), in cell order, as `f(x, y)`. Distortion
    /// and rotation do not apply here; an offset moves the points found.
    pub fn collect(
        &self,
        seed: i32,
        min: (f64, f64),
        max: (f64, f64),
        mut f: impl FnMut(f64, f64),
    ) {
        let s = self.scale.unwrap_or(1.0);
        let (min_x, min_y) = (self.grid.scale(min.0 * s), self.grid.scale(min.1 * s));
        let (max_x, max_y) = (self.grid.scale(max.0 * s), self.grid.scale(max.1 * s));
        let (x0, y0) = self.grid.cell2(min_x, min_y);
        let (x1, y1) = self.grid.cell2(max_x, max_y);
        let seed = seed.wrapping_add(self.off);
        // An offset moves the points found (its third value is unused).
        let (ox, oy) = self.offset.map_or((0.0, 0.0), |o| (o[0], o[1]));
        let mut out = |x: f64, y: f64| {
            if self.offset.is_some() {
                f(x / s + ox, y / s + oy)
            } else {
                f(x / s, y / s)
            }
        };
        self.grid.collect(
            seed,
            (x0, y0, x1, y1),
            (min_x, min_y, max_x, max_y),
            &self.points,
            &mut out,
        );
    }

    /// The nearest point to (x, y) (distance as the generator reports it:
    /// squared unless scaled).
    pub fn nearest2(&self, seed: i32, x: f64, y: f64) -> Found {
        let (mut x, mut y) = (x, y);
        if let Some(r) = &self.rotate {
            (x, y) = r.move2(x, y);
        }
        if let Some(o) = self.offset {
            x += o[0];
            y += o[1];
        }
        if let Some(w) = &self.warp {
            (x, y) = (w.x2(seed, x, y), w.y2(seed, x, y));
        }
        if let Some(s) = self.scale {
            x *= s;
            y *= s;
        }
        let gx = self.grid.scale(x);
        let gy = self.grid.scale(y);
        let (cx, cy) = self.grid.cell2(gx, gy);
        let mut f = Found::empty();
        self.grid.nearest2(
            seed.wrapping_add(self.off),
            gx,
            gy,
            cx,
            cy,
            &self.points,
            &mut f,
        );
        if let Some(s) = self.scale {
            f.x /= s;
            f.y /= s;
            f.distance = f.distance.sqrt() / s;
        }
        f
    }
}

/// A height threshold curve: per `y`, how high the height noise may be for
/// the column to be solid there.
#[derive(Clone)]
pub enum Curve {
    Table {
        values: Vec<f32>,
        lowest_non_one: i32,
        highest_non_zero: i32,
    },
    Noise {
        noise: Box<Prop>,
        keys: Vec<f32>,
        curves: Vec<Curve>,
        lowest_non_one: i32,
        highest_non_zero: i32,
        len: usize,
    },
}

impl Curve {
    pub fn read(seed: SeedPath, n: &Node) -> Result<Curve> {
        let n = Node::new(n.src, &n.v)?;
        let seed = seed.append(SALT_THRESHOLD);
        if n.has("Thresholds") {
            let seed = seed.append(SALT_NOISE_THRESHOLD);
            let mut curves = Vec::new();
            for (i, c) in n.req("Thresholds")?.array()?.iter().enumerate() {
                curves.push(Curve::read(
                    seed.append_str(&format!("-{i}")),
                    &Node::new(n.src, c)?,
                )?);
            }
            let keys: Vec<f32> = n
                .req("Keys")?
                .array()?
                .iter()
                .map(json_f32)
                .collect::<Result<_>>()?;
            if keys.len() != curves.len() {
                bail!("keys and thresholds differ in length");
            }
            let noise = Prop::read(seed, &n.req("Noise")?)?;
            let len = curves[0].len();
            let mut lowest = len as i32 - 1;
            let mut highest = 0;
            for c in &curves {
                lowest = lowest.min(c.lowest_non_one());
                highest = highest.max(c.highest_non_zero());
            }
            return Ok(Curve::Noise {
                noise: Box::new(noise),
                keys,
                curves,
                lowest_non_one: lowest,
                highest_non_zero: highest,
                len,
            });
        }
        let pos: Vec<i32> = n
            .req("Positions")?
            .array()?
            .iter()
            .map(json_i32)
            .collect::<Result<_>>()?;
        let vals: Vec<f32> = n
            .req("Values")?
            .array()?
            .iter()
            .map(json_f32)
            .collect::<Result<_>>()?;
        if pos.len() != vals.len() {
            bail!("positions and values differ in length");
        }
        let mut values = vec![0f32; HEIGHT];
        for (y, v) in values.iter_mut().enumerate() {
            let y = y as i32;
            let mut t = vals[vals.len() - 1];
            for i in 0..pos.len() {
                if y < pos[i] {
                    if i == 0 {
                        t = vals[0];
                    } else {
                        let d = (y - pos[i - 1]) as f32 / (pos[i] - pos[i - 1]) as f32;
                        t = vals[i - 1] + (vals[i] - vals[i - 1]) * d;
                    }
                    break;
                }
            }
            *v = t;
        }
        let mut lowest = 0;
        while (lowest as usize) < HEIGHT && !(values[lowest as usize] < 1.0) {
            lowest += 1;
        }
        let mut highest = HEIGHT as i32 - 1;
        while highest >= 0 && !(values[highest as usize] > 0.0) {
            highest -= 1;
        }
        Ok(Curve::Table {
            values,
            lowest_non_one: lowest,
            highest_non_zero: highest,
        })
    }

    fn len(&self) -> usize {
        match self {
            Curve::Table { values, .. } => values.len(),
            Curve::Noise { len, .. } => *len,
        }
    }

    pub fn lowest_non_one(&self) -> i32 {
        match self {
            Curve::Table { lowest_non_one, .. } | Curve::Noise { lowest_non_one, .. } => {
                *lowest_non_one
            }
        }
    }

    pub fn highest_non_zero(&self) -> i32 {
        match self {
            Curve::Table {
                highest_non_zero, ..
            }
            | Curve::Noise {
                highest_non_zero, ..
            } => *highest_non_zero,
        }
    }

    /// The value that picks between curves at a column (the noise), or 0.
    pub fn context(&self, seed: i32, x: f64, z: f64) -> f64 {
        match self {
            Curve::Table { .. } => 0.0,
            Curve::Noise { noise, .. } => noise.get2(seed, x, z),
        }
    }

    pub fn at(&self, seed: i32, x: f64, z: f64, y: i32, context: f64) -> f32 {
        match self {
            Curve::Table {
                values,
                highest_non_zero,
                ..
            } => {
                if y > *highest_non_zero {
                    return 0.0;
                }
                values[y.clamp(0, values.len() as i32 - 1) as usize]
            }
            Curve::Noise {
                keys,
                curves,
                highest_non_zero,
                ..
            } => {
                if y > *highest_non_zero {
                    return 0.0;
                }
                for i in 0..keys.len() {
                    if context <= keys[i] as f64 {
                        if i == 0 {
                            return curves[0].at_own(seed, x, z, y);
                        }
                        let d = (context as f32 - keys[i - 1]) / (keys[i] - keys[i - 1]);
                        let a = curves[i - 1].at_own(seed, x, z, y);
                        let b = curves[i].at_own(seed, x, z, y);
                        return a + (b - a) * d;
                    }
                }
                curves[keys.len() - 1].at_own(seed, x, z, y)
            }
        }
    }

    /// The value with the curve's own context at the column.
    fn at_own(&self, seed: i32, x: f64, z: f64, y: i32) -> f32 {
        self.at(seed, x, z, y, self.context(seed, x, z))
    }
}

/// How a biome fades near its zone's border.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fade {
    pub mask_start: f64,
    pub mask_length: f64,
    pub terrain_start: f64,
    pub terrain_length: f64,
    /// The height noise to fade to, if any.
    pub heightmap: Option<f64>,
}

impl Fade {
    fn read(n: Option<&Node>) -> Result<Fade> {
        let Some(n) = n else {
            return Ok(Fade::default());
        };
        Ok(Fade {
            mask_start: n.f64_or("FadeStart", 0.0)?,
            mask_length: n.f64_or("FadeLength", 0.0)?,
            terrain_start: n.f64_or("TerrainStart", 0.0)?,
            terrain_length: n.f64_or("TerrainLength", 0.0)?,
            heightmap: match n.get("FadeHeightmap")? {
                Some(h) => Some(h.as_f64()?),
                None => None,
            },
        })
    }

    pub fn mask_sum(&self) -> f64 {
        self.mask_start + self.mask_length
    }

    fn factor(border: f64, start: f64, length: f64) -> f64 {
        1.0 - limit((border - start) / length)
    }
}

/// What makes a custom biome appear.
pub struct CustomRule {
    pub mask: Prop,
    pub threshold: Threshold,
    /// Tile biome ids it may replace (all if `None`).
    pub parents: Option<Vec<i32>>,
    pub priority: i32,
}

pub struct Biome {
    pub id: i32,
    pub name: String,
    pub custom: Option<CustomRule>,
    pub curve: Curve,
    pub heightmap: Prop,
    pub fade: Fade,
    pub weight: f64,
    pub blocks: super::blocks::BiomeBlocks,
    /// The prefabs placed on its surface (an empty list still counts).
    pub prefabs: Option<super::placement::Container>,
    /// Squared distance within which neighbours count when averaging.
    pub radius: i32,
}

impl Biome {
    fn read(
        seed: SeedPath,
        n: &Node,
        id: i32,
        name: &str,
        tiles: Option<&[Biome]>,
    ) -> Result<Biome> {
        let curve =
            Curve::read(seed, &n.req("TerrainHeightThreshold")?).context("height threshold")?;
        let heightmap = Prop::read(seed, &n.req("HeightmapNoise")?).context("height noise")?;
        let fade = Fade::read(n.get("Fade")?.as_ref())?;
        if n.has("Interpolation") {
            bail!("biome interpolation rules are not supported yet");
        }
        let custom = match tiles {
            None => None,
            Some(tiles) => match n.get("CustomBiomeGenerator")? {
                None => None,
                Some(g) => {
                    let s = seed.append(SALT_CUSTOM_MASK);
                    let mask_node = g.req("NoiseMask")?;
                    let mask = Prop::read(s, &mask_node)?;
                    let threshold =
                        Threshold::read(mask_node.obj().and_then(|o| o.get("Threshold")), true)?;
                    let parents = match g.get("BiomeMask")? {
                        None => None,
                        Some(m) => {
                            let mut ids = Vec::new();
                            for b in m.array()? {
                                let b =
                                    b.as_str().ok_or_else(|| anyhow!("biome name"))?.to_string();
                                let t = tiles
                                    .iter()
                                    .find(|t| t.name == b)
                                    .ok_or_else(|| anyhow!("unknown biome {b}"))?;
                                ids.push(t.id);
                            }
                            Some(ids)
                        }
                    };
                    Some(CustomRule {
                        mask,
                        threshold,
                        parents,
                        priority: g.i32_or("Priority", 0)?,
                    })
                }
            },
        };
        Ok(Biome {
            id,
            name: name.to_string(),
            custom,
            curve,
            heightmap,
            fade,
            weight: n.f64_or("Weight", 1.0)?,
            blocks: super::blocks::BiomeBlocks::read(seed, n).context("blocks")?,
            prefabs: super::placement::Container::read(seed, n).context("prefabs")?,
            radius: 5,
        })
    }
}

pub struct Zone {
    pub id: i32,
    pub name: String,
    /// Tile biomes then custom biomes (by priority, highest first).
    pub biomes: Vec<Biome>,
    pub tiles: usize,
    /// The largest `MaxSize` of its biomes' prefab patterns.
    pub extents: i32,
    /// The prefabs it places once per world.
    pub uniques: super::uniques::Uniques,
    weights_sum: f64,
    grid: PointGen,
}

impl Zone {
    /// The tile biome (index into `biomes`) at a column.
    pub fn tile_at(&self, seed: i32, x: i32, z: i32) -> usize {
        if self.tiles == 1 {
            return 0;
        }
        let f = self.grid.nearest2(seed, x as f64, z as f64);
        let v = java::random3(seed as i64, f.ix as i64, f.iy as i64);
        let mut left = v.min(0.99999) * self.weights_sum;
        for i in 0..self.tiles {
            left -= self.biomes[i].weight;
            if left <= 9.99999999995449E-6 {
                return i;
            }
        }
        // The official map yields nothing here; callers then fail.
        self.tiles - 1
    }

    /// The biome (index into `biomes`) at a column.
    pub fn biome_at(&self, seed: i32, x: i32, z: i32, border: f64) -> usize {
        let tile = self.tile_at(seed, x, z);
        let tile_id = self.biomes[tile].id;
        for (i, b) in self.biomes.iter().enumerate().skip(self.tiles) {
            let Some(rule) = &b.custom else {
                continue;
            };
            if let Some(p) = &rule.parents {
                if !p.contains(&tile_id) {
                    continue;
                }
            }
            let v = rule.mask.get2(seed, x as f64, z as f64);
            let ok = if border < b.fade.mask_sum() {
                let f = Fade::factor(border, b.fade.mask_start, b.fade.mask_length);
                f >= 1.0E-5 && rule.threshold.test_narrowed(v, f)
            } else {
                rule.threshold.test(v)
            };
            if ok {
                return i;
            }
        }
        tile
    }
}

/// The world's generator: climate, zones and biomes.
pub struct Generator {
    /// The cave types of every zone, with the caves grown so far.
    pub caves: std::cell::RefCell<Option<super::caves::Caves>>,
    pub climate: Climate,
    pub zones: Vec<Zone>,
    /// Zones by mask colour.
    colors: HashMap<i32, Vec<usize>>,
    /// The largest `extents` of the zones.
    pub extents: i32,
    grid: PointGen,
}

/// Where a column falls: zone, biome, and the values its biome gives.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub zone: usize,
    pub biome: usize,
    pub border: f64,
    pub context: f64,
    pub noise: f64,
}

/// Placement of the unique zones for one seed.
pub struct Seeded {
    pub seed: i32,
    /// In the order of the mask's list.
    pub uniques: Vec<Placed>,
    /// Indices into `uniques` in the order they were placed.
    pub order: Vec<usize>,
}

impl Generator {
    pub fn read(src: &Source) -> Result<Generator> {
        let root = SeedPath::root(SALT_ROOT);
        let world = Node::new(src, &*src.json("World.json")?)?;
        let mask = match &world.raw("Masks") {
            Value::Array(a) if a.len() == 1 => a[0].as_str().unwrap_or("Mask.json").to_string(),
            Value::String(s) => s.clone(),
            _ => bail!("only a single climate mask is supported"),
        };
        if !mask.ends_with("Mask.json") {
            bail!("only climate masks are supported, not {mask}");
        }
        let climate =
            Climate::read(root, &Node::new(src, &*src.json(&mask)?)?).context("climate mask")?;
        let zones_json = Node::new(src, &*src.json("Zones.json")?)?;
        let mapping = zones_json.req("MaskMapping")?;
        let mut required: Vec<String> = Vec::new();
        for (_, v) in mapping.obj().ok_or_else(|| anyhow!("MaskMapping"))? {
            match v {
                Value::Array(a) => {
                    required.extend(a.iter().filter_map(|z| z.as_str().map(String::from)))
                }
                Value::String(s) => required.push(s.clone()),
                _ => {}
            }
        }
        for u in &climate.uniques {
            required.push(u.zone.clone());
        }
        let zones_seed = root.append_str(".Zones");
        let mut zones = Vec::new();
        let mut biome_id = 0;
        for dir in src.list("Zones/") {
            if dir.starts_with('!')
                || !required.contains(&dir)
                || !src.exists(&format!("Zones/{dir}/Zone.json"))
            {
                continue;
            }
            let zone = read_zone(src, zones_seed, &dir, zones.len() as i32, &mut biome_id)
                .with_context(|| format!("zone {dir}"))?;
            zones.push(zone);
        }
        let mut colors: HashMap<i32, Vec<usize>> = HashMap::new();
        for (k, v) in mapping.obj().unwrap() {
            let names: Vec<String> = match v {
                Value::Array(a) => a
                    .iter()
                    .filter_map(|z| z.as_str().map(String::from))
                    .collect(),
                Value::String(s) => vec![s.clone()],
                _ => vec![],
            };
            let mut ids = Vec::new();
            for n in names {
                ids.push(
                    zones
                        .iter()
                        .position(|z| z.name == n)
                        .ok_or_else(|| anyhow!("zone {n} not found"))?,
                );
            }
            colors.insert(super::climate::hex_color(k)?, ids);
        }
        for u in &climate.uniques {
            let z = zones
                .iter()
                .position(|z| z.name == u.zone)
                .ok_or_else(|| anyhow!("zone {} not found", u.zone))?;
            colors.insert(u.color, vec![z]);
        }
        let mut names = super::caves::Names::default();
        let mut caves = Vec::new();
        for (zi, z) in zones.iter().enumerate() {
            let s = zones_seed.append_str(&format!(".Zone-{}", z.name));
            caves.push(
                super::caves::read_zone(src, s, &zones, zi, &mut names)
                    .with_context(|| format!("caves of {}", z.name))?,
            );
        }
        let grid = PointGen::read(
            root.append(SALT_ZONE_GRID),
            &zones_json.req("GridGenerator")?,
        )?;
        let extents = zones.iter().map(|z| z.extents).max().unwrap_or(0);
        Ok(Generator {
            extents,
            caves: std::cell::RefCell::new(Some(super::caves::Caves::new(caves))),
            climate,
            zones,
            colors,
            grid,
        })
    }

    /// Places the unique zones for a world seed.
    pub fn seeded(&self, seed: i32) -> Seeded {
        let mut placed = self.climate.place_uniques(seed);
        let mut by_index: Vec<usize> = placed.iter().map(|p| p.0).collect();
        by_index.sort();
        let order = placed
            .iter()
            .map(|p| by_index.iter().position(|&i| i == p.0).unwrap_or(0))
            .collect();
        placed.sort_by_key(|p| p.0);
        let uniques = placed
            .into_iter()
            .map(|(i, at)| {
                let e = &self.climate.uniques[i];
                Placed {
                    zone: e.zone.clone(),
                    color: e.color,
                    radius: e.radius,
                    at,
                }
            })
            .collect();
        Seeded {
            seed,
            uniques,
            order,
        }
    }

    /// The zone and border distance at a column. `last_fade` stands for
    /// the official server's leftover measurement inside unique zones.
    pub fn zone_at(&self, s: &Seeded, x: f64, z: f64, last_fade: f64) -> Result<(usize, f64)> {
        let seed = s.seed;
        let rx = self.climate.warp.x2(seed, x, z);
        let rz = self.climate.warp.y2(seed, x, z);
        let (fx, fz) = (java::floor(rx), java::floor(rz));
        let (color, fade) = match s.uniques.iter().find(|u| u.contains(fx, fz)) {
            Some(u) => (u.color, last_fade),
            None => self.climate.sample(seed, rx, rz),
        };
        let color = color & 0xFF_FFFF;
        let zs = self
            .colors
            .get(&color)
            .ok_or_else(|| anyhow!("no zone for mask colour {color:06x}"))?;
        if zs.len() == 1 {
            return Ok((zs[0], fade));
        }
        let f = self.grid.nearest2(seed, x, z);
        let h = java::mix3(seed as i64, f.ix as i64, f.iy as i64) as i32;
        let idx = (h & i32::MAX) as usize % zs.len();
        Ok((zs[idx], f.distance))
    }

    /// Zone, biome and the biome's values at a column.
    pub fn column(&self, s: &Seeded, x: i32, z: i32) -> Result<Column> {
        let (zone, border) = self.zone_at(s, x as f64, z as f64, 0.0)?;
        let zn = &self.zones[zone];
        let biome = zn.biome_at(s.seed, x, z, border);
        let b = &zn.biomes[biome];
        let (xf, zf) = (x as f64, z as f64);
        let context = b.curve.context(s.seed, xf, zf);
        let mut noise = b.heightmap.get2(s.seed, xf, zf);
        if let Some(h) = b.fade.heightmap {
            let f = Fade::factor(border, b.fade.terrain_start, b.fade.terrain_length);
            noise = noise * (1.0 - f) + h * f;
        }
        Ok(Column {
            zone,
            biome,
            border,
            context,
            noise,
        })
    }

    pub fn biome(&self, c: &Column) -> &Biome {
        &self.zones[c.zone].biomes[c.biome]
    }
}

fn read_zone(
    src: &Source,
    seed: SeedPath,
    name: &str,
    id: i32,
    biome_id: &mut i32,
) -> Result<Zone> {
    let dir = format!("Zones/{name}/");
    let zone_json = Node::new(src, &*src.json(&format!("{dir}Zone.json"))?)?;
    let seed = seed.append_str(&format!(".Zone-{name}"));
    let files = src.list(&dir);
    let tiles_files: Vec<&String> = files
        .iter()
        .filter(|f| {
            f.starts_with("Tile.") && f.ends_with(".json") && src.exists(&format!("{dir}{f}"))
        })
        .collect();
    let custom_files: Vec<&String> = files
        .iter()
        .filter(|f| {
            f.starts_with("Custom.") && f.ends_with(".json") && src.exists(&format!("{dir}{f}"))
        })
        .collect();
    let mut tile_ids = Vec::new();
    for _ in &tiles_files {
        tile_ids.push(*biome_id);
        *biome_id += 1;
    }
    let mut custom_ids = Vec::new();
    for _ in &custom_files {
        custom_ids.push(*biome_id);
        *biome_id += 1;
    }
    let mut biomes = Vec::new();
    for (f, id) in tiles_files.iter().zip(&tile_ids) {
        let bname = &f["Tile.".len()..f.len() - 5];
        let n = Node::new(src, &*src.json(&format!("{dir}{f}"))?)?;
        let s = seed.append(SALT_TILE).append_str(bname);
        biomes
            .push(Biome::read(s, &n, *id, bname, None).with_context(|| format!("biome {bname}"))?);
    }
    let tiles = biomes.len();
    if tiles == 0 {
        bail!("no tile biomes");
    }
    let mut customs = Vec::new();
    for (f, id) in custom_files.iter().zip(&custom_ids) {
        let bname = &f["Custom.".len()..f.len() - 5];
        let n = Node::new(src, &*src.json(&format!("{dir}{f}"))?)?;
        let s = seed.append(SALT_CUSTOM).append_str(bname);
        let b = Biome::read(s, &n, *id, bname, Some(&biomes))
            .with_context(|| format!("biome {bname}"))?;
        if b.custom.is_none() {
            bail!("custom biome {bname} has no rule");
        }
        customs.push(b);
    }
    // Highest priority first; equal priorities keep file order.
    customs.sort_by(|a, b| {
        let pa = a.custom.as_ref().map_or(0, |c| c.priority);
        let pb = b.custom.as_ref().map_or(0, |c| c.priority);
        pb.cmp(&pa)
    });
    biomes.extend(customs);
    let weights_sum = if tiles > 1 {
        biomes[..tiles]
            .iter()
            .map(|b| b.weight)
            .fold(0.0, |a, w| a + w)
    } else {
        0.0
    };
    let gen_json = zone_json.req("BiomeGenerator")?;
    let grid = PointGen::read(
        seed.append(SALT_BIOME_GRID),
        &gen_json.req("GridGenerator")?,
    )?;
    let extents = biomes
        .iter()
        .filter_map(|b| b.prefabs.as_ref())
        .map(|c| c.max_size)
        .max()
        .unwrap_or(0);
    let uniques = super::uniques::Uniques::read(seed, &zone_json).context("unique prefabs")?;
    Ok(Zone {
        id,
        name: name.to_string(),
        biomes,
        tiles,
        extents,
        uniques,
        weights_sum,
        grid,
    })
}

/// The biomes counted around a column, in the order they were met, with
/// their averaged height noise and how many columns had them.
pub struct Mix {
    pub entries: Vec<MixEntry>,
}

#[derive(Clone, Copy)]
pub struct MixEntry {
    pub zone: usize,
    pub biome: usize,
    pub id: i32,
    pub context: f64,
    pub noise: f64,
    pub count: i32,
}

impl Mix {
    /// Counts the biomes of the columns within the centre biome's radius.
    pub fn around(wg: &Generator, centre: &Column, at: impl Fn(i32, i32) -> Column) -> Mix {
        let cb = wg.biome(centre);
        let mut m = Mix {
            entries: vec![MixEntry {
                zone: centre.zone,
                biome: centre.biome,
                id: cb.id,
                context: centre.context,
                noise: centre.noise,
                count: 1,
            }],
        };
        let r = cb.radius;
        let r2 = r * r;
        for ix in -r..=r {
            for iz in -r..=r {
                if ix == 0 && iz == 0 {
                    continue;
                }
                let d2 = ix * ix + iz * iz;
                if d2 > r2 {
                    continue;
                }
                let c = at(ix, iz);
                let b = wg.biome(&c);
                // Without rules of its own, every biome counts out to 25.
                if 25 < d2 {
                    continue;
                }
                match m.entries.iter_mut().find(|e| e.id == b.id) {
                    None => m.entries.push(MixEntry {
                        zone: c.zone,
                        biome: c.biome,
                        id: b.id,
                        context: c.context,
                        noise: c.noise,
                        count: 1,
                    }),
                    Some(e) => {
                        let n = e.count as f64;
                        e.noise = e.noise - e.noise / n + c.noise / n;
                        e.count += 1;
                    }
                }
            }
        }
        if m.entries.len() == 1 {
            m.entries[0].noise = centre.noise;
            m.entries[0].count = 1;
        }
        m
    }

    /// The averaged height noise.
    pub fn noise(&self) -> f64 {
        let mut n = 0.0;
        let mut count = 0;
        for e in &self.entries {
            n += e.noise * e.count as f64;
            count += e.count;
        }
        n / count as f64
    }

    pub fn lowest(&self, wg: &Generator) -> i32 {
        let mut l = HEIGHT as i32;
        for e in &self.entries {
            l = l.min(wg.zones[e.zone].biomes[e.biome].curve.lowest_non_one());
        }
        l
    }

    pub fn highest(&self, wg: &Generator) -> i32 {
        let mut h = -1;
        for e in &self.entries {
            h = h.max(wg.zones[e.zone].biomes[e.biome].curve.highest_non_zero());
        }
        h
    }

    /// The averaged threshold at row `y`.
    pub fn threshold(&self, wg: &Generator, seed: i32, x: i32, z: i32, y: i32) -> f32 {
        let mut t = 0f32;
        let mut count = 0;
        for e in &self.entries {
            let c = &wg.zones[e.zone].biomes[e.biome].curve;
            t += c.at(seed, x as f64, z as f64, y, e.context) * e.count as f32;
            count += e.count;
        }
        t / count as f32
    }

    /// The ground height: the highest row whose threshold is above the
    /// noise (or full).
    pub fn height(&self, wg: &Generator, seed: i32, x: i32, z: i32) -> i32 {
        let noise = self.noise();
        let mut y = self.highest(wg);
        while y > 0 {
            let t = self.threshold(wg, seed, x, z, y);
            if t as f64 > noise || t == 1.0 {
                return y;
            }
            y -= 1;
        }
        0
    }
}
