//! The player's body: a box that walks with gravity and stops at solid
//! blocks, jumps, and flies when asked to. Moves are split into small
//! steps and made one axis at a time (up and down first), so the box slides
//! along walls and never ends up inside a block.

/// Half the box's width, in blocks.
pub const HALF_WIDTH: f64 = 0.3;
/// The box's height.
pub const HEIGHT: f64 = 1.8;
/// Blocks per second walking, and the multiplier when sprinting.
pub const WALK: f64 = 5.5;
pub const SPRINT: f64 = 1.65;
/// Flying speed, horizontal and vertical.
pub const FLY: f64 = 10.9;
/// Downward acceleration and the fastest fall, blocks per second.
pub const GRAVITY: f64 = 32.0;
pub const TERMINAL: f64 = 78.0;
/// The upward speed a jump starts with (a jump clears a bit over a block).
pub const JUMP: f64 = 9.0;
/// Kept between the box and a block it touches.
const SKIN: f64 = 1e-4;

/// The most a step rises by itself, walking into it (spec client-12).
pub const STEP_HEIGHT: f64 = 0.625;
/// The most an auto-jump rises: the box must fit one block higher.
const AUTO_JUMP_HEIGHT: f64 = 1.0;

/// A box in a cell: min x, y, z, max x, y, z, in the cell's own units
/// (0..1 for a full block).
pub type CellBox = [f64; 6];

/// What stops the body: the boxes of a cell, added to the list (none for
/// an open cell).
pub type Cells<'a> = &'a dyn Fn(i32, i32, i32, &mut Vec<CellBox>);

/// Cells that are full blocks where `solid` says so.
#[cfg(test)]
pub fn full_blocks(
    solid: impl Fn(i32, i32, i32) -> bool,
) -> impl Fn(i32, i32, i32, &mut Vec<CellBox>) {
    move |x, y, z, out: &mut Vec<CellBox>| {
        if solid(x, y, z) {
            out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        }
    }
}

/// What the server's `MovementSettings` say about auto-jump (spec
/// client-12), with the default movement config's values until it does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoJumpSettings {
    /// The widest angle between the way walked and the way faced, degrees.
    pub max_angle: f64,
    /// Seconds the effect runs after an auto-jump (walking, sprinting).
    pub effect: f64,
    pub sprint_effect: f64,
    /// The share of ground acceleration lost while the effect runs.
    pub speed_loss: f64,
    pub sprint_speed_loss: f64,
}

impl Default for AutoJumpSettings {
    fn default() -> Self {
        Self {
            max_angle: 45.0,
            effect: 0.2,
            sprint_effect: 0.1,
            speed_loss: 0.95,
            sprint_speed_loss: 0.75,
        }
    }
}

/// What the controls ask for this frame. `forward`, `right` and `up` are
/// each -1 to 1; `yaw` is the camera's (0 looks toward -Z).
#[derive(Clone, Copy, Debug, Default)]
pub struct Wish {
    pub forward: f64,
    pub right: f64,
    pub up: f64,
    pub yaw: f64,
    pub sprint: bool,
    pub jump: bool,
    /// The player's auto-jump setting (on by default): step onto a full
    /// block walked into.
    pub auto_jump: bool,
}

/// A step the body took this move: how high, and whether it was an
/// auto-jump (it plays a step sound and starts the effect).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stepped {
    pub rise: f64,
    pub auto_jump: bool,
}

#[derive(Clone, Debug)]
pub struct Body {
    /// Where the feet are: the middle of the box's bottom.
    pub feet: [f64; 3],
    pub vel: [f64; 3],
    pub on_ground: bool,
    pub flying: bool,
    /// The jump that is under way (for the movement states).
    pub jumping: bool,
    /// The movement the input asked for in the last step: a level
    /// direction in the world, at most length 1 (`wishMovement`).
    pub wish: [f64; 3],
    /// Seconds left of the auto-jump effect (speed loss, no new auto-jump).
    pub auto_jump_timer: f64,
    pub auto_jump: AutoJumpSettings,
    /// The steps taken in the last move (the view eases over them).
    pub stepped: Vec<Stepped>,
}

impl Body {
    pub fn new(feet: [f64; 3]) -> Self {
        Self {
            feet,
            vel: [0.0; 3],
            on_ground: false,
            flying: false,
            jumping: false,
            wish: [0.0; 3],
            auto_jump_timer: 0.0,
            auto_jump: AutoJumpSettings::default(),
            stepped: Vec::new(),
        }
    }

