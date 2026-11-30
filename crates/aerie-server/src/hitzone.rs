//! Hit volumes the server runs itself (spec 39): the space a select step
//! of an entity without a client (a creature's attack) searches while it
//! plays out — a sweeping arc, a thrust, a sphere, a cylinder, a ray or a
//! widening ring — and the entities and blocks found in it.
//!
//! The arc and the thrust are view volumes looking out of the attacker's
//! eyes (or feet): a perspective one for the arc, a box-shaped one for the
//! thrust. Each tick the volume moves on by the share of the run time that
//! went by. A hitbox is found when one of its faces shows inside the
//! volume (the face clipped to it) and, when sight matters, a random point
//! of what shows can be seen from the eyes past solid blocks.
//!
//! The arithmetic follows the official server's operation for operation
//! (single or double precision where it uses them, the same table sine and
//! cosine for directions), so the same positions give the same verdicts.

use std::collections::HashSet;

use aerie_protocol::proto as p;
use rand::Rng;
use serde_json::Value;

/// A box relative to a position: min x, y, z, then max x, y, z.
pub type Aabb = [f64; 6];

/// Where the attacker stands and looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    /// The attacker's own id.
    pub id: i32,
    pub at: [f64; 3],
    /// Eye height above the feet, as its model gives it.
    pub eye: f32,
    pub yaw: f32,
    pub pitch: f32,
}

/// An entity a volume may find.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub id: i32,
    pub at: [f64; 3],
    /// Its hitbox; without one it is never found by a view volume.
    pub hitbox: Option<Aabb>,
    pub player: bool,
    /// Kept from all harm (a creative player, an invulnerable role).
    pub invulnerable: bool,
    pub dead: bool,
    /// It has stats a hit can change.
    pub attackable: bool,
    /// Where its body turns: yaw, pitch, roll.
    pub rotation: [f32; 3],
}

impl Body {
    /// Whether a hit on it would be refused before any damage is worked
    /// out: dead, invulnerable, the attacker itself, or nothing to hurt.
    pub fn untouchable(&self, attacker: i32) -> bool {
        self.dead || self.invulnerable || self.id == attacker || !self.attackable
    }
}

/// A block cell as volumes see it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cell {
    pub id: i32,
    pub rot: i32,
    /// The offset back to the cell that holds the block's origin.
    pub filler: [i32; 3],
    pub fluid: i32,
}

/// What a volume reads of the world around the attacker.
pub trait Scene {
    fn pose(&self) -> Pose;
    /// Entities whose position is closer than `range` to `center`,
    /// players first.
    fn bodies_near(&self, center: [f64; 3], range: f64) -> Vec<Body>;
    /// Entities whose position lies in the box (edges included), creatures
    /// first.
    fn bodies_in(&self, min: [f64; 3], max: [f64; 3]) -> Vec<Body>;
    /// A cell, `None` where the world is not loaded.
    fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell>;
    /// Whether a block type's material is solid, `None` for an unknown
    /// type.
    fn solid(&self, id: i32) -> Option<bool>;
    /// A block type's hit boxes for a rotation, `None` without any.
    fn hit_boxes(&self, id: i32, rot: i32) -> Option<Vec<Aabb>>;
}

/// A volume's settings, from the step's asset.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// A thin perspective slice swept sideways over the run time.
    Arc {
        /// The arc's angle (radians).
        length: f64,
        /// 1 sweeps right to left, −1 left to right.
        turn: f64,
        start: f64,
        end: f64,
        top: f64,
        bottom: f64,
        yaw_start: f64,
        pitch: f64,
        roll: f64,
        sight: bool,
        ignore_pitch: bool,
        ignore_yaw: bool,
        feet: bool,
    },
    /// A box-shaped volume whose near and far faces move out over the run
    /// time.
    Thrust {
        top: f64,
        bottom: f64,
        left: f64,
        right: f64,
        yaw: f64,
        pitch: f64,
        roll: f64,
        start: f64,
        end: f64,
        sight: bool,
        ignore_pitch: bool,
        ignore_yaw: bool,
        feet: bool,
    },
    Sphere {
        range: f32,
        offset: [f64; 3],
    },
    Cylinder {
        range: f32,
        height: f32,
        offset: [f64; 3],
    },
    Ray {
        offset: [f64; 3],
        distance: i32,
        ignore_fluids: bool,
        ignore_empty: bool,
    },
    Ring {
        min_radius: f32,
        max_radius: f32,
        width: f32,
        height: f32,
        angle: f64,
        offset: [f64; 3],
        yaw_offset: f64,
    },
}

fn num(v: &Value, k: &str, d: f64) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(d)
}

fn flag(v: &Value, k: &str, d: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(d)
}

fn vec3(v: &Value, k: &str) -> [f64; 3] {
    match v.get(k) {
        Some(Value::Array(a)) => {
            let at = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0);
            [at(0), at(1), at(2)]
        }
        Some(o @ Value::Object(_)) => [num(o, "X", 0.0), num(o, "Y", 0.0), num(o, "Z", 0.0)],
        _ => [0.0; 3],
    }
}

fn widen(o: &Option<[f32; 3]>) -> [f64; 3] {
    o.map_or([0.0; 3], |o| [o[0] as f64, o[1] as f64, o[2] as f64])
}

impl Shape {
    /// From the step's asset settings (degrees, as written there).
    pub fn from_asset(v: &Value) -> Option<Shape> {
        let feet = v.get("Anchor").and_then(Value::as_str) == Some("Feet");
        Some(match v.get("Id").and_then(Value::as_str)? {
            "Horizontal" => Shape::Arc {
                length: num(v, "Length", 0.0).to_radians(),
                turn: if v.get("Direction").and_then(Value::as_str) == Some("ToRight") {
                    -1.0
                } else {
                    1.0
                },
                start: num(v, "StartDistance", 0.01),
                end: num(v, "EndDistance", 0.0),
                top: num(v, "ExtendTop", 1.0),
                bottom: num(v, "ExtendBottom", 1.0),
                yaw_start: num(v, "YawStartOffset", 0.0).to_radians(),
                pitch: num(v, "PitchOffset", 0.0).to_radians(),
                roll: num(v, "RollOffset", 0.0).to_radians(),
                sight: flag(v, "TestLineOfSight", true),
                ignore_pitch: flag(v, "IgnorePitch", false),
                ignore_yaw: flag(v, "IgnoreYaw", false),
                feet,
            },
            "Stab" => Shape::Thrust {
                top: num(v, "ExtendTop", 1.0),
                bottom: num(v, "ExtendBottom", 1.0),
                left: num(v, "ExtendLeft", 1.0),
                right: num(v, "ExtendRight", 1.0),
                yaw: num(v, "YawOffset", 0.0).to_radians(),
                pitch: num(v, "PitchOffset", 0.0).to_radians(),
                roll: num(v, "RollOffset", 0.0).to_radians(),
                start: num(v, "StartDistance", 0.01),
                end: num(v, "EndDistance", 0.0),
                sight: flag(v, "TestLineOfSight", false),
                ignore_pitch: flag(v, "IgnorePitch", false),
                ignore_yaw: flag(v, "IgnoreYaw", false),
                feet,
            },
            "AOECircle" => Shape::Sphere {
                range: num(v, "Range", 0.0) as f32,
                offset: vec3(v, "Offset"),
            },
            "AOECylinder" => Shape::Cylinder {
                range: num(v, "Range", 0.0) as f32,
                height: num(v, "Height", 0.0) as f32,
                offset: vec3(v, "Offset"),
            },
            "Raycast" => Shape::Ray {
                offset: vec3(v, "Offset"),
                distance: v.get("Distance").and_then(Value::as_i64).unwrap_or(30) as i32,
                ignore_fluids: flag(v, "IgnoreFluids", false),
                ignore_empty: flag(v, "IgnoreEmptyCollisionMaterial", false),
            },
            "Donut" => Shape::Ring {
                min_radius: num(v, "MinRadius", 0.0) as f32,
                max_radius: num(v, "MaxRadius", 0.0) as f32,
                width: num(v, "Width", 0.1) as f32,
                height: num(v, "Height", 0.1) as f32,
                angle: num(v, "AngleDeg", 360.0).to_radians(),
                offset: vec3(v, "Offset"),
                yaw_offset: num(v, "YawOffsetDeg", 0.0).to_radians(),
            },
            _ => return None,
        })
    }

