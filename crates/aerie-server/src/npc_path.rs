//! NPCs following a path (spec 41): the transient paths `/npc path` gives,
//! the path sensor that hands one to the brain and the `Path` body motion
//! that walks it node to node (turning to face the next node first).

use crate::trig;
use crate::walk::Steering;

/// A waypoint: where, and the rotation (pitch, yaw, roll) it faces.
#[derive(Clone, Debug, PartialEq)]
pub struct Waypoint {
    pub position: [f64; 3],
    pub rotation: [f32; 3],
}

/// A path made on the spot (by `/npc path` or an action).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub waypoints: Vec<Waypoint>,
}

impl Path {
    /// From `origin` facing `rotation`, each step turns by its angle
    /// (radians) and goes its distance × `scale` that way.
    pub fn build(origin: [f64; 3], rotation: [f32; 3], steps: &[(f32, f64)], scale: f64) -> Self {
        let mut p = Path::default();
        p.waypoints.push(Waypoint {
            position: origin,
            rotation,
        });
        let mut pos = origin;
        let mut rot = rotation;
        for &(turn, dist) in steps {
            rot[1] += turn;
            let d = [
                trig::heading_x(rot[1]) as f64,
                0.0,
                trig::heading_z(rot[1]) as f64,
            ];
            let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let s = dist * scale / l;
            pos = [pos[0] + d[0] * s, pos[1] + d[1] * s, pos[2] + d[2] * s];
            p.waypoints.push(Waypoint {
                position: pos,
                rotation: rot,
            });
        }
        p
    }
}

/// Parses `/npc path` instructions: "deg,dist,deg,dist,…".
pub fn parse_steps(s: &str) -> Result<Vec<(f32, f64)>, String> {
    let parts: Vec<&str> = s.split(',').collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let deg: f32 = parts[i]
            .trim()
            .parse()
            .map_err(|e| format!("Invalid number format: {e}"))?;
        let dist: f64 = parts
            .get(i + 1)
            .ok_or("Instructions must be defined in pairs! Missing distance value.")?
            .trim()
            .parse()
            .map_err(|e| format!("Invalid number format: {e}"))?;
        out.push((deg * (std::f64::consts::PI / 180.0) as f32, dist));
        i += 2;
    }
    Ok(out)
}

/// The random numbers path motions use.
pub trait Rng {
    /// Uniform in [0, 1).
    fn next_f64(&mut self) -> f64;
    fn next_f32(&mut self) -> f32;
    fn next_bool(&mut self) -> bool;
    fn below(&mut self, n: usize) -> usize;
}

fn range(r: &mut dyn Rng, from: f64, to: f64) -> f64 {
    from + r.next_f64() * (to - from)
}

fn range_f(r: &mut dyn Rng, from: f32, to: f32) -> f32 {
    from + r.next_f32() * (to - from)
}

fn shuffle(r: &mut dyn Rng, v: &mut [usize]) {
    for i in (1..v.len()).rev() {
        let j = r.below(i + 1);
        v.swap(i, j);
    }
}

/// The path sensor (transient paths): matches while the NPC follows a
/// path whose nearest node is within range.
#[derive(Clone, Debug)]
pub struct Sensor {
    pub range: f64,
    closest: Option<[f64; 3]>,
    distance2: f64,
}

impl Default for Sensor {
    fn default() -> Self {
        Sensor {
            range: 10.0,
            closest: None,
            distance2: f64::MAX,
        }
    }
}