    /// Moves for `dt` seconds (a tick). `cells` gives what stops the box;
    /// `loaded` whether a cell's blocks are known yet (the body waits in
    /// the air above blocks that have not arrived).
    pub fn step(
        &mut self,
        dt: f64,
        wish: Wish,
        cells: Cells,
        loaded: &dyn Fn(i32, i32, i32) -> bool,
    ) {
        let dt = dt.clamp(0.0, 0.25);
        self.stepped.clear();
        // Forward along the look, level; right a quarter turn clockwise.
        let (s, c) = wish.yaw.sin_cos();
        let fwd = [-s, -c];
        let right = [c, -s];
        let mut h = [
            fwd[0] * wish.forward + right[0] * wish.right,
            fwd[1] * wish.forward + right[1] * wish.right,
        ];
        let l = h[0].hypot(h[1]);
        if l > 1.0 {
            h = [h[0] / l, h[1] / l];
        }
        self.wish = [h[0], 0.0, h[1]];
        let here = self.feet.map(|v| v.floor() as i32);
        let known = loaded(here[0], here[1], here[2]);
        if self.flying {
            let speed = FLY * if wish.sprint { 2.0 } else { 1.0 };
            self.vel = [h[0] * speed, wish.up.clamp(-1.0, 1.0) * FLY, h[1] * speed];
            self.jumping = false;
        } else {
            let speed = WALK * if wish.sprint { SPRINT } else { 1.0 };
            // Ground acceleration: at once, except while an auto-jump's
            // effect runs, when it loses its share (spec client-12).
            let a = if self.auto_jump_timer > 0.0 && self.on_ground {
                let loss = if wish.sprint {
                    self.auto_jump.sprint_speed_loss
                } else {
                    self.auto_jump.speed_loss
                };
                (1.0 - loss).clamp(0.0, 1.0)
            } else {
                1.0
            };
            self.vel[0] += (h[0] * speed - self.vel[0]) * a;
            self.vel[2] += (h[1] * speed - self.vel[2]) * a;
            if wish.jump && self.on_ground {
                self.vel[1] = JUMP;
                self.jumping = true;
            }
            if known {
                self.vel[1] = (self.vel[1] - GRAVITY * dt).max(-TERMINAL);
            } else {
                // Nothing to stand on has arrived yet: hold still.
                self.vel[1] = self.vel[1].max(0.0);
            }
        }
        self.auto_jump_timer = (self.auto_jump_timer - dt).max(0.0);
        // Small steps: a fast fall never passes through a block.
        let total = self.vel.map(|v| v * dt);
        let longest = total.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let n = (longest / 0.4).ceil().max(1.0) as usize;
        let was_falling = self.vel[1] <= 0.0;
        let was_on_ground = self.on_ground;
        self.on_ground = false;
        let mut boxes = Vec::new();
        for _ in 0..n {
            for axis in [1, 0, 2] {
                let d = total[axis] / n as f64;
                if d == 0.0 || self.slide(axis, d, cells, &mut boxes) {
                    continue;
                }
                // A wall: try to step up it (on the ground, not rising).
                if axis != 1
                    && !self.flying
                    && was_on_ground
                    && self.vel[1] <= 0.0
                    && self.try_step(axis, d, h, wish, cells, &mut boxes)
                {
                    continue;
                }
                if axis == 1 && d < 0.0 {
                    self.on_ground = true;
                }
                self.vel[axis] = 0.0;
            }
        }
        if !self.stepped.is_empty() {
            self.on_ground = true;
        }
        if !self.on_ground && was_falling && !self.flying {
            // Standing still on a floor: no move down, but still on it.
            self.on_ground = self.blocked(1, -2.0 * SKIN, cells, &mut boxes);
        }
        if self.on_ground {
            self.jumping = false;
            if self.flying {
                self.flying = false;
            }
        }
    }

    /// The box at `feet`: min and max corners.
    fn bounds(feet: [f64; 3]) -> ([f64; 3], [f64; 3]) {
        (
            [feet[0] - HALF_WIDTH, feet[1], feet[2] - HALF_WIDTH],
            [feet[0] + HALF_WIDTH, feet[1] + HEIGHT, feet[2] + HALF_WIDTH],
        )
    }

