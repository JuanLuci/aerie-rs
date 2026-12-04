//! View bobbing (spec client-13): the first-person camera rocked by the
//! server's profile for how the player moves (`UpdateViewBobbing`).

use std::collections::HashMap;

use aerie_game::anim::Moving;
use aerie_game::bobbing::{Contribution, MovementType, Shake, ShakeConfig, movement_type};
use aerie_game::noise::{Gradients, NoiseConfig, NoiseType};
use aerie_protocol::proto;

pub struct Bobbing {
    /// The profiles by `MovementType` wire value.
    profiles: HashMap<i32, ShakeConfig>,
    /// The movement type shown and its shake.
    kind: Option<MovementType>,
    shake: Option<Shake>,
    /// The camera's running time (continuous shakes sample at it).
    time: f32,
    gradients: Gradients,
    seed: u32,
    /// What the bobbing adds to the camera this frame.
    pub now: Contribution,
}

impl Default for Bobbing {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos() | 1);
        Self {
            profiles: HashMap::new(),
            kind: None,
            shake: None,
            time: 0.0,
            gradients: Gradients::from_seed(seed as u64),
            seed,
            now: Contribution::default(),
        }
    }
}

impl Bobbing {
    /// Takes the server's profiles (all of them, or added ones).
    pub fn set_profiles(&mut self, u: &proto::UpdateViewBobbing) {
        if u.r#type == proto::UpdateType::INIT {
            self.profiles.clear();
        }
        for (t, b) in &u.profiles {
            if u.r#type == proto::UpdateType::REMOVE {
                self.profiles.remove(&t.0);
            } else {
                self.profiles.insert(t.0, config(&b.first_person));
            }
        }
        log::debug!("{} view bobbing profiles", self.profiles.len());
        // The shake playing picks its new profile on the next change.
        self.kind = None;
    }

    /// One frame: picks the profile for how the player moves (a change
    /// starts its shake afresh; `None` fades the last one out) and plays
    /// it. `on`: in first person with bobbing wanted (else it fades out).
    pub fn update(&mut self, dt: f32, moving: &Moving, faster_than_walk: bool, on: bool) {
        self.time += dt;
        let kind = if on {
            movement_type(moving, faster_than_walk)
        } else {
            MovementType::None
        };
        if self.kind != Some(kind) {
            self.kind = Some(kind);
            if kind == MovementType::None {
                if let Some(s) = &mut self.shake {
                    s.target_intensity = 0.0;
                }
            } else {
                let c = self
                    .profiles
                    .get(&(kind as i32))
                    .cloned()
                    .unwrap_or_default();
                self.shake = Some(Shake::new(c, 1.0, self.seed));
            }
        }
        self.now = match &mut self.shake {
            Some(s) => s.update(dt, self.time, &self.gradients, true),
            None => Contribution::default(),
        };
        log::trace!("bobbing {kind:?}: {:?}", self.now);
    }

    /// The camera rocked: `eye` moved in the camera's own axes, the look
    /// turned.
    pub fn apply(&self, eye: glam::Vec3, yaw: f32, pitch: f32) -> (glam::Vec3, f32, f32) {
        let c = &self.now;
        let forward = crate::gfx::look_dir(yaw, pitch);
        let right = forward.cross(glam::Vec3::Y).normalize_or_zero();
        let up = right.cross(forward);
        let eye = eye + right * c.offset[0] + up * c.offset[1] + forward * c.offset[2];
        (eye, yaw + c.rotation[1], pitch + c.rotation[0])
    }
}

/// A `CameraShakeConfig` as the shake player takes it.
fn config(c: &proto::CameraShakeConfig) -> ShakeConfig {
    let noises = |list: &Vec<proto::NoiseConfig>| -> Vec<NoiseConfig> {
        list.iter()
            .map(|n| NoiseConfig {
                seed: n.seed,
                kind: NoiseType::from_wire(n.r#type.0 as u8),
                frequency: n.frequency,
                amplitude: n.amplitude,
                clamp_min: n.clamp.min,
                clamp_max: n.clamp.max,
                normalize: n.clamp.normalize,
            })
            .collect()
    };
    ShakeConfig {
        duration: c.duration,
        start_time: c.start_time,
        continuous: c.continuous,
        ease_in: (c.ease_in.time, c.ease_in.r#type.0 as u8),
        ease_out: (c.ease_out.time, c.ease_out.r#type.0 as u8),
        offset: [
            noises(&c.offset.x),
            noises(&c.offset.y),
            noises(&c.offset.z),
        ],
        rotation: [
            noises(&c.rotation.pitch),
            noises(&c.rotation.yaw),
            noises(&c.rotation.roll),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> proto::UpdateViewBobbing {
        let n = proto::NoiseConfig {
            seed: 0,
            r#type: proto::NoiseType::SIN,
            frequency: 11.0,
            amplitude: 0.02,
            clamp: proto::ClampConfig {
                min: -1.0,
                max: 1.0,
                normalize: false,
            },
        };
        let mut c = proto::CameraShakeConfig {
            continuous: true,
            ..Default::default()
        };
        c.ease_in.time = 0.5;
        c.offset.x = vec![n];
        proto::UpdateViewBobbing {
            r#type: proto::UpdateType::INIT,
            profiles: vec![(
                proto::MovementType::RUNNING,
                proto::ViewBobbing { first_person: c },
            )],
        }
    }

    #[test]
    fn running_rocks_and_standing_fades() {
        let mut b = Bobbing::default();
        b.set_profiles(&running());
        let run = Moving {
            on_ground: true,
            ..Default::default()
        };
        let mut most: f32 = 0.0;
        for _ in 0..120 {
            b.update(1.0 / 60.0, &run, false, true);
            most = most.max(b.now.offset[0].abs());
        }
        assert!(most > 0.01, "{most}");
        // In the air: no bobbing, faded out.
        let air = Moving::default();
        for _ in 0..600 {
            b.update(1.0 / 60.0, &air, false, true);
        }
        assert!(b.now.offset[0].abs() < 1e-3, "{:?}", b.now);
    }
}
