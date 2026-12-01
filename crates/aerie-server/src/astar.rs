//! Path finding for NPCs (spec 41): an A* search over half-block cells,
//! stepping with the walking controller's probe so that every edge is a
//! walk the NPC can actually make. The search keeps its open list sorted by
//! total cost (the cheapest at the end; among equals the newest first),
//! improves visited nodes in place without re-sorting, and picks a "best"
//! node by walking the visited table in the order of the hash table the
//! official server uses, so ties resolve the same way.

use crate::walk::{Env, ProbeMove, Walk};

/// An open-addressing table of `i64` keys → node indices that keeps the
/// layout (and so the iteration order) of the hash map the official server
/// stores visited cells in: linear probing on a mixed hash, power-of-two
/// sizes grown at 3/4 load, never shrunk by `clear`.
#[derive(Clone, Debug)]
struct Table {
    keys: Vec<i64>,
    vals: Vec<usize>,
    n: usize,
    size: usize,
    max_fill: usize,
}

fn mix(x: i64) -> i64 {
    let mut h = x.wrapping_mul(-7046029254386353131);
    h ^= ((h as u64) >> 32) as i64;
    h ^ ((h as u64) >> 16) as i64
}

fn array_size(expected: usize) -> usize {
    let s = ((expected as f32 / 0.75) as f64).ceil() as u64;
    s.next_power_of_two().max(2) as usize
}

fn max_fill(n: usize) -> usize {
    ((n as f32 * 0.75) as f64).ceil().min((n - 1) as f64) as usize
}

impl Default for Table {
    fn default() -> Self {
        let n = array_size(16);
        Table {
            keys: vec![0; n + 1],
            vals: vec![0; n + 1],
            n,
            size: 0,
            max_fill: max_fill(n),
        }
    }
}

impl Table {
    fn slot(&self, k: i64) -> Result<usize, usize> {
        let mask = self.n - 1;
        let mut pos = (mix(k) as i32 as usize) & mask;
        loop {
            let cur = self.keys[pos];
            if cur == 0 {
                return Err(pos);
            }
            if cur == k {
                return Ok(pos);
            }
            pos = (pos + 1) & mask;
        }
    }

    fn get(&self, k: i64) -> Option<usize> {
        self.slot(k).ok().map(|p| self.vals[p])
    }

    fn put(&mut self, k: i64, v: usize) {
        match self.slot(k) {
            Ok(p) => self.vals[p] = v,
            Err(p) => {
                self.keys[p] = k;
                self.vals[p] = v;
                let before = self.size;
                self.size += 1;
                if before >= self.max_fill {
                    self.rehash(array_size(self.size + 1));
                }
            }
        }
    }

    fn rehash(&mut self, new_n: usize) {
        let mask = new_n - 1;
        let mut keys = vec![0i64; new_n + 1];
        let mut vals = vec![0usize; new_n + 1];
        let mut i = self.n;
        for _ in 0..self.size {
            loop {
                i -= 1;
                if self.keys[i] != 0 {
                    break;
                }
            }
            let mut pos = (mix(self.keys[i]) as i32 as usize) & mask;
            while keys[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            keys[pos] = self.keys[i];
            vals[pos] = self.vals[i];
        }
        self.n = new_n;
        self.max_fill = max_fill(new_n);
        self.keys = keys;
        self.vals = vals;
    }

    fn clear(&mut self) {
        if self.size != 0 {
            self.size = 0;
            self.keys.iter_mut().for_each(|k| *k = 0);
        }
    }

    /// Values in iteration order (highest slot first).
    fn values(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.n)
            .rev()
            .filter(|&i| self.keys[i] != 0)
            .map(|i| self.vals[i])
    }

    fn len(&self) -> usize {
        self.size
    }
}

/// A node of the search.
#[derive(Clone, Debug)]
pub struct Node {
    pub position: [f64; 3],
    pub travel: f32,
    pub estimate: f32,
    pub total: f32,
    pub predecessor: Option<usize>,
    pub predecessor_dir: i32,
    /// Successor per direction: `None`, the entry tag, or a node.
    successors: Vec<Succ>,
    step_cost: Vec<f32>,
    pub next: Option<usize>,
    pub length: i32,
    pub index: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Succ {
    None,
    Entry,
    Node(usize),
}

impl Node {
    pub fn invalid(&self) -> bool {
        self.length < 0
    }
}

/// How the search goes: done, still going, or given up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Unstarted,
    Aborted,
    Computing,
    Accomplished,
    Terminated,
    OpenLimit,
    TotalLimit,
}

