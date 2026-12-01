//! Which movement animation an entity plays (spec client-15).

/// The movement state flags the choice depends on.
#[derive(Clone, Copy, Debug, Default)]
pub struct Moving {
    pub idle: bool,
    /// Not moving horizontally.
    pub horizontal_idle: bool,
    pub jumping: bool,
    pub flying: bool,
    pub sprinting: bool,
    pub walking: bool,
    pub crouching: bool,
    pub forced_crouching: bool,
    pub falling: bool,
    pub falling_far: bool,
    pub climbing: bool,
    pub in_fluid: bool,
    pub swim_jumping: bool,
    pub on_ground: bool,
    pub mantling: bool,
    pub sliding: bool,
    pub mounting: bool,
    pub rolling: bool,
    pub sitting: bool,
    pub sleeping: bool,
    pub gliding: bool,
}

/// Extra inputs: direction and speeds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Motion {
    /// Angle between the horizontal movement and the body yaw (radians).
    pub heading_offset: f32,
    /// Vertical velocity.
    pub vy: f32,
    /// Horizontal movement relative to a climbed wall (x sideways, y up).
    pub climb: [f32; 2],
    /// The controller reports a positive sprint amount.
    pub sprint_amount: bool,
    /// On a mount driven by the client's mount controller.
    pub mount: Option<Mount>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mount {
    pub sprinting: bool,
    pub walking: bool,
}

/// Beyond this angle (±120°) the "Backward" variant is used.
pub const BACKWARD: f32 = 2.094_395_2;

fn back(m: &Motion) -> bool {
    m.heading_offset.abs() > BACKWARD
}

fn pick<'a>(cond: bool, yes: &'a str, no: &'a str) -> &'a str {
    if cond { yes } else { no }
}

/// The animation set name for `s` and `m`.
pub fn choose(s: &Moving, m: &Motion) -> &'static str {
    let b = back(m);
    if s.idle {
        return if s.flying {
            pick(s.forced_crouching, "FlyCrouchIdle", "FlyIdle")
        } else if s.crouching {
            "Crouch"
        } else if s.climbing {
            "ClimbIdle"
        } else if s.in_fluid {
            pick(s.on_ground, "FluidIdle", "SwimIdle")
        } else if s.mounting {
            // The rider stands still on the mount; the mount's own
            // movement decides.
            match m.mount {
                Some(mt) if mt.sprinting => "MountSprint",
                Some(mt) if mt.walking => pick(b, "MountWalkBackward", "MountWalk"),
                Some(_) => pick(b, "MountRunBackward", "MountRun"),
                None => "MountIdle",
            }
        } else {
            "Idle"
        };
    }
    if s.gliding {
        return if s.horizontal_idle {
            "GlideIdle"
        } else if s.sprinting {
            "GlideFast"
        } else {
            pick(b, "GlideBackward", "Glide")
        };
    }
    if s.flying {
        return if b {
            pick(s.forced_crouching, "FlyCrouchBackward", "FlyBackward")
        } else if s.forced_crouching {
            "FlyCrouch"
        } else if s.sprinting {
            "FlyFast"
        } else {
            "Fly"
        };
    }
    if s.climbing {
        let [x, y] = m.climb;
        return if y.abs() <= 0.01 || x.abs() > 0.01 && x.abs() >= y.abs() {
            pick(x < 0.0, "ClimbLeft", "ClimbRight")
        } else if m.vy < 0.0 {
            "ClimbDown"
        } else {
            "ClimbUp"
        };
    }
    if s.swim_jumping {
        return "SwimJump";
    }
    if s.in_fluid {
        return if !s.horizontal_idle {
            if m.vy >= 0.0 {
                if !s.on_ground {
                    if s.sprinting {
                        "SwimFast"
                    } else {
                        pick(b, "SwimBackward", "Swim")
                    }
                } else if s.sprinting {
                    "FluidRun"
                } else if s.crouching {
                    pick(b, "CrouchWalkBackward", "CrouchWalk")
                } else {
                    pick(b, "FluidWalkBackward", "FluidWalk")
                }
            } else if s.sprinting {
                "SwimDiveFast"
            } else {
                pick(b, "SwimDiveBackward", "SwimDive")
            }
        } else if m.vy < 0.0 {
            "SwimSink"
        } else if m.vy > 0.0 {
            "SwimFloat"
        } else {
            "SwimIdle"
        };
    }
    if s.rolling {
        return "SafetyRoll";
    }
    if s.sliding {
        return "CrouchSlide";
    }
    if s.crouching || s.forced_crouching {
        return if s.jumping || s.falling {
            "JumpCrouch"
        } else {
            pick(b, "CrouchWalkBackward", "CrouchWalk")
        };
    }
    if s.jumping {
        return if s.horizontal_idle {
            "Jump"
        } else if s.sprinting {
            "JumpSprint"
        } else if s.walking {
            "JumpWalk"
        } else {
            "JumpRun"
        };
    }
    if s.falling {
        return pick(s.falling_far, "FallFar", "Fall");
    }
    if s.horizontal_idle {
        return "Idle";
    }
    if s.mantling {
        "MantleUp"
    } else if s.sitting {
        "Sit"
    } else if s.sleeping {
        "Sleep2"
    } else if s.sprinting || (!s.walking && m.sprint_amount) {
        "Sprint"
    } else if s.walking {
        pick(b, "WalkBackward", "Walk")
    } else {
        pick(b, "RunBackward", "Run")
    }
}

