//! Fluids: the fluids of a section as `SetFluids` carries them, the
//! environments a section's cells are in (`SetChunkEnvironments`: water takes
//! its colour from them), and what the client knows of each fluid type
//! (`UpdateFluids`, `UpdateFluidFX`, `UpdateEnvironments`).

use std::collections::HashMap;

use aerie_protocol::proto;
use anyhow::{Result, bail};

use crate::blocks::{FACES, Spot};
use crate::world::{SIZE, VOLUME, unpalette};

/// The fluid of every cell of one section, and its level.
#[derive(Clone, Debug, PartialEq)]
pub struct Fluids {
    pub ids: Vec<u16>,
    /// One nibble per cell, even cells in the low nibble; `None`: every
    /// fluid is at its type's full level.
    pub levels: Option<Vec<u8>>,
}

impl Fluids {
    /// From `SetFluids.data`; `None` when the section holds no fluid.
    pub fn decode(data: &[u8]) -> Result<Option<Self>> {
        let mut p = 0;
        let ids = unpalette(data, &mut p)?;
        let levels = match data.get(p) {
            None | Some(0) => None,
            Some(_) => {
                let Some(n) = data.get(p + 1..p + 1 + VOLUME / 2) else {
                    bail!("fluid levels end early");
                };
                Some(n.to_vec())
            }
        };
        if ids.iter().all(|&f| f == 0) {
            return Ok(None);
        }
        Ok(Some(Self { ids, levels }))
    }

    /// The fluid at cell `i` and its level (0: the type's full level).
    pub fn at(&self, i: usize) -> (u16, u8) {
        let level = self
            .levels
            .as_ref()
            .map_or(0, |l| (l[i >> 1] >> ((i & 1) * 4)) & 15);
        (self.ids[i], level)
    }

    /// Puts a fluid in a cell.
    pub fn set(&mut self, i: usize, id: u16, level: u8) {
        self.ids[i] = id;
        if level != 0 || self.levels.is_some() {
            let l = self.levels.get_or_insert_with(|| vec![0; VOLUME / 2]);
            let shift = (i & 1) * 4;
            l[i >> 1] = (l[i >> 1] & !(15 << shift)) | ((level & 15) << shift);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ids.iter().all(|&f| f == 0)
    }
}

/// The environments of one section's cells.
#[derive(Clone, Debug, PartialEq)]
pub enum Envs {
    One(u16),
    /// Per column (z * 32 + x) a run of `(top row, environment)` from the
    /// bottom up: `start[c]..start[c + 1]` in `runs`.
    Runs {
        start: Vec<u32>,
        runs: Vec<(u8, u16)>,
    },
}

impl Envs {
    /// From `SetChunkEnvironments.environments`.
    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut p = 0;
        let mut byte = |p: &mut usize| -> Result<u8> {
            let Some(&b) = data.get(*p) else {
                bail!("environments end early");
            };
            *p += 1;
            Ok(b)
        };
        let varint = |p: &mut usize, byte: &mut dyn FnMut(&mut usize) -> Result<u8>| {
            let mut v = 0u32;
            for shift in (0..35).step_by(7) {
                let b = byte(p)?;
                v |= ((b & 127) as u32) << shift;
                if b & 128 == 0 {
                    return Ok(v);
                }
            }
            bail!("a varint too long")
        };
        match byte(&mut p)? {
            0 => Ok(Self::One(varint(&mut p, &mut byte)? as u16)),
            1 => {
                let mut start = Vec::with_capacity((SIZE * SIZE) as usize + 1);
                let mut runs = Vec::new();
                for _ in 0..SIZE * SIZE {
                    start.push(runs.len() as u32);
                    let n = byte(&mut p)? as usize + 1;
                    let mut tops = Vec::with_capacity(n);
                    for _ in 1..n {
                        tops.push(byte(&mut p)?);
                    }
                    tops.push(SIZE as u8 - 1);
                    for top in tops {
                        runs.push((top, varint(&mut p, &mut byte)? as u16));
                    }
                }
                start.push(runs.len() as u32);
                Ok(Self::Runs { start, runs })
            }
            m => bail!("environment mode {m} not handled"),
        }
    }