/// What the motion using the search wants: when a node is a goal, and how
/// far a position is from it.
pub trait Goal {
    /// `estimate` is the node's stored estimate to the goal.
    fn reached(
        &mut self,
        walk: &mut Walk,
        env: &dyn Env,
        at: [f64; 3],
        target: [f64; 3],
        estimate: f32,
    ) -> bool;
    fn estimate(&self, from: [f64; 3], target: [f64; 3]) -> f32;
}

/// The step directions of a walking (2D) search with diagonal moves: x and
/// z in -1..=1 (x outer), and for each a perpendicular "normal" direction.
struct Directions {
    dirs: Vec<[f64; 3]>,
    lengths: Vec<f64>,
    inverse: Vec<usize>,
    normal: Vec<usize>,
}

fn directions(diagonal: bool) -> Directions {
    let mut dirs = Vec::new();
    for x in [-1.0, 0.0, 1.0] {
        for z in [-1.0, 0.0, 1.0] {
            if (x != 0.0 || z != 0.0) && (diagonal || f64::abs(x) + f64::abs(z) == 1.0) {
                dirs.push([x, 0.0, z]);
            }
        }
    }
    let lengths = dirs
        .iter()
        .map(|d| (d[0] * d[0] + d[2] * d[2]).sqrt())
        .collect();
    let inverse = (0..dirs.len())
        .map(|i| {
            (0..dirs.len())
                .find(|&j| dirs[j][0] == -dirs[i][0] && dirs[j][2] == -dirs[i][2])
                .unwrap()
        })
        .collect();
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[2] * b[2];
    let normal = (0..dirs.len())
        .map(|i| {
            (0..dirs.len())
                .find(|&j| i != j && dot(dirs[i], dirs[j]) == 0.0)
                .unwrap()
        })
        .collect();
    Directions {
        dirs,
        lengths,
        inverse,
        normal,
    }
}

fn index_from(dx: i64, dy: i64, dz: i64) -> i64 {
    if (0..=2047).contains(&dx) && (0..=2047).contains(&dy) && (0..=2047).contains(&dz) {
        (dx << 22) + (dy << 11) + dz
    } else {
        -1
    }
}

fn plane(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[derive(Default)]
pub struct AStar {
    pub max_path_length: i32,
    pub open_limit: usize,
    pub total_limit: usize,
    pub diagonal: bool,
    pub optimized: bool,
    pub start: [f64; 3],
    pub target: [f64; 3],
    pub nodes: Vec<Node>,
    open: Vec<usize>,
    visited: Table,
    offset: [f64; 3],
    pub path: Option<usize>,
    pub path_end: [f64; 3],
    pub progress: Option<Progress>,
    pub iterations: usize,
    constraints: u8,
    dirs: Option<Directions>,
    ndirs: usize,
    /// The probes' segment list, kept between probes.
    segments: Vec<crate::walk::Segment>,
}

impl Clone for AStar {
    fn clone(&self) -> Self {
        AStar {
            max_path_length: self.max_path_length,
            open_limit: self.open_limit,
            total_limit: self.total_limit,
            diagonal: self.diagonal,
            optimized: self.optimized,
            ..AStar::default()
        }
    }
}

impl std::fmt::Debug for AStar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AStar")
            .field("progress", &self.progress)
            .finish()
    }
}

impl AStar {
    pub fn new(
        max_path_length: i32,
        open_limit: usize,
        total_limit: usize,
        diagonal: bool,
        optimized: bool,
    ) -> AStar {
        AStar {
            max_path_length,
            open_limit,
            total_limit,
            diagonal,
            optimized,
            ..AStar::default()
        }
    }

    pub fn computing(&self) -> bool {
        self.progress == Some(Progress::Computing)
    }

    pub fn clear(&mut self) {
        self.path = None;
        self.visited.clear();
        self.nodes.clear();
        self.open.clear();
        self.progress = Some(Progress::Unstarted);
    }