impl Sensor {
    pub fn matches(&mut self, path: Option<&Path>, position: [f64; 3]) -> bool {
        let Some(path) = path else {
            return false;
        };
        let d2 =
            |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum::<f64>();
        let prev = self.distance2;
        let mut cached = false;
        if let Some(c) = self.closest {
            let n = d2(position, c);
            if n <= self.distance2 {
                self.distance2 = n;
                cached = true;
            }
        }
        if !cached {
            self.distance2 = f64::MAX;
            for w in &path.waypoints {
                let n = d2(position, w.position);
                if n < self.distance2 {
                    self.distance2 = n;
                    self.closest = Some(w.position);
                }
            }
            if self.distance2 == f64::MAX {
                self.distance2 = prev;
            }
        }
        self.range <= 0.0 || self.range * self.range > self.distance2
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Line,
    Loop,
    Points,
    Chain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Backward,
    Random,
    Any,
}

/// The `Path` body motion's settings.
#[derive(Clone, Debug)]
pub struct Settings {
    pub shape: Shape,
    pub direction: Direction,
    pub path_width: f64,
    pub node_width: f64,
    pub min_relative_speed: f64,
    pub max_relative_speed: f64,
    pub min_walk_distance: f64,
    pub max_walk_distance: f64,
    pub start_at_nearest_node: bool,
    pub min_node_delay: f64,
    pub max_node_delay: f64,
    pub use_node_view_direction: bool,
    pub pick_random_angle: bool,
    pub view_segments: i32,
    pub delay_scale: [f64; 2],
    pub delay_percent: [f64; 2],
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            shape: Shape::Loop,
            direction: Direction::Forward,
            path_width: 0.0,
            node_width: 0.2,
            min_relative_speed: 0.5,
            max_relative_speed: 0.5,
            min_walk_distance: 0.0,
            max_walk_distance: 0.0,
            start_at_nearest_node: true,
            min_node_delay: 0.0,
            max_node_delay: 0.0,
            use_node_view_direction: false,
            pick_random_angle: false,
            view_segments: 1,
            delay_scale: [0.2, 0.4],
            delay_percent: [0.0, 0.0],
        }
    }
}

/// Turn-in-place steering: wants `desired` while `heading` is off by the
/// tolerance or more.
#[derive(Clone, Debug, Default)]
struct Rotate {
    desired: f32,
    heading: f32,
}

impl Rotate {
    const TOLERANCE: f64 = 0.05235988f32 as f64;

    fn compute(&self, out: &mut Steering) -> bool {
        out.clear();
        let turn = trig::turn_angle(self.desired, self.heading);
        if (turn.abs() as f64) >= Self::TOLERANCE {
            out.set_yaw(self.desired);
            true
        } else {
            false
        }
    }
}

/// Seeking a point with slowdown and stop distances.
#[derive(Clone, Debug)]
pub struct Pursue {
    pub target: [f64; 3],
    stop: f64,
    slowdown: f64,
    falloff: f64,
}

impl Default for Pursue {
    fn default() -> Self {
        Pursue {
            target: [0.0; 3],
            stop: 20.0,
            slowdown: 25.0,
            falloff: 3.0,
        }
    }
}

impl Pursue {
    pub fn set_falloff(&mut self, falloff: f64) {
        self.falloff = falloff;
    }

    pub fn set_distances(&mut self, slowdown: f64, stop: f64) {
        self.slowdown = slowdown;
        self.stop = stop;
    }

    /// Steers from `me` (both points masked by `select`).
    pub fn compute(&self, me: [f64; 3], select: [f64; 3], out: &mut Steering) -> bool {
        let s = [me[0] * select[0], me[1] * select[1], me[2] * select[2]];
        let t = [
            self.target[0] * select[0],
            self.target[1] * select[1],
            self.target[2] * select[2],
        ];
        let mut d = [t[0] - s[0], t[1] - s[1], t[2] - s[2]];
        out.set_translation(d);
        let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if d2 <= self.stop * self.stop {
            out.clear();
            return false;
        }
        let dist = d2.sqrt();
        let scale = if d2 >= self.slowdown * self.slowdown {
            1.0 / dist
        } else {
            ((dist - self.stop) / (self.slowdown - self.stop)).powf(1.0 / self.falloff) / dist
        };
        for c in &mut d {
            *c *= scale;
        }
        out.translation = d;
        out.clear_rotation();
        true
    }
}

/// The `Path` body motion's state.
#[derive(Clone, Debug)]
pub struct Motion {
    pub s: Settings,
    index: Option<usize>,
    current_direction: Option<Direction>,
    waypoint: [f64; 3],
    last_waypoint: [f64; 3],
    visit_order: Vec<usize>,
    visit_index: usize,
    rotate: Rotate,
    pursue: Pursue,
    speed: f64,
    current: [f64; 3],
    next: [f64; 3],
    next_valid: bool,
    node_delay: f64,
    pending_delay: bool,
    rotating_to_view: bool,
    view_direction: f32,
    wait_time: f64,
    observation_sector: f32,
    observation_delay: f64,
    rotating: bool,
    previous_translation: [f64; 3],
    view_segment: i32,
    /// The motion asked for a new path (chains).
    pub new_path_requested: bool,
}

