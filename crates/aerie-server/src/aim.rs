//! How a creature aims a ranged attack (spec 51): the pitch a projectile
//! must leave at to land on a target under gravity, where it leaves from,
//! and whether a friend stands in the line to the target.

use crate::trig;

/// What aiming needs to know of the projectile an attack throws: how fast
/// it leaves, how strongly it falls, and where it starts from the eyes
/// (up and down, sideways, forward, the forward part turned with the
/// pitch or not).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ballistic {
    pub muzzle: f64,
    pub gravity: f64,
    pub vertical: f64,
    pub horizontal: f64,
    pub depth: f64,
    pub pitch_adjust: bool,
}

/// Which of the two arcs a ranged attack uses: the flatter (short) one,
/// the higher (long) one, each in turn, or one at random.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Short,
    Long,
    Alternate,
    Random,
}

impl Mode {
    pub fn parse(s: Option<&str>) -> Mode {
        match s {
            Some("Long") => Mode::Long,
            Some("Alternate") => Mode::Alternate,
            Some("Random") => Mode::Random,
            _ => Mode::Short,
        }
    }
}

/// The two pitches (flatter first) that send a projectile `distance`
/// blocks away horizontally and `height` blocks up, leaving at `velocity`
/// under `gravity`; none when it cannot reach.
pub fn pitches(distance: f64, height: f64, velocity: f64, gravity: f64) -> Option<[f32; 2]> {
    const HALF_PI: f32 = std::f64::consts::FRAC_PI_2 as f32;
    if gravity == 0.0 {
        if height == 0.0 && distance == 0.0 {
            return None;
        }
        let p = height.atan2(distance) as f32;
        return Some([p, p]);
    }
    if distance * distance < 1.0000000000000002e-10 {
        // Straight up or down.
        if height * gravity <= 0.0 {
            let p = if height > 0.0 { HALF_PI } else { -HALF_PI };
            return Some([p, -p]);
        }
        let peak = 0.5 * velocity * velocity / gravity;
        let p = if height > 0.0 {
            if peak < height - 1.0e-5 {
                return None;
            }
            HALF_PI
        } else {
            if peak > height + 1.0e-5 {
                return None;
            }
            -HALF_PI
        };
        return Some([p, p]);
    }
    let c = gravity / (velocity * velocity);
    let cx = c * distance - 1.0e-5;
    let cy = c * height - 1.0e-5;
    let k = 1.0 - cx * cx - 2.0 * cy;
    if k < 0.0 {
        return None;
    }
    let k = k.sqrt();
    Some([
        ((1.0 - k) / cx).atan() as f32,
        ((1.0 + k) / cx).atan() as f32,
    ])
}

/// Where a projectile starts relative to the eyes of one facing `yaw`
/// and `pitch` (the same offset the launch uses).
pub fn start_offset(b: &Ballistic, yaw: f32, pitch: f32) -> [f64; 3] {
    let mut o = [0.0; 3];
    if b.depth != 0.0 {
        let d = crate::projectile::from_angles(yaw, if b.pitch_adjust { pitch } else { 0.0 });
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        o = [d[0] / n * b.depth, d[1] / n * b.depth, d[2] / n * b.depth];
    }
    o[0] += b.horizontal * -(trig::heading_z(yaw) as f64);
    o[1] += -b.vertical;
    o[2] += b.horizontal * trig::heading_x(yaw) as f64;
    o
}

fn slab(p: f64, s: f64, min: f64, max: f64, t: &mut [f64; 2]) -> bool {
    if s.abs() < 1.0e-5 {
        return !(p < min) && !(p > max);
    }
    let (t1, t2) = ((min - p) / s, (max - p) / s);
    let (lo, hi) = if t2 >= t1 { (t1, t2) } else { (t2, t1) };
    if lo > t[0] {
        t[0] = lo;
    }
    if hi < t[1] {
        t[1] = hi;
    }
    t[0] <= t[1]
}

