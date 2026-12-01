//! Block models (`.blockymodel` in the assets): a tree of nodes, each with a
//! position, an orientation and an optional box or quad, read into flat
//! quads in block units ready to be placed in a section mesh.
//!
//! What the files say, as read here (and checked against every model and its
//! texture in the assets, see the tests):
//! - 32 units make a block; the origin is the middle of the block's bottom.
//! - A node sits at its parent's position plus the parent's shape offset,
//!   turned by the parent's orientation; its shape is centred on its own
//!   position plus the shape's `offset`, scaled by `stretch` (the texture is
//!   not stretched: one texel per unit of `size`).
//! - A box has up to six faces (`front` +Z, `back` -Z, `right` +X, `left` -X,
//!   `top` +Y, `bottom` -Y); a face with no entry in `textureLayout` is not
//!   drawn. A quad is one `front` face turned to its `normal`.
//! - A face's texture starts at `offset` (texels); going right across the
//!   face moves along the texture's x and going down along its y, each
//!   flipped by `mirror`, then both turned by `angle` (clockwise in the
//!   picture, y pointing down).
//! - `doubleSided` is not kept: model faces are drawn from both sides
//!   (the closed boxes hide their own back faces anyway).

use anyhow::{Context, Result};
use glam::{Quat, Vec3};
use serde_json::Value;

/// Units of a model per block.
pub const UNIT: f32 = 32.0;

/// One flat four-cornered face, in block units around the model's origin.
#[derive(Clone, Debug)]
pub struct Quad {
    /// Counter-clockwise seen from the side it faces.
    pub pos: [Vec3; 4],
    /// Texels of the model's texture at each corner.
    pub tex: [[f32; 2]; 4],
    pub normal: Vec3,
    /// Shaded by the way it faces (`false`: flat shading).
    pub shaded: bool,
    /// One of the six faces of a closed box: its back is never seen.
    pub closed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub quads: Vec<Quad>,
}

/// A face's frame: which way it faces, which way is right across it and
/// which way is down (seen from the side it faces).
struct Frame {
    n: Vec3,
    r: Vec3,
    d: Vec3,
}

fn frame(face: &str) -> Option<Frame> {
    let f = |n: [f32; 3], r: [f32; 3], d: [f32; 3]| Frame {
        n: Vec3::from(n),
        r: Vec3::from(r),
        d: Vec3::from(d),
    };
    Some(match face {
        "front" => f([0., 0., 1.], [1., 0., 0.], [0., -1., 0.]),
        "back" => f([0., 0., -1.], [-1., 0., 0.], [0., -1., 0.]),
        "right" => f([1., 0., 0.], [0., 0., -1.], [0., -1., 0.]),
        "left" => f([-1., 0., 0.], [0., 0., 1.], [0., -1., 0.]),
        "top" => f([0., 1., 0.], [1., 0., 0.], [0., 0., 1.]),
        "bottom" => f([0., -1., 0.], [1., 0., 0.], [0., 0., -1.]),
        _ => return None,
    })
}

pub(crate) fn num(v: &Value, k: &str) -> f32 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

pub(crate) fn vec3(v: Option<&Value>, default: f32) -> Vec3 {
    match v {
        Some(v) => Vec3::new(
            v.get("x").and_then(Value::as_f64).unwrap_or(default as f64) as f32,
            v.get("y").and_then(Value::as_f64).unwrap_or(default as f64) as f32,
            v.get("z").and_then(Value::as_f64).unwrap_or(default as f64) as f32,
        ),
        None => Vec3::splat(default),
    }
}