const SELECT: [f64; 3] = [1.0, 0.0, 1.0];

fn plane2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| ((a[i] - b[i]) * SELECT[i]).powi(2)).sum()
}

impl Motion {
    pub fn new(s: Settings) -> Self {
        Motion {
            s,
            index: None,
            current_direction: None,
            waypoint: [0.0; 3],
            last_waypoint: [0.0; 3],
            visit_order: Vec::new(),
            visit_index: 0,
            rotate: Rotate::default(),
            pursue: Pursue::default(),
            speed: 0.0,
            current: [0.0; 3],
            next: [0.0; 3],
            next_valid: false,
            node_delay: 0.0,
            pending_delay: false,
            rotating_to_view: false,
            view_direction: 0.0,
            wait_time: 0.0,
            observation_sector: 0.0,
            observation_delay: 0.0,
            rotating: false,
            previous_translation: [f64::MIN; 3],
            view_segment: 0,
            new_path_requested: false,
        }
    }

    /// The motion became active.
    pub fn activate(&mut self) {
        self.pending_delay = false;
        self.node_delay = 0.0;
        self.next_valid = false;
        self.view_segment = 0;
        self.wait_time = 0.0;
        self.rotating = false;
    }

    fn close(&self, p: [f64; 3]) -> bool {
        plane2(self.current, p) <= self.s.node_width * self.s.node_width
    }

    fn pick_observation(&mut self, r: &mut dyn Rng) {
        if self.s.pick_random_angle {
            let a = range_f(r, -self.observation_sector, self.observation_sector);
            self.rotate.desired = self.view_direction + a;
        } else if self.s.view_segments > 1 {
            let full = self.observation_sector * 2.0;
            let start = self.view_direction - self.observation_sector;
            let seg = full / (self.s.view_segments - 1) as f32;
            let this = self.view_segment;
            self.view_segment = (self.view_segment + 1) % self.s.view_segments;
            self.rotate.desired = start + this as f32 * seg;
        } else {
            self.rotate.desired = self.view_direction + self.observation_sector;
            self.observation_sector *= -1.0;
        }
        self.observation_delay =
            self.wait_time * range(r, self.s.delay_scale[0], self.s.delay_scale[1]);
        self.observation_delay +=
            self.observation_delay * range(r, self.s.delay_percent[0], self.s.delay_percent[1]);
    }

    fn tick_observation(&mut self, dt: f64) -> bool {
        if self.observation_delay > 0.0 {
            self.observation_delay -= dt;
            true
        } else {
            false
        }
    }

    fn init_direction(&mut self, r: &mut dyn Rng) {
        self.current_direction = Some(match self.s.direction {
            Direction::Random | Direction::Any => {
                if r.next_bool() {
                    Direction::Forward
                } else {
                    Direction::Backward
                }
            }
            d => d,
        });
    }

    fn first_waypoint(&mut self, r: &mut dyn Rng, path: &Path, position: [f64; 3]) -> bool {
        self.index = None;
        self.current_direction = None;
        if path.waypoints.is_empty() {
            return false;
        }
        self.init_direction(r);
        let n = path.waypoints.len();
        if self.s.start_at_nearest_node {
            let mut best = f64::MAX;
            for (i, w) in path.waypoints.iter().enumerate() {
                let d = plane2(position, w.position);
                if d < best {
                    self.index = Some(i);
                    best = d;
                }
            }
            match self.s.shape {
                Shape::Line | Shape::Chain => {
                    if self.index == Some(0) {
                        self.current_direction = Some(Direction::Forward);
                    } else if self.index == Some(n - 1) {
                        self.current_direction = Some(Direction::Backward);
                    }
                }
                Shape::Points => {
                    if self.s.direction != Direction::Random {
                        shuffle(r, &mut self.visit_order);
                        self.visit_index = self
                            .visit_order
                            .iter()
                            .position(|&v| Some(v) == self.index)
                            .unwrap_or(usize::MAX);
                    }
                }
                Shape::Loop => {}
            }
        } else {
            self.index = Some(match self.s.shape {
                Shape::Line | Shape::Chain => {
                    if self.current_direction == Some(Direction::Forward) {
                        0
                    } else {
                        n - 1
                    }
                }
                Shape::Loop => 0,
                Shape::Points => {
                    if self.s.direction != Direction::Random {
                        shuffle(r, &mut self.visit_order);
                        self.visit_index = 0;
                        self.visit_order[0]
                    } else {
                        r.below(n)
                    }
                }
            });
        }
        if let Some(i) = self.index {
            self.waypoint = path.waypoints[i].position;
        }
        self.last_waypoint = position;
        true
    }

