//! The light of a section's cells, worked out on the client (the official
//! server sends none for terrain it has not changed, spec 38): sky light 15
//! from the top of each column down to its highest opaque block, block light
//! from blocks that give it, both spread cell to cell as spec 38 says. It is
//! worked out over the section and a margin around it, so light comes in
//! from the neighbours.
//!
//! A cell's light is a `u16` of four 4-bit channels: red, green, blue
//! (block light) and sky, as on the wire.

use std::collections::{HashMap, VecDeque};

use crate::blocks::BlockInfo;
use crate::world::SIZE;

/// How far around the section light is worked out, in cells.
pub const MARGIN: i32 = 8;
const N: i32 = SIZE + 2 * MARGIN;

/// `Opacity` values.
pub const SOLID: u8 = 0;
pub const SEMITRANSPARENT: u8 = 1;
pub const CUTOUT: u8 = 2;
pub const TRANSPARENT: u8 = 3;

/// Each block id's opacity and light, looked up by index.
pub struct Table {
    opacity: Vec<u8>,
    light: Vec<u16>,
}

impl Table {
    pub fn new(info: &HashMap<u16, BlockInfo>) -> Self {
        let len = info.keys().copied().max().map_or(1, |m| m as usize + 1);
        let mut opacity = vec![TRANSPARENT; len];
        let mut light = vec![0u16; len];
        for (id, bi) in info {
            opacity[*id as usize] = bi.opacity;
            let [r, g, b] = bi.light.map(|c| c.min(15) as u16);
            light[*id as usize] = r | g << 4 | b << 8;
        }
        Self { opacity, light }
    }

    /// An unknown id lets light through and gives none.
    pub fn opacity(&self, id: u16) -> u8 {
        self.opacity
            .get(id as usize)
            .copied()
            .unwrap_or(TRANSPARENT)
    }

    fn light(&self, id: u16) -> u16 {
        self.light.get(id as usize).copied().unwrap_or(0)
    }
}

/// The light of the cells from `-MARGIN` to `SIZE + MARGIN` each way.
pub struct Light {
    cells: Vec<u16>,
}

/// A cell of the box that is not loaded.
pub const MISSING: u32 = u32::MAX;

/// Where cell (x, y, z) of the box is in its arrays: x fastest, then z,
/// then y.
pub fn at(x: i32, y: i32, z: i32) -> usize {
    ((y + MARGIN) * N * N + (z + MARGIN) * N + (x + MARGIN)) as usize
}

fn inside(x: i32, y: i32, z: i32) -> bool {
    let r = -MARGIN..SIZE + MARGIN;
    r.contains(&x) && r.contains(&y) && r.contains(&z)
}

fn channel(v: u16, c: u32) -> i32 {
    ((v >> (c * 4)) & 15) as i32
}

/// Each of the red, green and blue channels at the brighter of the two.
fn brighter(a: u16, b: u16) -> u16 {
    (0..3).fold(0, |v, c| {
        v | (channel(a, c).max(channel(b, c)) as u16) << (c * 4)
    })
}

impl Light {
    /// Full sky and no block light everywhere (lighting off).
    pub fn full() -> Self {
        Self { cells: Vec::new() }
    }

    /// Light at section-local `(x, y, z)`; outside the worked-out box, full
    /// sky and no block light.
    pub fn get(&self, x: i32, y: i32, z: i32) -> u16 {
        if inside(x, y, z) && !self.cells.is_empty() {
            self.cells[at(x, y, z)]
        } else {
            15 << 12
        }
    }

    /// As vertex light: block red, green, blue and sky, 0..=255.
    pub fn vertex(&self, x: i32, y: i32, z: i32) -> [u8; 4] {
        let v = self.get(x, y, z);
        std::array::from_fn(|c| (channel(v, c as u32) * 17) as u8)
    }

