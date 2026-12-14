//! Local light of a section, as `SetChunk.local_light` carries it
//! (spec 37).
//!
//! Each cell holds four 4-bit channels: red, green, blue (block light)
//! and sky, in bits 0, 4, 8 and 12 of a `u16`. A section's light comes
//! from its own blocks and its column's heightmap only; neighbouring
//! sections are not looked at. The sky is full at and above the highest
//! opaque block of the column; blocks add their own colour; both spread
//! to the six neighbours inside the section, one step less per cell
//! (one more for light that leaves or enters a cutout or semitransparent
//! block), and never leave a solid block.
//!
//! Sections the official server never lit stay as the wire's single
//! zero byte. A section is lit when a block changed in it, or when the
//! column's height changed across it (`Lit`).
//!
//! Fluids give light too (lava): a cell gives the brighter of its block's
//! and its fluid's light, channel by channel (spec 38). A fluid change
//! does not light its own section again: the official server asks for
//! the light of another place (`Lit::fluid_section_changed`), so a lit
//! section keeps the fluids it was lit with until a block changes in it
//! (`Lit::fluid_changed` remembers them).

use std::collections::{BTreeSet, HashMap, VecDeque};

pub const SIZE: usize = 32;
const VOLUME: usize = SIZE * SIZE * SIZE;

/// `Opacity` values of the block registry.
pub const SOLID: u8 = 0;
pub const SEMITRANSPARENT: u8 = 1;
pub const CUTOUT: u8 = 2;
pub const TRANSPARENT: u8 = 3;

/// Sections a column holds (spec 08); light is recalculated only for
/// sections that exist.
const COLUMN_SECTIONS: i32 = 10;

/// What the light needs to know about the world.
pub trait Source {
    /// Whether the section's light was calculated (a block changed in it,
    /// or the column's height changed across it).
    fn lit(&self, cx: i32, cy: i32, cz: i32) -> bool;
    /// `Opacity` of a block id (air is transparent).
    fn opacity(&self, block: i32) -> u8;
    /// Red, green and blue a block gives off.
    fn emission(&self, block: i32) -> [u8; 3];
    /// Red, green and blue a fluid gives off.
    fn fluid_emission(&self, _fluid: i32) -> [u8; 3] {
        [0; 3]
    }
    /// The fluid of each cell of a section (index `y << 10 | z << 5 |
    /// x`) as its light was last worked out with; `None`: no fluid.
    fn fluids(&self, _cx: i32, _cy: i32, _cz: i32) -> Option<Vec<i32>> {
        None
    }
}

/// A world without light: every section is sent as unlit.
pub struct Dark;

impl Source for Dark {
    fn lit(&self, _: i32, _: i32, _: i32) -> bool {
        false
    }
    fn opacity(&self, _: i32) -> u8 {
        TRANSPARENT
    }
    fn emission(&self, _: i32) -> [u8; 3] {
        [0; 3]
    }
}

/// The sections whose light was calculated.
#[derive(Default, Debug)]
pub struct Lit {
    sections: BTreeSet<(i32, i32, i32)>,
    /// Lit sections whose fluids changed since: the fluid each changed
    /// cell had when the light was worked out (cell → fluid).
    stale: HashMap<(i32, i32, i32), HashMap<u16, i32>>,
}

impl Lit {
    pub fn contains(&self, cx: i32, cy: i32, cz: i32) -> bool {
        self.sections.contains(&(cx, cy, cz))
    }

    /// A section whose light is worked out from its blocks and fluids.
    pub fn mark(&mut self, cx: i32, cy: i32, cz: i32) {
        self.sections.insert((cx, cy, cz));
        self.stale.remove(&(cx, cy, cz));
    }

    /// Columns that left memory (spec 49): marked again when they come
    /// back.
    pub fn forget_columns(&mut self, cols: &std::collections::HashSet<(i32, i32)>) {
        self.sections.retain(|&(x, _, z)| !cols.contains(&(x, z)));
        self.stale.retain(|&(x, _, z), _| !cols.contains(&(x, z)));
    }

