//! The fluid faces of a section: their own run of indices, drawn after
//! everything else with blending.
//!
//! A fluid cell shows its top unless more fluid lies on it (then it is full),
//! a side where the neighbour is neither solid nor fluid as high, and its
//! bottom over air. Tops of one height, fluid and colour on a layer are
//! merged into rectangles. Texture coordinates are not atlas coordinates:
//! each is `tile * FLUID_TILE + local`, the tile's place in the atlas and
//! the position on the face in blocks, which the fluid shader wraps inside
//! the tile, so a merged top repeats its texture once per block.

use super::*;
use crate::fluids::FluidTable;

/// The spacing of tiles in a fluid vertex's texture coordinates (more than
/// the 32 blocks a merged face can span).
pub const FLUID_TILE: f32 = 64.0;

/// How much a fluid face covers, times the texture's own alpha (water's
/// texture is mostly opaque already).
const FLUID_ALPHA: u8 = 255;

impl Snapshot {
    /// The fluid at section-local coordinates, inside or just past the
    /// section, and its level.
    pub(super) fn fluid_at(&self, x: i32, y: i32, z: i32) -> Option<(u16, u8)> {
        let d = |v: i32| v.div_euclid(SIZE) + 1;
        let f = self.fluids[(d(x) + 3 * d(y) + 9 * d(z)) as usize].as_ref()?;
        Some(f.at(index(
            x.rem_euclid(SIZE),
            y.rem_euclid(SIZE),
            z.rem_euclid(SIZE),
        )))
    }

    /// A fluid that is drawn, at section-local coordinates.
    fn drawn_fluid(&self, t: &FluidTable, x: i32, y: i32, z: i32) -> Option<(u16, u8)> {
        self.fluid_at(x, y, z)
            .filter(|(id, _)| *id != 0 && t.kinds.get(id).is_some_and(|f| f.drawn))
    }

    /// How high the fluid in a cell reaches (0 without one).
    fn fluid_height(&self, t: &FluidTable, x: i32, y: i32, z: i32) -> f32 {
        let Some((id, level)) = self.drawn_fluid(t, x, y, z) else {
            return 0.0;
        };
        t.height(id, level, self.drawn_fluid(t, x, y + 1, z).is_some())
    }

    /// Adds the section's fluid faces to `b`.
    pub(super) fn fluids(
        &self,
        b: &mut Builder,
        t: &FluidTable,
        kind: &impl Fn(Option<u16>) -> Option<Kind>,
        light: &super::light::Light,
    ) {
        if self.fluids[13].is_none() {
            return;
        }
        let o = [self.key.0 * SIZE, self.key.1 * SIZE, self.key.2 * SIZE];
        // Hidden behind: a solid cube, or what is not loaded.
        let walled =
            |x: i32, y: i32, z: i32| matches!(kind(self.block(x, y, z)), None | Some(Kind::Solid));
        // Per layer, the top each column shows: fluid, height in eighths and
        // colour, packed (0: none).
        let mut tops = vec![0u64; (SIZE * SIZE) as usize];
        for y in 0..SIZE {
            let mut any = false;
            for z in 0..SIZE {
                for x in 0..SIZE {
                    let Some((id, level)) = self.drawn_fluid(t, x, y, z) else {
                        continue;
                    };
                    if kind(self.block(x, y, z)) == Some(Kind::Solid) {
                        continue;
                    }
                    let f = &t.kinds[&id];
                    let env = self.envs.as_ref().map_or(0, |e| e.at(x, y, z));
                    let tint = t.tint(f, env);
                    let above = self.drawn_fluid(t, x, y + 1, z).is_some();
                    let h = t.height(id, level, above);
                    let w = [o[0] + x, o[1] + y, o[2] + z];
                    // The fluid cell's own light, for all its faces.
                    let cell = light.get(x, y, z);
                    // A fluid that gives light is full bright (lava's
                    // shading mode), which also marks it for the bloom.
                    let lv = if f.glows {
                        crate::mesh::FULL_BRIGHT
                    } else {
                        light.vertex(x, y, z)
                    };
                    if !above {
                        let eighths = (h * 8.0).round() as u64;
                        let rgb = (tint[0] as u64) << 16 | (tint[1] as u64) << 8 | tint[2] as u64;
                        tops[(z * SIZE + x) as usize] =
                            id as u64 | eighths << 16 | rgb << 24 | (cell as u64) << 48;
                        any = true;
                    }
                    if self.drawn_fluid(t, x, y - 1, z).is_none() && !walled(x, y - 1, z) {
                        let q = &QUADS[3];
                        let pos = corners(q, w, 0.0, 1.0);
                        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
                        b.fluid_quad(pos, uv, f.tiles[3], tint, 0.5, lv);
                    }
                    for face in [0, 1, 4, 5] {
                        let q = &QUADS[face];
                        let (nx, nz) = (x + q.n[0], z + q.n[2]);
                        if walled(nx, y, nz) {
                            continue;
                        }
                        let low = self.fluid_height(t, nx, y, nz);
                        if low >= h {
                            continue;
                        }
                        let pos = corners(q, w, low, h);
                        // Down the texture from its top, as high as the face is.
                        let uv = [
                            [0.0, 1.0 - low],
                            [1.0, 1.0 - low],
                            [1.0, 1.0 - h],
                            [0.0, 1.0 - h],
                        ];
                        let n = Vec3::new(q.n[0] as f32, 0.0, q.n[2] as f32);
                        b.fluid_quad(pos, uv, f.tiles[face], tint, shade_of(n), lv);
                    }
                }
            }
            if any {
                merge_tops(b, t, &mut tops, [o[0], o[1] + y, o[2]]);
            }
        }
    }
}

