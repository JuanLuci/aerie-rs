//! Turning the view with mouse or gamepad, and the limits (spec client-14).

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Default mouse speed setting (each axis).
pub const DEFAULT_MOUSE_SPEED: f32 = 3.5;
/// Pitch never goes beyond this (π/2 − 0.01).
pub const PITCH_LIMIT: f32 = FRAC_PI_2 - 0.01;
/// Yaw limit around a mount that limits turning.
pub const MOUNT_YAW_LIMIT: f32 = FRAC_PI_2;

#[derive(Clone, Copy, Debug)]
pub struct MouseSettings {
    pub speed_x: f32,
    pub speed_y: f32,
    pub inverted: bool,
    pub smoothing: bool,
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            speed_x: DEFAULT_MOUSE_SPEED,
            speed_y: DEFAULT_MOUSE_SPEED,
            inverted: false,
            smoothing: false,
        }
    }
}

/// Radians per pixel for a mouse speed setting.
pub fn radians_per_pixel(speed: f32) -> f32 {
    0.01 * (speed / 20.0)
}

/// The view's yaw and pitch, plus the smoothing remainder.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    pub yaw: f32,
    pub pitch: f32,
    carry: [f32; 2],
}

impl Look {
    /// Applies a frame's mouse motion (pixels; +x right, +y down).
    /// `zoom` scales the turn (1 when not zoomed).
    pub fn mouse(&mut self, dx: f32, dy: f32, s: &MouseSettings, zoom: f32, frame_dt: f32) {
        let mut d = [dx, dy];
        if s.smoothing {
            let total = [self.carry[0] + dx, self.carry[1] + dy];
            let keep = 0.92f32.powf(60.0 * frame_dt);
            self.carry = [total[0] * keep, total[1] * keep];
            d = [total[0] - self.carry[0], total[1] - self.carry[1]];
        }
        let inv = if s.inverted { -1.0 } else { 1.0 };
        let yaw = -d[0] * radians_per_pixel(s.speed_x) * zoom;
        let pitch = -d[1] * radians_per_pixel(s.speed_y) * zoom * inv;
        self.turn(yaw, pitch);
    }

    /// Applies a gamepad stick for one frame. `stick` is in [-1, 1] per
    /// axis, `sensitivity` the axis settings, `dead_zone` in percent.
    pub fn gamepad(
        &mut self,
        stick: [f32; 2],
        sensitivity: [f32; 2],
        dead_zone: f32,
        invert_y: bool,
        zoom: f32,
        dt: f32,
    ) {
        let dz = dead_zone / 100.0;
        let s = |v: f32| if v.abs() < dz { 0.0 } else { v };
        let inv = if invert_y { -1.0 } else { 1.0 };
        let yaw = -s(stick[0]) * (sensitivity[0] / 50.0) * 25.0 * dt * zoom;
        let pitch = -s(stick[1]) * (sensitivity[1] / 50.0) * 25.0 * dt * zoom * inv;
        self.turn(yaw, pitch);
    }

    /// Turns by the given angles with the pitch limit and yaw wrap.
    pub fn turn(&mut self, dyaw: f32, dpitch: f32) {
        self.pitch = (self.pitch + dpitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        self.yaw = wrap(self.yaw + dyaw);
    }

    /// Keeps yaw within ±90° of a mount's yaw.
    pub fn limit_to_mount(&mut self, mount_yaw: f32) {
        let rel = wrap(self.yaw - mount_yaw).clamp(-MOUNT_YAW_LIMIT, MOUNT_YAW_LIMIT);
        self.yaw = wrap(mount_yaw + rel);
    }
}

/// An angle in (−π, π].
pub fn wrap(a: f32) -> f32 {
    let mut a = a % TAU;
    if a > PI {
        a -= TAU;
    } else if a <= -PI {
        a += TAU;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_speed_is_about_a_tenth_of_a_degree_per_pixel() {
        let r = radians_per_pixel(DEFAULT_MOUSE_SPEED);
        assert!((r.to_degrees() - 0.1003).abs() < 1e-3, "{}", r.to_degrees());
    }

    #[test]
    fn pitch_is_clamped() {
        let mut l = Look::default();
        l.mouse(0.0, -100_000.0, &MouseSettings::default(), 1.0, 1.0 / 60.0);
        assert!((l.pitch - PITCH_LIMIT).abs() < 1e-6);
    }

    #[test]
    fn yaw_wraps() {
        let mut l = Look::default();
        l.turn(4.0, 0.0);
        assert!(l.yaw > -PI && l.yaw <= PI);
    }

    #[test]
    fn mount_limit() {
        let mut l = Look {
            yaw: 2.5,
            ..Default::default()
        };
        l.limit_to_mount(0.0);
        assert!((l.yaw - MOUNT_YAW_LIMIT).abs() < 1e-6);
    }

    #[test]
    fn dead_zone() {
        let mut l = Look::default();
        l.gamepad([0.05, 0.05], [50.0, 50.0], 10.0, false, 1.0, 1.0);
        assert_eq!(l.yaw, 0.0);
        assert_eq!(l.pitch, 0.0);
    }

    #[test]
    fn smoothing_spreads_motion() {
        let s = MouseSettings {
            smoothing: true,
            ..Default::default()
        };
        let mut a = Look::default();
        a.mouse(100.0, 0.0, &s, 1.0, 1.0 / 60.0);
        let first = a.yaw;
        let mut b = Look::default();
        b.mouse(100.0, 0.0, &MouseSettings::default(), 1.0, 1.0 / 60.0);
        assert!(first.abs() < b.yaw.abs());
        a.mouse(0.0, 0.0, &s, 1.0, 1.0 / 60.0);
        assert!(a.yaw.abs() > first.abs());
    }
}