    /// From the settings clients get (single precision, radians): used
    /// when the asset's own settings are not at hand.
    pub fn from_packet(s: &p::Selector) -> Shape {
        let w = |x: f32| x as f64;
        match s {
            p::Selector::HorizontalSelector(h) => Shape::Arc {
                length: w(h.yaw_length),
                turn: if h.direction == p::HorizontalSelectorDirection::TO_RIGHT {
                    -1.0
                } else {
                    1.0
                },
                start: w(h.start_distance),
                end: w(h.end_distance),
                top: w(h.extend_top),
                bottom: w(h.extend_bottom),
                yaw_start: w(h.yaw_start_offset),
                pitch: w(h.pitch_offset),
                roll: w(h.roll_offset),
                sight: h.test_line_of_sight,
                ignore_pitch: h.ignore_pitch,
                ignore_yaw: h.ignore_yaw,
                feet: h.anchor == p::SelectorAnchor::FEET,
            },
            p::Selector::StabSelector(h) => Shape::Thrust {
                top: w(h.extend_top),
                bottom: w(h.extend_bottom),
                left: w(h.extend_left),
                right: w(h.extend_right),
                yaw: w(h.yaw_offset),
                pitch: w(h.pitch_offset),
                roll: w(h.roll_offset),
                start: w(h.start_distance),
                end: w(h.end_distance),
                sight: h.test_line_of_sight,
                ignore_pitch: h.ignore_pitch,
                ignore_yaw: h.ignore_yaw,
                feet: h.anchor == p::SelectorAnchor::FEET,
            },
            p::Selector::AOECircleSelector(c) => Shape::Sphere {
                range: c.range,
                offset: widen(&c.offset),
            },
            p::Selector::AOECylinderSelector(c) => Shape::Cylinder {
                range: c.range,
                height: c.height,
                offset: widen(&c.offset),
            },
            p::Selector::RaycastSelector(r) => Shape::Ray {
                offset: widen(&r.offset),
                distance: r.distance,
                ignore_fluids: r.ignore_fluids,
                ignore_empty: r.ignore_empty_collision_material,
            },
            p::Selector::DonutSelector(d) => Shape::Ring {
                min_radius: d.min_radius,
                max_radius: d.max_radius,
                width: d.width,
                height: d.height,
                angle: w(d.angle),
                offset: widen(&d.offset),
                yaw_offset: w(d.yaw_offset),
            },
        }
    }
}

// ---------------------------------------------------------------------
// 4×4 matrices, column-major (`m[c * 4 + r]`), with the rounding of the
// official server's matrix library: each sum is formed innermost first.

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mat([f64; 16]);

const IDENTITY: Mat = Mat([
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
]);

/// The cosine for a sine already known, as the matrix library forms it:
/// from the sine, with the sign of the angle's quadrant.
pub(crate) fn cos_from_sin(sin: f64, angle: f64) -> f64 {
    use std::f64::consts::{FRAC_PI_2, PI};
    let two_pi = PI + PI;
    let cos = (1.0 - sin * sin).sqrt();
    let a = angle + FRAC_PI_2;
    let mut b = a - ((a / two_pi) as i32) as f64 * two_pi;
    if b < 0.0 {
        b += two_pi;
    }
    if b >= PI { -cos } else { cos }
}

impl Mat {
    fn at(&self, c: usize, r: usize) -> f64 {
        self.0[c * 4 + r]
    }

    /// A perspective volume between the planes `near` and `far`.
    fn frustum(left: f64, right: f64, bottom: f64, top: f64, near: f64, far: f64) -> Mat {
        let mut m = IDENTITY;
        m.0[0] = (near + near) / (right - left);
        m.0[5] = (near + near) / (top - bottom);
        m.0[8] = (right + left) / (right - left);
        m.0[9] = (top + bottom) / (top - bottom);
        m.0[10] = (far + near) / (near - far);
        m.0[14] = (far + far) * near / (near - far);
        m.0[11] = -1.0;
        m.0[15] = 0.0;
        m
    }

    /// A box-shaped volume.
    fn ortho(left: f64, right: f64, bottom: f64, top: f64, near: f64, far: f64) -> Mat {
        let mut m = IDENTITY;
        m.0[0] = 2.0 / (right - left);
        m.0[5] = 2.0 / (top - bottom);
        m.0[10] = 2.0 / (near - far);
        m.0[12] = (right + left) / (left - right);
        m.0[13] = (top + bottom) / (bottom - top);
        m.0[14] = (far + near) / (near - far);
        m
    }

    /// Turns about the x axis (after this matrix's own transform).
    fn rotate_x(&mut self, ang: f64) {
        let s = ang.sin();
        let c = cos_from_sin(s, ang);
        for r in 0..4 {
            let (a, b) = (self.0[4 + r], self.0[8 + r]);
            self.0[8 + r] = a * -s + b * c;
            self.0[4 + r] = a * c + b * s;
        }
    }

    fn rotate_y(&mut self, ang: f64) {
        let s = ang.sin();
        let c = cos_from_sin(s, ang);
        for r in 0..4 {
            let (a, b) = (self.0[r], self.0[8 + r]);
            self.0[r] = a * c + b * -s;
            self.0[8 + r] = a * s + b * c;
        }
    }

    fn rotate_z(&mut self, ang: f64) {
        let s = ang.sin();
        let c = cos_from_sin(s, ang);
        for r in 0..4 {
            let (a, b) = (self.0[r], self.0[4 + r]);
            self.0[r] = a * c + b * s;
            self.0[4 + r] = a * -s + b * c;
        }
    }