/// The four corners of a side or bottom face of cell `w`, its height
/// running from `low` to `high` (counter-clockwise from the front).
fn corners(q: &Face, w: [i32; 3], low: f32, high: f32) -> [[f32; 3]; 4] {
    let mut pos = [[0.0f32; 3]; 4];
    for (k, (cu, cv)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
        pos[k] = std::array::from_fn(|a| {
            let flat = (w[a] + q.origin[a] + q.u[a] * cu) as f32;
            if q.v[a] != 0 && q.v[1] != 0 {
                // A side: the vertical edge spans `low..high`.
                flat + if cv == 0 { low } else { high }
            } else {
                flat + (q.v[a] * cv) as f32
            }
        });
    }
    pos
}

/// Merges a layer's tops into rectangles of one fluid, height and colour
/// and adds them; clears `tops`. `at` is the layer's world corner.
fn merge_tops(b: &mut Builder, t: &FluidTable, tops: &mut [u64], at: [i32; 3]) {
    let n = SIZE as usize;
    for z in 0..n {
        let mut x = 0;
        while x < n {
            let k = tops[z * n + x];
            if k == 0 {
                x += 1;
                continue;
            }
            let mut wide = 1;
            while x + wide < n && tops[z * n + x + wide] == k {
                wide += 1;
            }
            let mut deep = 1;
            'grow: while z + deep < n {
                for i in 0..wide {
                    if tops[(z + deep) * n + x + i] != k {
                        break 'grow;
                    }
                }
                deep += 1;
            }
            for dz in 0..deep {
                tops[(z + dz) * n + x..(z + dz) * n + x + wide].fill(0);
            }
            let id = (k & 0xffff) as u16;
            let h = ((k >> 16) & 0xff) as f32 / 8.0;
            let tint = [(k >> 40) as u8, (k >> 32) as u8, (k >> 24) as u8];
            let cell = (k >> 48) as u16;
            let lv: [u8; 4] = std::array::from_fn(|c| (((cell >> (c * 4)) & 15) * 17) as u8);
            let (x0, x1) = (x as f32, (x + wide) as f32);
            let (z0, z1) = (z as f32, (z + deep) as f32);
            let y = at[1] as f32 + h;
            let (wx, wz) = (at[0] as f32, at[2] as f32);
            // Seen from above, counter-clockwise: +X along u, -Z along v.
            let pos = [
                [wx + x0, y, wz + z1],
                [wx + x1, y, wz + z1],
                [wx + x1, y, wz + z0],
                [wx + x0, y, wz + z0],
            ];
            let uv = [[x0, z1], [x1, z1], [x1, z0], [x0, z0]];
            if let Some(f) = t.kinds.get(&id) {
                let lv = if f.glows {
                    crate::mesh::FULL_BRIGHT
                } else {
                    lv
                };
                b.fluid_quad(pos, uv, f.tiles[2], tint, 1.0, lv);
            }
            x += wide;
        }
    }
}

impl Builder {
    /// A fluid face: `uv` in blocks on the face, `tile` where its texture is.
    fn fluid_quad(
        &mut self,
        pos: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tile: Spot,
        tint: [u8; 3],
        shade: f32,
        light: [u8; 4],
    ) {
        let base = self.vertices.len() as u32;
        let c = [
            (tint[0] as f32 * shade) as u8,
            (tint[1] as f32 * shade) as u8,
            (tint[2] as f32 * shade) as u8,
            FLUID_ALPHA,
        ];
        for k in 0..4 {
            self.vertices.push(Vertex {
                pos: pos[k],
                uv: [
                    tile[0] as f32 * FLUID_TILE + uv[k][0],
                    tile[1] as f32 * FLUID_TILE + uv[k][1],
                ],
                color: c,
                light,
            });
        }
        self.fluid.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::CubeLook;
    use crate::fluids::FluidInfo;
    use crate::world::Section;

    fn table() -> FluidTable {
        let mut t = FluidTable::default();
        t.kinds.insert(
            2,
            FluidInfo {
                drawn: true,
                max_level: 1,
                tiles: [[3, 1]; FACES],
                env_tint: true,
                fx: 0,
                paths: Default::default(),
                glows: false,
                light: [0; 3],
            },
        );
        t
    }

    fn stone() -> HashMap<u16, BlockInfo> {
        let mut info = HashMap::new();
        info.insert(
            1,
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
            },
        );
        info
    }