    /// Whether the box moved by `d` along `axis` would overlap a block.
    fn blocked(&self, axis: usize, d: f64, cells: Cells, boxes: &mut Vec<CellBox>) -> bool {
        let mut f = self.feet;
        f[axis] += d;
        !hits(f, cells, boxes).is_empty()
    }

    /// Moves along one axis; false when a block stopped the box (it then
    /// rests against the block's face).
    fn slide(&mut self, axis: usize, d: f64, cells: Cells, boxes: &mut Vec<CellBox>) -> bool {
        let mut to = self.feet;
        to[axis] += d;
        let hit = hits(to, cells, boxes);
        if hit.is_empty() {
            self.feet = to;
            return true;
        }
        // Up against the nearest face: the box's leading side on it.
        let (lo, hi) = Self::bounds(self.feet);
        let mut moved = d;
        for b in &hit {
            let m = if d > 0.0 {
                b[axis] - hi[axis] - SKIN
            } else {
                b[axis + 3] - lo[axis] + SKIN
            };
            if m * d.signum() < moved * d.signum() {
                moved = m;
            }
        }
        // Only ever towards where it was going, and never into a block.
        if moved * d > 0.0 && !self.blocked(axis, moved, cells, boxes) {
            self.feet[axis] += moved;
        }
        false
    }

    /// The box was stopped moving `d` along a level `axis`: steps onto the
    /// obstacle when it is low enough (spec client-12), or an auto-jump
    /// allows it. True when the box went up and on.
    fn try_step(
        &mut self,
        axis: usize,
        d: f64,
        h: [f64; 2],
        wish: Wish,
        cells: Cells,
        boxes: &mut Vec<CellBox>,
    ) -> bool {
        let y = self.feet[1];
        let mut to = self.feet;
        to[axis] += d;
        let Some(first) = top_of(&hits(to, cells, boxes)) else {
            return false;
        };
        if first <= y {
            return false;
        }
        let small = first - y <= STEP_HEIGHT + 1e-9;
        let limit = if small {
            STEP_HEIGHT
        } else {
            // Not a small step: an auto-jump, when everything allows one.
            let facing = {
                let (s, c) = wish.yaw.sin_cos();
                let (fx, fz) = (-s, -c);
                let l = h[0].hypot(h[1]);
                if l == 0.0 {
                    180.0
                } else {
                    ((h[0] * fx + h[1] * fz) / l)
                        .clamp(-1.0, 1.0)
                        .acos()
                        .to_degrees()
                }
            };
            let mut higher = self.feet;
            higher[1] += AUTO_JUMP_HEIGHT + SKIN;
            let ok = wish.auto_jump
                && self.auto_jump_timer <= 0.0
                && facing <= self.auto_jump.max_angle
                && first - y <= AUTO_JUMP_HEIGHT + 1e-9
                && hits(higher, cells, boxes).is_empty();
            if !ok {
                return false;
            }
            AUTO_JUMP_HEIGHT
        };
        // Boxes stacked above at that spot raise the step while it stays
        // within the limit.
        let mut top = first;
        loop {
            to[1] = top + SKIN;
            match top_of(&hits(to, cells, boxes)) {
                None => break,
                Some(t) if t > top && t - y <= limit + 1e-9 => top = t,
                Some(_) => return false,
            }
        }
        self.feet = to;
        let auto_jump = !small;
        if auto_jump {
            self.auto_jump_timer = if wish.sprint {
                self.auto_jump.sprint_effect
            } else {
                self.auto_jump.effect
            };
        }
        self.stepped.push(Stepped {
            rise: self.feet[1] - y,
            auto_jump,
        });
        true
    }

    /// Whether the body stands inside a block (a teleport put it there or
    /// a block was placed on it).
    pub fn stuck(&self, cells: Cells) -> bool {
        !hits(self.feet, cells, &mut Vec::new()).is_empty()
    }
}

/// The highest top among boxes.
fn top_of(boxes: &[CellBox]) -> Option<f64> {
    boxes.iter().map(|b| b[4]).reduce(f64::max)
}

