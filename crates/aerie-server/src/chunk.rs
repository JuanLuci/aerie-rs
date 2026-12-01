//! Block sections as `SetChunk` carries them (spec 08).
//!
//! A section is 32×32×32 blocks; block `(x, y, z)` (0..32 each) is at index
//! `y << 10 | z << 5 | x`. `SetChunk.data` holds three paletted arrays in a
//! row: block ids, fillers and rotations. An all-air section is sent with
//! `data` null.

use std::collections::HashMap;

use anyhow::{Result, bail};

pub const SIZE: usize = 32;
pub const VOLUME: usize = SIZE * SIZE * SIZE;

pub fn index(x: usize, y: usize, z: usize) -> usize {
    y << 10 | z << 5 | x
}

/// The highest block that is not transparent in each column of a stack of
/// sections, bottom first (index z * 32 + x; none: i32::MIN), as
/// `SetColumn.heightmap` (spec 10).
pub fn heightmap(sections: &[Section], opaque: &dyn Fn(i32) -> bool) -> Vec<i32> {
    let mut heightmap = vec![i32::MIN; SIZE * SIZE];
    for z in 0..SIZE {
        for x in 0..SIZE {
            'col: for (cy, s) in sections.iter().enumerate().rev() {
                for y in (0..SIZE).rev() {
                    let b = s.blocks[index(x, y, z)];
                    if b != 0 && opaque(b) {
                        heightmap[z * SIZE + x] = (cy * SIZE + y) as i32;
                        break 'col;
                    }
                }
            }
        }
    }
    heightmap
}

/// One section's blocks, fillers and rotations.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub blocks: Vec<i32>,
    pub fillers: Vec<i32>,
    pub rotations: Vec<i32>,
}

impl Default for Section {
    fn default() -> Self {
        Self {
            blocks: vec![0; VOLUME],
            fillers: vec![0; VOLUME],
            rotations: vec![0; VOLUME],
        }
    }
}

impl Section {
    pub fn is_empty(&self) -> bool {
        self.blocks.iter().all(|&b| b == 0)
    }

    pub fn set(&mut self, x: usize, y: usize, z: usize, block: i32) {
        self.blocks[index(x, y, z)] = block;
    }

    /// `SetChunk.data`, or `None` for an all-air section.
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        paletted(&self.blocks, &mut out);
        paletted(&self.fillers, &mut out);
        paletted(&self.rotations, &mut out);
        Some(out)
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut p = 0;
        let blocks = unpalette(data, &mut p)?;
        let fillers = unpalette(data, &mut p)?;
        let rotations = unpalette(data, &mut p)?;
        if p != data.len() {
            bail!("{} bytes after the three arrays", data.len() - p);
        }
        Ok(Self {
            blocks,
            fillers,
            rotations,
        })
    }
}

/// Palette kinds: the type byte, then how indices are stored.
const EMPTY: u8 = 0;
const HALF_BYTE: u8 = 1;
const BYTE: u8 = 2;
/// Over 256 distinct values: i16 palette indices.
const SHORT: u8 = 3;

/// One paletted array: type byte; then, unless empty, an i16 entry count,
/// entries (u8 palette index, i32 value, i16 number of uses) and the
/// indices (two per byte, high nibble first, or one per byte). An array of
/// zeros is just the type byte `0`.
pub fn paletted(values: &[i32], out: &mut Vec<u8>) {
    if values.iter().all(|&v| v == 0) {
        out.push(EMPTY);
        return;
    }
    let mut ids: HashMap<i32, u16> = HashMap::new();
    let mut entries: Vec<(i32, i16)> = Vec::new();
    let mut idx: Vec<u16> = Vec::with_capacity(values.len());
    for &v in values {
        let i = *ids.entry(v).or_insert_with(|| {
            entries.push((v, 0));
            (entries.len() - 1) as u16
        });
        entries[i as usize].1 = entries[i as usize].1.wrapping_add(1);
        idx.push(i);
    }
    let kind = match entries.len() {
        ..=16 => HALF_BYTE,
        ..=256 => BYTE,
        _ => SHORT,
    };
    out.push(kind);
    out.extend_from_slice(&(entries.len() as i16).to_le_bytes());
    for (i, (v, n)) in entries.iter().enumerate() {
        if kind == SHORT {
            out.extend_from_slice(&(i as u16).to_le_bytes());
        } else {
            out.push(i as u8);
        }
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
    }
    match kind {
        HALF_BYTE => {
            for pair in idx.chunks(2) {
                out.push((pair[0] as u8) << 4 | pair[1] as u8);
            }
        }
        BYTE => out.extend(idx.iter().map(|&i| i as u8)),
        _ => {
            for i in idx {
                out.extend_from_slice(&i.to_le_bytes());
            }
        }
    }
}

