//! One mesh per 32x32x32 section: a quad for every cube face that can be
//! seen, shaded by the way it faces and darkened in corners (ambient
//! occlusion), and the quads of every block drawn from its model.
//!
//! Indices come in two runs: the opaque faces (solid cubes, drawn without an
//! alpha test so the GPU can reject hidden pixels early), then the faces with
//! transparent parts (cutout cubes and models), then the fluids' faces
//! (drawn last, blended; see `fluid`).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Quat, Vec3};

#[cfg(test)]
use crate::blocks::Blocks;
use crate::blocks::{BlockInfo, FACES, Kind, ModelLook, Spot, TILE};
use crate::fluids::{Envs, FluidTable, Fluids};
use crate::world::{SIZE, VOLUME, World, index};

mod fluid;
pub mod light;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    /// In the atlas, in tiles (the shader divides by the atlas size).
    pub uv: [f32; 2],
    /// Face shading times tint, in sRGB; alpha is 255.
    pub color: [u8; 4],
    /// The light where the face is: block light red, green, blue and sky
    /// light, each 0..=15 times 17 ([`light`]).
    pub light: [u8; 4],
}

/// Vertex light for what is not lit by cells: full sky, no block light.
pub const FULL_SKY: [u8; 4] = [0, 0, 0, 255];
/// The light of a full-bright face: full block light and a sky value no
/// cell has (theirs are steps of 17), which marks it as glowing for the
/// bloom (`shader.wgsl`).
pub const FULL_BRIGHT: [u8; 4] = [255, 255, 255, 254];

#[derive(Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// The first `opaque` indices are opaque faces, then cutouts up to
    /// `cutout`, then small details (grass, flowers: models turned at
    /// random) drawn only near the camera up to `fluid`, then fluid faces.
    pub opaque: u32,
    pub cutout: u32,
    pub fluid: u32,
    /// The section's light at half resolution (see [`Coarse`]), for what
    /// is drawn in it that is not terrain (entities).
    pub light: Option<Arc<Coarse>>,
}

/// A section's cell light at half resolution: each value is the brightest
/// of a 2 x 2 x 2 group of cells (an entity stands in the air cell of a
/// group, never in its solid one), [`COARSE`] a side, x fastest.
pub type Coarse = Vec<u16>;
pub const COARSE: i32 = SIZE / 2;

/// The light of a cell of `c`, at section-local `(x, y, z)`, as vertex
/// light.
pub fn coarse_vertex(c: &Coarse, x: i32, y: i32, z: i32) -> [u8; 4] {
    let i = |v: i32| (v / 2).clamp(0, COARSE - 1);
    let v = c[((i(y) * COARSE + i(z)) * COARSE + i(x)) as usize];
    std::array::from_fn(|k| (((v >> (k * 4)) & 15) * 17) as u8)
}

/// `light` at half resolution, channel by channel the brightest.
fn coarse(light: &light::Light) -> Coarse {
    let mut out = Vec::with_capacity((COARSE * COARSE * COARSE) as usize);
    for y in 0..COARSE {
        for z in 0..COARSE {
            for x in 0..COARSE {
                let mut best = [0u16; 4];
                for (dx, dy, dz) in (0..8).map(|k| (k & 1, (k >> 1) & 1, k >> 2)) {
                    let v = light.get(2 * x + dx, 2 * y + dy, 2 * z + dz);
                    for (c, b) in best.iter_mut().enumerate() {
                        *b = (*b).max((v >> (c * 4)) & 15);
                    }
                }
                out.push(best[0] | best[1] << 4 | best[2] << 8 | best[3] << 12);
            }
        }
    }
    out
}

/// A face: where the neighbour is, the corner the quad starts at and the two
/// edges it spans (`u` x `v` is the normal).
struct Face {
    n: [i32; 3],
    origin: [i32; 3],
    u: [i32; 3],
    v: [i32; 3],
}

/// `FACES` order: +X, -X, +Y, -Y, +Z, -Z.
const QUADS: [Face; FACES] = [
    Face {
        n: [1, 0, 0],
        origin: [1, 0, 1],
        u: [0, 0, -1],
        v: [0, 1, 0],
    },
    Face {
        n: [-1, 0, 0],
        origin: [0, 0, 0],
        u: [0, 0, 1],
        v: [0, 1, 0],
    },
    Face {
        n: [0, 1, 0],
        origin: [0, 1, 1],
        u: [1, 0, 0],
        v: [0, 0, -1],
    },
    Face {
        n: [0, -1, 0],
        origin: [0, 0, 0],
        u: [1, 0, 0],
        v: [0, 0, 1],
    },
    Face {
        n: [0, 0, 1],
        origin: [0, 0, 1],
        u: [1, 0, 0],
        v: [0, 1, 0],
    },
    Face {
        n: [0, 0, -1],
        origin: [1, 0, 0],
        u: [-1, 0, 0],
        v: [0, 1, 0],
    },
];

/// Brightness of a corner by how many of its three neighbours are solid:
/// a cheap stand-in for the official client's screen-space ambient
/// occlusion (spec client-07), which darkens the same creases.
const AO: [f32; 4] = [0.62, 0.76, 0.89, 1.0];

/// Half a texel inside a tile, so neighbouring tiles do not bleed in.
const INSET: f32 = 0.5 / TILE as f32;
/// How far inside its texels a model face's corners sample (texels).
const MODEL_INSET: f32 = 0.03;

/// Whether corners are darkened (`AERIE_NO_AO` unset).
fn ao_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AERIE_NO_AO").is_none())
}

/// The light a face gets by the way it faces (spec client-07): 0.6 +
/// max(0.4 up, 0.2 |z|): tops 1, north and south 0.8, east, west and
/// bottoms 0.6.
pub(crate) fn shade_of(n: Vec3) -> f32 {
    0.6 + (0.4 * n.y.max(0.0)).max(0.2 * n.z.abs())
}