    /// A section with stone and water cells.
    fn section(stone: &[(i32, i32, i32)], water: &[(i32, i32, i32)]) -> World {
        let mut ids = vec![0u16; VOLUME];
        for &(x, y, z) in stone {
            ids[index(x, y, z)] = 1;
        }
        let mut f = Fluids {
            ids: vec![0; VOLUME],
            levels: None,
        };
        for &(x, y, z) in water {
            f.set(index(x, y, z), 2, 1);
        }
        let mut s = Section::of((!stone.is_empty()).then(|| Arc::new(ids)));
        s.fluids = Some(Arc::new(f));
        let mut w = World::default();
        w.sections.insert((0, 0, 0), s);
        w
    }

    fn fluid_quads(m: &Mesh) -> Vec<[[f32; 3]; 4]> {
        m.indices[m.fluid as usize..]
            .chunks(6)
            .map(|q| {
                let b = q[0] as usize;
                std::array::from_fn(|k| m.vertices[b + k].pos)
            })
            .collect()
    }

    /// A pool `n` wide and long and `deep` cells deep, in a stone basin.
    fn pool(n: i32, deep: i32) -> World {
        let (mut stone, mut water) = (Vec::new(), Vec::new());
        for x in 4..6 + n {
            for z in 4..6 + n {
                for y in 4..5 + deep {
                    let inside = (5..5 + n).contains(&x) && (5..5 + n).contains(&z) && y > 4;
                    if inside {
                        water.push((x, y, z));
                    } else {
                        stone.push((x, y, z));
                    }
                }
            }
        }
        section(&stone, &water)
    }

    fn mesh(w: &World, t: &FluidTable) -> Mesh {
        Snapshot::take(w, (0, 0, 0))
            .expect("a section with water has a mesh")
            .build(&stone(), t)
            .unwrap()
    }

    #[test]
    fn a_pool_shows_one_merged_top_below_the_bank() {
        let m = mesh(&pool(6, 1), &table());
        let q = fluid_quads(&m);
        assert_eq!(q.len(), 1, "{q:?}");
        // Seven eighths up the cell, over the whole pool.
        assert!(q[0].iter().all(|p| p[1] == 5.875));
        let xs = q[0].map(|p| p[0]);
        assert_eq!((xs[0].min(xs[2]), xs[0].max(xs[2])), (5.0, 11.0));
        // The texture repeats once a block, in the tile at (3, 1).
        let first = m.indices[m.fluid as usize] as usize;
        let us: Vec<f32> = (0..4)
            .map(|k| m.vertices[first + k].uv[0] - 3.0 * FLUID_TILE)
            .collect();
        assert!(us.iter().all(|u| (0.0..=32.0).contains(u)), "{us:?}");
        assert_eq!(us.iter().cloned().fold(0.0, f32::max), 11.0);
    }

    #[test]
    fn deep_water_shows_its_top_only_once() {
        // Three layers: the lower two are under water, their tops hidden.
        let m = mesh(&pool(3, 3), &table());
        let q = fluid_quads(&m);
        assert_eq!(q.len(), 1);
        assert!(q[0].iter().all(|p| p[1] == 7.875));
    }

    #[test]
    fn water_in_the_open_shows_its_sides_and_bottom() {
        // One cell in a section of air: a top, four sides as high as the
        // water and a bottom.
        let m = mesh(&section(&[], &[(5, 5, 5)]), &table());
        let q = fluid_quads(&m);
        assert_eq!(q.len(), 6);
        assert_eq!((m.opaque, m.fluid), (0, 0));
        for quad in &q {
            assert!(quad.iter().all(|p| (5.0..=5.875).contains(&p[1])));
        }
    }

    #[test]
    fn a_lower_neighbour_shows_the_step() {
        // A source next to a cell at level 1 of a flowing fluid.
        let mut w = section(&[], &[(5, 5, 5)]);
        let mut t = table();
        let mut flowing = t.kinds[&2].clone();
        flowing.max_level = 8;
        t.kinds.insert(3, flowing);
        let s = w.sections.get_mut(&(0, 0, 0)).unwrap();
        Arc::make_mut(s.fluids.as_mut().unwrap()).set(index(6, 5, 5), 3, 1);
        let m = mesh(&w, &t);
        // The source's +X side runs from the low cell's top to its own.
        let step = fluid_quads(&m)
            .into_iter()
            .find(|q| q.iter().all(|p| p[0] == 6.0) && q.iter().any(|p| p[1] == 5.875))
            .unwrap();
        let low = step.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
        assert_eq!(low, 5.125);
    }
}