/// The boxes (in world coordinates) the box at `feet` overlaps. Cells a
/// block below are asked too: a box may stand taller than its cell.
fn hits(feet: [f64; 3], cells: Cells, scratch: &mut Vec<CellBox>) -> Vec<CellBox> {
    let (lo, hi) = Body::bounds(feet);
    let a = lo.map(|v| (v + SKIN / 2.0).floor() as i32);
    let b = hi.map(|v| (v - SKIN / 2.0).floor() as i32);
    let mut out = Vec::new();
    for x in a[0]..=b[0] {
        for y in a[1] - 1..=b[1] {
            for z in a[2]..=b[2] {
                scratch.clear();
                cells(x, y, z, scratch);
                for c in scratch.iter() {
                    let w = [
                        c[0] + x as f64,
                        c[1] + y as f64,
                        c[2] + z as f64,
                        c[3] + x as f64,
                        c[4] + y as f64,
                        c[5] + z as f64,
                    ];
                    let overlap =
                        (0..3).all(|k| w[k] < hi[k] - SKIN / 2.0 && w[k + 3] > lo[k] + SKIN / 2.0);
                    if overlap {
                        out.push(w);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floor: every cell at y 10 and below.
    fn floor(_: i32, y: i32, _: i32) -> bool {
        y <= 10
    }
    fn all(_: i32, _: i32, _: i32) -> bool {
        true
    }

    fn run(b: &mut Body, wish: Wish, secs: f64, cells: Cells) {
        let mut t = 0.0;
        while t < secs {
            b.step(1.0 / 60.0, wish, cells, &all);
            t += 1.0 / 60.0;
        }
    }

    #[test]
    fn falls_onto_the_floor_and_stays_on_it() {
        let floor = full_blocks(floor);
        let mut b = Body::new([0.5, 20.0, 0.5]);
        run(&mut b, Wish::default(), 3.0, &floor);
        assert!(b.on_ground);
        assert!((b.feet[1] - 11.0).abs() < 1e-3, "{}", b.feet[1]);
        // Standing: still on the ground the next frame.
        b.step(1.0 / 60.0, Wish::default(), &floor, &all);
        assert!(b.on_ground && (b.feet[1] - 11.0).abs() < 1e-3);
    }

    #[test]
    fn a_fast_fall_never_goes_through_a_thin_floor() {
        let thin = full_blocks(|_: i32, y: i32, _: i32| y == 0);
        let mut b = Body::new([0.5, 500.0, 0.5]);
        b.vel[1] = -TERMINAL;
        // Big frames too.
        for _ in 0..200 {
            b.step(0.25, Wish::default(), &thin, &all);
        }
        assert!((b.feet[1] - 1.0).abs() < 1e-3, "{}", b.feet[1]);
    }

    #[test]
    fn a_jump_clears_one_block_but_not_two() {
        let floor = full_blocks(floor);
        let mut b = Body::new([0.5, 11.0, 0.5]);
        run(&mut b, Wish::default(), 0.2, &floor);
        let wish = Wish {
            jump: true,
            ..Wish::default()
        };
        b.step(1.0 / 60.0, wish, &floor, &all);
        let mut top: f64 = 0.0;
        for _ in 0..120 {
            b.step(1.0 / 60.0, Wish::default(), &floor, &all);
            top = top.max(b.feet[1]);
        }
        assert!(top > 12.0 && top < 13.0, "{top}");
        assert!(b.on_ground);
    }

    /// A floor at y 0 and, in the cell x 2 (y 1), the given boxes (cell
    /// units); walking toward +X (yaw: a quarter turn clockwise looks +X).
    fn obstacle(boxes: &'static [CellBox]) -> impl Fn(i32, i32, i32, &mut Vec<CellBox>) {
        move |x, y, _z, out: &mut Vec<CellBox>| {
            if y <= 0 {
                out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            } else if x == 2 && y == 1 {
                out.extend_from_slice(boxes);
            }
        }
    }

    const SLAB: &[CellBox] = &[[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]];
    /// A stair: a slab with a half-cell step on its far half.
    const STAIR: &[CellBox] = &[
        [0.0, 0.0, 0.0, 1.0, 0.5, 1.0],
        [0.5, 0.5, 0.0, 1.0, 1.0, 1.0],
    ];
    const FULL: &[CellBox] = &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];

    fn walk_east(auto_jump: bool) -> Wish {
        Wish {
            forward: 1.0,
            yaw: -std::f64::consts::FRAC_PI_2,
            auto_jump,
            ..Wish::default()
        }
    }

    /// Walks a body standing at x 0.5 toward +X for a second; the highest
    /// its feet got and where it ended.
    fn walk_into(cells: Cells, wish: Wish) -> (f64, Body) {
        let mut b = Body::new([0.5, 1.0, 0.5]);
        b.on_ground = true;
        let mut top: f64 = 0.0;
        let mut rose = Vec::new();
        for _ in 0..60 {
            b.step(1.0 / 60.0, wish, cells, &all);
            top = top.max(b.feet[1]);
            rose.extend(b.stepped.iter().copied());
            // No jump arc: the body never moves up by itself.
            assert!(!b.jumping && b.vel[1] <= 0.0, "{:?}", b.feet);
        }
        b.stepped = rose;
        (top, b)
    }

    #[test]
    fn a_slab_is_stepped_onto_without_a_jump() {
        for auto in [false, true] {
            let (top, b) = walk_into(&obstacle(SLAB), walk_east(auto));
            assert!((top - 1.5).abs() < 1e-3, "{top}");
            assert!(b.feet[0] > 2.5, "{:?}", b.feet);
            assert_eq!(b.stepped.len(), 1, "{:?}", b.stepped);
            assert!(b.stepped.iter().all(|s| !s.auto_jump));
            assert!((b.stepped[0].rise - 0.5).abs() < 1e-3);
        }
    }

    #[test]
    fn a_stair_is_climbed_step_by_step() {
        let (top, b) = walk_into(&obstacle(STAIR), walk_east(false));
        assert!((top - 2.0).abs() < 1e-3, "{top}");
        assert!(b.feet[0] > 2.5);
        assert!(b.stepped.iter().all(|s| s.rise <= STEP_HEIGHT + 1e-9));
    }

    #[test]
    fn a_full_block_needs_auto_jump() {
        // Off: stopped against it.
        let (top, b) = walk_into(&obstacle(FULL), walk_east(false));
        assert!((top - 1.0).abs() < 1e-3, "{top}");
        assert!(
            (b.feet[0] - (2.0 - HALF_WIDTH)).abs() < 1e-3,
            "{:?}",
            b.feet
        );
        // On: up in one instant step, which starts the effect.
        let (top, b) = walk_into(&obstacle(FULL), walk_east(true));
        assert!((top - 2.0).abs() < 1e-3, "{top}");
        assert!(b.feet[0] > 2.0);
        let s = b.stepped[0];
        assert!(s.auto_jump && (s.rise - 1.0).abs() < 1e-3, "{s:?}");
    }

    #[test]
    fn auto_jump_needs_to_face_the_way_walked() {
        // Walking toward +X while facing -Z (sideways, 90 degrees): no.
        let side = Wish {
            right: 1.0,
            auto_jump: true,
            ..Wish::default()
        };
        let (top, _) = walk_into(&obstacle(FULL), side);
        assert!((top - 1.0).abs() < 1e-3, "{top}");
        // 30 degrees off: within the 45 allowed.
        let off = Wish {
            yaw: -std::f64::consts::FRAC_PI_2 + 30f64.to_radians(),
            ..walk_east(true)
        };
        let (top, _) = walk_into(&obstacle(FULL), off);
        assert!((top - 2.0).abs() < 1e-3, "{top}");
    }

    #[test]
    fn auto_jump_needs_room_above() {
        // A ceiling at y 3 over everything: the box (1.8) does not fit on
        // top of the block (2 to 3.8).
        let low = |x: i32, y: i32, z: i32, out: &mut Vec<CellBox>| {
            obstacle(FULL)(x, y, z, out);
            if y == 3 {
                out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            }
        };
        let (top, _) = walk_into(&low, walk_east(true));
        assert!((top - 1.0).abs() < 1e-3, "{top}");
    }

    #[test]
    fn two_blocks_are_never_stepped() {
        let wall = |x: i32, y: i32, _z: i32, out: &mut Vec<CellBox>| {
            if y <= 0 || (x == 2 && y <= 2) {
                out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            }
        };
        let (top, b) = walk_into(&wall, walk_east(true));
        assert!((top - 1.0).abs() < 1e-3, "{top}");
        assert!(b.feet[0] < 2.0);
    }

    #[test]
    fn the_effect_slows_and_blocks_another_auto_jump_until_it_ends() {
        let mut b = Body::new([0.5, 1.0, 0.5]);
        b.on_ground = true;
        let cells = obstacle(FULL);
        let mut steps = 0;
        while b.auto_jump_timer == 0.0 && steps < 60 {
            b.step(1.0 / 60.0, walk_east(true), &cells, &all);
            steps += 1;
        }
        assert!((b.auto_jump_timer - 0.2).abs() < 1e-9, "walking: 0.2 s");
        // While it runs, a standing start barely accelerates.
        b.vel = [0.0; 3];
        b.step(1.0 / 60.0, walk_east(true), &cells, &all);
        assert!(b.vel[0] < WALK * 0.06, "{}", b.vel[0]);
        // It counts down one tick per tick.
        let left = b.auto_jump_timer;
        b.step(1.0 / 60.0, Wish::default(), &cells, &all);
        assert!((left - b.auto_jump_timer - 1.0 / 60.0).abs() < 1e-9);
        // Sprinting: its own duration.
        let mut b = Body::new([0.5, 1.0, 0.5]);
        b.on_ground = true;
        let sprint = Wish {
            sprint: true,
            ..walk_east(true)
        };
        for _ in 0..30 {
            b.step(1.0 / 60.0, sprint, &cells, &all);
            if b.auto_jump_timer > 0.0 {
                break;
            }
        }
        assert!((b.auto_jump_timer - 0.1).abs() < 1e-9);
    }

    #[test]
    fn walls_stop_the_box_and_it_slides_along_them() {
        // A wall at x = 2, on a floor.
        let solid = full_blocks(|x: i32, y: i32, _: i32| y <= 10 || (x == 2 && y <= 13));
        let mut b = Body::new([0.5, 11.0, 0.5]);
        // Toward +X and -Z at once (yaw 0 looks toward -Z; right is +X).
        let wish = Wish {
            forward: 1.0,
            right: 1.0,
            ..Wish::default()
        };
        run(&mut b, wish, 2.0, &solid);
        assert!(
            (b.feet[0] - (2.0 - HALF_WIDTH)).abs() < 1e-3,
            "{:?}",
            b.feet
        );
        assert!(b.feet[2] < -3.0, "slid along the wall: {:?}", b.feet);
        assert!(!b.stuck(&solid));
    }

    #[test]
    fn walking_follows_the_camera() {
        let floor = full_blocks(floor);
        let mut b = Body::new([0.5, 11.0, 0.5]);
        let wish = Wish {
            forward: 1.0,
            yaw: std::f64::consts::FRAC_PI_2,
            ..Wish::default()
        };
        run(&mut b, wish, 1.0, &floor);
        // A yaw of a quarter turn looks toward -X.
        assert!(
            b.feet[0] < -4.0 && (b.feet[2] - 0.5).abs() < 1e-6,
            "{:?}",
            b.feet
        );
        assert!((b.feet[1] - 11.0).abs() < 1e-3);
    }

    #[test]
    fn the_head_stops_at_a_ceiling() {
        let solid = full_blocks(|_: i32, y: i32, _: i32| y <= 10 || y == 13);
        let mut b = Body::new([0.5, 11.0, 0.5]);
        b.on_ground = true;
        let wish = Wish {
            jump: true,
            ..Wish::default()
        };
        let mut top: f64 = 0.0;
        for _ in 0..60 {
            b.step(1.0 / 60.0, wish, &solid, &all);
            top = top.max(b.feet[1] + HEIGHT);
        }
        assert!(top <= 13.0 + 1e-9, "{top}");
    }

    #[test]
    fn flying_ignores_gravity_and_landing_ends_it() {
        let floor = full_blocks(floor);
        let mut b = Body::new([0.5, 15.0, 0.5]);
        b.flying = true;
        run(&mut b, Wish::default(), 1.0, &floor);
        assert!((b.feet[1] - 15.0).abs() < 1e-9);
        let up = Wish {
            up: 1.0,
            ..Wish::default()
        };
        run(&mut b, up, 0.5, &floor);
        assert!(b.feet[1] > 19.0);
        let down = Wish {
            up: -1.0,
            ..Wish::default()
        };
        run(&mut b, down, 3.0, &floor);
        assert!(!b.flying && b.on_ground);
    }

    #[test]
    fn nothing_loaded_below_holds_the_body_in_the_air() {
        let mut b = Body::new([0.5, 40.0, 0.5]);
        let none = |_: i32, _: i32, _: i32| false;
        let cells = full_blocks(none);
        for _ in 0..60 {
            b.step(1.0 / 60.0, Wish::default(), &cells, &none);
        }
        assert_eq!(b.feet[1], 40.0);
    }
}