/// The fluid ids of a section's `SetFluids.data` (`None` when it holds
/// no fluid).
pub fn fluid_ids(data: &[u8]) -> Option<Vec<i32>> {
    if data.first().is_none_or(|&k| k == EMPTY) {
        return None;
    }
    unpalette(data, &mut 0).ok()
}

/// A section's fluid ids and levels from its `SetFluids.data` (`None`
/// when it holds no fluid or cannot be read).
pub fn fluid_cells(data: &[u8]) -> Option<(Vec<i32>, Vec<u8>)> {
    if data.first().is_none_or(|&k| k == EMPTY) {
        return None;
    }
    let mut p = 0;
    let ids = unpalette(data, &mut p).ok()?;
    let mut levels = vec![0u8; VOLUME];
    if data.get(p) == Some(&1) {
        let nibbles = data.get(p + 1..p + 1 + VOLUME / 2)?;
        for (i, l) in levels.iter_mut().enumerate() {
            *l = nibbles[i >> 1] >> ((i & 1) * 4) & 15;
        }
    }
    Some((ids, levels))
}

/// A section's fluids as `SetFluids.data`: the fluid ids paletted as block
/// arrays are, then whether levels follow and, if any level is not 0, one
/// nibble per block (even indices in the low nibble).
pub fn fluids_data(fluids: &[i32], levels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    paletted(fluids, &mut out);
    if levels.iter().any(|&l| l & 15 != 0) {
        out.push(1);
        let mut nibbles = vec![0u8; VOLUME / 2];
        for (i, &l) in levels.iter().enumerate() {
            nibbles[i >> 1] |= (l & 15) << ((i & 1) * 4);
        }
        out.extend(nibbles);
    } else {
        out.push(0);
    }
    out
}

fn varint(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let b = (v & 127) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 128);
    }
}

/// A section's environments as `SetChunkEnvironments.environments`: mode 0
/// and the id when the whole section has one; else mode 1 and per column
/// (z * 32 + x) its runs bottom up: the number of runs less one, the top
/// row of each run but the last, then each run's id.
pub fn environments_data(env: &[i32]) -> Vec<u8> {
    let mut out = Vec::new();
    if env.iter().all(|&e| e == env[0]) {
        out.push(0);
        varint(env[0].max(0) as u32, &mut out);
        return out;
    }
    out.push(1);
    for c in 0..SIZE * SIZE {
        let (x, z) = (c & 31, c >> 5);
        let mut runs: Vec<(u8, i32)> = Vec::new();
        for y in 0..SIZE {
            let e = env[index(x, y, z)];
            match runs.last_mut() {
                Some(r) if r.1 == e => r.0 = y as u8,
                _ => runs.push((y as u8, e)),
            }
        }
        out.push((runs.len() - 1) as u8);
        for r in &runs[..runs.len() - 1] {
            out.push(r.0);
        }
        for r in &runs {
            varint(r.1.max(0) as u32, &mut out);
        }
    }
    out
}

