//! The official server's fast sine and cosine: a table of 4096 values
//! (Riven's well-known lookup method), so directions match it to the bit.

use std::sync::OnceLock;

const COUNT: usize = 4096;
const MASK: i32 = COUNT as i32 - 1;

struct Tables {
    sin: Vec<f32>,
    cos: Vec<f32>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let full = std::f64::consts::TAU as f32;
        let mut sin = vec![0f32; COUNT];
        let mut cos = vec![0f32; COUNT];
        for i in 0..COUNT {
            let a = (i as f32 + 0.5) / COUNT as f32 * full;
            sin[i] = (a as f64).sin() as f32;
            cos[i] = (a as f64).cos() as f32;
        }
        let deg = COUNT as f32 / 360.0;
        for d in (0..360).step_by(90) {
            let i = ((d as f32 * deg) as i32 & MASK) as usize;
            let r = d as f64 * std::f64::consts::PI / 180.0;
            sin[i] = r.sin() as f32;
            cos[i] = r.cos() as f32;
        }
        Tables { sin, cos }
    })
}

fn index(rad: f32) -> usize {
    let to_index = COUNT as f32 / std::f64::consts::TAU as f32;
    ((rad * to_index) as i32 & MASK) as usize
}

pub fn sin(rad: f32) -> f32 {
    tables().sin[index(rad)]
}

pub fn cos(rad: f32) -> f32 {
    tables().cos[index(rad)]
}

/// The direction a pitch and yaw look along (the official formula).
pub fn direction(pitch: f32, yaw: f32) -> [f64; 3] {
    let len = cos(pitch) as f64;
    [
        len * -(sin(yaw) as f64),
        sin(pitch) as f64,
        len * -(cos(yaw) as f64),
    ]
}

const ATAN_SIZE: usize = 100_000;

fn atan_table() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| {
        (0..=ATAN_SIZE)
            .map(|i| (i as f64 / ATAN_SIZE as f64).atan2(1.0) as f32)
            .collect()
    })
}

fn atan_at(ratio: f32) -> f32 {
    // As Java's (int) cast: towards zero, NaN to 0.
    atan_table()[(ratio * ATAN_SIZE as f32) as i32 as usize]
}

/// The official server's table atan2 (100001 entries, octant folding).
pub fn atan2(mut y: f32, mut x: f32) -> f32 {
    const HALF_PI: f32 = std::f64::consts::FRAC_PI_2 as f32;
    const PI: f32 = std::f64::consts::PI as f32;
    if y < 0.0 {
        if x < 0.0 {
            return if y < x {
                -atan_at(x / y) - HALF_PI
            } else {
                atan_at(y / x) - PI
            };
        }
        y = -y;
        return if y > x {
            atan_at(x / y) - HALF_PI
        } else {
            -atan_at(y / x)
        };
    }
    if x < 0.0 {
        x = -x;
        return if y > x {
            atan_at(x / y) + HALF_PI
        } else {
            -atan_at(y / x) + PI
        };
    }
    if y > x {
        -atan_at(x / y) + HALF_PI
    } else {
        atan_at(y / x)
    }
}

/// The heading (yaw) that faces along (x, z).
pub fn heading_from(x: f64, z: f64) -> f32 {
    atan2(-x as f32, -z as f32)
}

/// The pitch that faces along (x, y, z).
pub fn pitch_from(x: f64, y: f64, z: f64) -> f32 {
    atan2(y as f32, (x * x + z * z).sqrt() as f32)
}

/// The x and z of a heading's unit direction.
pub fn heading_x(h: f32) -> f32 {
    -sin(h)
}

pub fn heading_z(h: f32) -> f32 {
    -cos(h)
}

const TAU_F: f32 = std::f64::consts::TAU as f32;
const PI_F: f32 = std::f64::consts::PI as f32;

/// An angle in [0, 2π).
pub fn normalize_angle(mut a: f32) -> f32 {
    a %= TAU_F;
    if a < 0.0 {
        a += TAU_F;
    }
    a
}

/// An angle in [−π, π).
pub fn normalize_turn(a: f32) -> f32 {
    let mut a = normalize_angle(a);
    if a >= PI_F {
        a -= TAU_F;
    }
    a
}

/// The shortest turn from one heading to another.
pub fn turn_angle(from: f32, to: f32) -> f32 {
    let mut d = normalize_angle(to) - normalize_angle(from);
    if d < -PI_F {
        d += TAU_F;
    } else if d > PI_F {
        d -= TAU_F;
    }
    d
}

/// An angle in (−π, π].
pub fn wrap_angle(mut a: f32) -> f32 {
    a %= TAU_F;
    if a <= -PI_F {
        a += TAU_F;
    } else if a > PI_F {
        a -= TAU_F;
    }
    a
}

#[cfg(test)]
mod tests {
    #[test]
    fn quarter_turns_are_exact() {
        assert_eq!(super::sin(0.0), 0.0);
        assert_eq!(super::cos(0.0), 1.0);
        let d = super::direction(0.0, 0.0);
        assert_eq!(d, [-0.0, 0.0, -1.0]);
    }
}
