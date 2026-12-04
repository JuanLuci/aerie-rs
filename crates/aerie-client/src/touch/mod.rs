// Adapted from the Starling MIT snapshot (`crates/horizon-client-render/src/touch.rs` at
// 97dd36553a), itself adapted from Starling's `android` branch (Vasysik and the Starling
// contributors). Copyright (c) 2026 Ludovic Marie and the Horizon contributors, MIT licence
// (`LICENSES/MIT-Horizon.txt`). Rewritten for Aerie's free camera, with Aerie's own input
// struct in place of the snapshot's controller state: see THIRD_PARTY_NOTICES.md.

//! On-screen touch controls. [`TouchControls`] turns fingers into a small
//! [`TouchInput`] the camera reads once a frame. Each finger gets a role when
//! it lands (the joystick or D-pad, a button, or a look gesture on the world)
//! and keeps it until it lifts, so moving, looking and pressing never take
//! each other's fingers. A look finger that does not drag is a tap, a double
//! tap or, held long enough, a hold.

pub mod aim;
pub mod art;
pub mod bedrock;
mod draw;
pub mod layout;
pub mod popup;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub use layout::{ButtonArt, Control, Effects, Mode, Pacing, Placement, Settings};

/// A world touch held this long without dragging becomes a hold.
const HOLD_DELAY: Duration = Duration::from_millis(350);
/// Two world taps closer in time than this are a double tap...
const DOUBLE_TAP: Duration = Duration::from_millis(300);
/// ...when they also land this close (a fraction of the surface height).
const DOUBLE_TAP_SLOP: f32 = 0.06;
/// A look finger that moves farther than this (a fraction of the surface
/// height) is a camera drag, not a tap.
const DRAG_SLOP: f32 = 0.018;
/// The layout unit is the surface's short side, but never more than this many
/// dp: on a tablet the controls keep a phone's physical size.
const UNIT_DP: f32 = 420.0;
/// In portrait, the landscape width (in layout units) a control's distance
/// from the side is measured against.
const PORTRAIT_WIDTH: f32 = 2.2;

/// What the touch controls ask of the camera this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchInput {
    /// Right and forward, each -1..1 (the length is at most 1).
    pub stick: [f32; 2],
    pub up: bool,
    pub down: bool,
    pub sprint: bool,
    /// The break button is held.
    pub break_held: bool,
    /// The place button was pressed since the last poll.
    pub place: bool,
    /// The inventory or fly button was tapped since the last poll.
    pub inventory: bool,
    pub fly: bool,
    /// The use button was tapped since the last poll.
    pub use_block: bool,
    /// The drop and ability buttons were tapped since the last poll.
    pub drop: bool,
    pub ability: bool,
    /// A short tap on the world since the last poll, where it landed (0..1).
    pub tap: Option<[f32; 2]>,
    /// The second of two quick taps at the same place.
    pub double_tap: Option<[f32; 2]>,
    /// A world touch held without dragging, where the finger is now.
    pub hold: Option<[f32; 2]>,
}

/// What a finger does, decided when it lands.
#[derive(Clone, Copy, Debug)]
enum Role {
    /// Drives the joystick or D-pad, measured from this anchor.
    Move([f32; 2]),
    /// Turns the camera once it drags; otherwise a tap or a hold.
    Look {
        start: [f32; 2],
        since: Instant,
        /// Moved past [`DRAG_SLOP`].
        dragged: bool,
        /// Became a hold before it dragged; it stays one while it turns.
        committed: bool,
    },
    /// Holds a button (sprint, up, down).
    Button(Control),
    /// Landed on something that acted at once; nothing more until it lifts.
    Ignore,
}

/// The touch controls' state. The app feeds it touches with [`Self::update`]
/// and reads [`Self::poll`] once a frame.
pub struct TouchControls {
    pub settings: Settings,
    /// The settings button was pressed; the app opens the panel and clears it.
    pub settings_requested: bool,
    /// The player flies (the down button shows only then, with the joystick).
    pub flying: bool,
    /// The held item has a first ability (its button shows only then).
    pub has_ability: bool,
    fingers: BTreeMap<u64, (Role, [f32; 2])>,
    /// Presses that reach the next poll even when released before it.
    pending: TouchInput,
    sprint_latched: bool,
    last_tap: Option<([f32; 2], Instant)>,
    /// The surface in pixels, pixels per dp, and the safe-area insets
    /// (left, top, right, bottom; pixels).
    size: [f32; 2],
    dp: f32,
    insets: [f32; 4],
}

