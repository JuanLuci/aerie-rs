//! View bobbing and camera shakes (spec client-13).

use crate::anim::Moving;
use crate::noise::{self, Gradients, NoiseConfig};

/// `MovementType` values that pick a view-bobbing profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MovementType {
    None,
    Idle,
    Crouching,
    Walking,
    Running,
    Sprinting,
    Climbing,
    Swimming,
    Flying,
    Sliding,
    Rolling,
    Mounting,
}

/// The profile for the player's movement, in the official order.
pub fn movement_type(s: &Moving, moving_faster_than_walk: bool) -> MovementType {
    if s.mounting {
        return MovementType::Mounting;
    }
    if s.flying {
        return MovementType::Flying;
    }
    if s.in_fluid {
        return MovementType::Swimming;
    }
    if s.idle || s.horizontal_idle {
        return MovementType::Idle;
    }
    if s.climbing {
        return MovementType::Climbing;
    }
    if !s.on_ground {
        return MovementType::None;
    }
    if s.crouching {
        return MovementType::Crouching;
    }
    if s.walking {
        return MovementType::Walking;
    }
    if !s.sprinting && !moving_faster_than_walk {
        MovementType::Running
    } else {
        MovementType::Sprinting
    }
}

/// The easing curves of `EasingType`, by wire value.
pub fn ease(kind: u8, t: f32) -> f32 {
    use std::f32::consts::PI;
    let t = t.clamp(0.0, 1.0);
    let inout = |f: &dyn Fn(f32) -> f32| {
        if t < 0.5 {
            f(t * 2.0) / 2.0
        } else {
            1.0 - f((1.0 - t) * 2.0) / 2.0
        }
    };
    let bounce_out = |x: f32| {
        let (n, d) = (7.5625, 2.75);
        if x < 1.0 / d {
            n * x * x
        } else if x < 2.0 / d {
            let x = x - 1.5 / d;
            n * x * x + 0.75
        } else if x < 2.5 / d {
            let x = x - 2.25 / d;
            n * x * x + 0.9375
        } else {
            let x = x - 2.625 / d;
            n * x * x + 0.984375
        }
    };
    let elastic_in = |x: f32| {
        if x == 0.0 || x == 1.0 {
            x
        } else {
            -(2f32.powf(10.0 * x - 10.0)) * ((x * 10.0 - 10.75) * (2.0 * PI / 3.0)).sin()
        }
    };
    let back_in = |x: f32| 2.70158 * x * x * x - 1.70158 * x * x;
    let expo_in = |x: f32| {
        if x == 0.0 {
            0.0
        } else {
            2f32.powf(10.0 * x - 10.0)
        }
    };
    let circ_in = |x: f32| 1.0 - (1.0 - x * x).max(0.0).sqrt();
    let sine_in = |x: f32| 1.0 - (x * PI / 2.0).cos();
    let pow_in = |p: i32| move |x: f32| x.powi(p);
    let out = |f: &dyn Fn(f32) -> f32| 1.0 - f(1.0 - t);
    match kind {
        0 => t,
        1 => pow_in(2)(t),
        2 => out(&pow_in(2)),
        3 => inout(&pow_in(2)),
        4 => pow_in(3)(t),
        5 => out(&pow_in(3)),
        6 => inout(&pow_in(3)),
        7 => pow_in(4)(t),
        8 => out(&pow_in(4)),
        9 => inout(&pow_in(4)),
        10 => pow_in(5)(t),
        11 => out(&pow_in(5)),
        12 => inout(&pow_in(5)),
        13 => sine_in(t),
        14 => out(&sine_in),
        15 => inout(&sine_in),
        16 => expo_in(t),
        17 => out(&expo_in),
        18 => inout(&expo_in),
        19 => circ_in(t),
        20 => out(&circ_in),
        21 => inout(&circ_in),
        22 => elastic_in(t),
        23 => out(&elastic_in),
        24 => inout(&elastic_in),
        25 => back_in(t),
        26 => out(&back_in),
        27 => inout(&back_in),
        28 => 1.0 - bounce_out(1.0 - t),
        29 => bounce_out(t),
        30 => inout(&|x| 1.0 - bounce_out(1.0 - x)),
        _ => t,
    }
}

/// One `CameraShakeConfig`.
#[derive(Clone, Debug, Default)]
pub struct ShakeConfig {
    pub duration: f32,
    pub start_time: f32,
    pub continuous: bool,
    pub ease_in: (f32, u8),
    pub ease_out: (f32, u8),
    /// x, y, z.
    pub offset: [Vec<NoiseConfig>; 3],
    /// pitch, yaw, roll.
    pub rotation: [Vec<NoiseConfig>; 3],
}

/// A playing shake.
#[derive(Clone, Debug)]
pub struct Shake {
    pub config: ShakeConfig,
    timer: f32,
    pub intensity: f32,
    pub target_intensity: f32,
    pub weight: f32,
    last_rotation: [f32; 3],
    fallback_seed: u32,
}

