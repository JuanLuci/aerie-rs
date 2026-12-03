//! The blocks the client has been told about: 32x32x32 sections by section
//! coordinates, as `SetChunk` carries them (spec 08).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Result, bail};

use crate::fluids::{Envs, Fluids};

pub const SIZE: i32 = 32;
pub const VOLUME: usize = (SIZE * SIZE * SIZE) as usize;

/// Index of block `(x, y, z)` (0..32 each) in a section.
pub fn index(x: i32, y: i32, z: i32) -> usize {
    (y << 10 | z << 5 | x) as usize
}

/// One section's block ids; `None` is a section of air. The ids are shared
/// (copied on write), so a mesh worker can read the section while the world
/// goes on. Fillers and rotations ride along the same way, `None` when every
/// cell has none.
pub struct Section {
    pub blocks: Option<Arc<Vec<u16>>>,
    /// Per cell: the offset to the cell holding the block it is part of
    /// (spec 08: x, z, y in 5 signed bits each); 0 for the block's own cell.
    pub fillers: Option<Arc<Vec<u16>>>,
    /// Per cell: the rotation index (yaw + 4 pitch + 16 roll, quarter turns).
    pub rotations: Option<Arc<Vec<u16>>>,
    /// The section's fluids (`SetFluids`), `None` when it has none.
    pub fluids: Option<Arc<Fluids>>,
    /// The environments of its cells (`SetChunkEnvironments`).
    pub envs: Option<Arc<Envs>>,
}

impl Section {
    /// A section of these blocks, with no fillers or rotations.
    pub fn of(blocks: Option<Arc<Vec<u16>>>) -> Self {
        Self {
            blocks,
            fillers: None,
            rotations: None,
            fluids: None,
            envs: None,
        }
    }

    /// From `SetChunk.data`.
    pub fn decode(data: Option<&[u8]>) -> Result<Self> {
        let Some(data) = data else {
            return Ok(Self::of(None));
        };
        let mut p = 0;
        let blocks = unpalette(data, &mut p)?;
        // Older senders stop after the ids: no fillers or rotations then.
        let mut rest = || -> Result<Option<Arc<Vec<u16>>>> {
            if p >= data.len() {
                return Ok(None);
            }
            let v = unpalette(data, &mut p)?;
            Ok(v.iter().any(|&x| x != 0).then(|| Arc::new(v)))
        };
        let fillers = rest()?;
        let rotations = rest()?;
        Ok(Self {
            blocks: Some(Arc::new(blocks)),
            fillers,
            rotations,
            fluids: None,
            envs: None,
        })
    }
}

/// A filler value as the offset (x, y, z) from its block's own cell.
pub fn filler_offset(f: u16) -> [i32; 3] {
    let s = |n: u16| {
        let n = (n & 31) as i32;
        if n & 16 != 0 { n - 32 } else { n }
    };
    [s(f), s(f >> 10), s(f >> 5)]
}

/// One paletted array (spec 08, "`data`: three paletted arrays").
pub fn unpalette(data: &[u8], p: &mut usize) -> Result<Vec<u16>> {
    let take = |p: &mut usize, n: usize| -> Result<&[u8]> {
        let Some(s) = data.get(*p..*p + n) else {
            bail!("section data ends early");
        };
        *p += n;
        Ok(s)
    };
    let kind = take(p, 1)?[0];
    if kind == 0 {
        return Ok(vec![0; VOLUME]);
    }
    let n = i16::from_le_bytes(take(p, 2)?.try_into()?) as u16 as usize;
    // Type 3 (more than 256 values, as Aerie's server sends for crowded
    // sections) keys its entries and cells with a u16 LE.
    let key = if kind == 3 { 2 } else { 1 };
    let mut palette = vec![0u16; if kind == 3 { 1 << 16 } else { 256 }];
    for _ in 0..n {
        let e = take(p, key + 6)?;
        let i = if kind == 3 {
            u16::from_le_bytes([e[0], e[1]]) as usize
        } else {
            e[0] as usize
        };
        let v = i32::from_le_bytes(e[key..key + 4].try_into()?);
        palette[i] = u16::try_from(v).unwrap_or(0);
    }
    let mut out = Vec::with_capacity(VOLUME);
    match kind {
        1 => {
            for b in take(p, VOLUME / 2)? {
                out.push(palette[(b >> 4) as usize]);
                out.push(palette[(b & 15) as usize]);
            }
        }
        2 => {
            for &b in take(p, VOLUME)? {
                out.push(palette[b as usize]);
            }
        }
        3 => {
            for b in take(p, VOLUME * 2)?.chunks_exact(2) {
                out.push(palette[u16::from_le_bytes([b[0], b[1]]) as usize]);
            }
        }
        k => bail!("palette type {k} not handled"),
    }
    Ok(out)
}