    /// The environment at section-local `(x, y, z)`.
    pub fn at(&self, x: i32, y: i32, z: i32) -> u16 {
        match self {
            Self::One(e) => *e,
            Self::Runs { start, runs } => {
                let c = (z * SIZE + x) as usize;
                let col = &runs[start[c] as usize..start[c + 1] as usize];
                col.iter()
                    .find(|r| y <= r.0 as i32)
                    .or(col.last())
                    .map_or(0, |r| r.1)
            }
        }
    }
}

/// How one fluid type is drawn.
#[derive(Clone, Debug)]
pub struct FluidInfo {
    /// Drawn as a liquid (fire is a fluid that is not).
    pub drawn: bool,
    /// The level of a full cell (1 for sources, 8 for flowing fluids).
    pub max_level: u8,
    /// Atlas tile of each face (`FACES` order); filled by `Blocks`.
    pub tiles: [Spot; FACES],
    /// Coloured by the environment's water tint (the fluid's effects say
    /// its fog takes the environment's colour); else white.
    pub env_tint: bool,
    /// Index of its effects (`UpdateFluidFX`): the fog seen from inside.
    pub fx: i32,
    /// The textures' paths, `FACES` order.
    pub paths: [Option<String>; FACES],
    /// Gives light (lava): drawn full bright, and it glows.
    pub glows: bool,
    /// The light it gives its cell (block light levels, 0..=15).
    pub light: [u8; 3],
}

/// What a fluid's effects (`FluidFX`) do to the view from inside it.
#[derive(Clone, Copy, Debug)]
pub struct FluidFog {
    /// The environment's water tint is the colour.
    pub env: bool,
    pub color: [u8; 3],
    /// Distance fog start and end, depth fog start and falloff.
    pub fog: [f32; 4],
    /// The scene's saturation and colour filter.
    pub saturation: f32,
    pub filter: [f32; 3],
    /// The screen's wobble: amplitude (pixels) and frequency.
    pub distortion: [f32; 2],
}

/// The view from inside a fluid (spec client-06 "Inside a fluid").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Under {
    /// The fog's colour (sRGB).
    pub color: [u8; 3],
    pub fog: [f32; 4],
    pub saturation: f32,
    pub filter: [f32; 3],
    pub distortion: [f32; 2],
}

/// Inside a fluid whose effects were not sent: a close fog.
const UNDER_FOG: [f32; 4] = [0.0, 24.0, 0.0, 0.0];

/// Everything the mesher and the renderer know about fluids.
#[derive(Clone, Default)]
pub struct FluidTable {
    pub kinds: HashMap<u16, FluidInfo>,
    pub fog: HashMap<i32, FluidFog>,
    /// Water tint by environment id.
    pub water: HashMap<u16, [u8; 3]>,
}

/// The water colour when the environment does not say.
const WATER: [u8; 3] = [0x19, 0x83, 0xd9];

fn color(c: &proto::Color) -> [u8; 3] {
    [c.red as u8, c.green as u8, c.blue as u8]
}

