//! Damage and low-health feedback (spec client-20): the hit flash, the
//! low-health vignette with its heartbeat pulse, the low-health audio cut
//! and the gamepad rumble.

use std::f32::consts::PI;

pub const LOW_HEALTH: f32 = 0.3;
const VIGNETTE_MIN: f32 = 0.5;
const VIGNETTE_MAX: f32 = 0.85;
const PULSE_MIN: f32 = 0.08;
const PULSE_MAX: f32 = 0.15;
const FOLLOW: f32 = 0.2;
const FADE: f32 = 0.05;
const FLASH_DECAY_PER_S: f32 = 0.4;
const PERIODS: [f32; 3] = [0.944, 0.862, 0.677];
const CUT_DB: [f32; 2] = [-20.0, -12.0];

/// A gamepad rumble request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rumble {
    /// 0..=65535 for both motors.
    pub strength: u16,
    pub duration_ms: u32,
}

#[derive(Clone, Debug)]
pub struct DamageFeedback {
    /// Opacity of `UI/DamageScreenEffect.png`.
    pub flash: f32,
    /// Opacity of `UI/HealthAlertScreenEffect.png`.
    pub vignette: f32,
    /// The two low-health audio cuts in dB, last applied.
    pub audio_cut_db: [f32; 2],
    pulse_timer: f32,
    last_health: f32,
}

impl Default for DamageFeedback {
    fn default() -> Self {
        Self {
            flash: 0.0,
            vignette: 0.0,
            audio_cut_db: [f32::NEG_INFINITY; 2],
            pulse_timer: 0.0,
            last_health: 1.0,
        }
    }
}

impl DamageFeedback {
    /// The player was hit: shows the flash at `opacity`.
    pub fn hit(&mut self, opacity: f32) {
        self.flash = self.flash.max(opacity.clamp(0.0, 1.0));
    }

    /// One frame. `health` is current / max; `heartbeat` is true while the
    /// heartbeat sound plays; `gamepad` is true when the gamepad is the
    /// active input. Returns a rumble when health dropped.
    pub fn update(
        &mut self,
        dt: f32,
        health: f32,
        heartbeat: bool,
        gamepad: bool,
    ) -> Option<Rumble> {
        let h = if health.is_finite() { health } else { 1.0 };
        self.flash = (self.flash - dt * FLASH_DECAY_PER_S).max(0.0);
        let mut rumble = None;
        if gamepad && h < self.last_health && self.last_health > 0.0 {
            let i = ((self.last_health - h) / 0.4).clamp(0.0, 1.0);
            let s = (i * 0.825 + 0.225).min(1.0) * 65535.0;
            rumble = Some(Rumble {
                strength: s as u16,
                duration_ms: 120 + (i * 180.0) as u32,
            });
        }
        self.last_health = h;

        if h <= LOW_HEALTH {
            let depth = (LOW_HEALTH - h) / LOW_HEALTH;
            let base = VIGNETTE_MIN + (VIGNETTE_MAX - VIGNETTE_MIN) * depth;
            let target = if heartbeat {
                self.pulse_timer += dt;
                let stage = if h <= LOW_HEALTH / 3.0 {
                    2
                } else if h <= 2.0 * LOW_HEALTH / 3.0 {
                    1
                } else {
                    0
                };
                let amp = PULSE_MIN + (PULSE_MAX - PULSE_MIN) * depth;
                (self.pulse_timer * PI / PERIODS[stage]).sin() * amp + base
            } else {
                base
            };
            self.vignette = self.vignette * (1.0 - FOLLOW) + FOLLOW * target;
        } else if self.vignette > 0.0 {
            self.vignette = if self.vignette <= 0.01 {
                0.0
            } else {
                self.vignette * (1.0 - FADE)
            };
        }

        let k = 1.0 - (h / LOW_HEALTH).clamp(0.0, 1.0);
        for (i, cut) in CUT_DB.iter().enumerate() {
            let v = k * cut;
            if (v - self.audio_cut_db[i]).abs() > 0.05 || !self.audio_cut_db[i].is_finite() {
                self.audio_cut_db[i] = v;
            }
        }
        rumble
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_decays_at_0_4_per_second() {
        let mut d = DamageFeedback::default();
        d.hit(1.0);
        d.update(0.5, 1.0, false, false);
        assert!((d.flash - 0.8).abs() < 1e-6);
    }

    #[test]
    fn vignette_reaches_its_target() {
        let mut d = DamageFeedback::default();
        for _ in 0..200 {
            d.update(1.0 / 60.0, 0.0, false, false);
        }
        assert!((d.vignette - 0.85).abs() < 1e-3);
        for _ in 0..200 {
            d.update(1.0 / 60.0, 0.3, false, false);
        }
        assert!((d.vignette - 0.5).abs() < 1e-3);
    }

    #[test]
    fn vignette_fades_above_the_threshold() {
        let mut d = DamageFeedback {
            vignette: 0.5,
            ..Default::default()
        };
        for _ in 0..200 {
            d.update(1.0 / 60.0, 0.9, false, false);
        }
        assert_eq!(d.vignette, 0.0);
    }

    #[test]
    fn rumble_scales_with_damage() {
        let mut d = DamageFeedback::default();
        let r = d.update(0.016, 0.6, false, true).unwrap();
        // Truncated like the official client: 0.4 / 0.4 is a hair under 1 in f32.
        assert!((299..=300).contains(&r.duration_ms));
        assert_eq!(r.strength, 65535);
        let r = d.update(0.016, 0.5, false, true).unwrap();
        assert!((164..=165).contains(&r.duration_ms));
        assert!(d.update(0.016, 0.5, false, true).is_none());
    }

    #[test]
    fn audio_cut() {
        let mut d = DamageFeedback::default();
        d.update(0.016, 0.0, false, false);
        assert_eq!(d.audio_cut_db, [-20.0, -12.0]);
        d.update(0.016, 0.15, false, false);
        assert!((d.audio_cut_db[0] + 10.0).abs() < 1e-4);
        d.update(0.016, 0.5, false, false);
        assert_eq!(d.audio_cut_db[0], 0.0);
    }
}