    fn next_waypoint(&mut self, r: &mut dyn Rng, path: &Path) -> bool {
        let Some(i) = self.index else {
            return false;
        };
        let n = path.waypoints.len() as i64;
        let mut i = i as i64;
        match self.s.shape {
            Shape::Line | Shape::Loop | Shape::Chain => {
                if self.s.direction == Direction::Random || self.current_direction.is_none() {
                    self.current_direction = Some(if r.next_bool() {
                        Direction::Forward
                    } else {
                        Direction::Backward
                    });
                }
                i += if self.current_direction == Some(Direction::Forward) {
                    1
                } else {
                    -1
                };
                if i < 0 || i >= n {
                    if self.s.shape == Shape::Loop {
                        i = (i + n) % n;
                    } else if i < 0 {
                        if self.s.shape == Shape::Chain {
                            self.index = None;
                            self.new_path_requested = true;
                            return false;
                        }
                        i = 1;
                        self.current_direction = Some(Direction::Forward);
                    } else {
                        if self.s.shape == Shape::Chain {
                            self.index = None;
                            self.new_path_requested = true;
                            return false;
                        }
                        i = n - 2;
                        self.current_direction = Some(Direction::Backward);
                    }
                }
            }
            Shape::Points => {
                if self.s.direction == Direction::Random {
                    let mut idx = r.below(n as usize) as i64;
                    if idx == i {
                        idx = (idx + r.below(2) as i64 * 2 - 1 + n) % n;
                    }
                    i = idx;
                } else {
                    self.visit_index += 1;
                    if self.visit_index >= self.visit_order.len() {
                        self.visit_index = 0;
                        shuffle(r, &mut self.visit_order);
                    }
                    if self.visit_order[self.visit_index] as i64 == i {
                        self.visit_index += 1;
                    }
                    i = self.visit_order[self.visit_index] as i64;
                }
                self.current_direction = Some(Direction::Forward);
            }
        }
        self.index = Some(i as usize);
        self.waypoint = path.waypoints[i as usize].position;
        true
    }