/// A rotation index (yaw + 4 pitch + 16 roll, quarter turns) as a matrix:
/// roll about z, then pitch about x, then yaw about y.
pub(crate) fn rotation(r: u16) -> [[i32; 3]; 3] {
    fn turn(n: u16, v: [i32; 3], f: fn([i32; 3]) -> [i32; 3]) -> [i32; 3] {
        (0..n % 4).fold(v, |v, _| f(v))
    }
    let yaw = |v: [i32; 3]| [v[2], v[1], -v[0]];
    let pitch = |v: [i32; 3]| [v[0], -v[2], v[1]];
    let roll = |v: [i32; 3]| [-v[1], v[0], v[2]];
    let apply = |v: [i32; 3]| turn(r, turn(r / 4, turn(r / 16, v, roll), pitch), yaw);
    // Columns are the turned axes.
    let (x, y, z) = (apply([1, 0, 0]), apply([0, 1, 0]), apply([0, 0, 1]));
    [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]]
}

fn times(m: &[[i32; 3]; 3], v: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Where point `p` of a block's model (model space, blocks) is in the
/// world, for the block at `w` turned by `rot`: placed as the mesh places
/// the model (its scale, the block's turn and its random one). A block
/// without a model has its cube's centre at the model's origin raised by
/// half a block.
pub fn model_point(m: Option<&ModelLook>, rot: u16, w: [i32; 3], p: Vec3) -> Vec3 {
    let r = rotation(rot % 64);
    let block_turn = Mat3::from_cols(
        Vec3::new(r[0][0] as f32, r[1][0] as f32, r[2][0] as f32),
        Vec3::new(r[0][1] as f32, r[1][1] as f32, r[2][1] as f32),
        Vec3::new(r[0][2] as f32, r[1][2] as f32, r[2][2] as f32),
    );
    let (turn, scale) = match m {
        Some(m) => (
            block_turn * Mat3::from_quat(random_turn(m, hash(w[0], w[1], w[2]))),
            m.scale,
        ),
        None => (block_turn, 1.0),
    };
    let pivot = Vec3::new(0.0, 0.5, 0.0);
    let at = Vec3::new(w[0] as f32 + 0.5, w[1] as f32, w[2] as f32 + 0.5);
    at + pivot + turn * (p * scale - pivot)
}

fn hash(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

/// Picks one of `weights` with `h`.
fn pick(weights: impl Iterator<Item = f32> + Clone, h: u32) -> usize {
    let total: f32 = weights.clone().sum();
    if total <= 0.0 {
        return 0;
    }
    let mut at = (h as f32 / u32::MAX as f32) * total;
    let mut last = 0;
    for (i, w) in weights.enumerate() {
        if at < w {
            return i;
        }
        at -= w;
        last = i;
    }
    last
}

/// The turn a block of random rotation gets at a place.
fn random_turn(m: &ModelLook, h: u32) -> Quat {
    use aerie_protocol::proto::RandomRotation as R;
    let deg = |k: u32| ((h >> k) % 360) as f32 * std::f32::consts::PI / 180.0;
    match m.random {
        R::YAW_STEP1 | R::YAW_STEP1_XZ => Quat::from_rotation_y(deg(0)),
        R::YAW_STEP90 => Quat::from_rotation_y((h % 4) as f32 * std::f32::consts::FRAC_PI_2),
        R::YAW_PITCH_ROLL_STEP1 => {
            let h2 = hash(h as i32, 7, 3);
            Quat::from_rotation_y(deg(0))
                * Quat::from_rotation_x(deg(9) + deg(18))
                * Quat::from_rotation_z((h2 % 360) as f32 * std::f32::consts::PI / 180.0)
        }
        _ => Quat::IDENTITY,
    }
}

/// Builds the mesh of one section, reading its neighbours from the world;
/// `None` when nothing in it shows.
#[cfg(test)]
pub fn build(world: &World, blocks: &Blocks, key: (i32, i32, i32)) -> Option<Mesh> {
    Snapshot::take(world, key)?.build(&blocks.info, &FluidTable::default())
}

/// What one neighbouring section holds, as a mesh job needs it.
#[derive(Clone)]
enum Side {
    /// Not loaded: counts as solid.
    Missing,
    /// Loaded and all air.
    Air,
    Blocks(Arc<Vec<u16>>),
}

/// A section and the 26 around it, cheap to take (shared ids) and complete
/// enough to mesh on another thread while the world changes.
pub struct Snapshot {
    key: (i32, i32, i32),
    ids: Arc<Vec<u16>>,
    fillers: Option<Arc<Vec<u16>>>,
    rotations: Option<Arc<Vec<u16>>>,
    /// By `(dx + 1) + 3 (dy + 1) + 9 (dz + 1)`; the middle one is unused.
    around: Vec<Side>,
    /// The fluids of the section and those around, the same order (the
    /// middle one is the section's own).
    fluids: Vec<Option<Arc<Fluids>>>,
    envs: Option<Arc<Envs>>,
    /// The column's biome colours.
    tints: Option<Arc<Vec<u32>>>,
    /// The sections above the 3x3 around, by column
    /// (`(dx + 1) + 3 (dz + 1)`), lowest first: where the sky reaches down
    /// to.
    above: Vec<Vec<Side>>,
}

/// A tint with `share` percent of it the biome's colour.
fn biome_mix(tint: [u8; 3], biome: Option<[u8; 3]>, share: u8) -> [u8; 3] {
    match biome {
        Some(b) if share > 0 => std::array::from_fn(|c| {
            let s = share as f32 / 100.0;
            (tint[c] as f32 + (b[c] as f32 - tint[c] as f32) * s).round() as u8
        }),
        _ => tint,
    }
}

/// How many sections above a section's neighbours the sky is looked for in.
const ABOVE: i32 = 16;

/// The ids of a section of air that holds fluids.
fn air() -> Arc<Vec<u16>> {
    static AIR: std::sync::OnceLock<Arc<Vec<u16>>> = std::sync::OnceLock::new();
    AIR.get_or_init(|| Arc::new(vec![0; VOLUME])).clone()
}

impl Snapshot {
    /// `None` when the section is not loaded or is air without fluids (it
    /// has no mesh).
    pub fn take(world: &World, key: (i32, i32, i32)) -> Option<Self> {
        let s = world.sections.get(&key)?;
        let ids = match (&s.blocks, &s.fluids) {
            (Some(b), _) => b.clone(),
            (None, Some(_)) => air(),
            (None, None) => return None,
        };
        let near = |i: i32| {
            let k = (key.0 + i % 3 - 1, key.1 + i / 3 % 3 - 1, key.2 + i / 9 - 1);
            world.sections.get(&k)
        };
        let around = (0..27)
            .map(|i| match near(i) {
                None => Side::Missing,
                Some(s) => s.blocks.clone().map_or(Side::Air, Side::Blocks),
            })
            .collect();
        let fluids = (0..27)
            .map(|i| near(i).and_then(|s| s.fluids.clone()))
            .collect();
        Some(Self {
            key,
            ids,
            fillers: s.fillers.clone(),
            rotations: s.rotations.clone(),
            around,
            fluids,
            envs: s.envs.clone(),
            tints: world.tints.get(&(key.0, key.2)).cloned(),
            above: (0..9)
                .map(|c| {
                    let (dx, dz) = (c % 3 - 1, c / 3 - 1);
                    (key.1 + 2..key.1 + 2 + ABOVE)
                        .map(|y| match world.sections.get(&(key.0 + dx, y, key.2 + dz)) {
                            None => Side::Missing,
                            Some(s) => s.blocks.clone().map_or(Side::Air, Side::Blocks),
                        })
                        .collect()
                })
                .collect(),
        })
    }

    /// The block at section-local coordinates, inside or just past the
    /// section; `None` where nothing is loaded.
    fn block(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let inside = |v: i32| (0..SIZE).contains(&v);
        if inside(x) && inside(y) && inside(z) {
            return Some(self.ids[index(x, y, z)]);
        }
        let d = |v: i32| v.div_euclid(SIZE) + 1;
        match &self.around[(d(x) + 3 * d(y) + 9 * d(z)) as usize] {
            Side::Missing => None,
            Side::Air => Some(0),
            Side::Blocks(b) => {
                Some(b[index(x.rem_euclid(SIZE), y.rem_euclid(SIZE), z.rem_euclid(SIZE))])
            }
        }
    }

    pub fn ids(&self) -> &[u16] {
        &self.ids
    }

    /// The highest block of column `(x, z)` (section-local, within the
    /// neighbours) that stops sky light, in section-local y; `None` when
    /// the sky reaches below the neighbours.
    fn column_top(&self, t: &light::Table, x: i32, z: i32) -> Option<i32> {
        let stops = |id: u16| id != 0 && t.opacity(id) != light::TRANSPARENT;
        let col = ((x.div_euclid(SIZE) + 1) + 3 * (z.div_euclid(SIZE) + 1)) as usize;
        let (lx, lz) = (x.rem_euclid(SIZE), z.rem_euclid(SIZE));
        for (k, side) in self.above[col].iter().enumerate().rev() {
            if let Side::Blocks(b) = side {
                for ly in (0..SIZE).rev() {
                    if stops(b[index(lx, ly, lz)]) {
                        return Some((2 + k as i32) * SIZE + ly);
                    }
                }
            }
        }
        // The three sections of the column around, top down, read directly.
        let (sx, sz) = (x.div_euclid(SIZE) + 1, z.div_euclid(SIZE) + 1);
        for dy in [1, 0, -1] {
            let s = (sx + 3 * (dy + 1) + 9 * sz) as usize;
            let ids: &[u16] = if s == 13 {
                &self.ids
            } else {
                match &self.around[s] {
                    Side::Blocks(b) => b,
                    Side::Missing | Side::Air => continue,
                }
            };
            for ly in (0..SIZE).rev() {
                if stops(ids[index(lx, ly, lz)]) {
                    return Some(dy * SIZE + ly);
                }
            }
        }
        None
    }

    /// The light of the section's cells and a margin around them; fluids
    /// that give light (lava) light their cells too.
    pub fn light(&self, info: &HashMap<u16, BlockInfo>, fluids: &FluidTable) -> light::Light {
        let (ids, given) = self.light_box(fluids);
        self.light_of(info, &ids, &given)
    }

    /// [`Snapshot::light`] from the box [`Snapshot::light_box`] made.
    fn light_of(&self, info: &HashMap<u16, BlockInfo>, ids: &[u32], given: &[u16]) -> light::Light {
        if std::env::var_os("AERIE_NO_LIGHT").is_some() {
            return light::Light::full();
        }
        let table = light::Table::new(info);
        let m = light::MARGIN;
        let n = SIZE + 2 * m;
        let tops: Vec<Option<i32>> = (0..n * n)
            .map(|i| self.column_top(&table, i % n - m, i / n - m))
            .collect();
        light::Light::work_out_boxed(
            &table,
            ids,
            &|x, z| tops[((z + m) * n + (x + m)) as usize],
            given,
        )
    }

    /// The light box's ids (`light::MISSING` where not loaded) and the light
    /// fluids give its cells, laid out as `light::at` orders them, copied a
    /// run of each section's row at a time.
    fn light_box(&self, fluids: &FluidTable) -> (Vec<u32>, Vec<u16>) {
        let m = light::MARGIN;
        let n = (SIZE + 2 * m) as usize;
        let mut ids = vec![0u32; n * n * n];
        let mut given = vec![0u16; n * n * n];
        // Each fluid's light by id, packed like a cell's.
        let len = fluids
            .kinds
            .keys()
            .copied()
            .max()
            .map_or(1, |k| k as usize + 1);
        let mut fl = vec![0u16; len];
        for (id, f) in &fluids.kinds {
            let [r, g, b] = f.light.map(u16::from);
            fl[*id as usize] = r | g << 4 | b << 8;
        }
        let any_fluid_light = fl.iter().any(|v| *v != 0);
        for y in -m..SIZE + m {
            let sy = y.div_euclid(SIZE);
            let ly = y.rem_euclid(SIZE);
            for z in -m..SIZE + m {
                let sz = z.div_euclid(SIZE);
                let lz = z.rem_euclid(SIZE);
                let row = light::at(-m, y, z);
                let mut x = -m;
                while x < SIZE + m {
                    let sx = x.div_euclid(SIZE);
                    let end = ((sx + 1) * SIZE).min(SIZE + m);
                    let (lx0, lx1) = (x.rem_euclid(SIZE), x.rem_euclid(SIZE) + (end - x));
                    let o = row + (x + m) as usize;
                    let count = (end - x) as usize;
                    let base = index(0, ly, lz);
                    let s = (sx + 1) + 3 * (sy + 1) + 9 * (sz + 1);
                    let out = &mut ids[o..o + count];
                    if s == 13 {
                        for (d, v) in out
                            .iter_mut()
                            .zip(&self.ids[base + lx0 as usize..base + lx1 as usize])
                        {
                            *d = u32::from(*v);
                        }
                    } else {
                        match &self.around[s as usize] {
                            Side::Missing => out.fill(light::MISSING),
                            Side::Air => {}
                            Side::Blocks(b) => {
                                for (d, v) in out
                                    .iter_mut()
                                    .zip(&b[base + lx0 as usize..base + lx1 as usize])
                                {
                                    *d = u32::from(*v);
                                }
                            }
                        }
                    }
                    if any_fluid_light && let Some(f) = &self.fluids[s as usize] {
                        for k in 0..count {
                            let (id, _) = f.at(base + lx0 as usize + k);
                            if let Some(v) = fl.get(id as usize) {
                                given[o + k] = *v;
                            }
                        }
                    }
                    x = end;
                }
            }
        }
        (ids, given)
    }

    /// Meshes the section.
    pub fn build(&self, info: &HashMap<u16, BlockInfo>, fluids: &FluidTable) -> Option<Mesh> {
        debug_assert_eq!(self.ids.len(), VOLUME);
        let mut b = Builder::default();
        // The section and a margin around it, once: the light and every
        // neighbour looked at read it.
        let (box_ids, given) = self.light_box(fluids);
        let light = self.light_of(info, &box_ids, &given);
        let m = light::MARGIN;
        let cell = |x: i32, y: i32, z: i32| -> Option<u16> {
            let inside = |v: i32| (-m..SIZE + m).contains(&v);
            if inside(x) && inside(y) && inside(z) {
                match box_ids[light::at(x, y, z)] {
                    light::MISSING => None,
                    v => Some(v as u16),
                }
            } else {
                self.block(x, y, z)
            }
        };
        // Each id's kind by index: looked up for every neighbour, so not
        // through the map.
        let kinds = kind_table(info);
        let infos = info_table(info);
        let info_of = |id: u16| infos.get(id as usize).copied().flatten();
        let kind = |id: Option<u16>| match id {
            None => None,
            Some(0) => Some(Kind::Air),
            Some(id) => Some(kinds.get(id as usize).copied().unwrap_or(Kind::Air)),
        };
        let solid = |x: i32, y: i32, z: i32| kind(cell(x, y, z)) == Some(Kind::Solid);
        let (ox, oy, oz) = (self.key.0 * SIZE, self.key.1 * SIZE, self.key.2 * SIZE);
        for y in 0..SIZE {
            for z in 0..SIZE {
                for x in 0..SIZE {
                    let i = index(x, y, z);
                    let id = self.ids[i];
                    if id == 0 {
                        continue;
                    }
                    let Some(bi) = info_of(id) else { continue };
                    if bi.kind == Kind::Air {
                        continue;
                    }
                    // A cell that is part of a bigger block: drawn from its own cell.
                    if self.fillers.as_ref().is_some_and(|f| f[i] != 0) {
                        continue;
                    }
                    let rot = self.rotations.as_ref().map_or(0, |r| r[i]) % 64;
                    let (wx, wy, wz) = (ox + x, oy + y, oz + z);
                    let h = hash(wx, wy, wz);
                    let biome = self
                        .tints
                        .as_ref()
                        .and_then(|t| t.get((z * SIZE + x) as usize))
                        .map(|c| crate::world::rgb(*c));
                    if !bi.cube.is_empty() {
                        self.cube(
                            &mut b,
                            bi,
                            id,
                            [x, y, z],
                            [wx, wy, wz],
                            rot,
                            h,
                            biome,
                            &kind,
                            &solid,
                            &cell,
                            &light,
                        );
                    }
                    if let Some(m) = &bi.model {
                        // Out of sight when walled in by solid cubes (or, for leaves,
                        // by more of the same).
                        let hidden = QUADS.iter().all(|q| {
                            let n = cell(x + q.n[0], y + q.n[1], z + q.n[2]);
                            kind(n) == Some(Kind::Solid) || (bi.hides_own && n == Some(id))
                        });
                        if !hidden {
                            // What covers each side of the cell: a solid cube,
                            // or a model with a face filling that side.
                            let covers = |d: [i32; 3], r: &Rect2| {
                                let (nx, ny, nz) = (x + d[0], y + d[1], z + d[2]);
                                let Some(nid) = cell(nx, ny, nz) else {
                                    return false;
                                };
                                let Some(ni) = info_of(nid) else {
                                    return false;
                                };
                                if ni.kind == Kind::Solid {
                                    return true;
                                }
                                let Some(nm) = &ni.model else { return false };
                                let inside = |v: i32| (0..SIZE).contains(&v);
                                let nrot = if inside(nx) && inside(ny) && inside(nz) {
                                    self.rotations.as_ref().map_or(0, |r| r[index(nx, ny, nz)]) % 64
                                } else {
                                    0
                                };
                                let back = side_index([-d[0], -d[1], -d[2]]);
                                holds(&side_faces(nm, nrot, back), r)
                            };
                            // Small things (grass, flowers) are details drawn only
                            // near; leaves, which hide their own kind, are not.
                            b.detail_ok = !bi.hides_own;
                            let tint = biome_mix(m.tint, biome, bi.biome[2]);
                            let lv = light.vertex(x, y, z);
                            b.wind = bi.wind;
                            model(&mut b, m, tint, lv, [wx, wy, wz], rot, h, &covers);
                            b.wind = 0;
                        }
                    }
                }
            }
        }
        self.fluids(&mut b, fluids, &kind, &light);
        let coarse = Arc::new(coarse(&light));
        b.finish().map(|mut m| {
            m.light = Some(coarse);
            m
        })
    }

    /// The faces of a cube that can be seen.
    #[allow(clippy::too_many_arguments)]
    fn cube(
        &self,
        b: &mut Builder,
        bi: &BlockInfo,
        id: u16,
        [x, y, z]: [i32; 3],
        w: [i32; 3],
        rot: u16,
        h: u32,
        biome: Option<[u8; 3]>,
        kind: &impl Fn(Option<u16>) -> Option<Kind>,
        solid: &impl Fn(i32, i32, i32) -> bool,
        block: &impl Fn(i32, i32, i32) -> Option<u16>,
        cells: &light::Light,
    ) {
        let look = &bi.cube[pick(bi.cube.iter().map(|c| c.weight), h)];
        let m = rotation(rot);
        let cutout = bi.kind != Kind::Solid;
        for (f, q) in QUADS.iter().enumerate() {
            // The face as turned with the block (around its middle).
            let (n, u, v) = (times(&m, q.n), times(&m, q.u), times(&m, q.v));
            let o2 = times(&m, q.origin.map(|c| 2 * c - 1)).map(|c| (c + 1) / 2);
            let nid = block(x + n[0], y + n[1], z + n[2]);
            // What is not loaded counts as solid, so no faces face it.
            let hidden = match kind(nid) {
                None | Some(Kind::Solid) => true,
                Some(Kind::Cutout) => nid == Some(id),
                _ => false,
            };
            if hidden {
                continue;
            }
            let t = biome_mix(bi.tint[f], biome, bi.biome[f]);
            // Flat and full-bright faces get no face exposure (client-07).
            let shade = if bi.shading == 1 || bi.shading == 2 {
                1.0
            } else {
                shade_of(Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32))
            };
            let tile = look.tiles[f];
            let mut pos = [[0.0f32; 3]; 4];
            let mut uv = [[0.0f32; 2]; 4];
            let mut light = [0.0f32; 4];
            let mut ao = [0u8; 4];
            for (k, (cu, cv)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
                let c: [i32; 3] = std::array::from_fn(|a| o2[a] + u[a] * cu + v[a] * cv);
                pos[k] = std::array::from_fn(|a| (w[a] + c[a]) as f32);
                let lu = INSET + (1.0 - 2.0 * INSET) * cu as f32;
                let lv = INSET + (1.0 - 2.0 * INSET) * (1 - cv) as f32;
                uv[k] = [tile[0] as f32 + lu, tile[1] as f32 + lv];
                // The three blocks in front of the face that touch this corner.
                let (su, sv) = (2 * cu - 1, 2 * cv - 1);
                let at = |du: i32, dv: i32| {
                    solid(
                        x + n[0] + u[0] * du * su + v[0] * dv * sv,
                        y + n[1] + u[1] * du * su + v[1] * dv * sv,
                        z + n[2] + u[2] * du * su + v[2] * dv * sv,
                    )
                };
                let (s1, s2, cn) = (at(1, 0), at(0, 1), at(1, 1));
                let level = if s1 && s2 {
                    0
                } else {
                    3 - s1 as u8 - s2 as u8 - cn as u8
                };
                ao[k] = level;
                // Corner darkening in place of the official SSAO
                // (`AERIE_NO_AO` turns it off).
                light[k] = shade
                    * if ao_on() && bi.shading != 2 {
                        AO[level as usize]
                    } else {
                        1.0
                    };
            }
            let colors = light.map(|l| {
                [
                    (t[0] as f32 * l) as u8,
                    (t[1] as f32 * l) as u8,
                    (t[2] as f32 * l) as u8,
                    255,
                ]
            });
            // Split along the lighter diagonal, so the shading does not show
            // a crease across the face.
            let flip = ao[0] + ao[2] < ao[1] + ao[3];
            // The light of the cell the face looks into (official: one
            // value per face).
            // Full bright: lit as by full block light, whatever is around.
            let mut lv = if bi.shading == 2 {
                FULL_BRIGHT
            } else {
                cells.vertex(x + n[0], y + n[1], z + n[2])
            };
            if bi.shading == 3 {
                lv[0] = shiny_red(lv[0]);
            }
            b.quad(pos, uv, colors, lv, cutout, flip);
        }
    }
}

/// A reflective face's red light, marked: a cell's light is a step of 17,
/// so one more (or one less at the top) never is one (`shader.wgsl` reads
/// it back).
pub fn shiny_red(r: u8) -> u8 {
    if r == 255 { 254 } else { r + 1 }
}

/// Every block id's kind, by index (`Air` for ids without one).
fn kind_table(info: &HashMap<u16, BlockInfo>) -> Vec<Kind> {
    let len = info.keys().copied().max().map_or(1, |m| m as usize + 1);
    let mut kinds = vec![Kind::Air; len];
    for (id, bi) in info {
        kinds[*id as usize] = bi.kind;
    }
    kinds
}

/// Every block id's settings, by index.
fn info_table(info: &HashMap<u16, BlockInfo>) -> Vec<Option<&BlockInfo>> {
    let len = info.keys().copied().max().map_or(1, |m| m as usize + 1);
    let mut infos = vec![None; len];
    for (id, bi) in info {
        infos[*id as usize] = Some(bi);
    }
    infos
}

/// A side of a cell by its outward direction: +x, -x, +y, -y, +z, -z.
fn side_index(d: [i32; 3]) -> usize {
    match d {
        [1, 0, 0] => 0,
        [-1, 0, 0] => 1,
        [0, 1, 0] => 2,
        [0, -1, 0] => 3,
        [0, 0, 1] => 4,
        _ => 5,
    }
}

const SIDES: [[i32; 3]; 6] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
];

