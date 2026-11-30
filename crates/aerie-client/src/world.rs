//! The blocks the client has been told about: 32x32x32 sections by section
//! coordinates, as `SetChunk` carries them (spec 08).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Result, bail};

pub const SIZE: i32 = 32;
pub const VOLUME: usize = (SIZE * SIZE * SIZE) as usize;

/// Index of block `(x, y, z)` (0..32 each) in a section.
pub fn index(x: i32, y: i32, z: i32) -> usize {
    (y << 10 | z << 5 | x) as usize
}

/// One section's block ids; `None` is a section of air. Fillers and
/// rotations are not read yet. The ids are shared (copied on write), so a
/// mesh worker can read the section while the world goes on.
pub struct Section {
    pub blocks: Option<Arc<Vec<u16>>>,
}

impl Section {
    /// From `SetChunk.data`.
    pub fn decode(data: Option<&[u8]>) -> Result<Self> {
        let Some(data) = data else {
            return Ok(Self { blocks: None });
        };
        let mut p = 0;
        let blocks = unpalette(data, &mut p)?;
        // Fillers and rotations follow: not used yet.
        Ok(Self {
            blocks: Some(Arc::new(blocks)),
        })
    }
}

/// One paletted array (spec 08, "`data`: three paletted arrays").
fn unpalette(data: &[u8], p: &mut usize) -> Result<Vec<u16>> {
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
    let n = i16::from_le_bytes(take(p, 2)?.try_into()?) as usize;
    let mut palette = [0u16; 256];
    let mut seen = [false; 256];
    for _ in 0..n {
        let e = take(p, 7)?;
        let v = i32::from_le_bytes(e[1..5].try_into()?);
        palette[e[0] as usize] = u16::try_from(v).unwrap_or(0);
        seen[e[0] as usize] = true;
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
        k => bail!("palette type {k} not handled"),
    }
    Ok(out)
}

#[derive(Default)]
pub struct World {
    pub sections: HashMap<(i32, i32, i32), Section>,
}

/// Floor division and the matching remainder, for block to section maths.
pub fn split(v: i32) -> (i32, i32) {
    (v.div_euclid(SIZE), v.rem_euclid(SIZE))
}

impl World {
    /// The block id at a world position, `None` where nothing is loaded.
    #[cfg(test)]
    pub fn block(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get(&(sx, sy, sz))?;
        Some(s.blocks.as_ref().map_or(0, |b| b[index(lx, ly, lz)]))
    }

    pub fn set_block(&mut self, x: i32, y: i32, z: i32, id: u16) -> Option<(i32, i32, i32)> {
        let ((sx, lx), (sy, ly), (sz, lz)) = (split(x), split(y), split(z));
        let s = self.sections.get_mut(&(sx, sy, sz))?;
        Arc::make_mut(s.blocks.get_or_insert_with(|| Arc::new(vec![0; VOLUME])))
            [index(lx, ly, lz)] = id;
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
    fn air_sections_have_no_blocks() {
        assert!(Section::decode(None).unwrap().blocks.is_none());
        assert!(Section::decode(Some(&[2, 1])).is_err());
    }

    #[test]
    fn block_lookup_crosses_sections() {
        let mut w = World::default();
        w.sections.insert((-1, 0, 0), Section { blocks: None });
        w.set_block(-1, 0, 0, 5).unwrap();
        assert_eq!(w.block(-1, 0, 0), Some(5));
        assert_eq!(w.block(0, 0, 0), None);
        assert_eq!(index(31, 0, 0), 31);
        assert_eq!(index(0, 1, 0), 1024);
    }
}