    fn position_index(&self, p: [f64; 3]) -> i64 {
        let f = |v: f64, o: f64| (v * 2.0 - o).floor() as i64;
        index_from(
            f(p[0], self.offset[0]),
            f(p[1], self.offset[1]),
            f(p[2], self.offset[2]),
        )
    }

    fn offset_index(index: i64, dx: i64, dz: i64) -> i64 {
        let x = ((index >> 22) & 2047) + dx;
        let y = (index >> 11) & 2047;
        let z = (index & 2047) + dz;
        index_from(x, y, z)
    }

    fn new_node(&mut self, n: Node) -> usize {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    fn blank(&self, position: [f64; 3], index: i64) -> Node {
        let k = self.ndirs;
        Node {
            position,
            travel: 0.0,
            estimate: 0.0,
            total: 0.0,
            predecessor: None,
            predecessor_dir: -1,
            successors: vec![Succ::None; k],
            step_cost: vec![0.0; k],
            next: None,
            length: 1,
            index,
        }
    }

    fn add_open(&mut self, node: usize, index: i64) {
        let total = self.nodes[node].total;
        let mut p = self.open.len() as isize - 1;
        while p >= 0 && self.nodes[self.open[p as usize]].total < total {
            p -= 1;
        }
        self.open.insert((p + 1) as usize, node);
        self.visited.put(index, node);
    }

    fn add_start(&mut self, goal: &dyn Goal, at: [f64; 3]) {
        let index = self.position_index(at);
        let mut n = self.blank(at, index);
        n.travel = plane(self.start, at) as f32;
        // The estimate uses the target as it was before this search set
        // it (the official search sets the new target only afterwards).
        n.estimate = goal.estimate(at, self.target);
        n.total = n.travel + n.estimate;
        let id = self.new_node(n);
        self.add_open(id, index);
    }

    fn can_advance(
        walk: &mut Walk,
        env: &dyn Env,
        from: [f64; 3],
        to: [f64; 3],
        cons: u8,
    ) -> Option<[f64; 3]> {
        let dir = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
        let need = 0.9999999 * (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        let mut pm = ProbeMove::new(from, dir, cons);
        (walk.probe(env, &mut pm) >= need).then_some(pm.position)
    }

    /// Starts a search from `start` to `target`.
    pub fn init(
        &mut self,
        walk: &mut Walk,
        env: &dyn Env,
        goal: &dyn Goal,
        start: [f64; 3],
        target: [f64; 3],
        cons: u8,
    ) -> Progress {
        self.clear();
        self.iterations = 0;
        self.start = start;
        self.constraints = cons;
        let b = [start[0].floor(), start[1].floor(), start[2].floor()];
        self.offset = [
            2.0 * b[0] - 1023.25,
            2.0 * b[1] - 1023.25,
            2.0 * b[2] - 1023.25,
        ];
        if self.dirs.is_none() {
            let d = directions(self.diagonal);
            self.ndirs = d.dirs.len();
            self.dirs = Some(d);
        }
        // Walking: y is projected (the probe stays on the ground).
        let first = [b[0] + 0.5, start[1], b[2] + 0.5];
        if let Some(p) = Self::can_advance(walk, env, start, first, cons) {
            self.add_start(goal, p);
        } else {
            let base = [
                (2.0 * start[0]).floor() / 2.0,
                start[1],
                (2.0 * start[2]).floor() / 2.0,
            ];
            for x in [0.5, 0.0] {
                for z in [0.5, 0.0] {
                    let d = [base[0] + x, base[1], base[2] + z];
                    if let Some(p) = Self::can_advance(walk, env, start, d, cons) {
                        self.add_start(goal, p);
                    }
                }
            }
            if self.open.is_empty() {
                let mut x = base[0] - 1.0;
                while x <= base[0] + 1.0 {
                    let mut z = base[2] - 1.0;
                    while z <= base[2] + 1.0 {
                        if let Some(p) = Self::can_advance(walk, env, start, [x, base[1], z], cons)
                        {
                            self.add_start(goal, p);
                        }
                        z += 0.5;
                    }
                    x += 0.5;
                }
            }
        }
        self.target = target;
        let p = if self.open.is_empty() {
            Progress::Aborted
        } else {
            Progress::Computing
        };
        self.progress = Some(p);
        p
    }

    /// Expands up to `budget` nodes.
    pub fn compute(
        &mut self,
        walk: &mut Walk,
        env: &dyn Env,
        goal: &mut dyn Goal,
        mut budget: usize,
    ) -> Progress {
        if self.progress != Some(Progress::Computing) {
            return self.progress.unwrap_or(Progress::Unstarted);
        }
        let dirs = self.dirs.take().unwrap();
        let result = 'search: {
            while !self.open.is_empty() && budget > 0 {
                budget -= 1;
                let node = *self.open.last().unwrap();
                let at = self.nodes[node].position;
                let est = self.nodes[node].estimate;
                if goal.reached(walk, env, at, self.target, est) {
                    break 'search if self.build_path(Some(node)) {
                        Progress::Accomplished
                    } else {
                        Progress::Aborted
                    };
                }
                self.open.pop();
                self.iterations += 1;
                if self.nodes[node].length < self.max_path_length {
                    'dirs: for d in 0..dirs.dirs.len() {
                        if self.nodes[node].successors[d] != Succ::None {
                            continue;
                        }
                        let len = dirs.lengths[d];
                        let mut pm = ProbeMove::new(at, dirs.dirs[d], self.constraints);
                        pm.segments = Some(std::mem::take(&mut self.segments));
                        let distance = walk.probe(env, &mut pm);
                        let half = if distance < len * 0.49999995 {
                            None
                        } else {
                            pm.position_at(len * 0.5)
                        };
                        self.segments = pm.segments.take().unwrap_or_default();
                        let Some(half) = half else {
                            continue;
                        };
                        let half_index = self.position_index(half);
                        if half_index == -1 {
                            continue;
                        }
                        if let Some(other) = self.visited.get(half_index) {
                            self.update_node(node, d, other, &dirs);
                            continue;
                        }
                        if self.diagonal {
                            // As the official search: the successor checked is the one
                            // opposite the step direction itself, not the normal.
                            let nd = dirs.normal[d];
                            let n = dirs.dirs[nd];
                            let di = Self::offset_index(half_index, n[0] as i64, n[2] as i64);
                            if let Some(dn) = self.visited.get(di)
                                && self.nodes[dn].successors[dirs.inverse[d]] != Succ::None
                            {
                                continue 'dirs;
                            }
                        }
                        let dest = if distance >= len * 0.9999999 {
                            pm.position
                        } else {
                            pm.target
                        };
                        self.add_or_update(walk, env, &*goal, node, d, dest, &dirs);
                    }
                    if self.open_limit > 0 && self.open.len() >= self.open_limit {
                        break 'search Progress::OpenLimit;
                    }
                    if self.total_limit > 0 && self.visited.len() >= self.total_limit {
                        break 'search Progress::TotalLimit;
                    }
                }
            }
            if self.open.is_empty() {
                Progress::Terminated
            } else {
                Progress::Computing
            }
        };
        self.dirs = Some(dirs);
        self.progress = Some(result);
        result
    }

    fn update_node(&mut self, node: usize, d: usize, target: usize, dirs: &Directions) {
        if !self.nodes[target].invalid() {
            let step = plane(self.nodes[node].position, self.nodes[target].position) as f32;
            self.update_cost(node, d, target, step, dirs);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_or_update(
        &mut self,
        walk: &mut Walk,
        env: &dyn Env,
        goal: &dyn Goal,
        node: usize,
        d: usize,
        at: [f64; 3],
        dirs: &Directions,
    ) {
        let index = self.position_index(at);
        if index == -1 || index == self.nodes[node].index {
            return;
        }
        match self.visited.get(index) {
            None => {
                if !walk.valid_position(env, at) {
                    let mut n = self.blank(at, index);
                    n.travel = f32::MAX;
                    n.estimate = f32::MAX;
                    n.total = f32::MAX;
                    n.length = -1;
                    let id = self.new_node(n);
                    self.visited.put(index, id);
                } else {
                    let travel =
                        self.nodes[node].travel + plane(self.nodes[node].position, at) as f32;
                    let mut n = self.blank(at, index);
                    n.estimate = goal.estimate(at, self.target);
                    n.travel = travel;
                    n.total = n.travel + n.estimate;
                    n.length = self.nodes[node].length + 1;
                    n.predecessor = Some(node);
                    n.predecessor_dir = d as i32;
                    let id = self.new_node(n);
                    self.nodes[node].successors[d] = Succ::Node(id);
                    self.nodes[node].step_cost[d] = travel - self.nodes[node].travel;
                    self.nodes[id].successors[dirs.inverse[d]] = Succ::Entry;
                    self.add_open(id, index);
                }
            }
            Some(t) if !self.nodes[t].invalid() => {
                let step = plane(self.nodes[node].position, at) as f32;
                self.update_cost(node, d, t, step, dirs);
            }
            _ => {}
        }
    }

    fn update_cost(&mut self, node: usize, d: usize, target: usize, step: f32, dirs: &Directions) {
        let travel = self.nodes[node].travel + step;
        let delta = travel - self.nodes[target].travel;
        if delta < 0.0 {
            self.adjust(target, node, delta, d);
            self.nodes[node].successors[d] = Succ::Node(target);
            self.nodes[node].step_cost[d] = step;
            self.nodes[target].successors[dirs.inverse[d]] = Succ::Entry;
        } else {
            self.nodes[node].successors[d] = Succ::Entry;
            self.nodes[target].successors[dirs.inverse[d]] = Succ::Entry;
        }
    }

    fn adjust(&mut self, n: usize, parent: usize, delta: f32, dir: usize) {
        let me = &mut self.nodes[n];
        me.predecessor = Some(parent);
        me.predecessor_dir = dir as i32;
        me.travel += delta;
        me.total = me.travel + me.estimate;
        self.nodes[n].length = self.nodes[parent].length + 1;
        for sd in 0..self.nodes[n].successors.len() {
            if let Succ::Node(s) = self.nodes[n].successors[sd] {
                let d = self.nodes[n].travel + self.nodes[n].step_cost[sd] - self.nodes[s].travel;
                if d < 0.0 {
                    self.adjust(s, n, d, sd);
                }
            }
        }
    }

    /// Builds the path ending at `end` (corners only when optimised).
    pub fn build_path(&mut self, end: Option<usize>) -> bool {
        let Some(end) = end else {
            self.path = None;
            return false;
        };
        self.path_end = self.nodes[end].position;
        let limit = self.visited.len();
        let mut steps = 0;
        let mut node = Some(end);
        if self.optimized {
            let mut length = 1;
            let mut last_dir = -1;
            let mut corner = None;
            while let Some(n) = node {
                steps += 1;
                if steps > limit {
                    self.path = None;
                    return false;
                }
                self.nodes[n].next = corner;
                self.nodes[n].length = length;
                if self.nodes[n].predecessor_dir != last_dir {
                    last_dir = self.nodes[n].predecessor_dir;
                    corner = Some(n);
                    length += 1;
                }
                self.path = Some(n);
                node = self.nodes[n].predecessor;
            }
        } else {
            let mut length = 0;
            let mut next = None;
            while let Some(n) = node {
                steps += 1;
                if steps > limit {
                    self.path = None;
                    return false;
                }
                length += 1;
                self.nodes[n].next = next;
                self.nodes[n].length = length;
                self.path = Some(n);
                next = Some(n);
                node = self.nodes[n].predecessor;
            }
        }
        true
    }

    /// Builds a path to the visited node with the smallest estimate to the
    /// goal (the first such in table order).
    pub fn build_best_path(&mut self) -> Option<usize> {
        if self.path.is_some() {
            return None;
        }
        let mut best = None;
        let mut value = f32::MAX;
        for n in self.visited.values() {
            let v = self.nodes[n].estimate;
            if v < value {
                value = v;
                best = Some(n);
            }
        }
        let b = best?;
        self.build_path(Some(b)).then_some(b)
    }
}

/// A waypoint of the followed path: a path node, or the last waypoint
/// frozen at its position (its own end of the path).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Waypoint {
    Node(usize),
    Frozen([f64; 3]),
}