impl FluidTable {
    /// Takes the fluid types of an `UpdateFluids` packet in (without their
    /// textures: `Blocks::fluid_textures` places those).
    pub fn update(&mut self, u: &proto::UpdateFluids) {
        if u.r#type == proto::UpdateType::REMOVE {
            for (id, _) in u.fluids.iter().flatten() {
                self.kinds.remove(&(*id as u16));
            }
            return;
        }
        for (id, f) in u.fluids.iter().flatten() {
            let set = f.cube_textures.as_ref().and_then(|t| t.first());
            let paths = set.map_or_else(Default::default, |t| {
                let o = |s: &Option<String>| s.clone();
                [
                    o(&t.right),
                    o(&t.left),
                    o(&t.top),
                    o(&t.bottom),
                    o(&t.front),
                    o(&t.back),
                ]
            });
            let shaders = f.shader_effect.as_deref().unwrap_or_default();
            self.kinds.insert(
                *id as u16,
                FluidInfo {
                    drawn: *id != 0 && f.draw_type == proto::FluidDrawType::LIQUID,
                    max_level: f.max_fluid_level.clamp(1, 15) as u8,
                    tiles: [[0, 0]; FACES],
                    env_tint: shaders.contains(&proto::ShaderType::WATER),
                    fx: f.fluid_fx_index,
                    paths,
                    glows: f
                        .light
                        .as_ref()
                        .is_some_and(|l| l.red > 0 || l.green > 0 || l.blue > 0),
                    light: f.light.as_ref().map_or([0; 3], |l| {
                        [l.red, l.green, l.blue].map(|c| c.clamp(0, 15) as u8)
                    }),
                },
            );
        }
    }

    /// Takes the fluid effects of an `UpdateFluidFX` packet in.
    pub fn update_fx(&mut self, u: &proto::UpdateFluidFX) {
        for (id, fx) in u.fluid_fx.iter().flatten() {
            if u.r#type == proto::UpdateType::REMOVE {
                self.fog.remove(id);
                continue;
            }
            let unit = |c: &proto::Color| color(c).map(|v| v as f32 / 255.0);
            let fog = fx
                .fog_distance
                .as_ref()
                .map_or([0.0, 24.0], |d| [d.near, d.far]);
            self.fog.insert(
                *id,
                FluidFog {
                    env: fx.fog_mode == proto::FluidFog::ENVIRONMENT_TINT,
                    color: fx.fog_color.as_ref().map_or([0; 3], color),
                    fog: [fog[0], fog[1], fx.fog_depth_start, fx.fog_depth_falloff],
                    saturation: fx.color_saturation,
                    filter: fx.color_filter.as_ref().map_or([1.0; 3], unit),
                    distortion: [fx.distortion_amplitude, fx.distortion_frequency],
                },
            );
        }
    }

    /// Takes the water tints of an `UpdateEnvironments` packet in.
    pub fn update_environments(&mut self, u: &proto::UpdateEnvironments) {
        for (id, e) in u.environments.iter().flatten() {
            match (&e.water_tint, u.r#type == proto::UpdateType::REMOVE) {
                (Some(c), false) => {
                    self.water.insert(*id as u16, color(c));
                }
                _ => {
                    self.water.remove(&(*id as u16));
                }
            }
        }
    }

    /// The water colour of an environment.
    pub fn water_tint(&self, env: u16) -> [u8; 3] {
        self.water.get(&env).copied().unwrap_or(WATER)
    }

    /// The colour a fluid's faces are multiplied by in an environment.
    pub fn tint(&self, f: &FluidInfo, env: u16) -> [u8; 3] {
        if f.env_tint {
            self.water_tint(env)
        } else {
            [255; 3]
        }
    }

    /// The colour of the fog inside a fluid, in an environment.
    pub fn fog_color(&self, id: u16, env: u16) -> Option<[u8; 3]> {
        self.under(id, env).map(|u| u.color)
    }

    /// The view from inside a fluid, in an environment.
    pub fn under(&self, id: u16, env: u16) -> Option<Under> {
        let f = self.kinds.get(&id).filter(|f| f.drawn)?;
        let fx = self.fog.get(&f.fx);
        let color = match fx {
            Some(fog) if !fog.env => fog.color,
            _ => {
                // Darker than the surface: the light is not as strong down there.
                let t = self.water_tint(env);
                t.map(|c| (c as u16 * 3 / 5) as u8)
            }
        };
        Some(match fx {
            Some(fx) => Under {
                color,
                fog: fx.fog,
                saturation: fx.saturation,
                filter: fx.filter,
                distortion: fx.distortion,
            },
            None => Under {
                color,
                fog: UNDER_FOG,
                saturation: 1.0,
                filter: [1.0; 3],
                distortion: [0.0; 2],
            },
        })
    }

    /// How high the fluid in a cell reaches, 0 to 1: a full cell is a little
    /// below the top, so the surface sits under the bank; a cell under more
    /// fluid is full.
    pub fn height(&self, id: u16, level: u8, fluid_above: bool) -> f32 {
        let Some(f) = self.kinds.get(&id).filter(|f| f.drawn) else {
            return 0.0;
        };
        if fluid_above {
            return 1.0;
        }
        let level = if level == 0 { f.max_level } else { level };
        let fill = (level.min(f.max_level) as f32 / f.max_level as f32).clamp(0.0, 1.0);
        // Steps of an eighth, the full one at seven eighths.
        ((fill * 7.0).round().max(1.0)) / 8.0
    }
}