    /// A view looking along `dir` with `up` for up.
    fn look_along(dir: [f64; 3], up: [f64; 3]) -> Mat {
        let inv = 1.0 / (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        let d = [dir[0] * -inv, dir[1] * -inv, dir[2] * -inv];
        let mut l = [
            up[1] * d[2] - up[2] * d[1],
            up[2] * d[0] - up[0] * d[2],
            up[0] * d[1] - up[1] * d[0],
        ];
        let inv = 1.0 / (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        for v in &mut l {
            *v *= inv;
        }
        let u = [
            d[1] * l[2] - d[2] * l[1],
            d[2] * l[0] - d[0] * l[2],
            d[0] * l[1] - d[1] * l[0],
        ];
        Mat([
            l[0], u[0], d[0], 0.0, l[1], u[1], d[1], 0.0, l[2], u[2], d[2], 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Moves by (x, y, z) before this matrix's own transform.
    fn translate(&mut self, x: f64, y: f64, z: f64) {
        for r in 0..4 {
            self.0[12 + r] =
                self.0[r] * x + (self.0[4 + r] * y + (self.0[8 + r] * z + self.0[12 + r]));
        }
    }

    /// `self × o`.
    fn mul(&self, o: &Mat) -> Mat {
        let mut n = [0.0; 16];
        for c in 0..4 {
            for r in 0..4 {
                n[c * 4 + r] = self.at(0, r) * o.at(c, 0)
                    + (self.at(1, r) * o.at(c, 1)
                        + (self.at(2, r) * o.at(c, 2) + self.at(3, r) * o.at(c, 3)));
            }
        }
        Mat(n)
    }

    /// The inverse of any matrix.
    fn invert(&self) -> Mat {
        let m = |c: usize, r: usize| self.at(c, r);
        let a = m(0, 0) * m(1, 1) - m(0, 1) * m(1, 0);
        let b = m(0, 0) * m(1, 2) - m(0, 2) * m(1, 0);
        let c = m(0, 0) * m(1, 3) - m(0, 3) * m(1, 0);
        let d = m(0, 1) * m(1, 2) - m(0, 2) * m(1, 1);
        let e = m(0, 1) * m(1, 3) - m(0, 3) * m(1, 1);
        let f = m(0, 2) * m(1, 3) - m(0, 3) * m(1, 2);
        let g = m(2, 0) * m(3, 1) - m(2, 1) * m(3, 0);
        let h = m(2, 0) * m(3, 2) - m(2, 2) * m(3, 0);
        let i = m(2, 0) * m(3, 3) - m(2, 3) * m(3, 0);
        let j = m(2, 1) * m(3, 2) - m(2, 2) * m(3, 1);
        let k = m(2, 1) * m(3, 3) - m(2, 3) * m(3, 1);
        let l = m(2, 2) * m(3, 3) - m(2, 3) * m(3, 2);
        let det = 1.0 / (a * l - b * k + c * j + d * i - e * h + f * g);
        Mat([
            (m(1, 1) * l + (-m(1, 2) * k + m(1, 3) * j)) * det,
            (-m(0, 1) * l + (m(0, 2) * k + -m(0, 3) * j)) * det,
            (m(3, 1) * f + (-m(3, 2) * e + m(3, 3) * d)) * det,
            (-m(2, 1) * f + (m(2, 2) * e + -m(2, 3) * d)) * det,
            (-m(1, 0) * l + (m(1, 2) * i + -m(1, 3) * h)) * det,
            (m(0, 0) * l + (-m(0, 2) * i + m(0, 3) * h)) * det,
            (-m(3, 0) * f + (m(3, 2) * c + -m(3, 3) * b)) * det,
            (m(2, 0) * f + (-m(2, 2) * c + m(2, 3) * b)) * det,
            (m(1, 0) * k + (-m(1, 1) * i + m(1, 3) * g)) * det,
            (-m(0, 0) * k + (m(0, 1) * i + -m(0, 3) * g)) * det,
            (m(3, 0) * e + (-m(3, 1) * c + m(3, 3) * a)) * det,
            (-m(2, 0) * e + (m(2, 1) * c + -m(2, 3) * a)) * det,
            (-m(1, 0) * j + (m(1, 1) * h + -m(1, 2) * g)) * det,
            (m(0, 0) * j + (-m(0, 1) * h + m(0, 2) * g)) * det,
            (-m(3, 0) * d + (m(3, 1) * b + -m(3, 2) * a)) * det,
            (m(2, 0) * d + (-m(2, 1) * b + m(2, 2) * a)) * det,
        ])
    }

    /// The inverse of a matrix whose last row is (0, 0, 0, 1).
    fn invert_affine(&self) -> Mat {
        let m = |c: usize, r: usize| self.at(c, r);
        let (m00, m01, m02) = (m(0, 0), m(0, 1), m(0, 2));
        let (m10, m11, m12) = (m(1, 0), m(1, 1), m(1, 2));
        let (m20, m21, m22) = (m(2, 0), m(2, 1), m(2, 2));
        let (m30, m31, m32) = (m(3, 0), m(3, 1), m(3, 2));
        let m11m00 = m00 * m11;
        let m10m01 = m01 * m10;
        let m10m02 = m02 * m10;
        let m12m00 = m00 * m12;
        let m12m01 = m01 * m12;
        let m11m02 = m02 * m11;
        let s = 1.0 / ((m11m00 - m10m01) * m22 + (m10m02 - m12m00) * m21 + (m12m01 - m11m02) * m20);
        let m10m22 = m10 * m22;
        let m10m21 = m10 * m21;
        let m11m22 = m11 * m22;
        let m11m20 = m11 * m20;
        let m12m21 = m12 * m21;
        let m12m20 = m12 * m20;
        let m20m02 = m20 * m02;
        let m20m01 = m20 * m01;
        let m21m02 = m21 * m02;
        let m21m00 = m21 * m00;
        let m22m01 = m22 * m01;
        let m22m00 = m22 * m00;
        Mat([
            (m11m22 - m12m21) * s,
            (m21m02 - m22m01) * s,
            (m12m01 - m11m02) * s,
            0.0,
            (m12m20 - m10m22) * s,
            (m22m00 - m20m02) * s,
            (m10m02 - m12m00) * s,
            0.0,
            (m10m21 - m11m20) * s,
            (m20m01 - m21m00) * s,
            (m11m00 - m10m01) * s,
            0.0,
            (m10m22 * m31 - m10m21 * m32 + m11m20 * m32 - m11m22 * m30 + m12m21 * m30
                - m12m20 * m31)
                * s,
            (m20m02 * m31 - m20m01 * m32 + m21m00 * m32 - m21m02 * m30 + m22m01 * m30
                - m22m00 * m31)
                * s,
            (m11m02 * m30 - m12m01 * m30 + m12m00 * m31 - m10m02 * m31 + m10m01 * m32
                - m11m00 * m32)
                * s,
            1.0,
        ])
    }

    fn transform(&self, v: [f64; 4]) -> [f64; 4] {
        let mut o = [0.0; 4];
        for (r, x) in o.iter_mut().enumerate() {
            *x = self.at(0, r) * v[0]
                + (self.at(1, r) * v[1] + (self.at(2, r) * v[2] + self.at(3, r) * v[3]));
        }
        o
    }

    /// Places a unit cube on a box at `at`.
    fn model(at: [f64; 3], b: &Aabb) -> Mat {
        let mut m = IDENTITY;
        m.0[0] = b[3] - b[0];
        m.0[5] = b[4] - b[1];
        m.0[10] = b[5] - b[2];
        m.0[12] = at[0] + b[0];
        m.0[13] = at[1] + b[1];
        m.0[14] = at[2] + b[2];
        m
    }
}

/// The unit cube's corners and faces.
const CORNERS: [[f64; 4]; 8] = [
    [0.0, 1.0, 1.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
];
const FACES: [[usize; 4]; 6] = [
    [0, 1, 3, 2],
    [0, 4, 5, 1],
    [4, 5, 7, 6],
    [2, 3, 7, 6],
    [1, 3, 7, 5],
    [0, 2, 6, 4],
];

fn in_clip(v: &[f64; 4]) -> bool {
    v[0].abs() <= v[3].abs() && v[1].abs() <= v[3].abs() && v[2].abs() <= v[3].abs()
}

/// Keeps the part of a polygon (clip space) on the inner side of the
/// plane `component × sign ≤ w`.
fn clip(poly: &[[f64; 4]], i: usize, sign: f64, out: &mut Vec<[f64; 4]>) {
    out.clear();
    let Some(last) = poly.last() else {
        return;
    };
    let mut prev = *last;
    let mut prev_c = prev[i] * sign;
    let mut prev_in = prev_c <= prev[3];
    for v in poly {
        let c = v[i] * sign;
        let inside = c <= v[3];
        if inside != prev_in {
            let t = (prev[3] - prev_c) / (prev[3] - prev_c - (v[3] - c));
            let mut p = [0.0; 4];
            for k in 0..4 {
                p[k] = (v[k] - prev[k]) * t + prev[k];
            }
            out.push(p);
        }
        if inside {
            out.push(*v);
        }
        prev = *v;
        prev_c = c;
        prev_in = inside;
    }
}

/// A random point of a triangle (clip space), weighted as the official
/// server picks it.
fn random_in(rng: &mut impl Rng, a: &[f64; 4], b: &[f64; 4], c: &[f64; 4]) -> [f64; 4] {
    let p: f64 = rng.r#gen();
    let q = rng.r#gen::<f64>() * (1.0 - p);
    let pq = 1.0 - p - q;
    let mut o = [0.0; 4];
    for k in 0..4 {
        o[k] = a[k] * pq + b[k] * p + c[k] * q;
    }
    o
}

/// A random point of a quad: of one of its two halves, picked at random.
fn random_in_quad(rng: &mut impl Rng, q: &[[f64; 4]; 4]) -> [f64; 4] {
    let p: f64 = rng.r#gen();
    let r = rng.r#gen::<f64>() * (1.0 - p);
    let pr = 1.0 - p - r;
    let (b, c) = if rng.r#gen::<bool>() {
        (&q[1], &q[2])
    } else {
        (&q[2], &q[3])
    };
    let mut o = [0.0; 4];
    for k in 0..4 {
        o[k] = q[0][k] * pr + b[k] * p + c[k] * r;
    }
    o
}

fn to_world(m: &Mat, v: [f64; 4]) -> [f64; 3] {
    let t = m.transform(v);
    let inv = 1.0 / t[3];
    [t[0] * inv, t[1] * inv, t[2] * inv]
}

/// A view volume set up for one tick: what it projects and where its
/// sight starts.
#[derive(Clone, Debug)]
struct Lens {
    pv: Mat,
    inv: Mat,
    origin: [f64; 3],
    sight: bool,
}

impl Lens {
    /// The nearest seen point of a box shown in the volume, `None` when
    /// none of it is.
    fn test_box(&self, scene: &dyn Scene, at: [f64; 3], b: &Aabb) -> Option<[f64; 3]> {
        let pvm = self.pv.mul(&Mat::model(at, b));
        let mut rng = rand::thread_rng();
        let mut best = f64::INFINITY;
        let mut hit = None;
        let (mut poly, mut aux) = (Vec::with_capacity(16), Vec::with_capacity(16));
        for face in FACES {
            let q = face.map(|i| pvm.transform(CORNERS[i]));
            let point = if q.iter().all(in_clip) {
                random_in_quad(&mut rng, &q)
            } else {
                poly.clear();
                poly.extend_from_slice(&q);
                let mut shown = true;
                for i in 0..3 {
                    clip(&poly, i, 1.0, &mut aux);
                    if aux.is_empty() {
                        shown = false;
                        break;
                    }
                    clip(&aux, i, -1.0, &mut poly);
                    if poly.is_empty() {
                        shown = false;
                        break;
                    }
                }
                if !shown || poly.len() < 3 {
                    continue;
                }
                random_in(&mut rng, &poly[0], &poly[1], &poly[2])
            };
            let w = to_world(&self.inv, point);
            let d = [
                self.origin[0] - w[0],
                self.origin[1] - w[1],
                self.origin[2] - w[2],
            ];
            let dist = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            if !(dist >= best) && (!self.sight || sight(scene, self.origin, w)) {
                best = dist;
                hit = Some(w);
            }
        }
        hit
    }
}

/// Whether the segment passes no solid block's hit boxes. Cells not
/// loaded and unknown types let it through; each cell's boxes are placed
/// at that cell.
pub fn sight(scene: &dyn Scene, from: [f64; 3], to: [f64; 3]) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    walk_cells(from, d, length, |x, y, z| {
        let Some(c) = scene.cell(x, y, z) else {
            return true;
        };
        if scene.solid(c.id) != Some(true) {
            return true;
        }
        let Some(boxes) = scene.hit_boxes(c.id, c.rot) else {
            return true;
        };
        let o = [x as f64, y as f64, z as f64];
        !boxes.iter().any(|b| {
            segment_meets(
                from,
                to,
                &[
                    b[0] + o[0],
                    b[1] + o[1],
                    b[2] + o[2],
                    b[3] + o[0],
                    b[4] + o[1],
                    b[5] + o[2],
                ],
            )
        })
    })
}

/// Whether the segment `from` → `to` meets a box (world coordinates).
fn segment_meets(from: [f64; 3], to: [f64; 3], b: &Aabb) -> bool {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for i in 0..3 {
        let d = to[i] - from[i];
        if d.abs() < 1.0e-10 {
            if from[i] < b[i] || from[i] > b[i + 3] {
                return false;
            }
        } else {
            let mut t1 = (b[i] - from[i]) / d;
            let mut t2 = (b[i + 3] - from[i]) / d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            lo = lo.max(t1);
            hi = hi.min(t2);
            if lo > hi {
                return false;
            }
        }
    }
    true
}

/// Visits the cells a ray `from + t·d` passes, over `length` along it
/// (the ray's own length when `d` is the whole segment); stops early (and
/// returns false) when `visit` does. A zero `d` visits nothing.
fn walk_cells(
    from: [f64; 3],
    d: [f64; 3],
    length: f64,
    mut visit: impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    const E: f64 = 1.0e-15;
    let ge = |a: f64, b: f64| a >= b - E;
    let le = |a: f64, b: f64| a <= b + E;
    let max = length / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let mut c = [
        from[0].floor() as i32,
        from[1].floor() as i32,
        from[2].floor() as i32,
    ];
    let mut q = [
        from[0] - c[0] as f64,
        from[1] - c[1] as f64,
        from[2] - c[2] as f64,
    ];
    let mut t_sum = 0.0;
    while t_sum <= max {
        // The exit through the cell's farthest face along the ray.
        let mut far = 0.0f64;
        for i in 0..3 {
            let (u, v) = match i {
                0 => (2, 1),
                1 => (0, 2),
                _ => (0, 1),
            };
            let t = if d[i] < 0.0 {
                -q[i] / d[i]
            } else if d[i] > 0.0 {
                (1.0 - q[i]) / d[i]
            } else {
                continue;
            };
            let (a, b) = (q[u] + d[u] * t, q[v] + d[v] * t);
            if t > far && ge(a, 0.0) && le(a, 1.0) && ge(b, 0.0) && le(b, 1.0) {
                far = t;
            }
        }
        let mut n = [q[0] + far * d[0], q[1] + far * d[1], q[2] + far * d[2]];
        if !visit(c[0], c[1], c[2]) {
            return false;
        }
        for i in 0..3 {
            if d[i] < 0.0 && le(n[i], 0.0) {
                n[i] += 1.0;
                c[i] -= 1;
            } else if d[i] > 0.0 && ge(n[i], 1.0) {
                n[i] -= 1.0;
                c[i] += 1;
            }
        }
        t_sum += far;
        q = n;
    }
    true
}

/// Where a volume centred on the attacker sits: its feet, or an offset
/// turned with its head.
fn placed(pose: &Pose, offset: [f64; 3], extra_yaw: f64) -> [f64; 3] {
    if offset == [0.0; 3] {
        return pose.at;
    }
    let ang = pose.yaw as f64 + extra_yaw;
    let s = ang.sin();
    let c = cos_from_sin(s, ang);
    [
        offset[0] * c + offset[2] * s + pose.at[0],
        offset[1] + pose.at[1],
        -offset[0] * s + offset[2] * c + pose.at[2],
    ]
}

/// A volume running over one step: what it carries from tick to tick.
#[derive(Clone, Debug, Default)]
pub struct Sweep {
    last: f32,
    /// The share of the run time gone so far.
    share: f64,
    lens: Option<Lens>,
    /// The ray's nearest entity so far (with its squared distance and the
    /// point met) and the block it stops at this tick.
    ray_best: Option<(Body, f64, [f64; 3])>,
    ray_block: Option<[i32; 3]>,
    ring_radius: f64,
    ring_heading: Option<f64>,
    ring_found: HashSet<i32>,
}

impl Sweep {
    /// The volume as it stands at `time` (seconds into the step, at most
    /// its run time).
    pub fn tick(&mut self, shape: &Shape, scene: &dyn Scene, time: f32, run_time: f32) {
        let pose = scene.pose();
        match shape {
            Shape::Arc {
                length,
                turn,
                start,
                end,
                top,
                bottom,
                yaw_start,
                pitch,
                roll,
                sight,
                ignore_pitch,
                ignore_yaw,
                feet,
            } => {
                let eye = if *feet { pose.at } else { eyes(&pose) };
                let delta = time - self.last;
                self.last = time;
                let share = delta / run_time;
                let stretch = start / end;
                let yaw_delta = length * share as f64;
                let yaw_sum = length * self.share;
                let arc = 2.0 * end * yaw_delta / std::f32::consts::PI as f64;
                let yaw = (yaw_sum + yaw_delta + yaw_start) * turn;
                let side = arc * stretch;
                let mut proj = Mat::frustum(
                    -side,
                    side,
                    -(bottom * stretch),
                    top * stretch,
                    *start,
                    *end,
                );
                proj.rotate_x(-pitch);
                proj.rotate_y(-yaw);
                proj.rotate_z(-roll);
                self.lens = Some(lens(
                    proj,
                    &pose,
                    eye,
                    *sight,
                    *ignore_yaw,
                    *ignore_pitch,
                    false,
                ));
                self.share += share as f64;
            }
            Shape::Thrust {
                top,
                bottom,
                left,
                right,
                yaw,
                pitch,
                roll,
                start,
                end,
                sight,
                ignore_pitch,
                ignore_yaw,
                feet,
            } => {
                let eye = if *feet { pose.at } else { eyes(&pose) };
                let delta = time - self.last;
                self.last = time;
                let share = delta / run_time;
                let span = end - start;
                let near = self.share.min(1.0) * span + start;
                let done = if time >= run_time {
                    1.0
                } else {
                    (self.share + share as f64).min(1.0)
                };
                let far = done * span + start;
                let mut proj = Mat::ortho(-left, *right, -bottom, *top, near, far);
                proj.rotate_z(-roll);
                proj.rotate_x(-pitch);
                proj.rotate_y(-yaw);
                self.lens = Some(lens(
                    proj,
                    &pose,
                    eye,
                    *sight,
                    *ignore_yaw,
                    *ignore_pitch,
                    true,
                ));
                self.share += share as f64;
            }
            Shape::Sphere { .. } | Shape::Cylinder { .. } => {}
            Shape::Ray {
                offset,
                distance,
                ignore_fluids,
                ignore_empty,
            } => {
                let from = placed(&pose, *offset, 0.0);
                let d = look(pose.pitch, pose.yaw);
                let reach = *distance as f64;
                self.ray_block = ray_block(scene, from, d, reach, *ignore_fluids, *ignore_empty);
                let mid = [
                    from[0] + d[0] * reach * 0.5,
                    from[1] + d[1] * reach * 0.5,
                    from[2] + d[2] * reach * 0.5,
                ];
                for b in scene.bodies_near(mid, reach * 0.6) {
                    if b.id == pose.id {
                        continue;
                    }
                    let Some(hb) = b.hitbox else { continue };
                    if let Some(t) = ray_enters(from, d, b.at, &hb) {
                        let h = [from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t];
                        let e = [h[0] - from[0], h[1] - from[1], h[2] - from[2]];
                        let dist = e[0] * e[0] + e[1] * e[1] + e[2] * e[2];
                        if self
                            .ray_best
                            .as_ref()
                            .is_none_or(|(_, best, _)| !(dist >= *best))
                        {
                            self.ray_best = Some((b, dist, h));
                        }
                    }
                }
                if let (Some((_, best, _)), Some(c)) = (&self.ray_best, self.ray_block) {
                    let e = [
                        c[0] as f64 + 0.5 - from[0],
                        c[1] as f64 + 0.5 - from[1],
                        c[2] as f64 + 0.5 - from[2],
                    ];
                    if !(e[0] * e[0] + e[1] * e[1] + e[2] * e[2] < *best) {
                        self.ray_block = None;
                    }
                }
            }
            Shape::Ring {
                min_radius,
                max_radius,
                ..
            } => {
                let progress = if run_time > 0.0 {
                    (time / run_time).clamp(0.0, 1.0) as f64
                } else {
                    1.0
                };
                self.ring_radius =
                    *min_radius as f64 + (*max_radius - *min_radius) as f64 * progress;
                if self.ring_heading.is_none() {
                    let yaw_offset = match shape {
                        Shape::Ring { yaw_offset, .. } => *yaw_offset,
                        _ => 0.0,
                    };
                    self.ring_heading = Some(pose.yaw as f64 + yaw_offset + std::f64::consts::PI);
                }
            }
        }
    }

    /// The entities the volume holds now (with the point found on each),
    /// among those `keep` lets through.
    pub fn entities(
        &mut self,
        shape: &Shape,
        scene: &dyn Scene,
        keep: &dyn Fn(&Body) -> bool,
    ) -> Vec<(Body, [f64; 3])> {
        let pose = scene.pose();
        let mut out = Vec::new();
        match shape {
            Shape::Arc { end, .. } | Shape::Thrust { end, .. } => {
                let Some(lens) = &self.lens else {
                    return out;
                };
                for b in scene.bodies_near(eyes(&pose), end + 3.0) {
                    if !keep(&b) {
                        continue;
                    }
                    let Some(hb) = b.hitbox else { continue };
                    if let Some(h) = lens.test_box(scene, b.at, &hb) {
                        out.push((b, h));
                    }
                }
            }
            Shape::Sphere { range, offset } => {
                let at = placed(&pose, *offset, 0.0);
                for b in scene.bodies_near(at, *range as f64) {
                    if keep(&b) {
                        out.push((b, at));
                    }
                }
            }
            Shape::Cylinder {
                range,
                height,
                offset,
            } => {
                let at = placed(&pose, *offset, 0.0);
                let (r, h) = (*range as f64, *height as f64);
                let min = [at[0] - r, at[1], at[2] - r];
                let max = [at[0] + r, at[1] + h, at[2] + r];
                for b in scene.bodies_in(min, max) {
                    if !keep(&b) || b.dead || b.invulnerable {
                        continue;
                    }
                    let d = [b.at[0] - at[0], b.at[1] - at[1], b.at[2] - at[2]];
                    if d[0] * d[0] + d[2] * d[2] <= r * r && d[1] <= h && d[1] >= 0.0 {
                        out.push((b, at));
                    }
                }
            }
            Shape::Ray { .. } => {
                if self.ray_block.is_none()
                    && let Some((b, _, h)) = &self.ray_best
                    && keep(b)
                {
                    out.push((b.clone(), *h));
                }
            }
            Shape::Ring {
                width,
                height,
                angle,
                offset,
                yaw_offset,
                ..
            } => {
                let at = placed(&pose, *offset, *yaw_offset);
                let half = *width as f64 / 2.0;
                let outer = self.ring_radius + half;
                let inner = (self.ring_radius - half).max(0.0);
                let full = *angle >= 6.2830853071795865;
                let heading = self.ring_heading.unwrap_or(0.0);
                let (fx, fz) = (heading.sin(), heading.cos());
                let cos_half = (angle / 2.0).cos();
                let h = *height as f64;
                let min = [at[0] - outer, at[1], at[2] - outer];
                let max = [at[0] + outer, at[1] + h, at[2] + outer];
                for b in scene.bodies_in(min, max) {
                    if !keep(&b) || self.ring_found.contains(&b.id) || b.dead || b.invulnerable {
                        continue;
                    }
                    let d = [b.at[0] - at[0], b.at[1] - at[1], b.at[2] - at[2]];
                    let flat = d[0] * d[0] + d[2] * d[2];
                    if flat >= inner * inner
                        && flat <= outer * outer
                        && d[1] <= h
                        && d[1] >= 0.0
                        && within(d[0], d[2], full, fx, fz, cos_half)
                    {
                        self.ring_found.insert(b.id);
                        out.push((b, at));
                    }
                }
            }
        }
        out
    }

    /// The blocks the volume holds now: (the cell found, its block's
    /// origin cell).
    pub fn blocks(&mut self, shape: &Shape, scene: &dyn Scene) -> Vec<([i32; 3], [i32; 3])> {
        let pose = scene.pose();
        let mut out = Vec::new();
        let base = |x: i32, y: i32, z: i32| -> ([i32; 3], [i32; 3]) {
            let f = scene.cell(x, y, z).map_or([0; 3], |c| c.filler);
            ([x, y, z], [x - f[0], y - f[1], z - f[2]])
        };
        match shape {
            Shape::Arc { start, end, .. } | Shape::Thrust { start, end, .. } => {
                let Some(lens) = &self.lens else {
                    return out;
                };
                let at = eyes(&pose);
                let range = start + end;
                let lo = [
                    (at[0] - range).floor() as i32,
                    (at[1] - range).floor() as i32,
                    (at[2] - range).floor() as i32,
                ];
                let hi = [
                    (at[0] + range).floor() as i32,
                    (at[1] + range).floor() as i32,
                    (at[2] + range).floor() as i32,
                ];
                for x in lo[0]..hi[0] {
                    for y in lo[1]..hi[1] {
                        for z in lo[2]..hi[2] {
                            let Some(c) = scene.cell(x, y, z) else {
                                continue;
                            };
                            if c.id == 0 {
                                continue;
                            }
                            let Some(boxes) = scene.hit_boxes(c.id, c.rot) else {
                                continue;
                            };
                            let o = [x - c.filler[0], y - c.filler[1], z - c.filler[2]];
                            let origin = [o[0] as f64, o[1] as f64, o[2] as f64];
                            if boxes
                                .iter()
                                .any(|b| lens.test_box(scene, origin, b).is_some())
                            {
                                out.push(([x, y, z], o));
                            }
                        }
                    }
                }
            }
            Shape::Sphere { range, offset } => {
                let at = placed(&pose, *offset, 0.0);
                let c = [
                    at[0].floor() as i32,
                    at[1].floor() as i32,
                    at[2].floor() as i32,
                ];
                let r = *range as i32;
                for x in -r..=r {
                    for y in -r..=r {
                        for z in -r..=r {
                            if (x * x + y * y + z * z) as f64 <= (r * r) as f64 {
                                out.push(base(c[0] + x, c[1] + y, c[2] + z));
                            }
                        }
                    }
                }
            }
            Shape::Cylinder {
                range,
                height,
                offset,
            } => {
                let at = placed(&pose, *offset, 0.0);
                let r = *range as f64;
                let (lo, hi, top) = (
                    (-r).floor() as i32,
                    r.floor() as i32,
                    (*height as f64).floor() as i32,
                );
                let r2 = range * range;
                for x in lo..hi {
                    for y in 0..top {
                        for z in lo..hi {
                            if ((x * x + z * z) as f32) <= r2 {
                                out.push(base(
                                    (at[0] + x as f64).floor() as i32,
                                    (at[1] + y as f64).floor() as i32,
                                    (at[2] + z as f64).floor() as i32,
                                ));
                            }
                        }
                    }
                }
            }
            Shape::Ray { .. } => {
                if let Some(c) = self.ray_block {
                    out.push(base(c[0], c[1], c[2]));
                }
            }
            Shape::Ring {
                width,
                height,
                angle,
                offset,
                yaw_offset,
                ..
            } => {
                let at = placed(&pose, *offset, *yaw_offset);
                let half = *width as f64 / 2.0;
                let outer = self.ring_radius + half;
                let inner = (self.ring_radius - half).max(0.0);
                let full = *angle >= 6.2830853071795865;
                let heading = self.ring_heading.unwrap_or(0.0);
                let (fx, fz) = (heading.sin(), heading.cos());
                let cos_half = (angle / 2.0).cos();
                let (lo, hi) = ((-outer).floor() as i32, outer.floor() as i32);
                let top = (*height as f64).floor() as i32;
                for x in lo..hi {
                    for y in 0..top {
                        for z in lo..hi {
                            let flat = x as f64 * x as f64 + z as f64 * z as f64;
                            if flat >= inner * inner
                                && flat <= outer * outer
                                && within(x as f64, z as f64, full, fx, fz, cos_half)
                            {
                                out.push(base(
                                    (at[0] + x as f64).floor() as i32,
                                    (at[1] + y as f64).floor() as i32,
                                    (at[2] + z as f64).floor() as i32,
                                ));
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

/// The unit direction of a pitch and yaw, formed in single precision with
/// the table sine and cosine as the official server forms it.
fn look(pitch: f32, yaw: f32) -> [f64; 3] {
    use crate::trig::{cos, sin};
    let len = cos(pitch);
    [
        (len * -sin(yaw)) as f64,
        sin(pitch) as f64,
        (len * -cos(yaw)) as f64,
    ]
}

/// The attacker's eyes.
fn eyes(pose: &Pose) -> [f64; 3] {
    [pose.at[0], pose.at[1] + pose.eye as f64, pose.at[2]]
}

/// The volume set up from its projection, looking out from `eye` along the
/// attacker's head.
fn lens(
    proj: Mat,
    pose: &Pose,
    eye: [f64; 3],
    sight: bool,
    ignore_yaw: bool,
    ignore_pitch: bool,
    affine: bool,
) -> Lens {
    let yaw = if ignore_yaw { 0.0 } else { pose.yaw };
    let pitch = if ignore_pitch { 0.0 } else { pose.pitch };
    let dir = look(pitch, yaw);
    let mut view = Mat::look_along(dir, [0.0, 1.0, 0.0]);
    view.translate(-eye[0], -eye[1], -eye[2]);
    let pv = proj.mul(&view);
    Lens {
        inv: if affine {
            pv.invert_affine()
        } else {
            pv.invert()
        },
        pv,
        origin: eye,
        sight,
    }
}

/// Whether (dx, dz) lies within the ring's angle around its heading.
fn within(dx: f64, dz: f64, full: bool, fx: f64, fz: f64, cos_half: f64) -> bool {
    if full {
        return true;
    }
    let d2 = dx * dx + dz * dz;
    if d2 < 1.0e-9 {
        return true;
    }
    let inv = 1.0 / d2.sqrt();
    dx * inv * fx + dz * inv * fz >= cos_half
}

/// Where along the ray (`from + t·d`, `t ≥ 0`) it enters a box at `at`.
fn ray_enters(from: [f64; 3], d: [f64; 3], at: [f64; 3], b: &Aabb) -> Option<f64> {
    let (mut lo, mut hi) = (0.0f64, f64::MAX);
    for i in 0..3 {
        let (min, max) = (at[i] + b[i], at[i] + b[i + 3]);
        if d[i].abs() >= 1.0e-5 {
            let t1 = (min - from[i]) / d[i];
            let t2 = (max - from[i]) / d[i];
            let (a, z) = if t2 >= t1 { (t1, t2) } else { (t2, t1) };
            if a > lo {
                lo = a;
            }
            if z < hi {
                hi = z;
            }
            if lo > hi {
                return None;
            }
        } else if from[i] < min || from[i] > max {
            return None;
        }
    }
    (lo >= 0.0).then_some(lo)
}

/// The first block cell a ray stops at within `reach`, `None` when it
/// stops at none. A cell not loaded stops it at the cell before.
fn ray_block(
    scene: &dyn Scene,
    from: [f64; 3],
    d: [f64; 3],
    reach: f64,
    ignore_fluids: bool,
    ignore_empty: bool,
) -> Option<[i32; 3]> {
    let mut last = [0i32; 3];
    let mut stop = None;
    let through = walk_cells(from, d, reach, |x, y, z| {
        let Some(c) = scene.cell(x, y, z) else {
            stop = Some(last);
            return false;
        };
        last = [x, y, z];
        if c.id == 0 {
            return true;
        }
        let empty = scene.solid(c.id) != Some(true);
        if ignore_fluids && empty && c.fluid != 0 {
            return true;
        }
        if ignore_empty && empty {
            return true;
        }
        stop = Some(last);
        false
    });
    if through { None } else { stop }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat open world: no blocks, a list of entities.
    struct Open {
        pose: Pose,
        bodies: Vec<Body>,
        walls: Vec<[i32; 3]>,
    }

    impl Scene for Open {
        fn pose(&self) -> Pose {
            self.pose
        }
        fn bodies_near(&self, c: [f64; 3], range: f64) -> Vec<Body> {
            self.bodies
                .iter()
                .filter(|b| {
                    let d = [b.at[0] - c[0], b.at[1] - c[1], b.at[2] - c[2]];
                    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < range * range
                })
                .cloned()
                .collect()
        }
        fn bodies_in(&self, min: [f64; 3], max: [f64; 3]) -> Vec<Body> {
            self.bodies
                .iter()
                .filter(|b| (0..3).all(|i| b.at[i] >= min[i] && b.at[i] <= max[i]))
                .cloned()
                .collect()
        }
        fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
            Some(Cell {
                id: if self.walls.contains(&[x, y, z]) {
                    5
                } else {
                    0
                },
                ..Default::default()
            })
        }
        fn solid(&self, id: i32) -> Option<bool> {
            Some(id != 0)
        }
        fn hit_boxes(&self, id: i32, _rot: i32) -> Option<Vec<Aabb>> {
            (id != 0).then(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
        }
    }

    const PLAYER_BOX: Aabb = [-0.3, 0.0, -0.3, 0.3, 1.8, 0.3];

    fn player(id: i32, at: [f64; 3]) -> Body {
        Body {
            id,
            at,
            hitbox: Some(PLAYER_BOX),
            player: true,
            attackable: true,
            ..Default::default()
        }
    }

    /// The black wolf's bite: a 30° arc from 0.5 to 2 blocks, swept right
    /// to left over 0.167 s, rolled on its side.
    fn bite() -> Shape {
        Shape::from_asset(&serde_json::json!({
            "Id": "Horizontal",
            "Direction": "ToLeft",
            "TestLineOfSight": true,
            "ExtendTop": 0.5,
            "ExtendBottom": 0.5,
            "StartDistance": 0.5,
            "EndDistance": 2,
            "Length": 30,
            "RollOffset": 90,
            "YawStartOffset": -15
        }))
        .unwrap()
    }

    /// Runs a whole step at 30 ticks a second; the entities found, by
    /// tick.
    fn run(shape: &Shape, scene: &Open, run_time: f32, first: f32) -> Vec<(usize, i32)> {
        let mut s = Sweep::default();
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let mut time = first;
        let mut tick = 0;
        loop {
            let t = time.min(run_time);
            s.tick(shape, scene, t, run_time);
            for (b, _) in s.entities(shape, scene, &|b| b.id != 1) {
                if seen.insert(b.id) {
                    found.push((tick, b.id));
                }
            }
            if time >= run_time {
                break;
            }
            time += 1.0 / 30.0;
            tick += 1;
        }
        found
    }

    /// A wolf (eyes 0.6 high) facing north (yaw 0 looks along −z).
    fn wolf_scene(target: [f64; 3]) -> Open {
        Open {
            pose: Pose {
                id: 1,
                at: [0.5, 64.0, 0.5],
                eye: 0.6,
                yaw: 0.0,
                pitch: 0.0,
            },
            bodies: vec![player(2, target)],
            walls: Vec::new(),
        }
    }

    #[test]
    fn the_bite_reaches_a_player_in_front_within_its_length() {
        for dz in [0.8, 1.0, 1.5, 2.0] {
            let s = wolf_scene([0.5, 64.0, 0.5 - dz]);
            let hits = run(&bite(), &s, 0.167, 1.0 / 30.0);
            assert_eq!(hits.len(), 1, "at {dz}: {hits:?}");
        }
    }

    #[test]
    fn the_bite_misses_a_player_out_of_reach_or_behind() {
        for at in [[0.5, 64.0, -2.9], [0.5, 64.0, 3.0], [3.5, 64.0, 0.5]] {
            let s = wolf_scene(at);
            assert!(run(&bite(), &s, 0.167, 1.0 / 30.0).is_empty(), "{at:?}");
        }
    }

    #[test]
    fn a_wall_between_stops_the_bite() {
        let mut s = wolf_scene([0.5, 64.0, -1.5]);
        // A wall right in front of the wolf's eyes, filling the arc.
        for x in -2..=2 {
            for y in 63..=66 {
                s.walls.push([x, y, -1]);
            }
        }
        assert!(run(&bite(), &s, 0.167, 1.0 / 30.0).is_empty());
        s.walls.clear();
        assert_eq!(run(&bite(), &s, 0.167, 1.0 / 30.0).len(), 1);
    }

    /// A level arc sweeps from right to left: a target to the right is
    /// met early, one to the left late. (The bite is rolled on its side:
    /// its sweep runs up or down instead.)
    #[test]
    fn the_arc_sweeps_over_its_run_time() {
        let level = Shape::from_asset(&serde_json::json!({
            "Id": "Horizontal", "Direction": "ToLeft", "ExtendTop": 0.5, "ExtendBottom": 0.5,
            "StartDistance": 0.5, "EndDistance": 2, "Length": 30, "YawStartOffset": -15
        }))
        .unwrap();
        // Facing −z, the right is +x. 2 blocks out, ±12° aside.
        let at = |deg: f64| {
            let a = deg.to_radians();
            [0.5 + 1.6 * a.sin(), 64.0, 0.5 - 1.6 * a.cos()]
        };
        let mut s = wolf_scene(at(12.0));
        s.bodies[0].hitbox = Some([-0.05, 0.0, -0.05, 0.05, 1.8, 0.05]);
        let right = run(&level, &s, 0.167, 1.0 / 30.0);
        s.bodies[0].at = at(-12.0);
        let left = run(&level, &s, 0.167, 1.0 / 30.0);
        assert_eq!(right.len(), 1);
        assert_eq!(left.len(), 1);
        assert!(right[0].0 < left[0].0, "{right:?} {left:?}");
    }

    #[test]
    fn a_thrust_reaches_out_over_time() {
        let shape = Shape::from_asset(&serde_json::json!({
            "Id": "Stab", "StartDistance": 0.1, "EndDistance": 3.0,
            "ExtendLeft": 0.3, "ExtendRight": 0.3, "ExtendTop": 0.3, "ExtendBottom": 0.3
        }))
        .unwrap();
        let near = run(&shape, &wolf_scene([0.5, 64.0, -0.2]), 0.3, 1.0 / 30.0);
        let far = run(&shape, &wolf_scene([0.5, 64.0, -2.0]), 0.3, 1.0 / 30.0);
        assert_eq!(near.len(), 1);
        assert_eq!(far.len(), 1);
        assert!(near[0].0 < far[0].0);
        assert!(run(&shape, &wolf_scene([0.5, 64.0, -3.6]), 0.3, 1.0 / 30.0).is_empty());
    }

    #[test]
    fn areas_find_by_position() {
        let circle =
            Shape::from_asset(&serde_json::json!({"Id": "AOECircle", "Range": 2.0})).unwrap();
        let s = wolf_scene([0.5, 64.0, -1.0]);
        assert_eq!(run(&circle, &s, 0.1, 0.0).len(), 1);
        let s = wolf_scene([0.5, 64.0, -1.6]);
        assert!(run(&circle, &s, 0.1, 0.0).is_empty());
        let cyl = Shape::from_asset(
            &serde_json::json!({"Id": "AOECylinder", "Range": 2.0, "Height": 1.0}),
        )
        .unwrap();
        assert_eq!(run(&cyl, &wolf_scene([2.0, 64.5, 0.5]), 0.1, 0.0).len(), 1);
        assert!(run(&cyl, &wolf_scene([2.0, 65.5, 0.5]), 0.1, 0.0).is_empty());
        assert!(run(&cyl, &wolf_scene([2.0, 63.9, 0.5]), 0.1, 0.0).is_empty());
    }

    #[test]
    fn a_ring_widens_and_finds_each_once() {
        let ring = Shape::from_asset(&serde_json::json!({
            "Id": "Donut", "MinRadius": 0.0, "MaxRadius": 4.0, "Width": 0.5, "Height": 2.0
        }))
        .unwrap();
        let mut s = wolf_scene([0.5, 64.0, -0.5]);
        s.bodies.push(player(3, [3.5, 64.0, 0.5]));
        let hits = run(&ring, &s, 0.3, 1.0 / 30.0);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].1, 2);
        assert!(hits[0].0 < hits[1].0);
        // A half ring opens ahead of the wolf.
        let half = Shape::from_asset(&serde_json::json!({
            "Id": "Donut", "MinRadius": 0.0, "MaxRadius": 4.0, "Width": 0.5, "Height": 2.0,
            "AngleDeg": 180
        }))
        .unwrap();
        let hits = run(&half, &wolf_scene([0.5, 64.0, -1.5]), 0.3, 1.0 / 30.0);
        assert_eq!(hits.len(), 1);
        assert!(run(&half, &wolf_scene([0.5, 64.0, 2.5]), 0.3, 1.0 / 30.0).is_empty());
    }

    #[test]
    fn a_ray_takes_the_nearest_entity_unless_a_block_is_nearer() {
        let ray = Shape::from_asset(&serde_json::json!({"Id": "Raycast", "Distance": 10})).unwrap();
        let mut s = wolf_scene([0.5, 64.0, -3.5]);
        s.pose.eye = 0.0;
        s.pose.at[1] = 64.5;
        s.bodies.push(player(3, [0.5, 64.0, -6.5]));
        let mut w = Sweep::default();
        w.tick(&ray, &s, 0.0, 0.0);
        let e = w.entities(&ray, &s, &|_| true);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].0.id, 2);
        assert!((e[0].1[2] - -3.2).abs() < 1e-9);
        s.walls.push([0, 64, -2]);
        let mut w = Sweep::default();
        w.tick(&ray, &s, 0.0, 0.0);
        assert!(w.entities(&ray, &s, &|_| true).is_empty());
        assert_eq!(w.blocks(&ray, &s), vec![([0, 64, -2], [0, 64, -2])]);
    }

    #[test]
    fn sight_is_cut_by_solid_boxes_only() {
        let mut s = wolf_scene([0.0; 3]);
        assert!(sight(&s, [0.5, 64.5, 0.5], [0.5, 64.5, -3.5]));
        s.walls.push([0, 64, -2]);
        assert!(!sight(&s, [0.5, 64.5, 0.5], [0.5, 64.5, -3.5]));
        assert!(sight(&s, [0.5, 64.5, 0.5], [0.5, 64.5, -0.9]));
        assert!(sight(&s, [1.5, 64.5, 0.5], [1.5, 64.5, -3.5]));
    }

    #[test]
    fn cells_are_walked_in_order() {
        let mut v = Vec::new();
        walk_cells([0.5, 0.5, 0.5], [2.0, 1.0, 0.0], 5f64.sqrt(), |x, y, z| {
            v.push([x, y, z]);
            true
        });
        assert_eq!(v, vec![[0, 0, 0], [1, 0, 0], [1, 1, 0], [2, 1, 0]]);
    }

    #[test]
    fn matrices_invert() {
        let mut p = Mat::frustum(-0.2, 0.2, -0.1, 0.3, 0.5, 2.0);
        p.rotate_x(0.3);
        p.rotate_y(-0.7);
        p.rotate_z(1.2);
        let mut v = Mat::look_along([0.3, -0.2, -0.9], [0.0, 1.0, 0.0]);
        v.translate(-3.0, -64.6, 7.0);
        let pv = p.mul(&v);
        let id = pv.mul(&pv.invert());
        for c in 0..4 {
            for r in 0..4 {
                let want = if c == r { 1.0 } else { 0.0 };
                assert!((id.at(c, r) - want).abs() < 1e-9, "{c} {r} {}", id.at(c, r));
            }
        }
        let mut o = Mat::ortho(-0.3, 0.3, -0.3, 0.3, 0.1, 2.0);
        o.rotate_z(0.4);
        let ov = o.mul(&v);
        let id = ov.mul(&ov.invert_affine());
        for c in 0..4 {
            for r in 0..4 {
                let want = if c == r { 1.0 } else { 0.0 };
                assert!((id.at(c, r) - want).abs() < 1e-9);
            }
        }
    }
}
