//! `--phone`: a desktop window that behaves like a phone, to try the touch
//! controls and the menus without one. The window opens at a phone's size
//! (in dp, landscape by default) and the mouse stands in for fingers:
//!
//! * the left button is a finger: press, drag, release;
//! * the right button puts down a second finger that stays down when the
//!   button is released (to hold the joystick or a button while the left
//!   finger looks around); right-click again lifts it;
//! * Esc or the middle button lifts every finger.
//!
//! The fingers go through the same path as a phone's touches, and a dot is
//! drawn where each one is.

use crate::gfx::UiVertex;
use crate::ui::{Rect, Ui, theme::rgba};

/// The finger the left button drives.
pub const LEFT: u64 = 0;
/// The finger the right button puts down and leaves.
pub const PINNED: u64 = 1;

/// A finger event for the app: phase 0 down, 1 moved, 2 up.
pub type Event = (u8, u64, (f32, f32));

#[derive(Default)]
pub struct Phone {
    /// The left finger, while the button is held.
    left: Option<(f32, f32)>,
    /// The pinned finger, while it is down.
    pinned: Option<(f32, f32)>,
    /// The right button is held (it drags the pinned finger).
    right_held: bool,
}

impl Phone {
    /// A button went down or up at `at` pixels.
    pub fn button(
        &mut self,
        button: winit::event::MouseButton,
        down: bool,
        at: (f32, f32),
    ) -> Vec<Event> {
        use winit::event::MouseButton::*;
        let mut out = Vec::new();
        match (button, down) {
            (Left, true) => {
                if self.left.take().is_some() {
                    out.push((2, LEFT, at));
                }
                self.left = Some(at);
                out.push((0, LEFT, at));
            }
            (Left, false) => {
                if self.left.take().is_some() {
                    out.push((2, LEFT, at));
                }
            }
            (Right, true) => match self.pinned.take() {
                Some(p) => out.push((2, PINNED, p)),
                None => {
                    self.pinned = Some(at);
                    self.right_held = true;
                    out.push((0, PINNED, at));
                }
            },
            (Right, false) => self.right_held = false,
            (Middle, true) => out = self.lift_all(),
            _ => {}
        }
        out
    }

    /// The cursor moved to `at` pixels.
    pub fn moved(&mut self, at: (f32, f32)) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(p) = self.left.as_mut() {
            *p = at;
            out.push((1, LEFT, at));
        }
        if self.right_held
            && let Some(p) = self.pinned.as_mut()
        {
            *p = at;
            out.push((1, PINNED, at));
        }
        out
    }

    /// Lifts every finger (Esc, the middle button, the cursor leaving).
    pub fn lift_all(&mut self) -> Vec<Event> {
        self.right_held = false;
        let mut out = Vec::new();
        if let Some(p) = self.left.take() {
            out.push((2, LEFT, p));
        }
        if let Some(p) = self.pinned.take() {
            out.push((2, PINNED, p));
        }
        out
    }

    /// A dot where each finger is, over everything else.
    pub fn draw(&self, size: (f32, f32), out: &mut Vec<UiVertex>) {
        if self.left.is_none() && self.pinned.is_none() {
            return;
        }
        let mut ui: Ui<()> = Ui::new(size, false);
        let s = ui.scale();
        for (p, color) in [
            (self.left, rgba(0xffffff, 0.45)),
            (self.pinned, rgba(0xffc04d, 0.55)),
        ] {
            let Some((x, y)) = p else { continue };
            let r = 14.0;
            let dot = Rect::new(x / s - r, y / s - r, 2.0 * r, 2.0 * r);
            ui.rounded(dot, r, color);
            ui.border(dot, r, 2.0, rgba(0x000000, 0.5));
        }
        out.extend(ui.finish().0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::event::MouseButton;

    #[test]
    fn left_is_a_finger() {
        let mut p = Phone::default();
        assert!(p.moved((1.0, 1.0)).is_empty());
        assert_eq!(
            p.button(MouseButton::Left, true, (5.0, 5.0)),
            vec![(0, LEFT, (5.0, 5.0))]
        );
        assert_eq!(p.moved((6.0, 5.0)), vec![(1, LEFT, (6.0, 5.0))]);
        assert_eq!(
            p.button(MouseButton::Left, false, (6.0, 5.0)),
            vec![(2, LEFT, (6.0, 5.0))]
        );
        assert!(p.moved((7.0, 5.0)).is_empty());
    }

    #[test]
    fn right_pins_a_finger_until_clicked_again() {
        let mut p = Phone::default();
        assert_eq!(
            p.button(MouseButton::Right, true, (1.0, 1.0)),
            vec![(0, PINNED, (1.0, 1.0))]
        );
        assert_eq!(p.moved((2.0, 1.0)), vec![(1, PINNED, (2.0, 1.0))]);
        assert!(p.button(MouseButton::Right, false, (2.0, 1.0)).is_empty());
        // Released: the pinned finger stays where it was; the left one drags.
        p.button(MouseButton::Left, true, (9.0, 9.0));
        assert_eq!(p.moved((9.0, 8.0)), vec![(1, LEFT, (9.0, 8.0))]);
        assert_eq!(
            p.button(MouseButton::Right, true, (0.0, 0.0)),
            vec![(2, PINNED, (2.0, 1.0))]
        );
        assert_eq!(p.lift_all(), vec![(2, LEFT, (9.0, 8.0))]);
    }
}