/// The quad's corners in the cell (0..1 each way) for a model turned by
/// the block rotation `rot` (no random turn), with the model's scale.
fn placed(m: &ModelLook, q: &crate::model::Quad, rot: u16) -> [Vec3; 4] {
    let r = rotation(rot);
    let turn = Mat3::from_cols(
        Vec3::new(r[0][0] as f32, r[1][0] as f32, r[2][0] as f32),
        Vec3::new(r[0][1] as f32, r[1][1] as f32, r[2][1] as f32),
        Vec3::new(r[0][2] as f32, r[1][2] as f32, r[2][2] as f32),
    );
    let pivot = Vec3::new(0.0, 0.5, 0.0);
    q.pos
        .map(|p| Vec3::new(0.5, 0.0, 0.5) + pivot + turn * (p * m.scale - pivot))
}

/// The side of the cell a quad lies flat on, facing out of the cell.
fn on_side(c: &[Vec3; 4]) -> Option<usize> {
    const E: f32 = 1e-3;
    for (i, d) in SIDES.iter().enumerate() {
        let axis = d.iter().position(|v| *v != 0).unwrap();
        let plane = if d[axis] > 0 { 1.0 } else { 0.0 };
        if c.iter().all(|p| (p[axis] - plane).abs() < E) {
            return Some(i);
        }
    }
    None
}

