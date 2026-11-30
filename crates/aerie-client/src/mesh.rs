//! One mesh per 32x32x32 section: a quad for every cube face that can be
//! seen. Cube shapes only; models are cubes for now.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

#[cfg(test)]
use crate::blocks::Blocks;
use crate::blocks::{BlockInfo, FACES, Kind};
use crate::world::{SIZE, VOLUME, World, index};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    /// Inside the tile, 0 to 1.
    pub uv: [f32; 2],
    pub tile: u32,
    /// Face shading times tint, in sRGB; alpha is 255.
    pub color: [u8; 4],
}

#[derive(Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

/// A face: where the neighbour is, the corner the quad starts at, the two
/// edges it spans (`u` x `v` is the normal) and its brightness.
struct Face {
    n: [i32; 3],
    origin: [f32; 3],
    u: [f32; 3],
    v: [f32; 3],
    shade: f32,
}

/// `FACES` order: +X, -X, +Y, -Y, +Z, -Z.
const QUADS: [Face; FACES] = [
    Face {
        n: [1, 0, 0],
        origin: [1.0, 0.0, 1.0],
        u: [0.0, 0.0, -1.0],
        v: [0.0, 1.0, 0.0],
        shade: 0.8,
    },
    Face {
        n: [-1, 0, 0],
        origin: [0.0, 0.0, 0.0],
        u: [0.0, 0.0, 1.0],
        v: [0.0, 1.0, 0.0],
        shade: 0.8,
    },
    Face {
        n: [0, 1, 0],
        origin: [0.0, 1.0, 1.0],
        u: [1.0, 0.0, 0.0],
        v: [0.0, 0.0, -1.0],
        shade: 1.0,
    },
    Face {
        n: [0, -1, 0],
        origin: [0.0, 0.0, 0.0],
        u: [1.0, 0.0, 0.0],
        v: [0.0, 0.0, 1.0],
        shade: 0.5,
    },
    Face {
        n: [0, 0, 1],
        origin: [0.0, 0.0, 1.0],
        u: [1.0, 0.0, 0.0],
        v: [0.0, 1.0, 0.0],
        shade: 0.65,
    },
    Face {
        n: [0, 0, -1],
        origin: [1.0, 0.0, 0.0],
        u: [-1.0, 0.0, 0.0],
        v: [0.0, 1.0, 0.0],
        shade: 0.65,
    },
];