    /// The body steering for this tick (computeSteering); `false` when the
    /// motion has nothing to do. `can_steer` is the controller's state.
    pub fn steer(
        &mut self,
        r: &mut dyn Rng,
        path: Option<&Path>,
        can_steer: bool,
        position: [f64; 3],
        heading: f32,
        dt: f64,
        out: &mut Steering,
    ) -> bool {
        out.clear();
        if !can_steer {
            return true;
        }
        let Some(path) = path.filter(|p| !p.waypoints.is_empty()) else {
            return false;
        };
        let n = path.waypoints.len();
        if self.visit_order.len() != n {
            self.visit_order = (0..n).collect();
            shuffle(r, &mut self.visit_order);
            self.visit_index = 0;
            self.index = None;
            self.current_direction = None;
        }
        if self.index.is_none() {
            if !self.first_waypoint(r, path, position) {
                return false;
            }
            self.next_valid = false;
            self.node_delay = 0.0;
        }
        if self.node_delay > 0.0 {
            self.node_delay -= dt;
            if self.observation_sector != 0.0 || n == 1 {
                self.rotate.heading = heading;
                if self.rotate.compute(out) {
                    return true;
                }
                out.set_yaw(heading);
                if self.tick_observation(dt) {
                    return true;
                }
                self.pick_observation(r);
            }
            return true;
        }
        self.current = position;
        let last_index = self.index;
        self.last_waypoint = self.waypoint;
        while self.close(self.waypoint) {
            if self.next_valid || n == 1 {
                let w = &path.waypoints[self.index.unwrap_or(0)];
                self.view_direction = w.rotation[1];
                self.wait_time = 0.0;
                self.observation_sector = 0.0;
                self.view_segment = 0;
                if n == 1 {
                    self.node_delay = self.wait_time.max(1.0);
                    self.pick_observation(r);
                    out.set_yaw(heading);
                    return true;
                }
            }
            self.next_valid = false;
            if !self.next_waypoint(r, path) {
                if self.new_path_requested {
                    out.set_translation(self.previous_translation);
                }
                return false;
            }
            if self.index == last_index {
                return false;
            }
        }
        if !self.next_valid || self.close(self.next) {
            if self.s.path_width == 0.0 {
                self.next = self.waypoint;
            } else {
                let (w, l, c) = (self.waypoint, self.last_waypoint, self.current);
                let max = (w[0] - l[0]) * (c[0] - l[0]) * SELECT[0]
                    + (w[1] - l[1]) * (c[1] - l[1]) * SELECT[1]
                    + (w[2] - l[2]) * (c[2] - l[2]) * SELECT[2];
                let distance =
                    range(r, self.s.min_walk_distance, self.s.max_walk_distance).min(max);
                if distance >= max - self.s.node_width {
                    self.next = self.waypoint;
                } else {
                    let side = range(r, -self.s.path_width / 2.0, self.s.path_width / 2.0);
                    self.next = ortho(l, w, distance, side);
                }
            }
            self.next_valid = true;
            self.speed = range(r, self.s.min_relative_speed, self.s.max_relative_speed);
            self.pursue.target = self.next;
            self.pursue.set_distances(self.s.node_width, 0.1);
            if (!self.s.use_node_view_direction || self.s.min_node_delay <= 0.0)
                && self.wait_time <= 0.0
            {
                self.rotate.desired = look_at(self.current, self.next, heading);
                self.pending_delay = self.s.min_node_delay > 0.0;
            } else {
                self.pick_observation(r);
                self.rotating_to_view = true;
                self.pending_delay = false;
            }
            self.rotating = true;
        }
        if self.rotating {
            self.rotate.heading = heading;
            if self.s.use_node_view_direction && self.rotating_to_view {
                if self.rotate.compute(out) {
                    return true;
                }
                out.set_yaw(heading);
                if self.tick_observation(dt) {
                    return true;
                }
                self.rotating_to_view = false;
                self.rotate.desired = look_at(self.current, self.next, heading);
                if self.s.min_node_delay > 0.0 {
                    self.node_delay = range(r, self.s.min_node_delay, self.s.max_node_delay);
                }
                if self.wait_time > self.node_delay {
                    self.node_delay = self.wait_time;
                }
                if self.node_delay > 0.0 {
                    self.pick_observation(r);
                }
                return true;
            }
            if self.rotate.compute(out) {
                return true;
            }
            if self.pending_delay {
                self.node_delay = range(r, self.s.min_node_delay, self.s.max_node_delay);
                self.pending_delay = false;
                return true;
            }
            self.rotating = false;
        }
        self.next_valid = self.pursue.compute(self.current, SELECT, out);
        if out.has_translation {
            for c in &mut out.translation {
                *c *= self.speed;
            }
        }
        self.previous_translation = out.translation;
        true
    }
}

/// The point `along` from a towards b, moved `side` along (b − a) × up.
fn ortho(a: [f64; 3], b: [f64; 3], along: f64, side: f64) -> [f64; 3] {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let up = [0.0, 1.0, 0.0];
    let o = [
        d[1] * up[2] - d[2] * up[1],
        d[2] * up[0] - d[0] * up[2],
        d[0] * up[1] - d[1] * up[0],
    ];
    let lambda = along / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let k = side / (o[0] * o[0] + o[1] * o[1] + o[2] * o[2]).sqrt();
    [
        a[0] + lambda * d[0] + k * o[0],
        a[1] + lambda * d[1] + k * o[1],
        a[2] + lambda * d[2] + k * o[2],
    ]
}