/// A face on a side of the cell as a rectangle of that side (its two other
/// axes: min and max).
type Rect2 = ([f32; 2], [f32; 2]);

fn rect_on(c: &[Vec3; 4], side: usize) -> Rect2 {
    let axis = SIDES[side].iter().position(|v| *v != 0).unwrap();
    let (a, b) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let mut lo = [f32::MAX; 2];
    let mut hi = [f32::MIN; 2];
    for p in c {
        lo = [lo[0].min(p[a]), lo[1].min(p[b])];
        hi = [hi[0].max(p[a]), hi[1].max(p[b])];
    }
    (lo, hi)
}

/// The faces the model has lying on `side` of its cell.
fn side_faces(m: &ModelLook, rot: u16, side: usize) -> Vec<Rect2> {
    m.shape
        .quads
        .iter()
        .map(|q| placed(m, q, rot))
        .filter(|c| on_side(c) == Some(side))
        .map(|c| rect_on(&c, side))
        .collect()
}

/// Whether one of `faces` holds the rectangle `r`.
fn holds(faces: &[Rect2], r: &Rect2) -> bool {
    const E: f32 = 2e-3;
    faces
        .iter()
        .any(|f| (0..2).all(|k| f.0[k] <= r.0[k] + E && f.1[k] >= r.1[k] - E))
}

