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
    /// Jump by itself onto a one-block step walked into.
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
        }
    }

    /// Moves for `dt` seconds. `solid` says whether a cell stops the box;
    /// `loaded` whether the cell's blocks are known yet (the body waits in
    /// the air above blocks that have not arrived).
    pub fn step(
        &mut self,
        dt: f64,
        wish: Wish,
        solid: &dyn Fn(i32, i32, i32) -> bool,
        loaded: &dyn Fn(i32, i32, i32) -> bool,
    ) {
        let dt = dt.clamp(0.0, 0.25);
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
            self.vel[0] = h[0] * speed;
            self.vel[2] = h[1] * speed;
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
        // Small steps: a fast fall never passes through a block.
        let total = self.vel.map(|v| v * dt);
        let longest = total.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let n = (longest / 0.4).ceil().max(1.0) as usize;
        let was_falling = self.vel[1] <= 0.0;
        let was_on_ground = self.on_ground;
        self.on_ground = false;
        let mut walled = false;
        for _ in 0..n {
            for axis in [1, 0, 2] {
                let d = total[axis] / n as f64;
                if d != 0.0 && !self.slide(axis, d, solid) {
                    if axis == 1 && d < 0.0 {
                        self.on_ground = true;
                    }
                    if axis != 1 {
                        walled = true;
                    }
                    self.vel[axis] = 0.0;
                }
            }
        }
        // Walked into a step one block high with room above it: jump onto it.
        if wish.auto_jump
            && walled
            && was_on_ground
            && !self.flying
            && (h[0] != 0.0 || h[1] != 0.0)
            && self.step_ahead(h, solid)
        {
            self.vel[1] = JUMP;
            self.jumping = true;
        }
        if !self.on_ground && was_falling && !self.flying {
            // Standing still on a floor: no move down, but still on it.
            self.on_ground = self.blocked(1, -2.0 * SKIN, solid);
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

    /// Whether the box moved by `d` along `axis` would overlap a solid cell.
    fn blocked(&self, axis: usize, d: f64, solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
        let mut f = self.feet;
        f[axis] += d;
        overlaps(f, solid)
    }

    /// Moves along one axis; false when a block stopped the box (it then
    /// rests against the block's face).
    fn slide(&mut self, axis: usize, d: f64, solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
        if !self.blocked(axis, d, solid) {
            self.feet[axis] += d;
            return true;
        }
        // Up against the face: the box's leading side on the cell boundary.
        let (lo, hi) = Self::bounds(self.feet);
        let target = if d > 0.0 {
            let edge = (hi[axis] + d).floor();
            edge - (hi[axis] - self.feet[axis]) - SKIN
        } else {
            let edge = (lo[axis] + d).floor() + 1.0;
            edge + (self.feet[axis] - lo[axis]) + SKIN
        };
        // Only ever towards where it was going, and never into a block.
        let moved = target - self.feet[axis];
        if moved * d > 0.0 && moved.abs() <= d.abs() && !self.blocked(axis, moved, solid) {
            self.feet[axis] = target;
        }
        false
    }

    /// Whether the way along `dir` (level, at most length 1) is blocked at
    /// the feet but open one block higher: a step to jump onto.
    fn step_ahead(&self, dir: [f64; 2], solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
        let reach = 0.35;
        let ahead = [
            self.feet[0] + dir[0] * reach,
            self.feet[1] + SKIN * 4.0,
            self.feet[2] + dir[1] * reach,
        ];
        let mut up = ahead;
        up[1] = self.feet[1] + 1.0 + SKIN * 4.0;
        let mut above = self.feet;
        above[1] = up[1];
        overlaps(ahead, solid) && !overlaps(up, solid) && !overlaps(above, solid)
    }

    /// Whether the body stands inside a solid block (a teleport put it there
    /// or a block was placed on it).
    pub fn stuck(&self, solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
        overlaps(self.feet, solid)
    }
}

/// Whether the box at `feet` overlaps any solid cell.
fn overlaps(feet: [f64; 3], solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
    let (lo, hi) = Body::bounds(feet);
    let a = lo.map(|v| (v + SKIN / 2.0).floor() as i32);
    let b = hi.map(|v| (v - SKIN / 2.0).floor() as i32);
    for x in a[0]..=b[0] {
        for y in a[1]..=b[1] {
            for z in a[2]..=b[2] {
                if solid(x, y, z) {
                    return true;
                }
            }
        }
    }
    false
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

    fn run(b: &mut Body, wish: Wish, secs: f64, solid: &dyn Fn(i32, i32, i32) -> bool) {
        let mut t = 0.0;
        while t < secs {
            b.step(1.0 / 60.0, wish, solid, &all);
            t += 1.0 / 60.0;
        }
    }

    #[test]
    fn falls_onto_the_floor_and_stays_on_it() {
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
        let thin = |_: i32, y: i32, _: i32| y == 0;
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

    #[test]
    fn walking_into_a_step_jumps_onto_it_but_not_onto_a_wall() {
        // A floor at y 0, a step at x 2 (y 1); a wall two high at z 2.
        let step = |x: i32, y: i32, _: i32| y <= 0 || (x == 2 && y == 1);
        let mut b = Body::new([0.5, 1.0, 0.5]);
        b.on_ground = true;
        let wish = Wish {
            right: 1.0,
            auto_jump: true,
            ..Wish::default()
        };
        // Up onto the step and past it (it is one block long).
        let mut top: f64 = 0.0;
        for _ in 0..90 {
            b.step(1.0 / 60.0, wish, &step, &all);
            top = top.max(b.feet[1]);
        }
        assert!(top >= 2.0 - 1e-6 && b.feet[0] > 3.0, "{top} {:?}", b.feet);
        let wall = |_: i32, y: i32, z: i32| y <= 0 || (z == 2 && y <= 2);
        let mut b = Body::new([0.5, 1.0, 0.5]);
        b.on_ground = true;
        let wish = Wish {
            forward: -1.0,
            auto_jump: true,
            ..Wish::default()
        };
        run(&mut b, wish, 1.0, &wall);
        assert!(b.feet[1] < 1.2 && b.feet[2] < 1.71, "{:?}", b.feet);
    }

    #[test]
    fn walls_stop_the_box_and_it_slides_along_them() {
        // A wall at x = 2, on a floor.
        let solid = |x: i32, y: i32, _: i32| y <= 10 || (x == 2 && y <= 13);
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
        let solid = |_: i32, y: i32, _: i32| y <= 10 || y == 13;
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
        for _ in 0..60 {
            b.step(1.0 / 60.0, Wish::default(), &none, &none);
        }
        assert_eq!(b.feet[1], 40.0);
    }
}