    /// Works the light out. `block` gives the block at section-local
    /// coordinates (`None` where not loaded); `top` the highest opaque
    /// block of a column at section-local `(x, z)`, in section-local y
    /// (`None`: none, the column is open all the way down); `given` the
    /// block light something else gives a cell (a fluid's), packed as a
    /// cell's red, green and blue.
    pub fn work_out(
        t: &Table,
        block: &dyn Fn(i32, i32, i32) -> Option<u16>,
        top: &dyn Fn(i32, i32) -> Option<i32>,
        given: &dyn Fn(i32, i32, i32) -> u16,
    ) -> Self {
        let n = (N * N * N) as usize;
        let mut ids = vec![MISSING; n];
        let mut lit = vec![0u16; n];
        for y in -MARGIN..SIZE + MARGIN {
            for z in -MARGIN..SIZE + MARGIN {
                for x in -MARGIN..SIZE + MARGIN {
                    let i = at(x, y, z);
                    ids[i] = block(x, y, z).map_or(MISSING, u32::from);
                    lit[i] = given(x, y, z);
                }
            }
        }
        Self::work_out_boxed(t, &ids, top, &lit)
    }

    /// `work_out` with the box's ids (`MISSING` where not loaded) and the
    /// light others give each cell already laid out as [`at`] orders them.
    pub fn work_out_boxed(
        t: &Table,
        ids: &[u32],
        top: &dyn Fn(i32, i32) -> Option<i32>,
        given: &[u16],
    ) -> Self {
        let n = (N * N * N) as usize;
        let mut cells = vec![0u16; n];
        let mut opacity = vec![TRANSPARENT; n];
        let mut queue = VecDeque::new();
        // Column tops (i32::MIN: open all the way down).
        let tops: Vec<i32> = (0..N * N)
            .map(|i| top(i % N - MARGIN, i / N - MARGIN).unwrap_or(i32::MIN))
            .collect();
        let top_at = |x: i32, z: i32| -> i32 {
            if (-MARGIN..SIZE + MARGIN).contains(&x) && (-MARGIN..SIZE + MARGIN).contains(&z) {
                tops[((z + MARGIN) * N + (x + MARGIN)) as usize]
            } else {
                i32::MIN
            }
        };
        for z in -MARGIN..SIZE + MARGIN {
            for x in -MARGIN..SIZE + MARGIN {
                let h = top_at(x, z);
                // The highest top beside the column: sky cells below it
                // can light their way sideways.
                let side = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .map(|(dx, dz)| top_at(x + dx, z + dz))
                    .max()
                    .unwrap_or(i32::MIN);
                for y in -MARGIN..SIZE + MARGIN {
                    let i = at(x, y, z);
                    // Not loaded: counts as solid, like the mesher's view.
                    let (o, mut v) = match ids[i] {
                        MISSING => (SOLID, 0),
                        id => {
                            let id = id as u16;
                            let g = given[i];
                            let own = t.light(id);
                            (t.opacity(id), if g == 0 { own } else { brighter(own, g) })
                        }
                    };
                    opacity[i] = o;
                    let sky = y >= h;
                    if sky {
                        v |= 15 << 12;
                    }
                    cells[i] = v;
                    // A full-sky cell only lights others at the bottom of
                    // its column's sky or beside a taller column: elsewhere
                    // every neighbour is full sky too.
                    let spreads = if v & 0x0fff != 0 {
                        true
                    } else {
                        sky && (y == h || y < side)
                    };
                    if spreads && o != SOLID {
                        queue.push_back((x, y, z));
                    }
                }
            }
        }
        const DIRS: [[i32; 3]; 6] = [
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ];
        while let Some((x, y, z)) = queue.pop_front() {
            let i = at(x, y, z);
            let v = cells[i];
            let give = opacity[i];
            if give == SOLID {
                continue;
            }
            let loss = 1 + (give == CUTOUT || give == SEMITRANSPARENT) as i32;
            for d in DIRS {
                let (nx, ny, nz) = (x + d[0], y + d[1], z + d[2]);
                if !inside(nx, ny, nz) {
                    continue;
                }
                let j = at(nx, ny, nz);
                let take = opacity[j];
                let loss = loss + (take == CUTOUT) as i32;
                let mut w = cells[j];
                let mut raised = false;
                for c in 0..4 {
                    let s = channel(v, c);
                    if s < 2 {
                        continue;
                    }
                    let nv = s - loss;
                    if nv > channel(w, c) {
                        w = (w & !(15 << (c * 4))) | ((nv as u16) << (c * 4));
                        raised = true;
                    }
                }
                if raised {
                    cells[j] = w;
                    if take != SOLID {
                        queue.push_back((nx, ny, nz));
                    }
                }
            }
        }
        Self { cells }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::Kind;

    fn info() -> HashMap<u16, BlockInfo> {
        let mut m = HashMap::new();
        let mut stone = BlockInfo::air();
        stone.kind = Kind::Solid;
        stone.opacity = SOLID;
        m.insert(1, stone);
        let mut torch = BlockInfo::air();
        torch.kind = Kind::Model;
        torch.opacity = TRANSPARENT;
        torch.light = [14, 10, 4];
        m.insert(2, torch);
        m
    }

    #[test]
    fn open_sky_is_full() {
        let l = Light::work_out(
            &Table::new(&info()),
            &|_, _, _| Some(0),
            &|_, _| None,
            &|_, _, _| 0,
        );
        assert_eq!(l.get(5, 5, 5) >> 12, 15);
    }

    #[test]
    fn a_roof_shades_by_distance_from_the_edge() {
        // Stone at y 20 over x < 10 (everything else air): under it the sky
        // light falls one per cell away from the open side.
        let roof = |x: i32, y: i32, _z: i32| Some(if y == 20 && x < 10 { 1 } else { 0 });
        let top = |x: i32, _z: i32| if x < 10 { Some(20) } else { None };
        let l = Light::work_out(&Table::new(&info()), &roof, &top, &|_, _, _| 0);
        assert_eq!(l.get(10, 10, 5) >> 12, 15);
        assert_eq!(l.get(9, 10, 5) >> 12, 14);
        assert_eq!(l.get(5, 10, 5) >> 12, 10);
        // On the roof: full.
        assert_eq!(l.get(5, 21, 5) >> 12, 15);
    }

    #[test]
    fn a_lava_cell_lights_around_it() {
        // Air everywhere, a roof high up; the cell at (16, 16, 16) holds a
        // fluid giving red 15, green 6.
        let world = |_x: i32, y: i32, _z: i32| Some((y > 30) as u16);
        let top = |_x: i32, _z: i32| Some(40);
        let lava = |x: i32, y: i32, z: i32| {
            if (x, y, z) == (16, 16, 16) {
                15 | 6 << 4
            } else {
                0
            }
        };
        let l = Light::work_out(&Table::new(&info()), &world, &top, &lava);
        let v = l.get(16, 16, 16);
        assert_eq!((v & 15, (v >> 4) & 15), (15, 6));
        let v = l.get(19, 16, 16);
        assert_eq!((v & 15, (v >> 4) & 15), (12, 3));
    }

    #[test]
    fn a_torch_lights_around_it() {
        let world = |x: i32, y: i32, z: i32| {
            Some(if (x, y, z) == (16, 16, 16) {
                2
            } else {
                1 * (y > 30) as u16
            })
        };
        let top = |_x: i32, _z: i32| Some(40);
        let l = Light::work_out(&Table::new(&info()), &world, &top, &|_, _, _| 0);
        let v = l.get(16, 16, 16);
        assert_eq!((v & 15, (v >> 4) & 15, (v >> 8) & 15), (14, 10, 4));
        let v = l.get(18, 16, 16);
        assert_eq!((v & 15, (v >> 4) & 15, (v >> 8) & 15), (12, 8, 2));
        assert_eq!(l.get(16, 16, 16) >> 12, 0);
    }
}