/// The quads of a block's model, placed at world cell `w`; a face lying on
/// a side of the cell that the neighbour there `covers` is left out (it
/// could not be seen, and drawn it flickers along the seam).
fn model(
    b: &mut Builder,
    m: &ModelLook,
    tint: [u8; 3],
    lv: [u8; 4],
    w: [i32; 3],
    rot: u16,
    h: u32,
    covers: &dyn Fn([i32; 3], &Rect2) -> bool,
) {
    if m.textures.is_empty() || m.shape.quads.is_empty() {
        return;
    }
    let spot: Spot = m.textures[pick(m.textures.iter().map(|t| t.0), h >> 3)].1;
    let r = rotation(rot);
    let block_turn = Mat3::from_cols(
        Vec3::new(r[0][0] as f32, r[1][0] as f32, r[2][0] as f32),
        Vec3::new(r[0][1] as f32, r[1][1] as f32, r[2][1] as f32),
        Vec3::new(r[0][2] as f32, r[1][2] as f32, r[2][2] as f32),
    );
    let turn = block_turn * Mat3::from_quat(random_turn(m, h));
    // Models stand on the middle of the cell's bottom and turn about its centre.
    let pivot = Vec3::new(0.0, 0.5, 0.0);
    let at = Vec3::new(w[0] as f32 + 0.5, w[1] as f32, w[2] as f32 + 0.5);
    let t = tint;
    let random = random_turn(m, h) != Quat::IDENTITY;
    // Models turned at random are often the small things (grass, flowers,
    // pebbles); a pot or a barrel turned at random is not one.
    b.in_detail = random && b.detail_ok && small(m);
    for (qi, q) in m.shape.quads.iter().enumerate() {
        if !random {
            let c = placed(m, q, rot);
            if let Some(side) = on_side(&c)
                && covers(SIDES[side], &rect_on(&c, side))
            {
                continue;
            }
        }
        let n = (turn * q.normal).normalize_or_zero();
        let l = if q.shaded { shade_of(n) } else { 0.9 };
        let c = [
            (t[0] as f32 * l) as u8,
            (t[1] as f32 * l) as u8,
            (t[2] as f32 * l) as u8,
            255,
        ];
        let pos = q
            .pos
            .map(|p| (at + pivot + turn * (p * m.scale - pivot)).to_array());
        // A little inside the face's rectangle of texels: on its edge the
        // nearest texel can be the next one over (transparent, or another
        // part of the picture), a dotted seam along the model's edges.
        let mid = q
            .tex
            .iter()
            .fold([0.0f32; 2], |m, t| [m[0] + t[0] / 4.0, m[1] + t[1] / 4.0]);
        let uv = q.tex.map(|tx| {
            let toward = |v: f32, c: f32| v + (c - v).signum() * MODEL_INSET.min((c - v).abs());
            [
                spot[0] as f32 + toward(tx[0], mid[0]) / TILE as f32,
                spot[1] as f32 + toward(tx[1], mid[1]) / TILE as f32,
            ]
        });
        // Opaque faces of closed boxes in the opaque pass (one side, no
        // alpha test: much cheaper); the rest are cutouts.
        let cutout = !m.opaque.get(qi).copied().unwrap_or(false);
        // Wind: each corner sways by its height in the cell (the base stays
        // put); leaves and attached parts sway a little all over. The
        // strength (0..=15) goes in the colour's alpha as 255 - strength.
        let colors = if b.wind == 0 {
            [c; 4]
        } else {
            std::array::from_fn(|k| {
                let up = (pos[k][1] - w[1] as f32).clamp(0.0, 1.0);
                let s = match b.wind {
                    2 => 4.0,
                    _ => 15.0 * up,
                };
                [c[0], c[1], c[2], 255 - s.round() as u8]
            })
        };
        b.quad(pos, uv, colors, lv, cutout, false);
    }
    b.in_detail = false;
}