/// The texel a face-local point (`a` right, `b` down, in texels) maps to.
fn texel(layout: &Value, a: f32, b: f32) -> [f32; 2] {
    let off = layout.get("offset");
    let (ox, oy) = (
        off.map_or(0.0, |o| num(o, "x")),
        off.map_or(0.0, |o| num(o, "y")),
    );
    let mirror = |k: &str| {
        layout
            .get("mirror")
            .and_then(|m| m.get(k))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let x = if mirror("x") { -a } else { a };
    let y = if mirror("y") { -b } else { b };
    let angle = layout.get("angle").and_then(Value::as_i64).unwrap_or(0);
    let (c, s) = match angle.rem_euclid(360) {
        90 => (0.0, 1.0),
        180 => (-1.0, 0.0),
        270 => (0.0, -1.0),
        _ => (1.0, 0.0),
    };
    [ox + c * x - s * y, oy + s * x + c * y]
}

/// Adds one face: `size` is its width and height (texels), `center` its
/// middle and `half_depth` how far out along its normal it sits (all in the
/// shape's own units, before stretch and the node's turn).
#[allow(clippy::too_many_arguments)]
fn face(
    out: &mut Vec<Quad>,
    f: &Frame,
    w: f32,
    h: f32,
    half_depth: f32,
    center: Vec3,
    stretch: Vec3,
    at: Vec3,
    rot: Quat,
    layout: &Value,
    shaded: bool,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // Bottom-left, bottom-right, top-right, top-left: counter-clockwise.
    let corners = [(0.0, h), (w, h), (w, 0.0), (0.0, 0.0)];
    let place = |a: f32, b: f32| {
        let local =
            center + stretch * (f.r * (a - w / 2.0) + f.d * (b - h / 2.0) + f.n * half_depth);
        (at + rot * local) / UNIT
    };
    let mut pos = corners.map(|(a, b)| place(a, b));
    let mut tex = corners.map(|(a, b)| texel(layout, a, b));
    let mut normal = (rot * (stretch.signum() * f.n)).normalize_or_zero();
    // A stretch that mirrors the shape (an odd number of negative axes)
    // turns the winding around.
    if stretch.x * stretch.y * stretch.z < 0.0 {
        pos.swap(1, 3);
        tex.swap(1, 3);
    }
    // Faces that are flat in some axis (zero stretch) have no area.
    let area = (pos[1] - pos[0]).cross(pos[3] - pos[0]);
    if area.length_squared() < 1e-12 {
        return;
    }
    if normal == Vec3::ZERO {
        normal = area.normalize();
    }
    out.push(Quad {
        pos,
        tex,
        normal,
        shaded,
        closed: false,
    });
}

fn walk(n: &Value, origin: Vec3, parent: Quat, out: &mut Vec<Quad>, depth: usize) {
    if depth > 64 {
        return;
    }
    let at = origin + parent * vec3(n.get("position"), 0.0);
    let o = n.get("orientation");
    let q = o.map_or(Quat::IDENTITY, |o| {
        Quat::from_xyzw(num(o, "x"), num(o, "y"), num(o, "z"), {
            o.get("w").and_then(Value::as_f64).unwrap_or(1.0) as f32
        })
    });
    let rot = (parent * q.normalize()).normalize();
    let offset = vec3(n.get("shape").and_then(|s| s.get("offset")), 0.0);
    node_faces(n, at, rot, out);
    if let Some(children) = n.get("children").and_then(Value::as_array) {
        let child_origin = at + rot * offset;
        for c in children {
            walk(c, child_origin, rot, out, depth + 1);
        }
    }
}

/// The faces of one node's shape, placed at `at` turned by `rot`.
pub(crate) fn node_faces(n: &Value, at: Vec3, rot: Quat, out: &mut Vec<Quad>) {
    let shape = n.get("shape");
    let offset = vec3(shape.and_then(|s| s.get("offset")), 0.0);
    if let Some(s) = shape {
        let visible = s.get("visible").and_then(Value::as_bool).unwrap_or(true);
        let kind = s.get("type").and_then(Value::as_str).unwrap_or("none");
        let stretch = vec3(s.get("stretch"), 1.0);
        let size = s.get("settings").and_then(|t| t.get("size"));
        let shaded = s.get("shadingMode").and_then(Value::as_str) != Some("flat");
        let layouts = s.get("textureLayout").and_then(Value::as_object);
        if let (true, Some(layouts), Some(size)) = (visible, layouts, size) {
            let (sx, sy, sz) = (num(size, "x"), num(size, "y"), num(size, "z"));
            match kind {
                "box" => {
                    let first = out.len();
                    for (name, layout) in layouts {
                        let Some(f) = frame(name) else { continue };
                        let dims = Vec3::new(sx, sy, sz);
                        let w = (f.r.abs() * dims).element_sum();
                        let h = (f.d.abs() * dims).element_sum();
                        let depth = (f.n.abs() * dims).element_sum();
                        face(
                            out,
                            &f,
                            w,
                            h,
                            depth / 2.0,
                            offset,
                            stretch,
                            at,
                            rot,
                            layout,
                            shaded,
                        );
                    }
                    // All six faces drawn: a closed box.
                    if out.len() - first == 6 {
                        out[first..].iter_mut().for_each(|q| q.closed = true);
                    }
                }
                "quad" => {
                    let normal = s
                        .get("settings")
                        .and_then(|t| t.get("normal"))
                        .and_then(Value::as_str)
                        .unwrap_or("+Z");
                    let name = match normal {
                        "-Z" => "back",
                        "+X" => "right",
                        "-X" => "left",
                        "+Y" => "top",
                        "-Y" => "bottom",
                        _ => "front",
                    };
                    if let (Some(f), Some(layout)) = (frame(name), layouts.get("front")) {
                        face(
                            out, &f, sx, sy, 0.0, offset, stretch, at, rot, layout, shaded,
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

/// Reads a `.blockymodel` file.
pub fn parse(bytes: &[u8]) -> Result<Shape> {
    let v: Value = serde_json::from_slice(bytes).context("model JSON")?;
    let nodes = v
        .get("nodes")
        .and_then(Value::as_array)
        .context("model has no nodes")?;
    let mut quads = Vec::new();
    for n in nodes {
        walk(n, Vec3::ZERO, Quat::IDENTITY, &mut quads, 0);
    }
    Ok(Shape { quads })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CROSS: &str = r#"{"nodes": [{"id": "0", "name": "a",
        "position": {"x": 0, "y": -1, "z": 0},
        "orientation": {"x": 0, "y": 0, "z": 0, "w": 1},
        "shape": {"type": "quad", "offset": {"x": 0, "y": 9, "z": 0},
            "stretch": {"x": 1, "y": 1, "z": 1},
            "settings": {"size": {"x": 32, "y": 17}, "normal": "+Z"},
            "visible": true, "unwrapMode": "custom", "doubleSided": true,
            "textureLayout": {"front": {"offset": {"x": 0, "y": 15},
                "mirror": {"x": false, "y": false}, "angle": 0}}},
        "children": [{"id": "1", "name": "b",
            "position": {"x": 0, "y": 0, "z": 0},
            "orientation": {"x": 0, "y": 0.707107, "z": 0, "w": 0.707107},
            "shape": {"type": "quad", "offset": {"x": 0, "y": 0, "z": 0},
                "stretch": {"x": 1, "y": 1, "z": 1},
                "settings": {"size": {"x": 32, "y": 17}, "normal": "+Z"},
                "visible": true, "unwrapMode": "custom", "doubleSided": true,
                "textureLayout": {"front": {"offset": {"x": 0, "y": 15},
                    "mirror": {"x": false, "y": false}, "angle": 0}}}}]}]}"#;

    #[test]
    fn a_cross_stands_on_the_ground() {
        let s = parse(CROSS.as_bytes()).unwrap();
        // Two quads (each drawn from both sides).
        assert_eq!(s.quads.len(), 2);
        for q in &s.quads {
            let ys: Vec<f32> = q.pos.iter().map(|p| p.y).collect();
            let lo = ys.iter().cloned().fold(f32::MAX, f32::min);
            let hi = ys.iter().cloned().fold(f32::MIN, f32::max);
            // The child hangs from its parent's shape offset, not its position.
            assert!((lo - -0.5 / 32.0).abs() < 1e-4, "{lo}");
            assert!((hi - 16.5 / 32.0).abs() < 1e-4, "{hi}");
            // Counter-clockwise seen from the side it faces.
            let n = (q.pos[1] - q.pos[0]).cross(q.pos[3] - q.pos[0]).normalize();
            assert!(n.dot(q.normal) > 0.99);
        }
        // The first quad faces +Z, the child's is turned a quarter about Y.
        assert!(s.quads[0].normal.z > 0.99);
        assert!(s.quads[1].normal.x.abs() > 0.99);
        // Bottom-left corner: texel (0, 15 + 17).
        assert_eq!(s.quads[0].tex[0], [0.0, 32.0]);
        assert_eq!(s.quads[0].tex[2], [32.0, 15.0]);
    }

    #[test]
    fn turned_and_mirrored_faces_stay_in_their_rectangle() {
        let l: Value = serde_json::from_str(
            r#"{"offset": {"x": 22, "y": 0}, "mirror": {"x": false, "y": false}, "angle": 90}"#,
        )
        .unwrap();
        // A 19 x 8 face turned a quarter covers x 14..22, y 0..19.
        let pts = [(0., 0.), (19., 0.), (19., 8.), (0., 8.)].map(|(a, b)| texel(&l, a, b));
        let xs: Vec<f32> = pts.iter().map(|p| p[0]).collect();
        let ys: Vec<f32> = pts.iter().map(|p| p[1]).collect();
        assert_eq!(xs.iter().cloned().fold(f32::MAX, f32::min), 14.0);
        assert_eq!(xs.iter().cloned().fold(f32::MIN, f32::max), 22.0);
        assert_eq!(ys.iter().cloned().fold(f32::MAX, f32::min), 0.0);
        assert_eq!(ys.iter().cloned().fold(f32::MIN, f32::max), 19.0);
        let m: Value = serde_json::from_str(
            r#"{"offset": {"x": 96, "y": 6}, "mirror": {"x": true, "y": false}, "angle": 0}"#,
        )
        .unwrap();
        // Mirrored: the offset is the right edge.
        assert_eq!(texel(&m, 10.0, 0.0), [86.0, 6.0]);
    }

    #[test]
    fn box_faces_point_out() {
        let b = r#"{"nodes": [{"position": {"x": 0, "y": 16, "z": 0},
            "orientation": {"x": 0, "y": 0, "z": 0, "w": 1},
            "shape": {"type": "box", "offset": {"x": 0, "y": 0, "z": 0},
                "stretch": {"x": 1, "y": 1, "z": 1},
                "settings": {"size": {"x": 32, "y": 32, "z": 32}},
                "visible": true, "doubleSided": false, "unwrapMode": "custom",
                "textureLayout": {
                    "front": {"offset": {"x": 0, "y": 0}, "angle": 0},
                    "back": {"offset": {"x": 0, "y": 0}, "angle": 0},
                    "left": {"offset": {"x": 0, "y": 0}, "angle": 0},
                    "right": {"offset": {"x": 0, "y": 0}, "angle": 0},
                    "top": {"offset": {"x": 0, "y": 0}, "angle": 0},
                    "bottom": {"offset": {"x": 0, "y": 0}, "angle": 0}}}}]}"#;
        let s = parse(b.as_bytes()).unwrap();
        assert_eq!(s.quads.len(), 6);
        for q in &s.quads {
            let c = (q.pos[0] + q.pos[1] + q.pos[2] + q.pos[3]) / 4.0;
            // The middle of each face is half a block out from the centre.
            assert!(((c - Vec3::new(0.0, 0.5, 0.0)).dot(q.normal) - 0.5).abs() < 1e-5);
            let n = (q.pos[1] - q.pos[0]).cross(q.pos[3] - q.pos[0]).normalize();
            assert!(n.dot(q.normal) > 0.99);
        }
    }
}
