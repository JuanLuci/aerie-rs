//! The navigation shared by the motions that go to (or away from) a target
//! (spec 41): steer straight while the way is clear, otherwise find a path
//! (a few nodes per tick), follow it, and go back to steering when the
//! target can be reached straight again. Failed searches are throttled.

use serde_json::Value;

use crate::astar::{AStar, Follower, Goal, Progress, Waypoint};
use crate::brain::Rng;
use crate::motions::Cx;
use crate::walk::{Env, Steering, Walk};

/// Spaces out retries after paths were not found.
#[derive(Clone, Debug, Default)]
pub struct Throttle {
    min: f64,
    max: f64,
    ignored: u32,
    retries: u32,
    pub throttled_time: f64,
    remaining: f64,
}

impl Throttle {
    fn advance(&mut self, dt: f64) {
        if self.throttling() {
            self.throttled_time += dt;
        }
        self.remaining = (self.remaining - dt).max(0.0);
    }

    fn delayed(&self) -> bool {
        self.remaining > 0.0
    }

    pub fn throttling(&self) -> bool {
        self.retries > self.ignored
    }

    fn record(&mut self) {
        self.retries += 1;
    }

    fn arm(&mut self, rng: &mut dyn Rng) {
        if self.remaining <= 0.0 && self.max > 0.0 && self.throttling() {
            self.remaining = self.min + rng.next() * (self.max - self.min);
        }
    }

    fn reset(&mut self) {
        self.retries = 0;
        self.throttled_time = 0.0;
        self.remaining = 0.0;
    }
}