/// A column's tints (index z * 32 + x, 0xAARRGGBB) as `SetColumn.tintmap`:
/// an i16 number of colours, the colours (i32), an i32 byte length (1280)
/// and one 10-bit colour index per column, low bits first.
pub fn tintmap(tints: &[u32]) -> Vec<u8> {
    let mut keys: Vec<u32> = Vec::new();
    let mut idx = Vec::with_capacity(tints.len());
    for &t in tints {
        let i = keys.iter().position(|&k| k == t).unwrap_or_else(|| {
            keys.push(t);
            keys.len() - 1
        });
        idx.push(i as u32);
    }
    let mut out = Vec::with_capacity(2 + keys.len() * 4 + 4 + 1280);
    out.extend((keys.len() as i16).to_le_bytes());
    for k in &keys {
        out.extend(k.to_le_bytes());
    }
    let mut bits = vec![0u8; (1024usize * 10).div_ceil(8)];
    for (i, &v) in idx.iter().enumerate() {
        for b in 0..10 {
            if v >> b & 1 != 0 {
                let at = i * 10 + b;
                bits[at / 8] |= 1 << (at % 8);
            }
        }
    }
    out.extend((bits.len() as i32).to_le_bytes());
    out.extend(bits);
    out
}

fn unpalette(d: &[u8], p: &mut usize) -> Result<Vec<i32>> {
    let need = |end: usize| -> Result<()> {
        if end > d.len() {
            bail!("section data ends early");
        }
        Ok(())
    };
    need(*p + 1)?;
    let kind = d[*p];
    *p += 1;
    if kind == EMPTY {
        return Ok(vec![0; VOLUME]);
    }
    need(*p + 2)?;
    let n = i16::from_le_bytes([d[*p], d[*p + 1]]) as usize;
    *p += 2;
    // The short palette's entries start with an i16 index, the others' with
    // a byte; then the value (i32) and its number of uses (i16).
    let key = if kind == SHORT { 2 } else { 1 };
    let mut palette = vec![0i32; if kind == SHORT { 1 << 16 } else { 256 }];
    for _ in 0..n {
        need(*p + key + 6)?;
        let i = if kind == SHORT {
            u16::from_le_bytes([d[*p], d[*p + 1]]) as usize
        } else {
            d[*p] as usize
        };
        palette[i] = i32::from_le_bytes(d[*p + key..*p + key + 4].try_into().unwrap());
        *p += key + 6;
    }
    let mut out = Vec::with_capacity(VOLUME);
    match kind {
        HALF_BYTE => {
            need(*p + VOLUME / 2)?;
            for &b in &d[*p..*p + VOLUME / 2] {
                out.push(palette[(b >> 4) as usize]);
                out.push(palette[(b & 15) as usize]);
            }
            *p += VOLUME / 2;
        }
        BYTE => {
            need(*p + VOLUME)?;
            out.extend(d[*p..*p + VOLUME].iter().map(|&b| palette[b as usize]));
            *p += VOLUME;
        }
        SHORT => {
            need(*p + VOLUME * 2)?;
            out.extend(
                d[*p..*p + VOLUME * 2]
                    .chunks(2)
                    .map(|b| palette[u16::from_le_bytes([b[0], b[1]]) as usize]),
            );
            *p += VOLUME * 2;
        }
        k => bail!("palette type {k} not known yet"),
    }
    Ok(out)
}

/// A section's `SetChunk.data` read in place: each of its three arrays'
/// palette and where its indices start, so that one cell is a few loads
/// instead of decoding the 32768 cells (`Section::decode`). Holds the bytes.
pub struct PackedSection {
    data: Vec<u8>,
    arrays: [PackedArray; 3],
}

struct PackedArray {
    kind: u8,
    /// Values by palette index.
    palette: Vec<i32>,
    /// Where the indices start in `data`.
    at: usize,
}