#[derive(Default)]
pub struct World {
    pub sections: HashMap<(i32, i32, i32), Section>,
    /// Each column's biome colours (`SetColumn.tintmap`), 0xAARRGGBB by
    /// `z * 32 + x`.
    pub tints: HashMap<(i32, i32), Arc<Vec<u32>>>,
    /// Sections changed block by block since last taken (the blocks'
    /// particle effects look at them again).
    pub edited: std::collections::HashSet<(i32, i32, i32)>,
}

/// A column's biome colours from `SetColumn.tintmap`: an i16 number of
/// colours, the colours (i32 LE, 0xAARRGGBB), an i32 byte length and one
/// 10-bit colour index per column, low bits first.
pub fn tintmap(b: &[u8]) -> Option<Vec<u32>> {
    let n = i16::from_le_bytes(b.get(0..2)?.try_into().ok()?).max(0) as usize;
    let colours: Vec<u32> = (0..n)
        .map(|i| {
            Some(u32::from_le_bytes(
                b.get(2 + i * 4..6 + i * 4)?.try_into().ok()?,
            ))
        })
        .collect::<Option<_>>()?;
    let at = 2 + n * 4;
    let len = i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?).max(0) as usize;
    let bits = b.get(at + 4..at + 4 + len)?;
    (0..1024)
        .map(|i| {
            let mut v = 0usize;
            for k in 0..10 {
                let p = i * 10 + k;
                if bits.get(p / 8)? >> (p % 8) & 1 == 1 {
                    v |= 1 << k;
                }
            }
            colours.get(v).copied()
        })
        .collect()
}

