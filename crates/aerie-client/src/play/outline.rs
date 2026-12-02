//! The outline of the block aimed at (spec client-01): one box, the
//! bounds of the block's turned hitbox, drawn as 24 thin flat strips on
//! its faces (each 1 % of the box wide, inward from the edges), pushed
//! 0.005 toward the camera, black at 0.12 opacity.

use glam::Vec3;

use crate::mesh::Vertex;

/// How far toward the camera the box is moved on each axis the camera is
/// outside the cell's slab.
pub const NUDGE: f32 = 0.005;
/// A strip's width, as a share of the box's size along it.
pub const WIDTH: f32 = 0.01;
/// Black at 0.12 opacity.
pub const COLOR: [u8; 4] = [0, 0, 0, 31];
/// Marks a vertex as a flat colour (no texture) for the decal shader.
pub const FLAT_U: f32 = -1.0;

/// The bounds (min x, y, z, max x, y, z) of boxes: one box, never several.
pub fn bounds(boxes: &[[f32; 6]]) -> [f32; 6] {
    if boxes.is_empty() {
        return [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    }
    let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
    for x in boxes {
        for k in 0..3 {
            b[k] = b[k].min(x[k]);
            b[k + 3] = b[k + 3].max(x[k + 3]);
        }
    }
    b
}

/// The move toward an eye at `eye` of the outline of `cell`.
pub fn nudge(cell: [i32; 3], eye: Vec3) -> [f32; 3] {
    std::array::from_fn(|k| {
        let (e, c) = (eye[k], cell[k] as f32);
        if e < c {
            -NUDGE
        } else if e > c + 1.0 {
            NUDGE
        } else {
            0.0
        }
    })
}

/// The 24 strips of the outline of the box `b` (world coordinates): four
/// corners each.
pub fn strips(b: [f32; 6]) -> Vec<Vertex> {
    let mut out = Vec::with_capacity(24 * 4);
    for a in 0..3 {
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        let (su, sv) = (b[u + 3] - b[u], b[v + 3] - b[v]);
        let (wu, wv) = (su * WIDTH, sv * WIDTH);
        for plane in [b[a], b[a + 3]] {
            // Along u at both v edges, along v at both u edges.
            let rects = [
                (b[u], b[u + 3], b[v], b[v] + wv),
                (b[u], b[u + 3], b[v + 3] - wv, b[v + 3]),
                (b[u], b[u] + wu, b[v], b[v + 3]),
                (b[u + 3] - wu, b[u + 3], b[v], b[v + 3]),
            ];
            for (u0, u1, v0, v1) in rects {
                for (cu, cv) in [(u0, v0), (u1, v0), (u1, v1), (u0, v1)] {
                    let mut p = [0.0f32; 3];
                    p[a] = plane;
                    p[u] = cu;
                    p[v] = cv;
                    out.push(Vertex {
                        pos: p,
                        uv: [FLAT_U, 0.0],
                        color: COLOR,
                        light: crate::mesh::FULL_SKY,
                    });
                }
            }
        }
    }
    out
}

/// The outline of a block of hitbox `boxes` (in its cell) at `cell`, seen
/// from `eye`.
pub fn outline(boxes: &[[f32; 6]], cell: [i32; 3], eye: Vec3) -> Vec<Vertex> {
    let b = bounds(boxes);
    let n = nudge(cell, eye);
    let w: [f32; 6] = std::array::from_fn(|k| b[k] + cell[k % 3] as f32 + n[k % 3]);
    strips(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_box_the_bounds_of_all() {
        let stair = [
            [0.0, 0.0, 0.0, 1.0, 0.5, 1.0],
            [0.0, 0.5, 0.5, 1.0, 1.0, 1.0],
        ];
        assert_eq!(bounds(&stair), [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        let door = [[0.0, 0.0, 0.0, 1.0, 2.0, 0.1875]];
        assert_eq!(bounds(&door), door[0]);
    }

    #[test]
    fn the_mesh_of_a_unit_box() {
        let v = strips([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        // 24 strips, 48 triangles.
        assert_eq!(v.len(), 24 * 4);
        for q in v.chunks(4) {
            // On the cube's surface.
            for c in q {
                let on = (0..3)
                    .filter(|k| c.pos[*k] == 0.0 || c.pos[*k] == 1.0)
                    .count();
                assert!(on >= 1, "{:?}", c.pos);
                assert!(c.pos.iter().all(|p| (0.0..=1.0).contains(p)));
            }
            // 0.01 wide.
            let ext: Vec<f32> = (0..3)
                .map(|k| {
                    let (lo, hi) = q.iter().fold((f32::MAX, f32::MIN), |(l, h), c| {
                        (l.min(c.pos[k]), h.max(c.pos[k]))
                    });
                    hi - lo
                })
                .collect();
            let mut e = ext.clone();
            e.sort_by(f32::total_cmp);
            assert_eq!(e[0], 0.0);
            assert!((e[1] - 0.01).abs() < 1e-6, "{ext:?}");
            assert_eq!(e[2], 1.0);
            assert!(q.iter().all(|c| c.color == [0, 0, 0, 31]));
        }
    }

    #[test]
    fn a_half_slab_has_thinner_strips_across_its_height() {
        let v = strips([0.0, 0.0, 0.0, 1.0, 0.5, 1.0]);
        let thin = v.chunks(4).any(|q| {
            let (lo, hi) = q.iter().fold((f32::MAX, f32::MIN), |(l, h), c| {
                (l.min(c.pos[1]), h.max(c.pos[1]))
            });
            (hi - lo - 0.005).abs() < 1e-6
        });
        assert!(thin);
    }

    #[test]
    fn nudged_toward_the_camera() {
        assert_eq!(
            nudge([10, 64, 0], Vec3::new(10.5, 70.0, -3.0)),
            [0.0, NUDGE, -NUDGE]
        );
        assert_eq!(
            nudge([10, 64, 0], Vec3::new(10.5, 70.0, 0.5)),
            [0.0, NUDGE, 0.0]
        );
    }
}