impl Default for TouchControls {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            settings_requested: false,
            flying: false,
            has_ability: false,
            fingers: BTreeMap::new(),
            pending: TouchInput::default(),
            sprint_latched: false,
            last_tap: None,
            size: [1920.0, 1080.0],
            dp: 2.6,
            insets: [0.0; 4],
        }
    }
}

impl TouchControls {
    /// The surface size in pixels and its density (pixels per dp, the
    /// window's scale factor).
    pub fn viewport(&mut self, width: f32, height: f32, dp: f32) {
        self.size = [width.max(1.0), height.max(1.0)];
        self.dp = if dp.is_finite() && dp > 0.0 { dp } else { 1.0 };
    }

    /// The parts of the surface the system covers (a notch, rounded corners,
    /// the navigation bar), in pixels: left, top, right, bottom. The controls
    /// stay inside the rest. Hook for the Java layer (#117), which knows them.
    pub fn set_insets(&mut self, insets: [f32; 4]) {
        self.insets = insets.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
    }

    /// The layout unit in pixels: what a placement's size is a fraction of.
    pub fn unit(&self) -> f32 {
        self.size[0].min(self.size[1]).min(UNIT_DP * self.dp)
    }

    /// Where a dynamic joystick may appear, as `[x, y, w, h]`: a strip on the
    /// joystick's side. Touches outside it stay camera gestures.
    pub fn dynamic_area(&self) -> [f32; 4] {
        let home = self.placement(Control::Move);
        let w = self.settings.dynamic_area_x.clamp(0.0, 1.0);
        let h = self.settings.dynamic_area_y.clamp(0.0, 1.0);
        let y = (home.center[1] - h / 2.0).clamp(0.0, 1.0 - h);
        let x = if home.center[0] < 0.5 { 0.0 } else { 1.0 - w };
        [x, y, w, h]
    }

    fn dynamic_joystick(&self) -> bool {
        self.settings.dynamic_joystick && self.settings.mode != Mode::Dpad
    }

    fn visible(&self, c: Control) -> bool {
        if c == Control::Ability
            && !self.has_ability
            && self.settings.visibility[c as usize] == layout::FOLLOW_SCHEME
        {
            return false;
        }
        if c == Control::Down
            && !self.flying
            && self.settings.mode != Mode::Dpad
            && self.settings.visibility[c as usize] == layout::FOLLOW_SCHEME
        {
            return false;
        }
        self.settings.visible(c)
    }

    /// Where a control is on this surface: the saved placement scaled by
    /// `button_scale`, kept inside the safe area.
    pub fn placement(&self, c: Control) -> Placement {
        let mut p = self.settings.placement(c);
        let [w, h] = self.size;
        if w < h {
            // Portrait: a control keeps its distance from the nearest side as
            // on a landscape surface (a fraction of the width would push it
            // against the edge), so the layout reads the same either way.
            let d = p.center[0].min(1.0 - p.center[0]) * PORTRAIT_WIDTH * self.unit() / w;
            p.center[0] = if p.center[0] < 0.5 { d } else { 1.0 - d };
        }
        p.size *= self.settings.button_scale;
        let px = (p.size * self.unit()).min(self.size[0]).min(self.size[1]);
        p.size = px / self.unit();
        let [l, t, r, b] = self.insets;
        let half = [px / 2.0 / w, px / 2.0 / h];
        let lo = [l / w + half[0], t / h + half[1]];
        let hi = [1.0 - r / w - half[0], 1.0 - b / h - half[1]];
        for i in 0..2 {
            p.center[i] = if lo[i] <= hi[i] {
                p.center[i].clamp(lo[i], hi[i])
            } else {
                0.5
            };
        }
        p
    }

    /// A control's side in pixels.
    pub fn side(&self, p: Placement) -> f32 {
        p.size * self.unit()
    }

    /// A control's square as `[x, y, w, h]` in surface fractions.
    pub fn rect(&self, c: Control) -> [f32; 4] {
        self.rect_at(self.placement(c), None)
    }