    /// A cell's fluid changed from `old` (cell index `y << 10 | z << 5 |
    /// x` of section `sec`). A lit section keeps the light it had: the
    /// first fluid each cell had since is remembered for it.
    pub fn fluid_changed(&mut self, sec: (i32, i32, i32), cell: u16, old: i32) {
        if self.sections.contains(&sec) {
            self.stale
                .entry(sec)
                .or_default()
                .entry(cell)
                .or_insert(old);
        }
    }

    /// The fluids a lit section's light was worked out with, where they
    /// differ from the fluids now (cell → fluid).
    pub fn stale_fluids(&self, sec: (i32, i32, i32)) -> Option<&HashMap<u16, i32>> {
        self.stale.get(&sec)
    }

    /// The fluids of section `(cx, cy, cz)` changed in a tick. The
    /// official server (0.7.7) then asks for the light of the column at
    /// `(cx, cy)` (the section's y taken as the column's z), sections
    /// `cz - 1` to `cz + 1`, and of the columns around it (their global
    /// light, not sent). `loaded` says whether that column is in memory;
    /// sections outside the column are left out.
    pub fn fluid_section_changed(&mut self, (cx, cy, cz): (i32, i32, i32), loaded: bool) {
        if !loaded {
            return;
        }
        for s in (cz - 1).max(0)..(cz + 2).min(COLUMN_SECTIONS) {
            self.mark(cx, s, cy);
        }
    }

    /// A block changed at `(x, y, z)`; the column's highest opaque block
    /// was at `old_top` and is now at `new_top` (`i32::MIN`: none). The
    /// changed section is lit again, and so are the sections between the
    /// old and the new top; when the column had no opaque block before or
    /// has none now, every section below is too.
    pub fn changed(&mut self, (x, y, z): (i32, i32, i32), old_top: i32, new_top: i32) {
        let (cx, cy, cz) = (x >> 5, y >> 5, z >> 5);
        let (mut from, mut to) = (cy, cy + 1);
        for top in [old_top, new_top] {
            if top != i32::MIN {
                from = from.min(top >> 5);
                to = to.max((top >> 5) + 1);
            }
        }
        let empty_column = old_top == i32::MIN || new_top == i32::MIN;
        let from = if empty_column { 0 } else { from.max(0) };
        for s in from..to.min(COLUMN_SECTIONS) {
            self.mark(cx, s, cz);
        }
    }
}

/// `SetChunk.local_light` of a section: its blocks (index `y << 10 | z
/// << 5 | x`), its fluids (same index; `None`: no fluid), the heightmap
/// of its column (index `z * 32 + x`, the y of the highest opaque block,
/// `i32::MIN` for none) and its y.
pub fn section_light(
    blocks: &[i32],
    fluids: Option<&[i32]>,
    heights: &[i32],
    cy: i32,
    src: &dyn Source,
) -> Vec<u8> {
    let fluids = fluids.filter(|f| f.iter().any(|&f| f != 0));
    let values = if fluids.is_none() && blocks.iter().all(|&b| b == 0) {
        flood_empty(heights, cy)
    } else {
        flood_blocks(blocks, fluids, heights, cy, src)
    };
    encode(&values)
}