/// Builds the mesh of one section, reading its neighbours from the world;
/// `None` when nothing in it shows.
#[cfg(test)]
pub fn build(world: &World, blocks: &Blocks, key: (i32, i32, i32)) -> Option<Mesh> {
    let ids = world.sections.get(&key)?.blocks.as_ref()?;
    let (ox, oy, oz) = (key.0 * SIZE, key.1 * SIZE, key.2 * SIZE);
    build_with(&blocks.info, key, ids, |x, y, z| {
        world.block(ox + x, oy + y, oz + z)
    })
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

/// A section and its six neighbours, cheap to take (shared ids) and complete
/// enough to mesh on another thread while the world changes.
pub struct Snapshot {
    key: (i32, i32, i32),
    ids: Arc<Vec<u16>>,
    /// In `FACES` order.
    sides: [Side; FACES],
}

impl Snapshot {
    /// `None` when the section is not loaded or is air (it has no mesh).
    pub fn take(world: &World, key: (i32, i32, i32)) -> Option<Self> {
        let ids = world.sections.get(&key)?.blocks.clone()?;
        let sides = std::array::from_fn(|f| {
            let n = QUADS[f].n;
            let k = (key.0 + n[0], key.1 + n[1], key.2 + n[2]);
            match world.sections.get(&k) {
                None => Side::Missing,
                Some(s) => s.blocks.clone().map_or(Side::Air, Side::Blocks),
            }
        });
        Some(Self { key, ids, sides })
    }

    /// What `build` makes from the same world.
    pub fn build(&self, info: &HashMap<u16, BlockInfo>) -> Option<Mesh> {
        build_with(info, self.key, &self.ids, |x, y, z| {
            // One coordinate is out of the section: that decides the side.
            let f = if x < 0 {
                1
            } else if x >= SIZE {
                0
            } else if y < 0 {
                3
            } else if y >= SIZE {
                2
            } else if z < 0 {
                5
            } else {
                4
            };
            match &self.sides[f] {
                Side::Missing => None,
                Side::Air => Some(0),
                Side::Blocks(b) => {
                    Some(b[index(x.rem_euclid(SIZE), y.rem_euclid(SIZE), z.rem_euclid(SIZE))])
                }
            }
        })
    }
}

/// The meshing itself. `outside(x, y, z)` is the block at section-local
/// coordinates just past the section's edge, `None` where nothing is loaded.
fn build_with(
    info: &HashMap<u16, BlockInfo>,
    key: (i32, i32, i32),
    ids: &[u16],
    outside: impl Fn(i32, i32, i32) -> Option<u16>,
) -> Option<Mesh> {
    debug_assert_eq!(ids.len(), VOLUME);
    let (ox, oy, oz) = (key.0 * SIZE, key.1 * SIZE, key.2 * SIZE);
    let mut mesh = Mesh::default();
    let info = |id: u16| -> Option<&BlockInfo> { info.get(&id) };
    for y in 0..SIZE {
        for z in 0..SIZE {
            for x in 0..SIZE {
                let id = ids[index(x, y, z)];
                if id == 0 {
                    continue;
                }
                let Some(b) = info(id) else { continue };
                if b.kind == Kind::Air {
                    continue;
                }
                for (f, q) in QUADS.iter().enumerate() {
                    let (nx, ny, nz) = (x + q.n[0], y + q.n[1], z + q.n[2]);
                    // The neighbour: in this section, or in the next one. What
                    // is not loaded counts as solid, so no faces face it.
                    let nid = if (0..SIZE).contains(&nx)
                        && (0..SIZE).contains(&ny)
                        && (0..SIZE).contains(&nz)
                    {
                        Some(ids[index(nx, ny, nz)])
                    } else {
                        outside(nx, ny, nz)
                    };
                    let Some(nid) = nid else { continue };
                    let hidden = match info(nid).map(|n| n.kind) {
                        Some(Kind::Solid) => true,
                        Some(Kind::Cutout) => nid == id,
                        _ => false,
                    };
                    if hidden {
                        continue;
                    }
                    let t = b.tint[f];
                    let color = [
                        (t[0] as f32 * q.shade) as u8,
                        (t[1] as f32 * q.shade) as u8,
                        (t[2] as f32 * q.shade) as u8,
                        255,
                    ];
                    let base = mesh.vertices.len() as u32;
                    for (cu, cv) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                        let p = |i: usize| {
                            [ox, oy, oz][i] as f32
                                + [x, y, z][i] as f32
                                + q.origin[i]
                                + q.u[i] * cu
                                + q.v[i] * cv
                        };
                        // Sides read upright: v up is the top of the picture.
                        let uv = if q.n[1] == 0 {
                            [cu, 1.0 - cv]
                        } else {
                            [cu, cv]
                        };
                        mesh.vertices.push(Vertex {
                            pos: [p(0), p(1), p(2)],
                            uv,
                            tile: b.tiles[f],
                            color,
                        });
                    }
                    mesh.indices
                        .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                }
            }
        }
    }
    (!mesh.indices.is_empty()).then_some(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Section;

    fn solid() -> BlockInfo {
        BlockInfo {
            kind: Kind::Solid,
            tiles: [0; FACES],
            tint: [[255; 3]; FACES],
        }
    }

    fn world_with(blocks: &[(i32, i32, i32)]) -> (World, Blocks) {
        let mut ids = vec![0u16; crate::world::VOLUME];
        for &(x, y, z) in blocks {
            ids[index(x, y, z)] = 1;
        }
        let mut w = World::default();
        w.sections.insert(
            (0, 0, 0),
            Section {
                blocks: Some(Arc::new(ids)),
            },
        );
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
    }

    #[test]
    fn touching_cubes_hide_their_shared_faces() {
        let (w, b) = world_with(&[(5, 5, 5), (6, 5, 5)]);
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len() / 6, 10);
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
        w.sections.insert(
            (-1, 0, 0),
            Section {
                blocks: Some(Arc::new(next)),
            },
        );
        w.sections.insert((0, 1, 0), Section { blocks: None });
        let a = build(&w, &b, (0, 0, 0)).unwrap();
        let s = Snapshot::take(&w, (0, 0, 0)).unwrap();
        // The world may change after the snapshot: the snapshot does not.
        w.set_block(31, 31, 31, 0);
        let c = s.build(&b.info).unwrap();
        assert_eq!(a.indices, c.indices);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&a.vertices),
            bytemuck::cast_slice::<_, u8>(&c.vertices)
        );
        assert!(a.indices.len() > 36 * 8);
    }

    #[test]
    fn faces_toward_unloaded_sections_are_left_out() {
        let (w, b) = world_with(&[(0, 5, 5)]);
        // The -X face looks into the section that is not loaded.
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len() / 6, 5);
    }
}