/// The section-local cell of a `SetFluidCmd.index` (as for blocks: y, z, x).
pub fn cell_of(index_: i16) -> (i32, i32, i32) {
    let i = index_ as u16 as i32;
    (i & 31, i >> 10, (i >> 5) & 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::index;

    /// A one-entry palette of type 1 (half a byte per cell) holding `id`.
    fn uniform(id: i32) -> Vec<u8> {
        let mut d = vec![1u8];
        d.extend(1i16.to_le_bytes());
        d.push(0);
        d.extend(id.to_le_bytes());
        d.extend(0i16.to_le_bytes());
        d.extend(vec![0u8; VOLUME / 2]);
        d
    }

    #[test]
    fn decodes_fluids_and_levels() {
        let mut d = uniform(6);
        d.push(1);
        let mut nibbles = vec![0u8; VOLUME / 2];
        // Cell 0 at level 3 (low nibble), cell 1 at level 8 (high nibble).
        nibbles[0] = 0x83;
        d.extend(nibbles);
        let f = Fluids::decode(&d).unwrap().unwrap();
        assert_eq!(f.at(0), (6, 3));
        assert_eq!(f.at(1), (6, 8));
        assert_eq!(f.at(2), (6, 0));
    }

    #[test]
    fn a_section_without_fluid_has_none() {
        assert_eq!(Fluids::decode(&[0, 0]).unwrap(), None);
        let mut d = uniform(4);
        d.push(0);
        let f = Fluids::decode(&d).unwrap().unwrap();
        assert!(f.levels.is_none());
        assert_eq!(f.at(5), (4, 0));
        assert!(Fluids::decode(&[1, 1]).is_err());
    }

    #[test]
    fn setting_a_level_keeps_the_others() {
        let mut d = uniform(4);
        d.push(0);
        let mut f = Fluids::decode(&d).unwrap().unwrap();
        f.set(7, 2, 5);
        f.set(6, 2, 1);
        assert_eq!((f.at(6), f.at(7), f.at(8)), ((2, 1), (2, 5), (4, 0)));
        f.set(7, 0, 0);
        assert_eq!(f.at(7), (0, 0));
        assert_eq!(cell_of(index(3, 2, 1) as i16), (3, 2, 1));
    }

    #[test]
    fn decodes_environment_runs() {
        assert_eq!(Envs::decode(&[0, 0x85, 0x01]).unwrap(), Envs::One(133));
        // Every column: environment 2 up to row 9, then 300 above.
        let mut d = vec![1u8];
        for _ in 0..SIZE * SIZE {
            d.extend([1, 9, 2, 0xac, 0x02]);
        }
        let e = Envs::decode(&d).unwrap();
        assert_eq!(e.at(4, 9, 7), 2);
        assert_eq!(e.at(4, 10, 7), 300);
        assert_eq!(e.at(31, 31, 31), 300);
        assert!(Envs::decode(&[1, 0]).is_err());
    }

    #[test]
    fn fluid_heights() {
        let mut t = FluidTable::default();
        for (id, max) in [(1u16, 1u8), (2, 8)] {
            t.kinds.insert(
                id,
                FluidInfo {
                    drawn: true,
                    max_level: max,
                    tiles: [[0, 0]; FACES],
                    env_tint: true,
                    fx: 0,
                    paths: Default::default(),
                    glows: false,
                    light: [0; 3],
                },
            );
        }
        // A source and a full flowing cell sit under the top; a cell under
        // more fluid is full.
        assert_eq!(t.height(1, 1, false), 0.875);
        assert_eq!(t.height(2, 8, false), 0.875);
        assert_eq!(t.height(2, 0, false), 0.875);
        assert_eq!(t.height(2, 4, false), 0.5);
        assert_eq!(t.height(2, 1, false), 0.125);
        assert_eq!(t.height(2, 1, true), 1.0);
        assert_eq!(t.height(9, 1, false), 0.0);
    }
}
