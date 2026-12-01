//! One-dimensional noise used by camera shakes and view bobbing
//! (spec client-13): sources, seed, clamp/normalize and scale, summed.

/// The noise types of `NoiseConfig.type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseType {
    Sin,
    Cos,
    PerlinLinear,
    PerlinHermite,
    PerlinQuintic,
    Random,
}

impl NoiseType {
    pub fn from_wire(v: u8) -> Self {
        match v {
            0 => Self::Sin,
            1 => Self::Cos,
            2 => Self::PerlinLinear,
            3 => Self::PerlinHermite,
            4 => Self::PerlinQuintic,
            _ => Self::Random,
        }
    }
}

/// One `NoiseConfig`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseConfig {
    pub seed: i32,
    pub kind: NoiseType,
    pub frequency: f32,
    pub amplitude: f32,
    pub clamp_min: f32,
    pub clamp_max: f32,
    pub normalize: bool,
}

/// The integer hash shared by the Perlin and random sources.
pub fn hash(seed: u32, i: i32) -> u32 {
    let x = (i as u32).wrapping_mul(0x653) ^ seed;
    let h = x.wrapping_mul(x).wrapping_mul(x).wrapping_mul(0xec4d);
    h ^ ((h as i32) >> 13) as u32
}

/// The 32 gradients of the Perlin source, in [-1, 1]. The official client
/// draws them from an unseeded random generator once per run, so they
/// differ between runs; pass any 32 values in range.
#[derive(Clone, Debug)]
pub struct Gradients(pub [f32; 32]);

impl Gradients {
    /// Random gradients from `seed`, spread to exactly [-1, 1] like the
    /// official client does (min maps to -1, max to 1).
    pub fn from_seed(seed: u64) -> Self {
        let mut s = seed.max(1);
        let mut v = [0f32; 32];
        for g in &mut v {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            *g = (s >> 40) as f32 / (1u64 << 24) as f32;
        }
        let (lo, hi) = v
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        for g in &mut v {
            *g = if hi > lo {
                (*g - lo) / (hi - lo) * 2.0 - 1.0
            } else {
                0.0
            };
        }
        Self(v)
    }
}

fn fade(kind: NoiseType, t: f32) -> f32 {
    match kind {
        NoiseType::PerlinHermite => t * t * (3.0 - 2.0 * t),
        NoiseType::PerlinQuintic => t * t * t * ((t * 6.0 - 15.0) * t + 10.0),
        _ => t,
    }
}

fn source(kind: NoiseType, seed: u32, t: f32, g: &Gradients) -> f32 {
    match kind {
        NoiseType::Sin => t.sin(),
        NoiseType::Cos => t.cos(),
        NoiseType::Random => {
            let h = hash(seed, t as i32);
            ((h as i32) as f32 * 4.656_613e-10).clamp(-1.0, 1.0)
        }
        _ => {
            let i = t.floor() as i32;
            let f = t - i as f32;
            let g0 = g.0[(hash(seed, i) & 31) as usize];
            let g1 = g.0[(hash(seed, i + 1) & 31) as usize];
            let w = fade(kind, f);
            ((w * (f - 1.0) * g1 + f * g0 * (1.0 - w)) * 2.0).clamp(-1.0, 1.0)
        }
    }
}

impl NoiseConfig {
    /// The seed actually used: the configured one, or (when 0) the one the
    /// caller drew from the clock.
    fn seed(&self, fallback: u32) -> u32 {
        if self.seed == 0 {
            fallback
        } else {
            self.seed as u32
        }
    }

    /// Value at time `t`. A config with zero frequency or amplitude is 0.
    pub fn eval(&self, t: f32, base_seed: u32, fallback_seed: u32, g: &Gradients) -> f32 {
        if self.frequency == 0.0 || self.amplitude == 0.0 {
            return 0.0;
        }
        let seed = base_seed.wrapping_add(self.seed(fallback_seed));
        let mut v = source(self.kind, seed, t * self.frequency, g);
        let custom_clamp =
            self.clamp_min < self.clamp_max && (self.clamp_min != -1.0 || self.clamp_max != 1.0);
        if custom_clamp {
            v = v.clamp(self.clamp_min, self.clamp_max);
            if self.normalize {
                v = (v - self.clamp_min) * (2.0 / (self.clamp_max - self.clamp_min)) - 1.0;
            }
        }
        v * self.amplitude
    }
}

/// The sum of a channel's configs at `t`.
pub fn sum(
    configs: &[NoiseConfig],
    t: f32,
    base_seed: u32,
    fallback_seed: u32,
    g: &Gradients,
) -> f32 {
    configs
        .iter()
        .map(|c| c.eval(t, base_seed, fallback_seed, g))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(kind: NoiseType) -> NoiseConfig {
        NoiseConfig {
            seed: 1,
            kind,
            frequency: 2.0,
            amplitude: 0.5,
            clamp_min: -1.0,
            clamp_max: 1.0,
            normalize: false,
        }
    }

    #[test]
    fn sine_is_scaled_in_time_and_size() {
        let g = Gradients::from_seed(1);
        let v = cfg(NoiseType::Sin).eval(0.25, 0, 7, &g);
        assert!((v - 0.5 * (0.5f32).sin()).abs() < 1e-6);
    }

    #[test]
    fn zero_frequency_or_amplitude_is_silent() {
        let g = Gradients::from_seed(1);
        let mut c = cfg(NoiseType::Sin);
        c.frequency = 0.0;
        assert_eq!(c.eval(1.0, 0, 7, &g), 0.0);
    }

    #[test]
    fn perlin_is_zero_on_integers_and_bounded() {
        let g = Gradients::from_seed(3);
        for kind in [
            NoiseType::PerlinLinear,
            NoiseType::PerlinHermite,
            NoiseType::PerlinQuintic,
        ] {
            let c = NoiseConfig {
                frequency: 1.0,
                amplitude: 1.0,
                ..cfg(kind)
            };
            assert!(c.eval(5.0, 0, 7, &g).abs() < 1e-6);
            for k in 0..1000 {
                let v = c.eval(k as f32 * 0.013, 0, 7, &g);
                assert!((-1.0..=1.0).contains(&v));
            }
        }
    }

    #[test]
    fn clamp_and_normalize() {
        let g = Gradients::from_seed(1);
        let c = NoiseConfig {
            clamp_min: 0.0,
            clamp_max: 0.5,
            normalize: true,
            frequency: 1.0,
            amplitude: 1.0,
            ..cfg(NoiseType::Sin)
        };
        // sin(π/2) = 1 is clamped to 0.5 and normalized to 1.
        assert!((c.eval(std::f32::consts::FRAC_PI_2, 0, 7, &g) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn gradients_span_minus_one_to_one() {
        let g = Gradients::from_seed(9);
        let lo = g.0.iter().cloned().fold(f32::MAX, f32::min);
        let hi = g.0.iter().cloned().fold(f32::MIN, f32::max);
        assert_eq!((lo, hi), (-1.0, 1.0));
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(hash(0, 0), 0);
        assert_ne!(hash(1, 2), hash(1, 3));
    }
}
