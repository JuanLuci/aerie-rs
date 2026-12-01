//! The outline of the block aimed at: the twelve edges of each of its
//! hitbox's boxes, drawn in the world (depth tested, so the edges behind
//! the block are hidden) as thin strips that face the eyes.

use glam::Vec3;

use crate::mesh::Vertex;

/// How far out of the box the edges sit, so the faces do not hide them.
pub const GROW: f32 = 0.004;
/// The edges' colour: dark, mostly opaque.
pub const COLOR: [u8; 4] = [0, 0, 0, 190];
/// Marks a vertex as a flat colour (no texture) for the decal shader.
pub const FLAT_U: f32 = -1.0;

/// The twelve edges of a box (min x, y, z, max x, y, z).
pub fn edges(b: [f32; 6]) -> Vec<([f32; 3], [f32; 3])> {
    let corner = |i: usize| -> [f32; 3] {
        std::array::from_fn(|k| if i >> k & 1 == 1 { b[k + 3] } else { b[k] })
    };
    let mut out = Vec::with_capacity(12);
    for a in 0..8usize {
        for bit in 0..3 {
            let b = a | 1 << bit;
            if b != a {
                out.push((corner(a), corner(b)));
            }
        }
    }
    out
}

/// The strips of the outline of `boxes` seen from `eye`, `px` pixels
/// wide on a screen `height` pixels tall at vertical field `fov_y`
/// (radians): four corners each.
pub fn strips(boxes: &[[f32; 6]], eye: Vec3, px: f32, height: f32, fov_y: f32) -> Vec<Vertex> {
    // World size of a pixel one block away.
    let per_block = 2.0 * (fov_y / 2.0).tan() / height.max(1.0) * px;
    let mut out = Vec::new();
    for b in boxes {
        let g = [
            b[0] - GROW,
            b[1] - GROW,
            b[2] - GROW,
            b[3] + GROW,
            b[4] + GROW,
            b[5] + GROW,
        ];
        for (p, q) in edges(g) {
            let (p, q) = (Vec3::from(p), Vec3::from(q));
            let mid = (p + q) * 0.5;
            let side = (q - p).cross(eye - mid).normalize_or_zero();
            let half = |at: Vec3| side * (at.distance(eye) * per_block * 0.5);
            for c in [p - half(p), p + half(p), q + half(q), q - half(q)] {
                out.push(Vertex {
                    pos: c.into(),
                    uv: [FLAT_U, 0.0],
                    color: COLOR,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_run_along_the_box() {
        let b = [0.25, 0.0, 0.1, 0.75, 0.5, 0.9];
        let e = edges(b);
        assert_eq!(e.len(), 12);
        for (p, q) in &e {
            // Each edge joins two corners and runs along one axis only.
            let differ = (0..3).filter(|k| p[*k] != q[*k]).count();
            assert_eq!(differ, 1);
            for c in [p, q] {
                for k in 0..3 {
                    assert!(c[k] == b[k] || c[k] == b[k + 3]);
                }
            }
        }
    }

    #[test]
    fn strips_are_thin_and_on_the_box() {
        let b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let eye = Vec3::new(3.0, 2.5, 4.0);
        let v = strips(&[b], eye, 2.0, 720.0, 70f32.to_radians());
        assert_eq!(v.len(), 12 * 4);
        let d = eye.distance(Vec3::splat(0.5));
        // Two pixels at that distance, give or take the perspective.
        let width = 2.0 * 2.0 * (35f32.to_radians()).tan() / 720.0 * d;
        for v in &v {
            let p = Vec3::from(v.pos);
            // Within the box grown by the strip's half width.
            for k in 0..3 {
                assert!(p[k] >= -GROW - width && p[k] <= 1.0 + GROW + width, "{p}");
            }
        }
    }
}
