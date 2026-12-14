//! Apply force steps run for an entity without a client (a creature),
//! spec 18 "Apply force": the server pushes the body itself and makes the
//! ground and collision checks a client makes for its own player.

use aerie_protocol::proto as p;

use crate::chains::Host;

/// How far from the body another entity counts as a collision, in blocks.
pub const RADIUS: f64 = 1.5;

/// An apply force step's push.
#[derive(Clone, Debug, Default)]
pub struct Push {
    /// Each force: its direction (normalized), whether the head's pitch
    /// tilts it, its size.
    pub forces: Vec<p::AppliedForce>,
    /// The first force replaces the body's velocity (the rest add to it).
    pub set: bool,
    pub config: Option<p::VelocityConfig>,
    /// Seconds the push is applied again each tick (0: once).
    pub duration: f32,
    /// The pitch the forces are tilted with is kept within this (radians).
    pub vertical_clamp: Option<(f32, f32)>,
    pub wait_ground: bool,
    pub wait_collision: bool,
    pub ground_delay: f32,
    pub collision_delay: f32,
}

impl Push {
    pub fn new(s: &p::ApplyForceInteraction) -> Push {
        Push {
            forces: s.forces.clone(),
            set: s.change_velocity_type == p::ChangeVelocityType::SET,
            config: s.velocity_config.clone(),
            duration: s.duration,
            vertical_clamp: s
                .vertical_clamp
                .as_ref()
                .map(|r| (r.inclusive_min, r.inclusive_max)),
            wait_ground: s.wait_for_ground,
            wait_collision: s.wait_for_collision,
            ground_delay: s.ground_check_delay,
            collision_delay: s.collision_check_delay,
        }
    }

    /// Whether the step pushes at `time`: on its first run, then each tick
    /// of its duration.
    pub fn pushing(&self, first: bool, time: f32) -> bool {
        first || (self.duration > 0.0 && time < self.duration)
    }

    /// The velocities the forces give a body whose head looks at `pitch`
    /// and `yaw` (radians), each with whether it replaces the body's
    /// velocity: a force's direction is turned about x by the pitch (when
    /// it adjusts to it), scaled by its size, then turned about y by the
    /// yaw.
    pub fn velocities(&self, pitch: f32, yaw: f32) -> Vec<([f64; 3], bool)> {
        let mut set = self.set;
        let mut out = Vec::with_capacity(self.forces.len());
        for f in &self.forces {
            let mut v = f.direction.map(|c| c as f64);
            if f.adjust_vertical {
                let mut look = pitch;
                if let Some((min, max)) = self.vertical_clamp {
                    look = look.max(min).min(max);
                }
                v = rotate_x(v, look as f64);
            }
            let size = f.force as f64;
            v = rotate_y(v.map(|c| c * size), yaw as f64);
            out.push((v, set));
            set = false;
        }
        out
    }

    /// How the push ended at `time` (past its first run and its duration):
    /// the branch it takes, 0 by its timer, 1 on the ground (or in a fluid,
    /// or climbing), 2 against another entity; `None` while it waits. A
    /// step with no run time and nothing to wait for ends at once.
    pub fn outcome(
        &self,
        time: f32,
        run_time: f32,
        grounded: bool,
        crowded: bool,
    ) -> Option<usize> {
        let ground = time >= self.ground_delay && self.wait_ground && grounded;
        let collided = time >= self.collision_delay && self.wait_collision && crowded;
        let instant = run_time <= 0.0 && !self.wait_ground && !self.wait_collision;
        let timer = instant || (run_time > 0.0 && time >= run_time);
        if ground {
            Some(1)
        } else if collided {
            Some(2)
        } else if timer {
            Some(0)
        } else {
            None
        }
    }

    /// Pushes the entity, as its client would.
    pub fn apply(&self, host: &mut dyn Host) {
        let (pitch, yaw) = host.head();
        for (v, set) in self.velocities(pitch, yaw) {
            host.push(v, set, self.config.as_ref());
        }
    }