/// Whether a model is a small thing drawn only near: flat cards (grass,
/// flowers: no closed box) or no more than half a block every way.
pub(crate) fn small(m: &ModelLook) -> bool {
    let q = &m.shape.quads;
    if !q.iter().any(|q| q.closed) {
        return true;
    }
    let (lo, hi) = q.iter().flat_map(|q| q.pos).fold(
        (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
        |(lo, hi), p| (lo.min(p), hi.max(p)),
    );
    (hi.y - lo.y) * m.scale <= 0.5
}

#[derive(Default)]
struct Builder {
    vertices: Vec<Vertex>,
    opaque: Vec<u32>,
    cutout: Vec<u32>,
    detail: Vec<u32>,
    /// The quads that follow are small details.
    in_detail: bool,
    /// The model about to be added may be a detail.
    detail_ok: bool,
    /// The wind effect of the model being added (`BlockInfo::wind`).
    wind: u8,
    fluid: Vec<u32>,
}

impl Builder {
    /// Corners counter-clockwise seen from the front; `flip` splits the quad
    /// along its other diagonal.
    fn quad(
        &mut self,
        pos: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        color: [[u8; 4]; 4],
        light: [u8; 4],
        cutout: bool,
        flip: bool,
    ) {
        let base = self.vertices.len() as u32;
        for k in 0..4 {
            self.vertices.push(Vertex {
                pos: pos[k],
                uv: uv[k],
                color: color[k],
                light,
            });
        }
        let idx = if flip {
            [0, 1, 3, 1, 2, 3]
        } else {
            [0, 1, 2, 0, 2, 3]
        };
        let out = if !cutout {
            &mut self.opaque
        } else if self.in_detail {
            &mut self.detail
        } else {
            &mut self.cutout
        };
        out.extend(idx.map(|i| base + i));
    }

    fn finish(mut self) -> Option<Mesh> {
        let opaque = self.opaque.len() as u32;
        self.opaque.append(&mut self.cutout);
        let cutout = self.opaque.len() as u32;
        self.opaque.append(&mut self.detail);
        let fluid = self.opaque.len() as u32;
        self.opaque.append(&mut self.fluid);
        (!self.opaque.is_empty()).then_some(Mesh {
            vertices: self.vertices,
            indices: self.opaque,
            opaque,
            cutout,
            fluid,
            light: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_coarse_light_keeps_the_brightest_of_each_group() {
        // Lighting off: full sky everywhere.
        let c = coarse(&light::Light::full());
        assert_eq!(c.len(), (COARSE * COARSE * COARSE) as usize);
        assert_eq!(coarse_vertex(&c, 0, 0, 0), FULL_SKY);
        assert_eq!(coarse_vertex(&c, 31, 31, 31), FULL_SKY);
        // One group lit by a block, the rest dark: any cell of the group
        // reads it, a cell of the next group does not.
        let mut d = vec![0u16; c.len()];
        let i = |x: i32, y: i32, z: i32| ((y * COARSE + z) * COARSE + x) as usize;
        d[i(3, 4, 5)] = 9 | 8 << 4 | 7 << 8;
        assert_eq!(coarse_vertex(&d, 6, 8, 10), [153, 136, 119, 0]);
        assert_eq!(coarse_vertex(&d, 7, 9, 11), [153, 136, 119, 0]);
        assert_eq!(coarse_vertex(&d, 8, 9, 11), [0, 0, 0, 0]);
    }
    use crate::blocks::{CubeLook, Kind};
    use crate::world::Section;

    #[test]
    fn a_model_face_on_a_side_goes_only_where_the_neighbour_covers_it() {
        let top = [
            Vec3::new(0.2, 1.0, 0.2),
            Vec3::new(0.8, 1.0, 0.2),
            Vec3::new(0.8, 1.0, 0.8),
            Vec3::new(0.2, 1.0, 0.8),
        ];
        assert_eq!(on_side(&top), Some(2));
        let r = rect_on(&top, 2);
        // The neighbour above: a face as big covers it, a narrower one not.
        assert!(holds(&[([0.2, 0.2], [0.8, 0.8])], &r));
        assert!(holds(&[([0.0, 0.0], [1.0, 1.0])], &r));
        assert!(!holds(&[([0.3, 0.2], [0.8, 0.8])], &r));
        // Inside the cell: on no side.
        let mid = top.map(|p| p - Vec3::new(0.0, 0.5, 0.0));
        assert_eq!(on_side(&mid), None);
    }

    fn solid() -> BlockInfo {
        BlockInfo {
            kind: Kind::Solid,
            cube: vec![CubeLook {
                weight: 1.0,
                tiles: [[0, 0]; FACES],
            }],
            tint: [[255; 3]; FACES],
            biome: [0; FACES],
            model: None,
            hides_own: false,
            opacity: 0,
            light: [0; 3],
            wind: 0,
            shading: 0,
            fx: Default::default(),
        }
    }

    fn world_with(blocks: &[(i32, i32, i32)]) -> (World, Blocks) {
        let mut ids = vec![0u16; crate::world::VOLUME];
        for &(x, y, z) in blocks {
            ids[index(x, y, z)] = 1;
        }
        let mut w = World::default();
        w.sections
            .insert((0, 0, 0), Section::of(Some(Arc::new(ids))));
        let mut b = Blocks::new(None);
        b.info.insert(1, solid());
        (w, b)
    }

    #[test]
    fn a_lone_cube_has_six_faces() {
        // Not at the section's edge: the neighbours are air that is loaded
        // (the section's own blocks), so every face shows.
        let (w, b) = world_with(&[(5, 5, 5)]);
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!((m.vertices.len(), m.indices.len()), (24, 36));
        assert_eq!(m.opaque, 36);
    }

    #[test]
    fn touching_cubes_hide_their_shared_faces() {
        let (w, b) = world_with(&[(5, 5, 5), (6, 5, 5)]);
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len() / 6, 10);
    }

    #[test]
    fn faces_point_out_of_the_cube() {
        let (w, b) = world_with(&[(5, 5, 5)]);
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        for t in m.indices.chunks(3) {
            let p = |i: u32| Vec3::from(m.vertices[i as usize].pos);
            let (a, bb, c) = (p(t[0]), p(t[1]), p(t[2]));
            let n = (bb - a).cross(c - a);
            let mid = (a + bb + c) / 3.0 - Vec3::splat(5.5);
            assert!(n.dot(mid) > 0.0, "a triangle faces into the cube");
        }
    }

    #[test]
    fn corners_next_to_walls_are_darkened() {
        // A floor block with a wall block on it, to its +X side: the floor's
        // top is darker along the wall (the stand-in for the official SSAO).
        let (w, b) = world_with(&[(5, 4, 5), (6, 5, 5)]);
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        let top = m
            .vertices
            .chunks(4)
            .find(|q| {
                q.iter()
                    .all(|v| v.pos[1] == 5.0 && v.pos[0] <= 6.0 && v.pos[2] <= 6.0)
            })
            .unwrap();
        let dark = top.iter().filter(|v| v.pos[0] == 6.0).map(|v| v.color[0]);
        let light = top.iter().filter(|v| v.pos[0] == 5.0).map(|v| v.color[0]);
        assert!(dark.max().unwrap() < light.min().unwrap());
    }

    #[test]
    fn rotations_match_the_server() {
        // Yaw a quarter: +x goes to -z; pitch: +y goes to +z; roll: +x to +y.
        assert_eq!(times(&rotation(1), [1, 0, 0]), [0, 0, -1]);
        assert_eq!(times(&rotation(4), [0, 1, 0]), [0, 0, 1]);
        assert_eq!(times(&rotation(16), [1, 0, 0]), [0, 1, 0]);
        // Roll first, then pitch, then yaw.
        let v = [1, 2, 3];
        let r = times(&rotation(1), times(&rotation(4), times(&rotation(16), v)));
        assert_eq!(times(&rotation(1 + 4 + 16), v), r);
    }

    #[test]
    fn a_turned_cube_stays_in_its_cell() {
        let (mut w, b) = world_with(&[(5, 5, 5)]);
        let s = w.sections.get_mut(&(0, 0, 0)).unwrap();
        let mut r = vec![0u16; VOLUME];
        r[index(5, 5, 5)] = 1 + 4 * 3 + 16 * 2;
        s.rotations = Some(Arc::new(r));
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len(), 36);
        for v in &m.vertices {
            assert!(v.pos.iter().all(|&c| c == 5.0 || c == 6.0), "{:?}", v.pos);
        }
        for t in m.indices.chunks(3) {
            let p = |i: u32| Vec3::from(m.vertices[i as usize].pos);
            let n = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
            let mid = (p(t[0]) + p(t[1]) + p(t[2])) / 3.0 - Vec3::splat(5.5);
            assert!(n.dot(mid) > 0.0);
        }
    }

    #[test]
    fn filler_cells_draw_nothing() {
        let (mut w, b) = world_with(&[(5, 5, 5), (5, 6, 5)]);
        let s = w.sections.get_mut(&(0, 0, 0)).unwrap();
        let mut f = vec![0u16; VOLUME];
        f[index(5, 6, 5)] = 31744;
        s.fillers = Some(Arc::new(f));
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        // The lower cube alone, its top hidden by the (solid) filler cell.
        assert_eq!(m.indices.len() / 6, 5);
    }

    #[test]
    fn a_snapshot_meshes_like_the_world() {
        // Blocks along every edge, a loaded neighbour holding blocks, one
        // that is air and the rest not loaded.
        let mut cells = Vec::new();
        for i in 0..SIZE {
            for (x, y, z) in [
                (i, 0, 0),
                (0, i, 0),
                (0, 0, i),
                (i, 31, 31),
                (31, i, 31),
                (31, 31, i),
                (i, 7, 9),
            ] {
                cells.push((x, y, z));
            }
        }
        let (mut w, b) = world_with(&cells);
        let mut next = vec![0u16; VOLUME];
        for i in 0..SIZE {
            next[index(0, i, 5)] = 1;
            next[index(0, 3, i)] = 1;
        }
        w.sections
            .insert((-1, 0, 0), Section::of(Some(Arc::new(next))));
        w.sections.insert((0, 1, 0), Section::of(None));
        let a = build(&w, &b, (0, 0, 0)).unwrap();
        let s = Snapshot::take(&w, (0, 0, 0)).unwrap();
        // The world may change after the snapshot: the snapshot does not.
        w.set_block(31, 31, 31, 0);
        let c = s.build(&b.info, &FluidTable::default()).unwrap();
        assert_eq!(a.indices, c.indices);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&a.vertices),
            bytemuck::cast_slice::<_, u8>(&c.vertices)
        );
        assert!(a.indices.len() > 36 * 8);
    }

    #[test]
    fn the_light_box_lights_as_the_cells_one_by_one_do() {
        // Blocks in the section and in a loaded neighbour, an air section,
        // the rest not loaded, and a lamp.
        let mut cells = Vec::new();
        for i in 0..SIZE {
            cells.push((i, 10, 4));
            cells.push((3, i, 20));
        }
        let (mut w, mut b) = world_with(&cells);
        let mut next = vec![0u16; VOLUME];
        for i in 0..SIZE {
            next[index(5, i, 7)] = 1;
            next[index(i, 30, 2)] = 2;
        }
        let mut lamp = BlockInfo::air();
        lamp.kind = Kind::Model;
        lamp.light = [14, 9, 3];
        b.info.insert(2, lamp);
        w.sections
            .insert((1, 0, 0), Section::of(Some(Arc::new(next))));
        w.sections.insert((0, -1, 0), Section::of(None));
        let s = Snapshot::take(&w, (0, 0, 0)).unwrap();
        let table = light::Table::new(&b.info);
        let one_by_one = light::Light::work_out(
            &table,
            &|x, y, z| s.block(x, y, z),
            &|x, z| s.column_top(&table, x, z),
            &|_, _, _| 0,
        );
        let boxed = s.light(&b.info, &FluidTable::default());
        let m = light::MARGIN;
        for y in -m..SIZE + m {
            for z in -m..SIZE + m {
                for x in -m..SIZE + m {
                    assert_eq!(one_by_one.get(x, y, z), boxed.get(x, y, z), "{x} {y} {z}");
                }
            }
        }
    }

    #[test]
    fn faces_toward_unloaded_sections_are_left_out() {
        let (w, b) = world_with(&[(0, 5, 5)]);
        // The -X face looks into the section that is not loaded.
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len() / 6, 5);
    }
}
