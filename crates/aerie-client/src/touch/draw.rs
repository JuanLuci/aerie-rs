// Adapted from the Starling MIT snapshot (`crates/horizon-client-render/src/touch/draw.rs` at
// 97dd36553a), itself adapted from Starling's `android` branch (Vasysik and the Starling
// contributors). Copyright (c) 2026 Ludovic Marie and the Horizon contributors, MIT licence
// (`LICENSES/MIT-Horizon.txt`). Rewritten on Aerie's UI pass: see THIRD_PARTY_NOTICES.md.

//! Drawing the touch controls through the UI toolkit. A control is a whole
//! Bedrock button when those are in use, else a plate with an icon from the
//! game's files, else a plain rounded plate with a label. The joystick is
//! Bedrock's frame and knob, or a ring and a disc.

use super::art::{Art, Icon, Uv};
use super::{Control, Mode, TouchControls, TouchInput};
use crate::ui::theme::{Color, radius};
use crate::ui::{Face, Rect, Style, Ui};

fn white(a: f32) -> Color {
    [1.0, 1.0, 1.0, a]
}

fn black(a: f32) -> Color {
    [0.0, 0.0, 0.0, a]
}

impl TouchControls {
    /// Draws every visible control into `ui` (laid out for the same surface
    /// as [`Self::viewport`]).
    pub fn draw<H>(&self, ui: &mut Ui<H>, art: &Art) {
        let s = self.state();
        for c in Control::ALL {
            if !self.visible(c) {
                continue;
            }
            let p = self.placement(c);
            let opacity = p.opacity;
            if c == Control::Move {
                self.draw_move(ui, art, &s, opacity);
                continue;
            }
            let r = px_rect(ui, self.rect(c), self.size);
            let icon = match c {
                Control::Sprint => Icon::Sprint,
                Control::Up => Icon::Up,
                Control::Down => Icon::Down,
                Control::Break => Icon::Break,
                Control::Place => Icon::Place,
                Control::Inventory => Icon::Inventory,
                Control::Fly => Icon::Fly,
                // No picture of its own: a label on the place button's plate.
                Control::Use | Control::Drop | Control::Ability => Icon::Place,
                _ => Icon::Settings,
            };
            let label = match c {
                Control::Sprint => "Fast",
                Control::Up if self.flying => "Up",
                Control::Up => "Jump",
                Control::Down => "Down",
                Control::Break => "Break",
                Control::Place => "Place",
                Control::Inventory => "Bag",
                Control::Fly => "Fly",
                Control::Use => "Use",
                Control::Drop => "Drop",
                Control::Ability => "Skill",
                _ => "...",
            };
            button(ui, art, r, icon, label, self.held(c, &s), opacity);
        }
    }

    /// The joystick (frame and knob) or the D-pad's four arrows.
    fn draw_move<H>(&self, ui: &mut Ui<H>, art: &Art, s: &TouchInput, opacity: f32) {
        let p = self.placement(Control::Move);
        let anchor = self.move_anchor();
        let center = match anchor {
            Some(a) if self.dynamic_joystick() => a,
            // A dynamic joystick only shows while a finger holds it.
            None if self.dynamic_joystick() => return,
            _ => p.center,
        };
        let r = px_rect(ui, self.rect_at(p, Some(center)), self.size);
        if self.settings.mode == Mode::Dpad {
            let cell = r.w / 3.0;
            for ([dx, dy], icon, label, pressed) in dpad(s.stick) {
                let b = Rect::new(r.x + cell * dx, r.y + cell * dy, cell, cell);
                button(ui, art, b, icon, label, pressed, opacity);
            }
            return;
        }
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let k = knob([cx, cy], s.stick, r.w);
        let kr = r.w * 0.21;
        let knob_rect = Rect::new(k[0] - kr, k[1] - kr, 2.0 * kr, 2.0 * kr);
        match (
            art.button(Icon::Stick, false),
            art.button(Icon::Knob, false),
        ) {
            (Some(frame), Some(knob)) => {
                ui.image(r, frame.a, frame.b, white(opacity));
                ui.image(knob_rect, knob.a, knob.b, white(opacity));
            }
            _ => {
                ui.rounded(r, radius::PILL, black(0.25 * opacity));
                ui.border(r, radius::PILL, 2.0, white(0.8 * opacity));
                ui.rounded(knob_rect, radius::PILL, white(0.45 * opacity));
                ui.border(knob_rect, radius::PILL, 2.0, white(0.9 * opacity));
            }
        }
    }
}

/// A control's square in dp from surface fractions.
fn px_rect<H>(ui: &Ui<H>, f: [f32; 4], size: [f32; 2]) -> Rect {
    let k = ui.scale();
    Rect::new(
        f[0] * size[0] / k,
        f[1] * size[1] / k,
        f[2] * size[0] / k,
        f[3] * size[1] / k,
    )
}