/// Whether the ray from `start` along `dir` (beyond its end too) passes
/// through the box `bx` (min x y z, max x y z) of an entity standing at
/// `at`, ahead of the start.
pub fn ray_hits_box(start: [f64; 3], dir: [f64; 3], at: [f64; 3], bx: [f64; 6]) -> bool {
    let mut t = [0.0, f64::MAX];
    (0..3).all(|a| slab(start[a], dir[a], at[a] + bx[a], at[a] + bx[a + 3], &mut t)) && t[0] >= 0.0
}

/// Whether an entity standing at `at` with box `bx` is in the way of a
/// shot from `start` along `dir`: ahead of the start, and the line goes
/// through its box.
pub fn in_the_line(start: [f64; 3], dir: [f64; 3], at: [f64; 3], bx: [f64; 6]) -> bool {
    let d = [at[0] - start[0], at[1] - start[1], at[2] - start[2]];
    let dot = dir[0] * d[0] + dir[1] * d[1] + dir[2] * d[2];
    if dot <= 0.0 {
        return false;
    }
    let len2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
    let dist2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if dot * dot >= dist2 * len2 {
        return false;
    }
    ray_hits_box(start, dir, at, bx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flies a point from the origin at `pitch` and returns its height
    /// when it has gone `distance` horizontally.
    fn height_at(pitch: f32, distance: f64, v: f64, g: f64) -> f64 {
        let (vx, vy) = (v * (pitch as f64).cos(), v * (pitch as f64).sin());
        let t = distance / vx;
        vy * t - 0.5 * g * t * t
    }

    #[test]
    fn both_arcs_land_on_the_target() {
        // A goblin bomb: 20 blocks a second, gravity 30.
        let [low, high] = pitches(10.0, 1.0, 20.0, 30.0).unwrap();
        assert!(low < high);
        for p in [low, high] {
            assert!((height_at(p, 10.0, 20.0, 30.0) - 1.0).abs() < 0.01, "{p}");
        }
        // Too far for its speed.
        assert!(pitches(20.0, 0.0, 20.0, 30.0).is_none());
        // No gravity: straight at it.
        let [a, b] = pitches(3.0, 4.0, 1.0, 0.0).unwrap();
        assert_eq!(a, b);
        assert!((a as f64 - (4.0f64).atan2(3.0)).abs() < 1e-6);
    }

    #[test]
    fn straight_up_or_down() {
        let half = std::f64::consts::FRAC_PI_2 as f32;
        assert_eq!(pitches(0.0, -3.0, 10.0, 10.0), Some([-half, half]));
        assert_eq!(pitches(0.0, 3.0, 10.0, 10.0), Some([half, half]));
        assert_eq!(pitches(0.0, 30.0, 10.0, 10.0), None);
    }

    #[test]
    fn a_box_across_the_line() {
        let bx = [-0.3, 0.0, -0.3, 0.3, 1.8, 0.3];
        let start = [0.0, 1.5, 0.0];
        let dir = [10.0, 0.0, 0.0];
        assert!(in_the_line(start, dir, [5.0, 0.0, 0.0], bx));
        // Beside the line, behind the start, below it.
        assert!(!in_the_line(start, dir, [5.0, 0.0, 1.0], bx));
        assert!(!in_the_line(start, dir, [-5.0, 0.0, 0.0], bx));
        assert!(!in_the_line(start, dir, [5.0, -2.0, 0.0], bx));
        // The line goes on past its end.
        assert!(in_the_line(start, dir, [15.0, 0.0, 0.0], bx));
    }

    #[test]
    fn start_offset_turns_with_the_yaw() {
        let b = Ballistic {
            horizontal: 0.3,
            vertical: 0.1,
            ..Default::default()
        };
        let o = start_offset(&b, 0.0, 0.0);
        assert!((o[0] - 0.3).abs() < 1e-6 && (o[1] + 0.1).abs() < 1e-9 && o[2].abs() < 1e-6);
    }
}