/// What differs between the motions using `Find`.
pub trait Hooks: Goal {
    /// Steers straight; `false` when it cannot.
    fn steer(&mut self, cx: &mut Cx, me: [f64; 3], target: [f64; 3], out: &mut Steering) -> bool;
    /// Whether walking straight from `at` would not do.
    fn should_skip(&mut self, cx: &mut Cx, at: [f64; 3], target: [f64; 3]) -> bool;
    /// Whether to leave the path for steering after passing a waypoint.
    fn can_switch_to_steering(&mut self, _cx: &mut Cx, _me: [f64; 3], _target: [f64; 3]) -> bool {
        false
    }
    /// Look at the target while waiting (throttled or deferred).
    fn looks_at_target(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
pub struct Find {
    pub astar: AStar,
    pub follower: Follower,
    pub throttle: Throttle,
    nodes_per_tick: usize,
    use_best_path: bool,
    pub use_steering: bool,
    pub use_pathfinder: bool,
    can_skip: bool,
    min_path2: f64,
    pub constraints: u8,
    pub was_steering: bool,
    passed_waypoint: bool,
    // Target bookkeeping (motions with a target).
    last_pathed: [f64; 3],
    wait_for_move: bool,
    wait2: f64,
    recompute2: f64,
    target_delta2: f64,
}

fn plane2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

impl Find {
    pub fn new(v: &Value, constraints: u8) -> Find {
        let f = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let throttle = match v.get("ThrottleDelayRange").and_then(Value::as_array) {
            Some(a) if a.len() == 2 => [a[0].as_f64().unwrap_or(3.0), a[1].as_f64().unwrap_or(5.0)],
            _ => [3.0, 5.0],
        };
        let use_pathfinder = b("UsePathfinder", true);
        let min_path = f("MinPathLength", 2.0);
        let wait = f("WaitDistance", 1.0);
        let recompute = f("RecomputeDistance", 10.0);
        Find {
            astar: AStar::new(
                f("MaxPathLength", 200.0) as i32,
                f("MaxOpenNodes", 200.0) as usize,
                f("MaxTotalNodes", 900.0) as usize,
                b("DiagonalMoves", true),
                b("BuildOptimisedPath", true),
            ),
            follower: Follower {
                smoothing: f("PathSmoothing", 2.0) as i32,
                blend_heading: {
                    let h = f("BlendHeading", 0.5);
                    if (0.0..=1.0).contains(&h) { h } else { 0.0 }
                },
                relative_speed: f("RelativeSpeed", 1.0),
                relative_speed_waypoint: f("RelativeSpeedWaypoint", 0.5),
                radius: f("WaypointRadius", 0.5),
                rejection_weight: f("RejectionWeight", 3.0),
                should_smooth: true,
                ..Follower::default()
            },
            throttle: Throttle {
                min: throttle[0],
                max: throttle[1],
                ignored: f("ThrottleIgnoreCount", 3.0) as u32,
                ..Throttle::default()
            },
            nodes_per_tick: f("StepsPerTick", 50.0) as usize,
            use_best_path: b("UseBestPath", true),
            use_steering: b("UseSteering", true),
            use_pathfinder,
            can_skip: b("SkipSteering", true) || use_pathfinder,
            min_path2: min_path * min_path,
            constraints,
            was_steering: false,
            passed_waypoint: false,
            last_pathed: [0.0; 3],
            wait_for_move: false,
            wait2: wait * wait,
            recompute2: if recompute > 0.0 {
                recompute * recompute
            } else {
                0.0
            },
            target_delta2: f64::MAX,
        }
    }

    fn force_recompute(&mut self) {
        self.astar.clear();
        self.follower.clear();
    }

    /// A navigation state that starts over (init, at goal, aborted).
    pub fn reset_nav(&mut self) {
        self.throttle.reset();
        self.target_delta2 = 0.0;
        self.force_recompute();
    }

    /// Sets the navigation state (a starting-over one resets first).
    pub fn set_nav(&mut self, walk: &mut Walk, state: u8) {
        use crate::walk::nav;
        if matches!(state, nav::INIT | nav::AT_GOAL | nav::ABORTED) {
            self.reset_nav();
        }
        walk.nav = state;
        walk.nav_throttle = self.throttle.throttled_time;
        walk.nav_delta2 = self.target_delta2;
    }

    /// Throttling: the retry delay armed, still progressing.
    fn set_throttling(&mut self, cx: &mut Cx) {
        self.throttle.arm(cx.rng);
        self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
    }

    pub fn activate(&mut self, walk: &mut Walk) {
        self.set_nav(walk, crate::walk::nav::INIT);
        self.was_steering = false;
    }

    pub fn deactivate(&mut self) {
        self.follower.clear();
        self.astar.clear();
    }

    /// Notes the target for this tick (before `run`).
    pub fn see_target(&mut self, target: [f64; 3]) {
        self.target_delta2 = plane2(target, self.last_pathed);
    }

    fn look_at(cx: &Cx, target: [f64; 3], out: &mut Steering) {
        let me = cx.walk.position;
        let d = [target[0] - me[0], target[1] - me[1], target[2] - me[2]];
        let yaw = if d[0] * d[0] + d[2] * d[2] > 0.0 {
            crate::trig::heading_from(d[0], d[2])
        } else {
            cx.walk.yaw
        };
        out.set_yaw(yaw);
        out.set_pitch(crate::trig::pitch_from(d[0], d[1], d[2]));
    }

    fn update_follower(&mut self, walk: &mut Walk, env: &dyn Env, at: [f64; 3]) -> bool {
        if !self.follower.update(&self.astar, walk, at) {
            return false;
        }
        if self.follower.should_smooth {
            self.passed_waypoint = true;
            self.follower
                .smooth(&self.astar, walk, env, at, self.constraints);
        }
        true
    }

    fn set_path(&mut self, walk: &mut Walk, env: &dyn Env, at: [f64; 3]) {
        if let Some(p) = self.astar.path {
            self.follower.set_path(Waypoint::Node(p), at);
        }
        self.passed_waypoint = false;
        self.update_follower(walk, env, at);
    }

    fn start_path(&mut self, h: &mut dyn Hooks, cx: &mut Cx, at: [f64; 3]) -> bool {
        let target = self.last_pathed;
        self.astar
            .init(cx.walk, cx.env, h, at, target, self.constraints)
            == Progress::Computing
    }

    /// Runs the search a little; `true` while it is still computing.
    fn continue_path(&mut self, h: &mut dyn Hooks, cx: &mut Cx) -> bool {
        let mut progress = self.astar.compute(cx.walk, cx.env, h, self.nodes_per_tick);
        if progress == Progress::Computing {
            self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
            return true;
        }
        let reached = progress == Progress::Accomplished;
        if !reached && self.use_best_path {
            self.astar.build_best_path();
            self.throttle.record();
            if self.astar.path.is_some() {
                progress = Progress::Accomplished;
            }
        }
        if progress != Progress::Accomplished {
            self.astar.clear();
            self.no_path();
            return false;
        }
        let start = self
            .astar
            .path
            .map(|p| self.astar.nodes[p].position)
            .unwrap_or(self.astar.path_end);
        if dist2(self.astar.path_end, start) < self.min_path2 {
            self.astar.clear();
            self.no_path();
            return false;
        }
        if reached && !cx.walk.obstructed {
            self.throttle.reset();
        }
        false
    }

    fn no_path(&mut self) {
        self.astar.clear();
        self.wait_for_move = true;
    }

    fn should_defer(&mut self, target: [f64; 3]) -> bool {
        if self.throttle.throttling() {
            let d2 = dist2(target, self.last_pathed);
            if d2 < 1.0000000000000002e-10 || (self.wait_for_move && d2 < self.wait2) {
                return true;
            }
        }
        self.wait_for_move = false;
        self.last_pathed = target;
        false
    }

    fn must_recompute(&mut self, cx: &mut Cx) -> bool {
        if cx.walk.obstructed && !self.astar.computing() {
            self.throttle.record();
            self.throttle.arm(cx.rng);
            return true;
        }
        if self.recompute2 > 0.0 && self.target_delta2 > self.recompute2 {
            self.throttle.reset();
            return true;
        }
        false
    }

    /// One tick of navigation towards `target` (the goal not reached yet).
    pub fn run(
        &mut self,
        h: &mut dyn Hooks,
        cx: &mut Cx,
        dt: f64,
        target: [f64; 3],
        out: &mut Steering,
    ) -> bool {
        let me = cx.walk.position;
        self.throttle.advance(dt);
        if self.throttle.delayed() {
            self.was_steering = false;
            let abort = self.recompute2 > 0.0 && self.target_delta2 > self.recompute2;
            if !abort {
                if h.looks_at_target() {
                    Self::look_at(cx, target, out);
                }
                self.set_throttling(cx);
                return true;
            }
            self.throttle.reset();
        }
        let unobstructed = !cx.walk.obstructed;
        if self.passed_waypoint
            && self.follower.current.is_some()
            && self.use_steering
            && unobstructed
        {
            if h.can_switch_to_steering(cx, me, target) {
                self.force_recompute();
                self.was_steering = true;
            }
            self.passed_waypoint = false;
        }
        if self.follower.current.is_none() && !self.astar.computing() && self.use_steering {
            if unobstructed
                && (self.was_steering || !self.can_skip || !h.should_skip(cx, me, target))
                && h.steer(cx, me, target, out)
            {
                self.was_steering = true;
                self.last_pathed = me;
                self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
                return true;
            }
            if !self.use_pathfinder {
                self.was_steering = false;
                self.set_nav(cx.walk, crate::walk::nav::BLOCKED);
                return false;
            }
            self.force_recompute();
        }
        self.was_steering = false;
        if self.must_recompute(cx) || cx.walk.recompute_path {
            self.force_recompute();
        }
        if self.follower.current.is_some() {
            self.update_follower(cx.walk, cx.env, me);
        }
        if self.follower.final_stage(&self.astar) && cx.walk.on_solid_ground() {
            if self.follower.current.is_none() {
                if self.astar.path.is_some() {
                    self.set_path(cx.walk, cx.env, me);
                } else if !self.astar.computing() {
                    if unobstructed && (!self.can_skip || !h.should_skip(cx, me, target)) {
                        self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
                        return false;
                    }
                    if self.should_defer(target) {
                        self.set_nav(cx.walk, crate::walk::nav::DEFER);
                        if h.looks_at_target() {
                            Self::look_at(cx, target, out);
                        }
                        return true;
                    }
                    if !self.start_path(h, cx, me) {
                        self.no_path();
                        self.set_nav(cx.walk, crate::walk::nav::ABORTED);
                        return false;
                    }
                }
            } else if self.follower.frozen {
                self.astar.clear();
                let wp = self
                    .follower
                    .current
                    .map(|w| self.astar.waypoint_position(w))
                    .unwrap();
                if dist2(wp, me) < 1.0 {
                    self.follower.frozen = false;
                    if self.can_skip && h.should_skip(cx, wp, target) {
                        self.start_path(h, cx, me);
                    }
                }
            }
        }
        if self.astar.computing() && self.continue_path(h, cx) && self.follower.current.is_none() {
            self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
            return true;
        }
        if self.follower.current.is_none() {
            if self.astar.path.is_none() {
                self.set_throttling(cx);
                return false;
            }
            self.set_path(cx.walk, cx.env, me);
        }
        self.follower.execute(&self.astar, me, out);
        self.set_nav(cx.walk, crate::walk::nav::PROGRESSING);
        true
    }
}