    fn rect_at(&self, p: Placement, center: Option<[f32; 2]>) -> [f32; 4] {
        let c = center.unwrap_or(p.center);
        let side = self.side(p);
        let (w, h) = (side / self.size[0], side / self.size[1]);
        [c[0] - w / 2.0, c[1] - h / 2.0, w, h]
    }

    /// The visible control under `point`, the last one in the list first.
    pub fn control_at(&self, point: [f32; 2]) -> Option<Control> {
        Control::ALL.into_iter().rev().find(|&c| {
            if !self.visible(c) {
                return false;
            }
            if c == Control::Move && self.dynamic_joystick() {
                let a = self.dynamic_area();
                return a[2] > 0.0 && a[3] > 0.0 && !self.moving() && layout::contains(a, point);
            }
            layout::contains(self.rect(c), point)
        })
    }

    fn moving(&self) -> bool {
        self.fingers
            .values()
            .any(|(r, _)| matches!(r, Role::Move(_)))
    }

    /// Whether a finger is down on the controls (or on the world).
    #[allow(dead_code)]
    pub fn owns_pointer(&self, id: u64) -> bool {
        self.fingers.contains_key(&id)
    }

    /// Hands a finger to something else (a panel) until it lifts.
    pub fn ignore(&mut self, id: u64) {
        self.fingers.insert(id, (Role::Ignore, [0.0; 2]));
    }

    /// One touch event: finger `id` at `point` (0..1 of the surface), as it
    /// lands (`started`), moves, or lifts (`ended`). Returns how far the
    /// camera should turn, in surface fractions (see [`aim::camera_delta`]).
    pub fn update(&mut self, id: u64, point: [f32; 2], started: bool, ended: bool) -> [f32; 2] {
        if ended {
            self.lift(id);
            return [0.0; 2];
        }
        if started {
            self.land(id, point);
            return [0.0; 2];
        }
        let aspect = self.size[0] / self.size[1];
        let holds = self.settings.hold_to_break;
        let Some((role, previous)) = self.fingers.get_mut(&id) else {
            return [0.0; 2];
        };
        let turns = match role {
            Role::Look {
                start,
                since,
                dragged,
                committed,
            } => {
                if holds && !*dragged && since.elapsed() >= HOLD_DELAY {
                    *committed = true;
                }
                *dragged |= ((point[0] - start[0]) * aspect).hypot(point[1] - start[1]) > DRAG_SLOP;
                // Turning the camera ends a hold: what is under a moving
                // thumb is never broken.
                if *dragged {
                    *committed = false;
                }
                *dragged
            }
            _ => false,
        };
        let delta = [point[0] - previous[0], point[1] - previous[1]];
        *previous = point;
        if turns { delta } else { [0.0; 2] }
    }

    fn land(&mut self, id: u64, point: [f32; 2]) {
        let role = match self.control_at(point) {
            Some(Control::Move) if !self.moving() => Role::Move(if self.dynamic_joystick() {
                point
            } else {
                self.placement(Control::Move).center
            }),
            // A second finger on the joystick neither moves nor steals it.
            Some(Control::Move) => Role::Ignore,
            Some(Control::Settings) => {
                self.settings_requested = true;
                Role::Ignore
            }
            Some(Control::Sprint) if self.settings.sprint_toggle => {
                self.sprint_latched = !self.sprint_latched;
                Role::Ignore
            }
            Some(Control::Inventory) => {
                self.pending.inventory = true;
                Role::Ignore
            }
            Some(Control::Fly) => {
                self.pending.fly = true;
                Role::Ignore
            }
            Some(Control::Use) => {
                self.pending.use_block = true;
                Role::Ignore
            }
            Some(Control::Drop) => {
                self.pending.drop = true;
                Role::Ignore
            }
            Some(Control::Ability) => {
                self.pending.ability = true;
                Role::Ignore
            }
            Some(c) => Role::Button(c),
            None => Role::Look {
                start: point,
                since: Instant::now(),
                dragged: false,
                committed: false,
            },
        };
        self.fingers.insert(id, (role, point));
        // Latch the press so a tap shorter than a frame still counts.
        if let Role::Button(c) = role {
            Self::press(&mut self.pending, c);
        }
    }