/// The heading from `me` to `at` (`hint` when on top of it).
fn look_at(me: [f64; 3], at: [f64; 3], hint: f32) -> f32 {
    let (dx, dz) = (at[0] - me[0], at[2] - me[2]);
    if dx == 0.0 && dz == 0.0 {
        hint
    } else {
        trig::heading_from(dx, dz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    impl Rng for Fixed {
        fn next_f64(&mut self) -> f64 {
            0.0
        }
        fn next_f32(&mut self) -> f32 {
            0.0
        }
        fn next_bool(&mut self) -> bool {
            true
        }
        fn below(&mut self, _: usize) -> usize {
            0
        }
    }

    /// `/npc path 0,4,90,3` from facing north: 4 north, then 3 to the west.
    #[test]
    fn builds_relative_paths() {
        let steps = parse_steps("0,4,90,3").unwrap();
        let p = Path::build([0.5, 64.0, 0.5], [0.0, 0.0, 0.0], &steps, 1.0);
        let w: Vec<[i64; 3]> = p
            .waypoints
            .iter()
            .map(|w| w.position.map(|c| (c * 1000.0).round() as i64))
            .collect();
        assert_eq!(
            w,
            vec![
                [500, 64000, 500],
                [500, 64000, -3500],
                [-2500, 64000, -3500]
            ]
        );
    }

    /// First it turns to face the next node, then walks at half speed.
    #[test]
    fn turns_then_walks() {
        let steps = parse_steps("90,4").unwrap();
        let path = Path::build([0.5, 64.0, 0.5], [0.0, 0.0, 0.0], &steps, 1.0);
        let mut m = Motion::new(Settings::default());
        m.activate();
        let mut out = Steering::default();
        assert!(m.steer(
            &mut Fixed,
            Some(&path),
            true,
            [0.5, 64.0, 0.5],
            0.0,
            1.0 / 30.0,
            &mut out
        ));
        assert!(out.has_yaw && !out.has_translation);
        let west = out.yaw;
        assert!(m.steer(
            &mut Fixed,
            Some(&path),
            true,
            [0.5, 64.0, 0.5],
            west,
            1.0 / 30.0,
            &mut out
        ));
        assert!(out.has_translation && !out.has_yaw);
        assert!(
            (out.translation[0] + 0.5).abs() < 1.0e-9,
            "{:?}",
            out.translation
        );
    }
}

/// Replays a walk against numbers captured from the official server: set
/// WALK_CASE to a JSON file (see `tests::replay`), run the ignored test and
/// diff its output with the capture's.
#[cfg(test)]
mod replay {
    use super::*;
    use crate::collision::{BlockFacts, Boxes, Cell, FluidFacts, World};
    use crate::walk::{Env, Params, States, Walk};
    use std::collections::HashMap;

    struct Flat {
        top: i32,
        blocks: HashMap<(i32, i32, i32), i32>,
    }

    impl World for Flat {
        fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
            let id = self
                .blocks
                .get(&(x, y, z))
                .copied()
                .unwrap_or(if y < self.top { 1 } else { 0 });
            Some(Cell {
                id,
                ..Cell::default()
            })
        }
        fn column_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn block(&self, id: i32) -> BlockFacts {
            BlockFacts {
                solid: id != 0,
                empty: id == 0,
                ..BlockFacts::default()
            }
        }
        fn fluid(&self, _: i32) -> FluidFacts {
            FluidFacts {
                max_level: 8,
                ..FluidFacts::default()
            }
        }
        fn boxes(&self, _: i32, _: i32) -> Boxes {
            Boxes::unit()
        }
    }

    impl Env for Flat {}

    struct Zero;
    impl Rng for Zero {
        fn next_f64(&mut self) -> f64 {
            0.0
        }
        fn next_f32(&mut self) -> f32 {
            0.0
        }
        fn next_bool(&mut self) -> bool {
            true
        }
        fn below(&mut self, _: usize) -> usize {
            0
        }
    }

    fn states(s: &States) -> String {
        let all = [
            ("idle", s.idle),
            ("horizontal_idle", s.horizontal_idle),
            ("jumping", s.jumping),
            ("flying", s.flying),
            ("walking", s.walking),
            ("running", s.running),
            ("falling", s.falling),
            ("climbing", s.climbing),
            ("in_fluid", s.in_fluid),
            ("on_ground", s.on_ground),
        ];
        all.iter()
            .filter(|(_, v)| *v)
            .map(|(k, _)| *k)
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    #[ignore]
    fn replay() {
        let Ok(file) = std::env::var("WALK_CASE") else {
            return;
        };
        let c: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let f = |k: &str| c[k].as_f64().unwrap();
        let v3 = |k: &str| {
            [
                c[k][0].as_f64().unwrap(),
                c[k][1].as_f64().unwrap(),
                c[k][2].as_f64().unwrap(),
            ]
        };
        let hb = c["hitbox"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect::<Vec<_>>();
        let mut blocks = HashMap::new();
        for b in c["blocks"].as_array().into_iter().flatten() {
            let b: Vec<i64> = b
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap())
                .collect();
            blocks.insert((b[0] as i32, b[1] as i32, b[2] as i32), b[3] as i32);
        }
        let world = Flat {
            top: c["top"].as_i64().unwrap() as i32,
            blocks,
        };
        let deg = (std::f64::consts::PI / 180.0) as f32;
        let p = Params {
            max_horizontal_speed: f("max_speed"),
            gravity: f("gravity"),
            max_vertical_speed: f("max_fall"),
            jump_height: f("jump_height"),
            acceleration: f("acceleration"),
            max_climb_height: f("climb"),
            descent_steepness: f("descent_steepness"),
            descent_blending: f("descent_blending"),
            jump_descent_steepness: f("jump_descent_steepness"),
            max_rotation_speed: (deg as f64) * f("rotation_speed"),
            ..Params::default()
        };
        let start = v3("start");
        let mut w = Walk::new(
            p,
            [hb[0], hb[1], hb[2], hb[3], hb[4], hb[5]],
            f("eye") as f32,
            start,
            f("yaw") as f32,
        );
        let sides = c["sides"].as_u64().unwrap() as usize;
        let angle = std::f64::consts::TAU as f32 / sides as f32;
        let steps = vec![(angle, f("length")); sides];
        let path = Path::build(start, [0.0, f("yaw") as f32, 0.0], &steps, 1.0);
        let shape = match c["shape"].as_str().unwrap_or("Loop") {
            "Line" => Shape::Line,
            "Chain" => Shape::Chain,
            "Points" => Shape::Points,
            _ => Shape::Loop,
        };
        let mut m = Motion::new(Settings {
            shape,
            ..Settings::default()
        });
        m.activate();
        let mut sensor = Sensor::default();
        let mut st = States::default();
        let _dt = (1.0f32 / 30.0) as f64;
        w.read_ground(&world);
        let no_path = c["no_path"].as_bool().unwrap_or(false);
        let first = c["first_tick"].as_i64().unwrap();
        // Official positions per tick (to fit each tick's dt to).
        let official: HashMap<i64, [f64; 4]> = c["official"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| {
                        let a = v.as_array().unwrap();
                        (
                            k.parse().unwrap(),
                            [0, 1, 2, 3].map(|i| a[i].as_f64().unwrap()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let base = (1.0f32 / 30.0) as f64;
        // One tick of brain + controller with a given dt.
        let tick = |w: &mut Walk, m: &mut Motion, sensor: &mut Sensor, dt: f64| -> Steering {
            let mut body = Steering::default();
            let mut head = Steering::default();
            if !no_path && sensor.matches(Some(&path), w.position) {
                m.steer(
                    &mut Zero,
                    Some(&path),
                    w.can_steer(),
                    w.position,
                    w.yaw,
                    dt,
                    &mut body,
                );
            } else {
                body.clear();
            }
            w.steer(&world, &mut body, &mut head, dt);
            body
        };
        for i in 0..c["ticks"].as_i64().unwrap() {
            let t = first + i;
            let before = w.position;
            // The official tick length is the real time since the last tick
            // (1/30 s and a little more); fit it to the official move.
            let mut dt = base;
            if let Some(o) = official.get(&t) {
                let err = |dt: f64| {
                    let (mut w2, mut m2, mut s2) = (w.clone(), m.clone(), sensor.clone());
                    tick(&mut w2, &mut m2, &mut s2, dt);
                    let d = [
                        w2.position[0] - o[0],
                        w2.position[1] - o[1],
                        w2.position[2] - o[2],
                    ];
                    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() + (w2.yaw as f64 - o[3]).abs()
                };
                let (mut lo, mut hi) = (base, base + 0.1);
                for _ in 0..60 {
                    let m1 = lo + (hi - lo) / 3.0;
                    let m2 = hi - (hi - lo) / 3.0;
                    if err(m1) <= err(m2) { hi = m2 } else { lo = m1 }
                }
                let fit = (lo + hi) / 2.0;
                dt = if err(fit) < err(base) { fit } else { base };
            }
            let body = tick(&mut w, &mut m, &mut sensor, dt);
            let vel = [
                (w.position[0] - before[0]) / dt,
                (w.position[1] - before[1]) / dt,
                (w.position[2] - before[2]) / dt,
            ];
            w.update_states(&world, &mut st, &body, vel);
            println!(
                "{} {} {} {} {} {} {} dt={:.9}",
                t,
                w.position[0],
                w.position[1],
                w.position[2],
                w.yaw,
                w.head[1],
                states(&st),
                dt
            );
        }
    }
}