    /// The step's check, with the entity's own movement and surroundings.
    pub fn check(&self, host: &dyn Host, time: f32, run_time: f32) -> Option<usize> {
        let m = host.movement();
        let crowded = self.wait_collision && host.others_near(RADIUS) > 0;
        self.outcome(
            time,
            run_time,
            m.on_ground || m.in_fluid || m.climbing,
            crowded,
        )
    }
}

/// `v` turned about the x axis by `a` radians.
fn rotate_x(v: [f64; 3], a: f64) -> [f64; 3] {
    let (s, c) = a.sin_cos();
    [v[0], v[1] * c - v[2] * s, v[1] * s + v[2] * c]
}

/// `v` turned about the y axis by `a` radians.
fn rotate_y(v: [f64; 3], a: f64) -> [f64; 3] {
    let (s, c) = a.sin_cos();
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn force(d: [f32; 3], adjust: bool, size: f32) -> p::AppliedForce {
        p::AppliedForce {
            direction: d,
            adjust_vertical: adjust,
            force: size,
        }
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-6)
    }

    #[test]
    fn forces_turn_with_the_head_and_only_the_first_sets() {
        let push = Push {
            forces: vec![
                force([0.0, 0.0, -1.0], false, 10.0),
                force([0.0, 1.0, 0.0], false, 4.0),
            ],
            set: true,
            ..Default::default()
        };
        let half = std::f32::consts::FRAC_PI_2;
        let v = push.velocities(0.3, half);
        // Forward (−z) turned a quarter about y is −x; up stays up.
        assert!(close(v[0].0, [-10.0, 0.0, 0.0]), "{:?}", v[0]);
        assert!(v[0].1);
        assert!(close(v[1].0, [0.0, 4.0, 0.0]));
        assert!(!v[1].1);
        // Added, never set, when the step adds.
        let add = Push {
            set: false,
            ..push.clone()
        };
        assert!(add.velocities(0.0, 0.0).iter().all(|(_, s)| !s));
    }

    #[test]
    fn the_pitch_tilts_a_force_within_its_clamp() {
        let mut push = Push {
            forces: vec![force([0.0, 0.0, -1.0], true, 2.0)],
            set: true,
            ..Default::default()
        };
        let up = std::f32::consts::FRAC_PI_2;
        // Pitch a quarter turn: forward (−z) turns to up.
        assert!(close(push.velocities(up, 0.0)[0].0, [0.0, 2.0, 0.0]));
        // Clamped to 0..0: the pitch has no effect.
        push.vertical_clamp = Some((0.0, 0.0));
        assert!(close(push.velocities(up, 0.0)[0].0, [0.0, 0.0, -2.0]));
    }

    #[test]
    fn the_push_runs_on_its_first_tick_and_through_its_duration() {
        let once = Push::default();
        assert!(once.pushing(true, 0.0));
        assert!(!once.pushing(false, 0.033));
        let held = Push {
            duration: 0.2,
            ..Default::default()
        };
        assert!(held.pushing(false, 0.1));
        assert!(!held.pushing(false, 0.2));
    }

    #[test]
    fn ground_then_collision_then_timer() {
        let push = Push {
            wait_ground: true,
            wait_collision: true,
            ground_delay: 0.1,
            ..Default::default()
        };
        // Before the ground delay the ground does not count.
        assert_eq!(push.outcome(0.05, 1.0, true, false), None);
        assert_eq!(push.outcome(0.1, 1.0, true, true), Some(1));
        assert_eq!(push.outcome(0.05, 1.0, true, true), Some(2));
        assert_eq!(push.outcome(1.0, 1.0, false, false), Some(0));
        // Waiting with no run time: no timer, it waits for the ground.
        assert_eq!(push.outcome(5.0, 0.0, false, false), None);
        // Nothing to wait for and no run time: over at once.
        let plain = Push::default();
        assert_eq!(plain.outcome(0.033, 0.0, false, false), Some(0));
        // A collision is only a collision when the step waits for one.
        assert_eq!(plain.outcome(0.033, 1.0, true, true), None);
    }
}