/// What a shake adds to the camera this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contribution {
    /// Local offset: right, up, forward.
    pub offset: [f32; 3],
    /// pitch, yaw, roll (radians).
    pub rotation: [f32; 3],
}

impl Shake {
    pub fn new(config: ShakeConfig, intensity: f32, fallback_seed: u32) -> Self {
        Self {
            config,
            timer: 0.0,
            intensity,
            target_intensity: intensity,
            weight: 0.0,
            last_rotation: [0.0; 3],
            fallback_seed,
        }
    }

    pub fn finished(&self) -> bool {
        !self.config.continuous && self.config.duration > 0.0 && self.timer >= self.config.duration
    }

    /// Advances by `dt` and returns the camera contribution. `camera_time`
    /// is the camera's running time (used by continuous shakes).
    /// `blend_rotation` is true for view bobbing.
    pub fn update(
        &mut self,
        dt: f32,
        camera_time: f32,
        g: &Gradients,
        blend_rotation: bool,
    ) -> Contribution {
        let c = &self.config;
        if c.continuous || self.timer <= c.duration {
            self.timer += dt;
            let (ein, eout) = (c.ease_in, c.ease_out);
            self.weight = if ein.0 > 0.0 && self.timer < ein.0 {
                ease(ein.1, self.timer / ein.0)
            } else if c.continuous || self.timer <= c.duration - eout.0 {
                1.0
            } else if eout.0 > 0.0 {
                ease(eout.1, (c.duration - self.timer) / eout.0)
            } else {
                0.0
            };
        }
        self.intensity = self.intensity * 0.95 + self.target_intensity * 0.05;
        let t = if c.continuous {
            camera_time
        } else {
            c.start_time + self.timer
        };
        let k = self.intensity * self.weight;
        let ch = |list: &Vec<NoiseConfig>| noise::sum(list, t, 0, self.fallback_seed, g);
        let offset = [
            ch(&c.offset[0]) * k,
            ch(&c.offset[1]) * k,
            ch(&c.offset[2]) * k,
        ];
        let raw = [
            ch(&c.rotation[0]) * self.intensity,
            ch(&c.rotation[1]) * self.intensity,
            ch(&c.rotation[2]) * self.intensity,
        ];
        let rotation = if blend_rotation {
            let w = self.weight;
            let r = [
                raw[0] * w + self.last_rotation[0] * (1.0 - w),
                raw[1] * w + self.last_rotation[1] * (1.0 - w),
                raw[2] * w + self.last_rotation[2] * (1.0 - w),
            ];
            self.last_rotation = r;
            r
        } else {
            [
                raw[0] * self.weight,
                raw[1] * self.weight,
                raw[2] * self.weight,
            ]
        };
        Contribution { offset, rotation }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise::NoiseType;

    #[test]
    fn profile_order() {
        let walk = Moving {
            walking: true,
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(movement_type(&walk, false), MovementType::Walking);
        let air = Moving {
            ..Default::default()
        };
        assert_eq!(movement_type(&air, false), MovementType::None);
        let run = Moving {
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(movement_type(&run, false), MovementType::Running);
        assert_eq!(movement_type(&run, true), MovementType::Sprinting);
        let swim = Moving {
            in_fluid: true,
            ..Default::default()
        };
        assert_eq!(movement_type(&swim, false), MovementType::Swimming);
    }

    #[test]
    fn easing_endpoints() {
        for k in 0..31u8 {
            assert!((ease(k, 0.0)).abs() < 1e-3, "{k} at 0");
            assert!((ease(k, 1.0) - 1.0).abs() < 1e-3, "{k} at 1");
        }
    }

    fn sine_y() -> ShakeConfig {
        let n = NoiseConfig {
            seed: 1,
            kind: NoiseType::Sin,
            frequency: 10.0,
            amplitude: 0.1,
            clamp_min: -1.0,
            clamp_max: 1.0,
            normalize: false,
        };
        ShakeConfig {
            duration: 1.0,
            ease_in: (0.2, 0),
            ease_out: (0.2, 0),
            offset: [vec![], vec![n], vec![]],
            ..Default::default()
        }
    }

    #[test]
    fn eases_in_and_out() {
        let g = Gradients::from_seed(1);
        let mut s = Shake::new(sine_y(), 1.0, 7);
        s.update(0.1, 0.0, &g, false);
        assert!((s.weight - 0.5).abs() < 1e-5);
        s.update(0.4, 0.0, &g, false);
        assert_eq!(s.weight, 1.0);
        s.update(0.4, 0.0, &g, false);
        assert!((s.weight - 0.5).abs() < 1e-4, "{}", s.weight);
        s.update(0.2, 0.0, &g, false);
        assert!(s.finished());
    }

    #[test]
    fn intensity_moves_five_percent() {
        let g = Gradients::from_seed(1);
        let mut s = Shake::new(sine_y(), 0.0, 7);
        s.target_intensity = 1.0;
        s.update(0.01, 0.0, &g, false);
        assert!((s.intensity - 0.05).abs() < 1e-6);
    }
}
