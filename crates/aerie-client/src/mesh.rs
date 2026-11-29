//! One mesh per 32x32x32 section: a quad for every cube face that can be
//! seen. Cube shapes only; models are cubes for now.

use bytemuck::{Pod, Zeroable};

use crate::blocks::{BlockInfo, Blocks, FACES, Kind};
use crate::world::{SIZE, World, index};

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

/// Builds the mesh of one section; `None` when nothing in it shows.
pub fn build(world: &World, blocks: &Blocks, key: (i32, i32, i32)) -> Option<Mesh> {
    let sec = world.sections.get(&key)?;
    let ids = sec.blocks.as_ref()?;
    let (ox, oy, oz) = (key.0 * SIZE, key.1 * SIZE, key.2 * SIZE);
    let mut mesh = Mesh::default();
    let info = |id: u16| -> Option<&BlockInfo> { blocks.info.get(&id) };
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
                        world.block(ox + nx, oy + ny, oz + nz)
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
        w.sections.insert((0, 0, 0), Section { blocks: Some(ids) });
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
    fn faces_toward_unloaded_sections_are_left_out() {
        let (w, b) = world_with(&[(0, 5, 5)]);
        // The -X face looks into the section that is not loaded.
        let m = build(&w, &b, (0, 0, 0)).unwrap();
        assert_eq!(m.indices.len() / 6, 5);
    }
}