/// The D-pad's arrows: each one's cell in a 3x3 grid, its icon, its label and
/// whether the stick (forward positive) presses it.
fn dpad(stick: [f32; 2]) -> [([f32; 2], Icon, &'static str, bool); 4] {
    [
        ([1.0, 0.0], Icon::DpadUp, "^", stick[1] > 0.2),
        ([0.0, 1.0], Icon::DpadLeft, "<", stick[0] < -0.2),
        ([2.0, 1.0], Icon::DpadRight, ">", stick[0] > 0.2),
        ([1.0, 2.0], Icon::DpadDown, "v", stick[1] < -0.2),
    ]
}

/// Where the knob sits: the stick is forward positive, the screen down.
fn knob(middle: [f32; 2], stick: [f32; 2], side: f32) -> [f32; 2] {
    [
        middle[0] + stick[0] * side * 0.3,
        middle[1] - stick[1] * side * 0.3,
    ]
}

/// `uv` fitted in `r` at `frac` of its size, keeping the picture's shape,
/// moved by `dx` (a fraction of `r`) and down a little when pressed.
fn centred(r: Rect, uv: Uv, frac: f32, dx: f32, pressed: bool) -> Rect {
    let side = r.w.min(r.h) * frac;
    let (w, h) = if uv.aspect >= 1.0 {
        (side, side / uv.aspect)
    } else {
        (side * uv.aspect, side)
    };
    let drop = if pressed { r.h * 0.03 } else { 0.0 };
    Rect::new(
        r.x + (r.w - w) / 2.0 + dx * r.w,
        r.y + (r.h - h) / 2.0 + drop,
        w,
        h,
    )
}

/// One button: Bedrock's whole picture, or a plate and an icon (or a label).
fn button<H>(
    ui: &mut Ui<H>,
    art: &Art,
    r: Rect,
    icon: Icon,
    label: &str,
    pressed: bool,
    opacity: f32,
) {
    if let Some(uv) = art.button(icon, pressed) {
        ui.image(r, uv.a, uv.b, white(opacity));
        return;
    }
    match art.plate(pressed) {
        Some(uv) => {
            ui.image(r, uv.a, uv.b, white(opacity));
            if pressed {
                // The game's pressed plate is close to the one at rest: light it.
                ui.rounded(r, r.w.min(r.h) * 0.08, white(0.22 * opacity));
            }
        }
        None => {
            let corner = r.w.min(r.h) * 0.22;
            let fill = if pressed { 0.55 } else { 0.32 };
            ui.rounded(r, corner, black(fill * opacity));
            ui.border(r, corner, 2.0, white(0.75 * opacity));
        }
    }
    let ink = if pressed { 1.0 } else { 0.9 };
    match art.glyph(icon) {
        // The game has a single arrow: fast is two of them.
        Some(uv) if icon == Icon::Sprint => {
            for dx in [-0.11, 0.11] {
                let g = centred(r, uv, 0.42, dx, pressed);
                ui.image(g, uv.a, uv.b, white(ink * opacity));
            }
        }
        Some(uv) => {
            let g = centred(r, uv, 0.5, 0.0, pressed);
            ui.image(g, uv.a, uv.b, white(ink * opacity));
        }
        None => {
            let size = (r.h * 0.3).clamp(10.0, 22.0);
            let st = Style::new(Face::SemiBold, size, white(ink * opacity));
            let ty = r.y + (r.h - ui.line_h(st)) / 2.0;
            ui.text_centered(r.x + r.w / 2.0, ty, st, label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verts(t: &TouchControls) -> usize {
        let mut ui: Ui<()> = Ui::new((t.size[0], t.size[1]), false);
        t.draw(&mut ui, &Art::plain());
        ui.finish().0.len()
    }

    #[test]
    fn hidden_controls_draw_nothing() {
        let mut t = TouchControls::default();
        t.viewport(2400.0, 1080.0, 2.625);
        assert!(verts(&t) > 0);
        t.settings.visibility = [super::super::layout::HIDDEN; super::super::layout::CONTROLS];
        assert_eq!(verts(&t), 0);
    }

    #[test]
    fn a_dynamic_joystick_shows_only_while_held() {
        let mut t = TouchControls::default();
        t.viewport(2400.0, 1080.0, 2.625);
        t.settings.dynamic_joystick = true;
        let idle = verts(&t);
        t.update(1, [0.1, 0.6], true, false);
        assert!(verts(&t) > idle);
        t.update(1, [0.1, 0.6], false, true);
        assert_eq!(verts(&t), idle);
    }

    #[test]
    fn every_vertex_is_on_screen() {
        for (w, h, dp) in [
            (2400.0, 1080.0, 2.625),
            (1080.0, 2160.0, 2.625),
            (2560.0, 1600.0, 2.0),
        ] {
            for mode in Mode::ALL {
                let mut t = TouchControls::default();
                t.viewport(w, h, dp);
                t.settings.mode = mode;
                let mut ui: Ui<()> = Ui::new((w, h), false);
                t.draw(&mut ui, &Art::plain());
                let (v, _) = ui.finish();
                assert!(
                    v.iter()
                        .all(|v| v.pos[0].abs() <= 1.0001 && v.pos[1].abs() <= 1.0001),
                    "{w}x{h} {mode:?}"
                );
            }
        }
    }

    #[test]
    fn the_dpad_and_knob_follow_the_stick_forward_positive() {
        let only = |stick: [f32; 2]| {
            let on: Vec<_> = dpad(stick).into_iter().filter(|p| p.3).collect();
            assert_eq!(on.len(), 1, "{stick:?}");
            on[0].1
        };
        assert_eq!(only([0.0, 0.5]), Icon::DpadUp);
        assert_eq!(only([0.0, -0.5]), Icon::DpadDown);
        assert_eq!(only([-0.5, 0.0]), Icon::DpadLeft);
        assert_eq!(only([0.5, 0.0]), Icon::DpadRight);
        assert!(dpad([0.1, -0.1]).iter().all(|p| !p.3));
        assert_eq!(knob([50.0, 50.0], [0.0, 1.0], 40.0), [50.0, 38.0]);
        assert_eq!(knob([50.0, 50.0], [1.0, 0.0], 40.0), [62.0, 50.0]);
    }
}