    fn lift(&mut self, id: u64) {
        let Some((
            Role::Look {
                start,
                since,
                dragged,
                ..
            },
            _,
        )) = self.fingers.remove(&id)
        else {
            return;
        };
        if dragged || since.elapsed() >= HOLD_DELAY {
            return;
        }
        let now = Instant::now();
        let aspect = self.size[0] / self.size[1];
        let double = self.last_tap.take().is_some_and(|(p, t)| {
            now.duration_since(t) < DOUBLE_TAP
                && ((p[0] - start[0]) * aspect).hypot(p[1] - start[1]) < DOUBLE_TAP_SLOP
        });
        self.pending.tap = Some(start);
        if double {
            self.pending.double_tap = Some(start);
        } else {
            self.last_tap = Some((start, now));
        }
    }

    fn press(input: &mut TouchInput, c: Control) {
        match c {
            Control::Up => input.up = true,
            Control::Down => input.down = true,
            Control::Sprint => input.sprint = true,
            Control::Break => input.break_held = true,
            Control::Place => input.place = true,
            _ => {}
        }
    }

    /// Lets go of everything: fingers, latched presses, requests.
    pub fn clear(&mut self) {
        self.fingers.clear();
        self.pending = TouchInput::default();
        self.sprint_latched = false;
        self.last_tap = None;
        self.settings_requested = false;
    }

    /// This frame's input, with presses that already lifted and the taps
    /// since the last poll.
    pub fn poll(&mut self) -> TouchInput {
        let pending = std::mem::take(&mut self.pending);
        let mut s = self.state();
        s.up |= pending.up;
        s.down |= pending.down;
        s.sprint |= pending.sprint;
        s.break_held |= pending.break_held;
        s.place = pending.place;
        s.inventory = pending.inventory;
        s.fly = pending.fly;
        s.use_block = pending.use_block;
        s.drop = pending.drop;
        s.ability = pending.ability;
        s.tap = pending.tap;
        s.double_tap = pending.double_tap;
        let holds = self.settings.hold_to_break;
        for (role, point) in self.fingers.values_mut() {
            if let Role::Look {
                since,
                dragged,
                committed,
                ..
            } = role
            {
                if holds && !*dragged && since.elapsed() >= HOLD_DELAY {
                    *committed = true;
                }
                if *committed {
                    s.hold = Some(*point);
                    break;
                }
            }
        }
        s
    }

    /// What the fingers hold right now (no taps).
    pub fn state(&self) -> TouchInput {
        let mut s = TouchInput {
            sprint: self.settings.sprint_toggle && self.sprint_latched,
            ..TouchInput::default()
        };
        for (role, point) in self.fingers.values() {
            match role {
                Role::Move(anchor) => {
                    let radius = self.side(self.placement(Control::Move)) / 2.0;
                    let mut v = [
                        (point[0] - anchor[0]) * self.size[0] / radius,
                        (anchor[1] - point[1]) * self.size[1] / radius,
                    ];
                    if self.settings.mode == Mode::Dpad {
                        v = v.map(|x| if x.abs() < 1.0 / 3.0 { 0.0 } else { x.signum() });
                    }
                    // Pushing forward past the rim sprints; coming back inside stops.
                    let past_rim = v[1] > 1.0;
                    let length = v[0].hypot(v[1]).max(1.0);
                    s.stick = v.map(|x| x / length);
                    if past_rim
                        && self.settings.sprint_with_joystick
                        && self.settings.mode != Mode::Dpad
                    {
                        s.sprint = true;
                    }
                }
                // A held place button places once (its press is latched).
                Role::Button(Control::Place) => {}
                Role::Button(c) => Self::press(&mut s, *c),
                Role::Look { .. } | Role::Ignore => {}
            }
        }
        s
    }

    /// Whether a control shows as held.
    fn held(&self, c: Control, s: &TouchInput) -> bool {
        match c {
            Control::Up => s.up,
            Control::Down => s.down,
            Control::Sprint => s.sprint,
            Control::Move => self.moving(),
            Control::Break => s.break_held,
            Control::Place => self
                .fingers
                .values()
                .any(|(r, _)| matches!(r, Role::Button(Control::Place))),
            Control::Settings
            | Control::Inventory
            | Control::Use
            | Control::Drop
            | Control::Ability => false,
            Control::Fly => self.flying,
        }
    }

    /// The joystick's anchor while a finger holds it.
    fn move_anchor(&self) -> Option<[f32; 2]> {
        self.fingers.values().find_map(|(r, _)| match r {
            Role::Move(a) => Some(*a),
            _ => None,
        })
    }
}