impl PackedArray {
    fn parse(d: &[u8], p: &mut usize) -> Result<Self> {
        let need = |end: usize| -> Result<()> {
            if end > d.len() {
                bail!("section data ends early");
            }
            Ok(())
        };
        need(*p + 1)?;
        let kind = d[*p];
        *p += 1;
        if kind == EMPTY {
            return Ok(Self {
                kind,
                palette: Vec::new(),
                at: *p,
            });
        }
        need(*p + 2)?;
        let n = i16::from_le_bytes([d[*p], d[*p + 1]]) as usize;
        *p += 2;
        let key = if kind == SHORT { 2 } else { 1 };
        let mut palette = Vec::new();
        for _ in 0..n {
            need(*p + key + 6)?;
            let i = if kind == SHORT {
                u16::from_le_bytes([d[*p], d[*p + 1]]) as usize
            } else {
                d[*p] as usize
            };
            if palette.len() <= i {
                palette.resize(i + 1, 0);
            }
            palette[i] = i32::from_le_bytes(d[*p + key..*p + key + 4].try_into().unwrap());
            *p += key + 6;
        }
        let at = *p;
        let len = match kind {
            HALF_BYTE => VOLUME / 2,
            BYTE => VOLUME,
            SHORT => VOLUME * 2,
            k => bail!("palette type {k} not known yet"),
        };
        need(*p + len)?;
        *p += len;
        // Indices past the palette read as 0, as `unpalette` gives them.
        let top = match kind {
            HALF_BYTE => 16,
            BYTE => 256,
            _ => 1 << 16,
        };
        let biggest = match kind {
            HALF_BYTE => d[at..at + len]
                .iter()
                .map(|b| (b >> 4).max(b & 15) as usize)
                .max(),
            BYTE => d[at..at + len].iter().map(|&b| b as usize).max(),
            _ => d[at..at + len]
                .chunks(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
                .max(),
        }
        .unwrap_or(0);
        if palette.len() <= biggest {
            palette.resize((biggest + 1).min(top), 0);
        }
        Ok(Self { kind, palette, at })
    }

    fn get(&self, d: &[u8], i: usize) -> i32 {
        let slot = match self.kind {
            EMPTY => return 0,
            HALF_BYTE => {
                let b = d[self.at + i / 2];
                (if i % 2 == 0 { b >> 4 } else { b & 15 }) as usize
            }
            BYTE => d[self.at + i] as usize,
            _ => u16::from_le_bytes([d[self.at + 2 * i], d[self.at + 2 * i + 1]]) as usize,
        };
        self.palette[slot]
    }
}

impl PackedSection {
    /// `data` as `SetChunk.data` sends it; empty for an all-air section.
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let mut p = 0;
        let arrays = if data.is_empty() {
            [EMPTY; 3].map(|kind| PackedArray {
                kind,
                palette: Vec::new(),
                at: 0,
            })
        } else {
            let a = PackedArray::parse(&data, &mut p)?;
            let b = PackedArray::parse(&data, &mut p)?;
            let c = PackedArray::parse(&data, &mut p)?;
            if p != data.len() {
                bail!("{} bytes after the three arrays", data.len() - p);
            }
            [a, b, c]
        };
        Ok(Self { data, arrays })
    }

    /// The block, filler and rotation at cell index `i`.
    pub fn cell(&self, i: usize) -> (i32, i32, i32) {
        (
            self.arrays[0].get(&self.data, i),
            self.arrays[1].get(&self.data, i),
            self.arrays[2].get(&self.data, i),
        )
    }

    /// The blocks its cells may hold (its block palette; may list blocks
    /// no cell holds any more).
    pub fn block_palette(&self) -> &[i32] {
        &self.arrays[0].palette
    }

    /// About how many bytes it holds.
    pub fn size(&self) -> usize {
        self.data.len()
            + self
                .arrays
                .iter()
                .map(|a| a.palette.len() * 4)
                .sum::<usize>()
    }
}