/// The RGB of a 0xAARRGGBB colour.
pub fn rgb(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

impl World {
    /// The biome colour of the column at a world position, if known.
    pub fn biome(&self, x: i32, z: i32) -> Option<[u8; 3]> {
        let ((cx, lx), (cz, lz)) = (split(x), split(z));
        let t = self.tints.get(&(cx, cz))?;
        t.get((lz * 32 + lx) as usize).map(|c| rgb(*c))
    }
}

/// Floor division and the matching remainder, for block to section maths.
pub fn split(v: i32) -> (i32, i32) {
    (v.div_euclid(SIZE), v.rem_euclid(SIZE))
}

impl World {
    /// The block id at a world position, `None` where nothing is loaded.
    pub fn block(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get(&(sx, sy, sz))?;
        Some(s.blocks.as_ref().map_or(0, |b| b[index(lx, ly, lz)]))
    }

    /// The filler of the block at a world position (0: its base cell).
    pub fn filler(&self, x: i32, y: i32, z: i32) -> u16 {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        self.sections
            .get(&(sx, sy, sz))
            .and_then(|s| s.fillers.as_ref())
            .map_or(0, |f| f[index(lx, ly, lz)])
    }

    /// The rotation index of the block at a world position (0 if none).
    pub fn rotation(&self, x: i32, y: i32, z: i32) -> u16 {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        self.sections
            .get(&(sx, sy, sz))
            .and_then(|s| s.rotations.as_ref())
            .map_or(0, |r| r[index(lx, ly, lz)] % 64)
    }

    #[cfg(test)]
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, id: u16) -> Option<(i32, i32, i32)> {
        self.set_cell(x, y, z, id, 0, 0)
    }

    /// Puts a block with its filler and rotation; returns its section.
    pub fn set_cell(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        id: u16,
        filler: u16,
        rotation: u16,
    ) -> Option<(i32, i32, i32)> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get_mut(&(sx, sy, sz))?;
        let i = index(lx, ly, lz);
        Arc::make_mut(s.blocks.get_or_insert_with(|| Arc::new(vec![0; VOLUME])))[i] = id;
        self.edited.insert((sx, sy, sz));
        for (v, arr) in [(filler, &mut s.fillers), (rotation, &mut s.rotations)] {
            if v != 0 || arr.is_some() {
                Arc::make_mut(arr.get_or_insert_with(|| Arc::new(vec![0; VOLUME])))[i] = v;
            }
        }
        Some((sx, sy, sz))
    }

    /// The fluid at a world position and its level, `None` where nothing
    /// is loaded.
    pub fn fluid(&self, x: i32, y: i32, z: i32) -> Option<(u16, u8)> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get(&(sx, sy, sz))?;
        Some(
            s.fluids
                .as_ref()
                .map_or((0, 0), |f| f.at(index(lx, ly, lz))),
        )
    }

    /// The environment at a world position (0 where none is known).
    pub fn env(&self, x: i32, y: i32, z: i32) -> u16 {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        self.sections
            .get(&(sx, sy, sz))
            .and_then(|s| s.envs.as_ref())
            .map_or(0, |e| e.at(lx, ly, lz))
    }

    /// Puts a fluid in a cell; returns its section.
    pub fn set_fluid(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        id: u16,
        level: u8,
    ) -> Option<(i32, i32, i32)> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get_mut(&(sx, sy, sz))?;
        let i = index(lx, ly, lz);
        if s.fluids.is_none() && id == 0 {
            return Some((sx, sy, sz));
        }
        let f = Arc::make_mut(s.fluids.get_or_insert_with(|| {
            Arc::new(Fluids {
                ids: vec![0; VOLUME],
                levels: None,
            })
        }));
        f.set(i, id, level);
        if f.is_empty() {
            s.fluids = None;
        }
        Some((sx, sy, sz))
    }

    /// Takes sections out; returns where they were (their neighbours need a
    /// new mesh).
    pub fn remove_where(&mut self, f: impl Fn(&(i32, i32, i32)) -> bool) -> Vec<(i32, i32, i32)> {
        let gone: Vec<_> = self.sections.keys().filter(|k| f(k)).copied().collect();
        for k in &gone {
            self.sections.remove(k);
        }
        gone
    }
}

/// The section and its six neighbours: who needs a new mesh when it changes.
pub fn with_neighbours(k: (i32, i32, i32)) -> impl Iterator<Item = (i32, i32, i32)> {
    const D: [(i32, i32, i32); 7] = [
        (0, 0, 0),
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
        (0, 0, 1),
        (0, 0, -1),
    ];
    D.into_iter()
        .map(move |d| (k.0 + d.0, k.1 + d.1, k.2 + d.2))
}

/// Sections waiting for a mesh, nearest first.
#[derive(Default)]
pub struct Dirty {
    set: HashSet<(i32, i32, i32)>,
}