/// Seconds before the same animation is picked again so a set with
/// several clips varies: 2 to 10, from a random value in [0, 1).
pub fn repick_after(unit_random: f32) -> f32 {
    unit_random.clamp(0.0, 1.0) * 8.0 + 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Motion {
        Motion::default()
    }

    #[test]
    fn idle_variants() {
        assert_eq!(
            choose(
                &Moving {
                    idle: true,
                    ..Default::default()
                },
                &m()
            ),
            "Idle"
        );
        assert_eq!(
            choose(
                &Moving {
                    idle: true,
                    crouching: true,
                    ..Default::default()
                },
                &m()
            ),
            "Crouch"
        );
        assert_eq!(
            choose(
                &Moving {
                    idle: true,
                    in_fluid: true,
                    on_ground: true,
                    ..Default::default()
                },
                &m()
            ),
            "FluidIdle"
        );
    }

    #[test]
    fn ground_locomotion() {
        let walk = Moving {
            walking: true,
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(choose(&walk, &m()), "Walk");
        let backwards = Motion {
            heading_offset: 3.0,
            ..m()
        };
        assert_eq!(choose(&walk, &backwards), "WalkBackward");
        let run = Moving {
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(choose(&run, &m()), "Run");
        let sprint = Moving {
            sprinting: true,
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(choose(&sprint, &m()), "Sprint");
    }

    #[test]
    fn backward_needs_more_than_120_degrees() {
        let walk = Moving {
            walking: true,
            on_ground: true,
            ..Default::default()
        };
        assert_eq!(
            choose(
                &walk,
                &Motion {
                    heading_offset: 2.0,
                    ..m()
                }
            ),
            "Walk"
        );
        assert_eq!(
            choose(
                &walk,
                &Motion {
                    heading_offset: -2.2,
                    ..m()
                }
            ),
            "WalkBackward"
        );
    }

    #[test]
    fn air() {
        let j = Moving {
            jumping: true,
            sprinting: true,
            ..Default::default()
        };
        assert_eq!(choose(&j, &m()), "JumpSprint");
        let f = Moving {
            falling: true,
            falling_far: true,
            ..Default::default()
        };
        assert_eq!(choose(&f, &m()), "FallFar");
        let cj = Moving {
            crouching: true,
            jumping: true,
            ..Default::default()
        };
        assert_eq!(choose(&cj, &m()), "JumpCrouch");
    }

    #[test]
    fn water() {
        let swim = Moving {
            in_fluid: true,
            ..Default::default()
        };
        assert_eq!(choose(&swim, &m()), "Swim");
        assert_eq!(choose(&swim, &Motion { vy: -1.0, ..m() }), "SwimDive");
        let float = Moving {
            in_fluid: true,
            horizontal_idle: true,
            ..Default::default()
        };
        assert_eq!(choose(&float, &Motion { vy: 1.0, ..m() }), "SwimFloat");
    }

    #[test]
    fn climbing() {
        let c = Moving {
            climbing: true,
            ..Default::default()
        };
        assert_eq!(
            choose(
                &c,
                &Motion {
                    climb: [0.0, 1.0],
                    vy: 1.0,
                    ..m()
                }
            ),
            "ClimbUp"
        );
        assert_eq!(
            choose(
                &c,
                &Motion {
                    climb: [-1.0, 0.0],
                    ..m()
                }
            ),
            "ClimbLeft"
        );
    }

    #[test]
    fn mounted() {
        let rider = Moving {
            idle: true,
            mounting: true,
            ..Default::default()
        };
        assert_eq!(choose(&rider, &m()), "MountIdle");
        let on = Motion {
            mount: Some(Mount {
                sprinting: true,
                walking: false,
            }),
            ..m()
        };
        assert_eq!(choose(&rider, &on), "MountSprint");
    }

    #[test]
    fn repick_window() {
        assert_eq!(repick_after(0.0), 2.0);
        assert!((repick_after(0.999) - 9.992).abs() < 1e-3);
    }
}