/// A flat world's section at section height `sy`: `layers[y]` is the block
/// of world layer `y` (missing layers are air).
pub fn flat(sy: i32, layers: &[i32]) -> Section {
    let mut s = Section::default();
    for y in 0..SIZE {
        let wy = sy as usize * SIZE + y;
        let Some(&b) = layers.get(wy) else { break };
        if b == 0 {
            continue;
        }
        for z in 0..SIZE {
            for x in 0..SIZE {
                s.set(x, y, z, b);
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_section_has_no_data() {
        assert_eq!(Section::default().encode(), None);
    }

    #[test]
    fn round_trip_half_byte_and_byte() {
        let mut s = Section::default();
        s.set(0, 0, 0, 7);
        s.set(31, 31, 31, 9);
        s.rotations[index(1, 2, 3)] = 4;
        let d = s.encode().unwrap();
        assert_eq!(d[0], HALF_BYTE);
        assert_eq!(d[1 + 2 + 3 * 7 + VOLUME / 2], EMPTY, "no fillers");
        assert_eq!(Section::decode(&d).unwrap(), s);

        for i in 0..40 {
            s.set(i % 32, 5, i / 32, 100 + i as i32);
        }
        let d = s.encode().unwrap();
        assert_eq!(d[0], BYTE);
        assert_eq!(Section::decode(&d).unwrap(), s);
    }

    #[test]
    fn half_byte_puts_the_first_index_high() {
        let mut s = Section::default();
        s.set(1, 0, 0, 5); // index 1: low nibble of the first byte
        let d = s.encode().unwrap();
        // type, count 2, entries (0 → air, 1 → 5), then the indices.
        let first = d[3 + 2 * 7];
        assert_eq!(first, 0x01);
    }

    #[test]
    fn flat_layers() {
        let layers = [1, 2, 2, 3];
        let s = flat(0, &layers);
        assert_eq!(s.blocks[index(4, 0, 9)], 1);
        assert_eq!(s.blocks[index(4, 3, 9)], 3);
        assert_eq!(s.blocks[index(4, 4, 9)], 0);
        assert!(flat(1, &layers).is_empty());
    }

    #[test]
    fn reads_the_short_palette() {
        // Blocks: 300 values (i16 indices); fillers and rotations empty.
        let mut d = vec![SHORT];
        d.extend_from_slice(&300i16.to_le_bytes());
        for i in 0..300u16 {
            d.extend_from_slice(&i.to_le_bytes());
            d.extend_from_slice(&(1000 + i as i32).to_le_bytes());
            d.extend_from_slice(&1i16.to_le_bytes());
        }
        for n in 0..VOLUME {
            d.extend_from_slice(&((n % 300) as u16).to_le_bytes());
        }
        d.extend_from_slice(&[EMPTY, EMPTY]);
        let s = Section::decode(&d).unwrap();
        assert_eq!(s.blocks[0], 1000);
        assert_eq!(s.blocks[299], 1299);
        assert_eq!(s.blocks[300], 1000);
        assert!(s.fillers.iter().all(|&v| v == 0));
    }
}

/// Checks the decoder on captured chunks: `AERIE_CHUNKS=<dir of *-131-*.bin>`
/// (`cargo test -p aerie-server captured -- --ignored`). Each one must
/// decode and encode back to a section that decodes the same.
#[test]
#[ignore]
fn captured() {
    use aerie_protocol::proto;
    use aerie_protocol::wire::Wire;
    let dir = std::env::var("AERIE_CHUNKS").expect("AERIE_CHUNKS");
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if !path.to_string_lossy().contains("-131-") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let (c, _) = proto::SetChunk::decode(&bytes, 0).unwrap();
        let Some(data) = c.data else { continue };
        let data: Vec<u8> = data.iter().map(|&b| b as u8).collect();
        let s = Section::decode(&data).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let again = Section::decode(&s.encode().unwrap()).unwrap();
        assert_eq!(again, s, "{path:?}");
        n += 1;
    }
    assert!(n > 0);
    eprintln!("{n} captured sections decode and re-encode");
}

#[test]
fn a_packed_section_reads_what_decoding_gives() {
    // Few kinds (half bytes), many (bytes), and more than 256 (shorts).
    for kinds in [3usize, 200, 700] {
        let mut s = Section::default();
        let mut x = 12345u32;
        for i in 0..VOLUME {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            s.blocks[i] = ((x >> 8) as usize % kinds) as i32;
            s.rotations[i] = ((x >> 3) % 4) as i32;
            s.fillers[i] = if i % 97 == 0 {
                (x >> 5) as i32 & 0xfff
            } else {
                0
            };
        }
        let data = s.encode().unwrap();
        let back = Section::decode(&data).unwrap();
        let p = PackedSection::parse(data).unwrap();
        for i in (0..VOLUME).step_by(7) {
            assert_eq!(
                p.cell(i),
                (back.blocks[i], back.fillers[i], back.rotations[i])
            );
        }
    }
    assert_eq!(PackedSection::parse(Vec::new()).unwrap().cell(5), (0, 0, 0));
}