impl Dirty {
    pub fn add(&mut self, k: (i32, i32, i32)) {
        self.set.insert(k);
    }
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
    /// The dirty section closest to `from` (block coordinates).
    pub fn take_nearest(&mut self, from: [f64; 3]) -> Option<(i32, i32, i32)> {
        let d = |k: &(i32, i32, i32)| {
            let c = |s: i32, f: f64| (s as f64 * 32.0 + 16.0 - f).powi(2);
            c(k.0, from[0]) + c(k.1, from[1]) + c(k.2, from[2])
        };
        let k = self.set.iter().min_by(|a, b| d(a).total_cmp(&d(b)))?;
        let k = *k;
        self.set.remove(&k);
        Some(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-entry palette of type 2 (a byte per block) holding `id`.
    fn uniform(id: i32) -> Vec<u8> {
        let mut d = vec![2u8];
        d.extend(1i16.to_le_bytes());
        d.push(0);
        d.extend(id.to_le_bytes());
        d.extend((VOLUME as i16).to_le_bytes());
        d.extend(vec![0u8; VOLUME]);
        d
    }

    #[test]
    fn decodes_a_byte_palette() {
        let mut d = uniform(7);
        // The fillers and rotations that follow are empty.
        d.extend([0u8, 0]);
        let s = Section::decode(Some(&d)).unwrap();
        assert!(s.blocks.unwrap().iter().all(|&b| b == 7));
        assert!(s.fillers.is_none() && s.rotations.is_none());
    }

    #[test]
    fn decodes_a_half_byte_palette() {
        let mut d = vec![1u8];
        d.extend(2i16.to_le_bytes());
        for (i, id) in [(0u8, 3i32), (1, 9)] {
            d.push(i);
            d.extend(id.to_le_bytes());
            d.extend(0i16.to_le_bytes());
        }
        // Two blocks per byte, the first in the high nibble: 0, 1, 0, 1 ...
        d.extend(vec![0x01u8; VOLUME / 2]);
        let b = Section::decode(Some(&d)).unwrap().blocks.unwrap();
        assert_eq!((b[0], b[1], b[2], b[3]), (3, 9, 3, 9));
    }

    #[test]
    fn decodes_a_short_palette() {
        // 300 values: u16 keys and cells.
        let mut d = vec![3u8];
        d.extend(300i16.to_le_bytes());
        for i in 0..300u16 {
            d.extend(i.to_le_bytes());
            d.extend((1000 + i as i32).to_le_bytes());
            d.extend(1i16.to_le_bytes());
        }
        for n in 0..VOLUME {
            d.extend(((n % 300) as u16).to_le_bytes());
        }
        d.extend([0u8, 0]);
        let b = Section::decode(Some(&d)).unwrap().blocks.unwrap();
        assert_eq!((b[0], b[299], b[300]), (1000, 1299, 1000));
    }

    #[test]
    fn reads_fillers_and_rotations() {
        let mut d = uniform(7);
        // Fillers: one entry, 1024 (the block is one cell up).
        d.extend(uniform(1024));
        // Rotations: one entry, 5 (yaw 1, pitch 1).
        d.extend(uniform(5));
        let s = Section::decode(Some(&d)).unwrap();
        assert_eq!(s.fillers.unwrap()[3], 1024);
        assert_eq!(s.rotations.unwrap()[3], 5);
        assert_eq!(filler_offset(1024), [0, 1, 0]);
        assert_eq!(filler_offset(31744), [0, -1, 0]);
        assert_eq!(filler_offset(31 | 1 << 5), [-1, 0, 1]);
    }

    #[test]
    fn air_sections_have_no_blocks() {
        assert!(Section::decode(None).unwrap().blocks.is_none());
        assert!(Section::decode(Some(&[2, 1])).is_err());
    }

    #[test]
    fn block_lookup_crosses_sections() {
        let mut w = World::default();
        w.sections.insert((-1, 0, 0), Section::of(None));
        w.set_block(-1, 0, 0, 5).unwrap();
        assert_eq!(w.block(-1, 0, 0), Some(5));
        assert_eq!(w.block(0, 0, 0), None);
        assert_eq!(index(31, 0, 0), 31);
        assert_eq!(index(0, 1, 0), 1024);
    }
}