impl AStar {
    pub fn waypoint_position(&self, w: Waypoint) -> [f64; 3] {
        match w {
            Waypoint::Node(n) => self.nodes[n].position,
            Waypoint::Frozen(p) => p,
        }
    }

    fn waypoint_next(&self, w: Waypoint) -> Option<Waypoint> {
        match w {
            Waypoint::Node(n) => self.nodes[n].next.map(Waypoint::Node),
            Waypoint::Frozen(_) => None,
        }
    }

    fn waypoint_length(&self, w: Waypoint) -> i32 {
        match w {
            Waypoint::Node(n) => self.nodes[n].length,
            Waypoint::Frozen(_) => 1,
        }
    }

    fn advance(&self, w: Waypoint, mut skip: i32) -> Option<Waypoint> {
        let mut n = Some(w);
        while skip > 0 && n.is_some() {
            skip -= 1;
            n = n.and_then(|w| self.waypoint_next(w));
        }
        n
    }
}

/// Following a found path: steer at the current waypoint (pulled back
/// towards the line from the last one), pass waypoints, smooth by skipping
/// ahead to waypoints that can be walked to straight.
#[derive(Clone, Debug, Default)]
pub struct Follower {
    pub current: Option<Waypoint>,
    pub current_d2: f64,
    pub frozen: bool,
    pub last: [f64; 3],
    pub direction: [f64; 3],
    pub smoothing: i32,
    pub blend_heading: f64,
    pub relative_speed: f64,
    pub relative_speed_waypoint: f64,
    pub radius: f64,
    pub rejection_weight: f64,
    pub should_smooth: bool,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl Follower {
    pub fn set_path(&mut self, first: Waypoint, start: [f64; 3]) {
        self.current = Some(first);
        self.last = start;
        self.current_d2 = f64::MAX;
        self.should_smooth = true;
        self.frozen = false;
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.frozen = false;
    }

    /// Whether only the last waypoint is left (then frozen in place).
    pub fn final_stage(&mut self, a: &AStar) -> bool {
        let Some(c) = self.current else {
            return true;
        };
        if a.waypoint_next(c).is_some() {
            return false;
        }
        self.freeze(a);
        true
    }

    fn freeze(&mut self, a: &AStar) {
        if let Some(c) = self.current
            && !matches!(c, Waypoint::Frozen(_))
        {
            self.current = Some(Waypoint::Frozen(a.waypoint_position(c)));
            self.frozen = true;
        }
    }

    /// The steering towards the current waypoint.
    pub fn execute(&mut self, a: &AStar, at: [f64; 3], out: &mut crate::walk::Steering) {
        let Some(c) = self.current else {
            return;
        };
        let target = a.waypoint_position(c);
        let t = sub(target, at);
        let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        out.max_distance = len;
        if len > self.radius {
            // Rejection from the line last waypoint → target (horizontal).
            let path = [target[0] - self.last[0], 0.0, target[2] - self.last[2]];
            let rel = [at[0] - self.last[0], 0.0, at[2] - self.last[2]];
            let dd = path[0] * path[0] + path[2] * path[2];
            let dp = path[0] * rel[0] + path[2] * rel[2];
            let k = dp / dd;
            let rej = [
                (rel[0] - path[0] * k) * self.rejection_weight,
                0.0,
                (rel[2] - path[2] * k) * self.rejection_weight,
            ];
            self.direction = sub(t, rej);
            let m = self.relative_speed / len;
            out.set_translation([
                self.direction[0] * m,
                self.direction[1] * m,
                self.direction[2] * m,
            ]);
        } else {
            if len > 0.1 {
                self.direction = t;
            }
            let m = self.relative_speed_waypoint / len;
            out.set_translation([
                self.direction[0] * m,
                self.direction[1] * m,
                self.direction[2] * m,
            ]);
        }
    }

    /// Passes the waypoint when reached; `false` at the end of the path.
    pub fn update(&mut self, a: &AStar, walk: &mut Walk, at: [f64; 3]) -> bool {
        let Some(c) = self.current else {
            return false;
        };
        let mut wp = a.waypoint_position(c);
        let mut d2 = plane(wp, at).powi(2);
        let reached = if d2 <= 1.0000000000000002e-10 || (d2 < 0.01 && d2 > self.current_d2) {
            true
        } else {
            let proj =
                (self.last[0] - wp[0]) * (at[0] - wp[0]) + (self.last[2] - wp[2]) * (at[2] - wp[2]);
            proj < 0.0
        };
        self.current_d2 = d2;
        if reached {
            self.last = wp;
            self.current = a.waypoint_next(c);
            let Some(n) = self.current else {
                self.frozen = false;
                return false;
            };
            self.current_d2 = f64::MAX;
            self.should_smooth = true;
            wp = a.waypoint_position(n);
            if self.blend_heading > 0.0 {
                d2 = plane(wp, at).powi(2);
            }
        }
        walk.requires_precise = true;
        walk.precise_target = Some(wp);
        if self.blend_heading <= 0.0 {
            return true;
        }
        walk.blending = true;
        walk.blend_heading = f64::NAN;
        walk.blend_heading_position = None;
        walk.blend_level = 0.0;
        if d2 > self.radius * self.radius {
            return true;
        }
        let Some(next) = self.current.and_then(|c| a.waypoint_next(c)) else {
            return true;
        };
        let t = sub(a.waypoint_position(next), wp);
        if t[0] * t[0] + t[2] * t[2] < 0.001 {
            return true;
        }
        walk.blend_heading = crate::trig::heading_from(t[0], t[2]) as f64;
        walk.blend_heading_position = Some(wp);
        walk.blend_level = self.blend_heading;
        true
    }

    /// Skips ahead to the furthest waypoint (of a few) that can be walked to
    /// straight from `at`.
    pub fn smooth(&mut self, a: &AStar, walk: &mut Walk, env: &dyn Env, at: [f64; 3], cons: u8) {
        self.should_smooth = false;
        if self.smoothing <= 0 {
            return;
        }
        let Some(mut node) = self.current else {
            return;
        };
        let can_move = |walk: &mut Walk, to: [f64; 3]| -> bool {
            let mut pm = ProbeMove::new(at, sub(to, at), cons);
            walk.probe(env, &mut pm);
            plane(to, pm.position).powi(2) <= 9.999999994736442e-8 * 9.999999994736442e-8
                && (to[1] - pm.position[1]).abs() <= 0.5
        };
        let (mut start, mut skip);
        loop {
            start = node;
            let length = a.waypoint_length(start);
            if length == 1 {
                skip = 0;
                break;
            }
            skip = self.smoothing.min(length - 1);
            match a.advance(start, skip) {
                Some(n) => node = n,
                None => break,
            }
            if !can_move(walk, a.waypoint_position(node)) {
                break;
            }
        }
        while skip > 1 {
            let mid = skip / 2;
            if let Some(m) = a.advance(start, mid)
                && can_move(walk, a.waypoint_position(m))
            {
                start = m;
                skip -= mid;
            } else {
                skip = mid;
            }
        }
        self.current = Some(start);
        self.current_d2 = f64::MAX;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_grows_and_iterates_like_the_official_map() {
        let mut t = Table::default();
        assert_eq!(t.n, 32);
        for k in 1..=30i64 {
            t.put(k * 4097, k as usize);
        }
        assert_eq!(t.len(), 30);
        assert_eq!(t.n, 64);
        for k in 1..=30i64 {
            assert_eq!(t.get(k * 4097), Some(k as usize));
        }
        let order: Vec<usize> = t.values().collect();
        assert_eq!(order.len(), 30);
        // Cleared tables keep their size.
        t.clear();
        assert_eq!(t.n, 64);
        assert_eq!(t.values().count(), 0);
    }

    /// Same keys, same iteration order as the official server's map
    /// (checked against it).
    #[test]
    fn table_order_matches() {
        let mut t = Table::default();
        for k in 1..=30i64 {
            t.put(k * 4097 + ((k * k) % 7) * (1 << 22), k as usize);
        }
        let order: Vec<usize> = t.values().collect();
        assert_eq!(
            order,
            vec![
                24, 23, 12, 5, 19, 3, 13, 20, 29, 9, 15, 1, 17, 28, 8, 6, 22, 21, 27, 26, 10, 14,
                11, 30, 25, 7, 4, 18, 16, 2
            ]
        );
        t.clear();
        for k in 40..=45i64 {
            t.put(k * 123457, k as usize);
        }
        assert_eq!(t.values().collect::<Vec<_>>(), vec![45, 44, 41, 40, 43, 42]);
    }

    #[test]
    fn walking_directions() {
        let d = directions(true);
        assert_eq!(d.dirs.len(), 8);
        assert_eq!(d.dirs[0], [-1.0, 0.0, -1.0]);
        assert_eq!(d.dirs[3], [0.0, 0.0, -1.0]);
        for i in 0..8 {
            assert_eq!(d.inverse[d.inverse[i]], i);
        }
    }
}
