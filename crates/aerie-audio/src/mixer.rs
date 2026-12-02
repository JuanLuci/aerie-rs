//! Software mixing of the playing voices into an interleaved stereo
//! output buffer.

use std::sync::Arc;

use crate::attenuation;
use crate::decode::Clip;

/// Where the listener is and which way is right (both in world space).
#[derive(Clone, Copy, Debug)]
pub struct Ear {
    pub position: [f32; 3],
    pub right: [f32; 3],
}

impl Default for Ear {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            right: [1.0, 0.0, 0.0],
        }
    }
}

/// Where a voice is heard from.
#[derive(Clone, Copy, Debug)]
pub struct Spatial {
    pub position: [f32; 3],
    pub start_distance: f32,
    pub max_distance: f32,
    /// 0: plain stereo, 1: fully positioned.
    pub blend: f32,
}

#[derive(Clone, Debug)]
pub struct Voice {
    pub clip: Arc<Clip>,
    /// Current read position, in source frames.
    pub cursor: f64,
    pub pitch: f32,
    pub volume: f32,
    /// Its category's ducking (spec client-22), set each update.
    pub duck: f32,
    pub looping: bool,
    /// Output frames left before the voice starts.
    pub delay: usize,
    /// Fade-in length and progress, in output frames.
    pub fade_in: usize,
    pub faded: usize,
    pub spatial: Option<Spatial>,
    /// The event it belongs to, and the order it started in.
    pub event: usize,
    pub serial: u64,
    pub done: bool,
}

impl Voice {
    fn gains(&self, ear: &Ear) -> (f32, f32) {
        let Some(s) = self.spatial else {
            let v = self.volume * self.duck;
            return (v, v);
        };
        let d = [
            s.position[0] - ear.position[0],
            s.position[1] - ear.position[1],
            s.position[2] - ear.position[2],
        ];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let g = attenuation::gain(dist, s.start_distance, s.max_distance);
        let side = if dist > 1e-4 {
            (d[0] * ear.right[0] + d[1] * ear.right[1] + d[2] * ear.right[2]) / dist
        } else {
            0.0
        };
        let (pl, pr) = attenuation::pan(side);
        // Equal power keeps a centred source at 1/sqrt(2) per side;
        // scale so a centred, fully spatial source matches plain stereo.
        let k = std::f32::consts::SQRT_2;
        let b = s.blend.clamp(0.0, 1.0);
        let l = (1.0 - b) + b * g * pl * k;
        let r = (1.0 - b) + b * g * pr * k;
        let v = self.volume * self.duck;
        (v * l, v * r)
    }
}

/// Adds every voice into `out` (interleaved stereo at `rate` Hz) and
/// marks finished voices as done.
pub fn mix(voices: &mut [Voice], ear: &Ear, rate: u32, out: &mut [f32]) {
    let frames = out.len() / 2;
    for v in voices.iter_mut().filter(|v| !v.done) {
        let (gl, gr) = v.gains(ear);
        let step = v.pitch.max(0.01) as f64 * v.clip.rate as f64 / rate.max(1) as f64;
        let total = v.clip.frames();
        if total == 0 {
            v.done = true;
            continue;
        }
        for f in 0..frames {
            if v.delay > 0 {
                v.delay -= 1;
                continue;
            }
            if v.cursor >= total as f64 {
                if v.looping {
                    v.cursor %= total as f64;
                } else {
                    v.done = true;
                    break;
                }
            }
            let i = v.cursor as usize;
            let t = (v.cursor - i as f64) as f32;
            let j = if i + 1 < total {
                i + 1
            } else if v.looping {
                0
            } else {
                i
            };
            let s = &v.clip.samples;
            let l = s[2 * i] + (s[2 * j] - s[2 * i]) * t;
            let r = s[2 * i + 1] + (s[2 * j + 1] - s[2 * i + 1]) * t;
            let fade = if v.fade_in > 0 && v.faded < v.fade_in {
                v.faded += 1;
                v.faded as f32 / v.fade_in as f32
            } else {
                1.0
            };
            out[2 * f] += l * gl * fade;
            out[2 * f + 1] += r * gr * fade;
            v.cursor += step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(frames: usize, value: f32) -> Arc<Clip> {
        Arc::new(Clip {
            rate: 48_000,
            samples: vec![value; frames * 2],
        })
    }

    fn voice(c: Arc<Clip>) -> Voice {
        Voice {
            clip: c,
            cursor: 0.0,
            pitch: 1.0,
            volume: 1.0,
            duck: 1.0,
            looping: false,
            delay: 0,
            fade_in: 0,
            faded: 0,
            spatial: None,
            event: 0,
            serial: 0,
            done: false,
        }
    }

    #[test]
    fn a_short_clip_ends() {
        let mut v = vec![voice(clip(10, 0.5))];
        let mut out = vec![0.0; 64];
        mix(&mut v, &Ear::default(), 48_000, &mut out);
        assert!(v[0].done);
        assert_eq!(out[0], 0.5);
        assert_eq!(out[2 * 20], 0.0);
    }

    #[test]
    fn a_looping_clip_keeps_playing() {
        let mut vs = vec![voice(clip(10, 0.5))];
        vs[0].looping = true;
        let mut out = vec![0.0; 200];
        mix(&mut vs, &Ear::default(), 48_000, &mut out);
        assert!(!vs[0].done);
        assert_eq!(out[198], 0.5);
    }

    #[test]
    fn delay_and_fade_in() {
        let mut vs = vec![voice(clip(100, 1.0))];
        vs[0].delay = 4;
        vs[0].fade_in = 4;
        let mut out = vec![0.0; 40];
        mix(&mut vs, &Ear::default(), 48_000, &mut out);
        assert_eq!(out[2 * 3], 0.0);
        assert!((out[2 * 4] - 0.25).abs() < 1e-6);
        assert!((out[2 * 7] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn far_sources_are_silent() {
        let mut vs = vec![voice(clip(100, 1.0))];
        vs[0].spatial = Some(Spatial {
            position: [100.0, 0.0, 0.0],
            start_distance: 2.0,
            max_distance: 16.0,
            blend: 1.0,
        });
        let mut out = vec![0.0; 40];
        mix(&mut vs, &Ear::default(), 48_000, &mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn a_source_on_the_right_is_louder_on_the_right() {
        let mut vs = vec![voice(clip(100, 1.0))];
        vs[0].spatial = Some(Spatial {
            position: [1.0, 0.0, 0.0],
            start_distance: 2.0,
            max_distance: 16.0,
            blend: 1.0,
        });
        let mut out = vec![0.0; 40];
        mix(&mut vs, &Ear::default(), 48_000, &mut out);
        assert!(out[1] > out[0]);
    }
}