/// An all-air section: the sky of the columns above the ground, spread
/// sideways from column to column, the same on every layer.
fn flood_empty(heights: &[i32], cy: i32) -> Vec<u16> {
    let floor = i64::from(cy) * 32;
    let mut col = [0u8; 1024];
    let mut queue = VecDeque::new();
    for (i, &h) in heights.iter().enumerate().take(1024) {
        if floor > i64::from(h) {
            col[i] = 15;
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let v = col[i];
        if v < 2 {
            continue;
        }
        let (x, z) = (i & 31, i >> 5);
        let mut to = |nx: usize, nz: usize| {
            let n = nz << 5 | nx;
            if col[n] < v - 1 {
                col[n] = v - 1;
                queue.push_back(n);
            }
        };
        if x > 0 {
            to(x - 1, z);
        }
        if x < 31 {
            to(x + 1, z);
        }
        if z > 0 {
            to(x, z - 1);
        }
        if z < 31 {
            to(x, z + 1);
        }
    }
    let mut out = vec![0u16; VOLUME];
    for (i, v) in out.iter_mut().enumerate() {
        *v = u16::from(col[i & 1023]) << 12;
    }
    out
}

fn flood_blocks(
    blocks: &[i32],
    fluids: Option<&[i32]>,
    heights: &[i32],
    cy: i32,
    src: &dyn Source,
) -> Vec<u16> {
    let floor = i64::from(cy) * 32;
    let mut out = vec![0u16; VOLUME];
    let mut queue = VecDeque::new();
    // Fluid ids are few: their light looked up once each.
    let mut fluid_light: HashMap<i32, [u8; 3]> = HashMap::new();
    for (i, v) in out.iter_mut().enumerate() {
        let (x, y, z) = (i & 31, i >> 10, (i >> 5) & 31);
        let sky = u16::from(floor + y as i64 >= i64::from(heights[z << 5 | x])) * 15;
        let mut light = src.emission(blocks[i]);
        // The brighter of the block's and the fluid's, channel by channel.
        if let Some(f) = fluids.map(|f| f[i]).filter(|&f| f != 0) {
            let l = *fluid_light
                .entry(f)
                .or_insert_with(|| src.fluid_emission(f));
            for c in 0..3 {
                light[c] = light[c].max(l[c]);
            }
        }
        let [r, g, b] = light;
        *v = sky << 12 | u16::from(b & 15) << 8 | u16::from(g & 15) << 4 | u16::from(r & 15);
        if *v != 0 {
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let from = src.opacity(blocks[i]);
        if from == SOLID {
            continue;
        }
        let v = out[i];
        let ch = [v & 15, v >> 4 & 15, v >> 8 & 15, v >> 12];
        if ch.iter().all(|&c| c < 2) {
            continue;
        }
        let lose = 1 + i16::from(from == SEMITRANSPARENT || from == CUTOUT);
        let (x, y, z) = (i & 31, i >> 10, (i >> 5) & 31);
        let mut next = [None; 6];
        if x > 0 {
            next[0] = Some(i - 1);
        }
        if x < 31 {
            next[1] = Some(i + 1);
        }
        if z > 0 {
            next[2] = Some(i - 32);
        }
        if z < 31 {
            next[3] = Some(i + 32);
        }
        if y > 0 {
            next[4] = Some(i - 1024);
        }
        if y < 31 {
            next[5] = Some(i + 1024);
        }
        for n in next.into_iter().flatten() {
            let lose = lose + i16::from(src.opacity(blocks[n]) == CUTOUT);
            let give = ch.map(|c| c as i16 - lose);
            if give.iter().all(|&c| c < 1) {
                continue;
            }
            let old = out[n];
            let mut new = old;
            for (k, &c) in give.iter().enumerate() {
                let at = k * 4;
                if c > (old >> at & 15) as i16 {
                    new = new & !(15 << at) | (c as u16) << at;
                }
            }
            if new != old {
                out[n] = new;
                if give.iter().any(|&c| c > 1) {
                    queue.push_back(n);
                }
            }
        }
    }
    out
}

/// The wire form: one zero byte when nothing is lit; otherwise a one,
/// then a tree. A node is a mask byte (bit `i`: child `i` is a node) and
/// eight children, each a node or a `u16` value; a child holds a range of
/// the index, a third of its bits at a time, and a range with one value
/// is written as that value. The root is always a node.
pub fn encode(values: &[u16]) -> Vec<u8> {
    if values.iter().all(|&v| v == 0) {
        return vec![0];
    }
    let mut out = vec![1];
    node(values, 0, 12, &mut out);
    out
}

fn node(values: &[u16], base: usize, shift: u32, out: &mut Vec<u8>) {
    let mask_at = out.len();
    out.push(0);
    for i in 0..8usize {
        let at = base | i << shift;
        let range = &values[at..at + (1 << shift)];
        if range.iter().all(|&v| v == range[0]) {
            out.extend_from_slice(&range[0].to_le_bytes());
        } else {
            out[mask_at] |= 1 << i;
            node(values, at, shift - 3, out);
        }
    }
}

/// The values of a wire form (for tests and tools): `None` when unlit.
pub fn decode(bytes: &[u8]) -> Option<Vec<u16>> {
    if bytes.first().copied().unwrap_or(0) == 0 {
        return None;
    }
    let mut values = vec![0u16; VOLUME];
    let mut p = 1;
    read_node(bytes, &mut p, 0, 12, &mut values);
    assert_eq!(p, bytes.len(), "bytes after the light tree");
    Some(values)
}

fn read_node(bytes: &[u8], p: &mut usize, base: usize, shift: u32, values: &mut [u16]) {
    let mask = bytes[*p];
    *p += 1;
    for i in 0..8usize {
        let at = base | i << shift;
        if mask >> i & 1 == 1 {
            read_node(bytes, p, at, shift - 3, values);
        } else {
            let v = u16::from_le_bytes([bytes[*p], bytes[*p + 1]]);
            *p += 2;
            values[at..at + (1 << shift)].fill(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test;
    impl Source for Test {
        fn lit(&self, _: i32, _: i32, _: i32) -> bool {
            true
        }
        fn opacity(&self, b: i32) -> u8 {
            match b {
                0 => TRANSPARENT,
                2 => CUTOUT,
                3 => TRANSPARENT,
                _ => SOLID,
            }
        }
        fn emission(&self, b: i32) -> [u8; 3] {
            if b == 3 { [11, 10, 9] } else { [0; 3] }
        }
        fn fluid_emission(&self, f: i32) -> [u8; 3] {
            if f == LAVA { [15, 6, 0] } else { [0; 3] }
        }
    }

    const LAVA: i32 = 5;

    fn idx(x: usize, y: usize, z: usize) -> usize {
        y << 10 | z << 5 | x
    }

    #[test]
    fn nothing_lit_is_one_zero_byte() {
        assert_eq!(encode(&vec![0; VOLUME]), vec![0]);
        assert!(decode(&[0]).is_none());
    }

    #[test]
    fn uniform_light_is_a_root_of_leaves() {
        let b = encode(&vec![0xf000; VOLUME]);
        assert_eq!(b.len(), 1 + 1 + 16);
        assert_eq!(decode(&b).unwrap(), vec![0xf000; VOLUME]);
    }

    #[test]
    fn tree_round_trips() {
        let mut v = vec![0u16; VOLUME];
        v[idx(3, 4, 5)] = 0x1234;
        v[idx(31, 31, 31)] = 7;
        v[idx(0, 0, 0)] = 0xf000;
        assert_eq!(decode(&encode(&v)).unwrap(), v);
    }

    #[test]
    fn open_sky_and_a_floor() {
        // Ground at y = 10 of section 0: stone up to 10.
        let mut blocks = vec![0; VOLUME];
        for z in 0..32 {
            for x in 0..32 {
                for y in 0..=10 {
                    blocks[idx(x, y, z)] = 1;
                }
            }
        }
        let heights = vec![10; 1024];
        let v = decode(&section_light(&blocks, None, &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(5, 10, 5)] >> 12, 15);
        assert_eq!(v[idx(5, 9, 5)] >> 12, 0);
        assert_eq!(v[idx(5, 20, 5)] >> 12, 15);
    }

    #[test]
    fn torch_spreads_and_solid_blocks_it() {
        let mut blocks = vec![0; VOLUME];
        blocks[idx(10, 10, 10)] = 3;
        blocks[idx(12, 10, 10)] = 1;
        let heights = vec![i32::MAX; 1024];
        let v = decode(&section_light(&blocks, None, &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(10, 10, 10)] & 0xfff, 9 << 8 | 10 << 4 | 11);
        assert_eq!(v[idx(11, 10, 10)] & 15, 10);
        // The stone takes light but gives none on.
        assert_eq!(v[idx(12, 10, 10)] & 15, 9);
        // Around it: 3 + 1 + 1 steps from the torch.
        assert_eq!(v[idx(13, 10, 10)] & 15, 11 - 5);
        assert_eq!(v[idx(13, 10, 13)] & 15, 11 - 6);
    }

    #[test]
    fn cutout_costs_one_more_each_way() {
        let mut blocks = vec![0; VOLUME];
        blocks[idx(10, 10, 10)] = 3;
        blocks[idx(11, 10, 10)] = 2;
        let heights = vec![i32::MAX; 1024];
        let v = decode(&section_light(&blocks, None, &heights, 0, &Test)).unwrap();
        // Into the leaf: 11 - 1 - 1; out of it: 9 - 2.
        assert_eq!(v[idx(11, 10, 10)] & 15, 9);
        assert_eq!(v[idx(12, 10, 10)] & 15, 7);
    }

    #[test]
    fn empty_section_spreads_sideways() {
        let mut heights = vec![i32::MIN; 1024];
        for z in 0..32 {
            for x in 16..32 {
                heights[z << 5 | x] = 1000;
            }
        }
        let v = decode(&section_light(&vec![0; VOLUME], None, &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(0, 7, 0)] >> 12, 15);
        assert_eq!(v[idx(15, 7, 31)] >> 12, 15);
        assert_eq!(v[idx(16, 7, 0)] >> 12, 14);
        assert_eq!(v[idx(16, 0, 0)] >> 12, 14);
        assert_eq!(v[idx(29, 7, 0)] >> 12, 1);
        assert_eq!(v[idx(30, 7, 0)] >> 12, 0);
    }

    #[test]
    fn a_fluid_lights_its_cell_and_spreads() {
        // An all-air section with lava in it is flooded like one with
        // blocks (no sky: the column's top is far above).
        let blocks = vec![0; VOLUME];
        let mut fluids = vec![0; VOLUME];
        fluids[idx(10, 10, 10)] = LAVA;
        let heights = vec![i32::MAX; 1024];
        let v = decode(&section_light(&blocks, Some(&fluids), &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(10, 10, 10)], 6 << 4 | 15);
        assert_eq!(v[idx(11, 10, 10)], 5 << 4 | 14);
        assert_eq!(v[idx(10, 13, 10)], 3 << 4 | 12);
        assert_eq!(v[idx(10, 10, 25)] & 15, 0);
        // Water (no light) leaves the section as it was.
        let mut water = vec![0; VOLUME];
        water[idx(10, 10, 10)] = 1;
        assert_eq!(
            section_light(&blocks, Some(&water), &heights, 0, &Test),
            section_light(&blocks, None, &heights, 0, &Test)
        );
    }

    #[test]
    fn a_cell_gives_the_brighter_of_its_block_and_fluid() {
        // A torch (11, 10, 9) with lava (15, 6, 0) in its cell.
        let mut blocks = vec![0; VOLUME];
        blocks[idx(10, 10, 10)] = 3;
        let mut fluids = vec![0; VOLUME];
        fluids[idx(10, 10, 10)] = LAVA;
        let heights = vec![i32::MAX; 1024];
        let v = decode(&section_light(&blocks, Some(&fluids), &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(10, 10, 10)], 9 << 8 | 10 << 4 | 15);
        // Lava in stone: the stone takes it, gives none on.
        let mut blocks = vec![0; VOLUME];
        blocks[idx(10, 10, 10)] = 1;
        let v = decode(&section_light(&blocks, Some(&fluids), &heights, 0, &Test)).unwrap();
        assert_eq!(v[idx(10, 10, 10)] & 15, 15);
        assert_eq!(v[idx(11, 10, 10)], 0);
    }

    #[test]
    fn a_lit_section_remembers_the_fluids_it_was_lit_with() {
        let mut l = Lit::default();
        let sec = (3, 6, 253);
        // Not lit: nothing to remember.
        l.fluid_changed(sec, 7, 0);
        assert!(l.stale_fluids(sec).is_none());
        l.mark(3, 6, 253);
        l.fluid_changed(sec, 7, 0);
        l.fluid_changed(sec, 7, LAVA);
        l.fluid_changed(sec, 8, LAVA);
        let s = l.stale_fluids(sec).unwrap();
        assert_eq!((s[&7], s[&8]), (0, LAVA));
        // Lit again (a block changed): the fluids now count.
        l.changed((3 * 32, 6 * 32 + 1, 253 * 32), 300, 300);
        assert!(l.stale_fluids(sec).is_none());
        l.fluid_changed(sec, 7, LAVA);
        l.forget_columns(&std::collections::HashSet::from([(3, 253)]));
        assert!(l.stale_fluids(sec).is_none());
        assert!(!l.contains(3, 6, 253));
    }

    #[test]
    fn a_fluid_change_lights_the_mixed_up_place() {
        // Fluids changed in section (5, 6, 3): the column (5, 6), sections
        // 2 to 4.
        let mut l = Lit::default();
        l.fluid_section_changed((5, 6, 3), true);
        let got: Vec<(i32, i32, i32)> = l.sections.iter().copied().collect();
        assert_eq!(got, [(5, 2, 6), (5, 3, 6), (5, 4, 6)]);
        // Section 0: sections 0 and 1 (no section -1).
        let mut l = Lit::default();
        l.fluid_section_changed((5, 2, 0), true);
        let got: Vec<(i32, i32, i32)> = l.sections.iter().copied().collect();
        assert_eq!(got, [(5, 0, 2), (5, 1, 2)]);
        // Far from z 0 the column has no such sections: nothing is lit,
        // not even the section itself.
        let mut l = Lit::default();
        l.fluid_section_changed((262, 6, 253), true);
        assert!(l.sections.is_empty());
        // A column not in memory is left alone.
        l.fluid_section_changed((5, 6, 3), false);
        assert!(l.sections.is_empty());
    }

    #[test]
    fn invalidation_ranges() {
        let mut l = Lit::default();
        // A block at y 100 (section 3) while the top stays at 40.
        l.changed((5, 100, 5), 40, 100);
        let got: Vec<i32> = (0..10).filter(|&s| l.contains(0, s, 0)).collect();
        assert_eq!(got, [1, 2, 3]);
        let mut l = Lit::default();
        // The first block of a column: everything below is lit again.
        l.changed((5, 100, 5), i32::MIN, 100);
        let got: Vec<i32> = (0..10).filter(|&s| l.contains(0, s, 0)).collect();
        assert_eq!(got, [0, 1, 2, 3]);
        let mut l = Lit::default();
        l.changed((5, 60, 5), 100, 100);
        let got: Vec<i32> = (0..10).filter(|&s| l.contains(0, s, 0)).collect();
        assert_eq!(got, [1, 2, 3]);
    }

    /// The light of every section a capture of the official server holds
    /// must be what `section_light` makes of its blocks, fluids and
    /// heights.
    /// `AERIE_LIGHT_CAPTURE=DIR cargo test -p aerie-server official_light
    /// -- --ignored --nocapture` (a probe capture).
    #[test]
    #[ignore]
    fn official_light() {
        use aerie_protocol::proto;
        use aerie_protocol::wire::Wire;
        use std::collections::HashMap;
        let Ok(dir) = std::env::var("AERIE_LIGHT_CAPTURE") else {
            return;
        };
        let dir = std::path::Path::new(&dir);
        let index = std::fs::read_to_string(dir.join("index.tsv")).unwrap();
        struct Reg(Vec<(u8, [u8; 3])>, HashMap<i32, [u8; 3]>);
        impl Source for Reg {
            fn lit(&self, _: i32, _: i32, _: i32) -> bool {
                true
            }
            fn opacity(&self, b: i32) -> u8 {
                self.0.get(b as usize).map_or(TRANSPARENT, |r| r.0)
            }
            fn emission(&self, b: i32) -> [u8; 3] {
                self.0.get(b as usize).map_or([0; 3], |r| r.1)
            }
            fn fluid_emission(&self, f: i32) -> [u8; 3] {
                self.1.get(&f).copied().unwrap_or([0; 3])
            }
        }
        let mut reg = Reg(vec![(TRANSPARENT, [0; 3]); 1], HashMap::new());
        let mut heights: HashMap<(i32, i32), Vec<i32>> = HashMap::new();
        let mut chunks: HashMap<(i32, i32, i32), (Vec<u8>, Vec<u8>)> = HashMap::new();
        // Each section's fluids as its `SetFluids` carried them.
        let mut fluids: HashMap<(i32, i32, i32), Vec<i32>> = HashMap::new();
        for line in index.lines() {
            let mut f = line.split('\t');
            let (Some(seq), Some(id), Some(name)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let id: u32 = id.parse().unwrap();
            if ![40, 83, 131, 136, 138].contains(&id) {
                continue;
            }
            let path = dir.join(format!("{:0>4}-{id}-{name}.bin", seq));
            let bytes = std::fs::read(&path).unwrap();
            match id {
                40 => {
                    let (m, _) = proto::UpdateBlockTypes::decode(&bytes, 0).unwrap();
                    for (i, b) in m.block_types.into_iter().flatten() {
                        let i = i as usize;
                        if reg.0.len() <= i {
                            reg.0.resize(i + 1, (TRANSPARENT, [0; 3]));
                        }
                        let l = b
                            .light
                            .as_ref()
                            .map_or([0; 3], |l| [l.red as u8, l.green as u8, l.blue as u8]);
                        reg.0[i] = (b.opacity.0 as u8, l);
                    }
                }
                83 => {
                    let (m, _) = proto::UpdateFluids::decode(&bytes, 0).unwrap();
                    for (i, f) in m.fluids.into_iter().flatten() {
                        let l = f
                            .light
                            .as_ref()
                            .map_or([0; 3], |l| [l.red as u8, l.green as u8, l.blue as u8]);
                        reg.1.insert(i, l);
                    }
                }
                136 => {
                    let (f, _) = proto::SetFluids::decode(&bytes, 0).unwrap();
                    let data: Vec<u8> = f
                        .data
                        .unwrap_or_default()
                        .iter()
                        .map(|&b| b as u8)
                        .collect();
                    match crate::chunk::fluid_cells(&data) {
                        Some((ids, _)) => fluids.insert((f.x, f.y, f.z), ids),
                        None => fluids.remove(&(f.x, f.y, f.z)),
                    };
                }
                138 => {
                    let (c, _) = proto::SetColumn::decode(&bytes, 0).unwrap();
                    heights.insert((c.x, c.z), c.heightmap);
                }
                _ => {
                    let (c, _) = proto::SetChunk::decode(&bytes, 0).unwrap();
                    let light: Vec<u8> = c
                        .local_light
                        .unwrap_or_default()
                        .iter()
                        .map(|&b| b as u8)
                        .collect();
                    let data: Vec<u8> = c
                        .data
                        .unwrap_or_default()
                        .iter()
                        .map(|&b| b as u8)
                        .collect();
                    chunks.insert((c.x, c.y, c.z), (light, data));
                }
            }
        }
        let (mut same, mut diff, mut skipped) = (0, 0, 0);
        for ((x, y, z), (light, data)) in &chunks {
            if light.first().copied().unwrap_or(0) == 0 {
                skipped += 1;
                continue;
            }
            let blocks = if data.is_empty() {
                vec![0; VOLUME]
            } else {
                crate::chunk::Section::decode(data).unwrap().blocks
            };
            let Some(h) = heights.get(&(*x, *z)) else {
                skipped += 1;
                continue;
            };
            let f = fluids.get(&(*x, *y, *z)).map(Vec::as_slice);
            let mine = section_light(&blocks, f, h, *y, &reg);
            if &mine == light {
                same += 1;
            } else {
                diff += 1;
                if diff <= 20 {
                    let a = decode(light).unwrap();
                    let b = decode(&mine);
                    let n = b
                        .as_ref()
                        .map_or(VOLUME, |b| (0..VOLUME).filter(|&i| a[i] != b[i]).count());
                    let first = b.as_ref().and_then(|b| (0..VOLUME).find(|&i| a[i] != b[i]));
                    println!(
                        "section {x} {y} {z}: {n} cells differ, first {first:?} official {:?} mine {:?}",
                        first.map(|i| a[i]),
                        first.and_then(|i| b.as_ref().map(|b| b[i]))
                    );
                }
            }
        }
        println!("official light: {same} same, {diff} different, {skipped} not compared");
        assert_eq!(diff, 0);
    }
}
