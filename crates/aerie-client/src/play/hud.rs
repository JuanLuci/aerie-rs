//! What is drawn over the world while playing: the crosshair, the outline
//! of the block aimed at, the hotbar along the bottom, and the inventory
//! screen. Laid out in dp with the UI toolkit; the hotbar's slots and the
//! inventory's are hit areas (`Play::press`).

use glam::{Mat4, Vec3, Vec4};

use super::Play;
use super::items::{HOTBAR, STORAGE, display_name};
use crate::gfx::{UiVertex, look_dir};
use crate::input::Controls;
use crate::ui::theme::Color;
use crate::ui::{Face, Rect, Style, Ui};

/// A slot's side, dp.
const SLOT: f32 = 44.0;
const GAP: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// A slot: section, index.
    Slot(i32, i32),
    /// The inventory's close button.
    Close,
    /// The inventory panel itself (a tap there does nothing).
    Panel,
}

fn white(a: f32) -> Color {
    [1.0, 1.0, 1.0, a]
}
fn black(a: f32) -> Color {
    [0.0, 0.0, 0.0, a]
}

pub fn draw(p: &mut Play, size: (f32, f32), c: &Controls) -> Vec<UiVertex> {
    let mut ui: Ui<Hit> = Ui::new(size, false);
    ui.set_insets(crate::platform::safe_insets());
    if !p.inventory_open {
        if let Some(t) = p.target {
            outline(&mut ui, size, c, t.cell);
        }
        crosshair(&mut ui);
    }
    hotbar(&mut ui, p);
    if p.inventory_open {
        inventory(&mut ui, p);
    }
    let (verts, hits) = ui.finish();
    p.hud_hits = hits;
    verts
}

fn crosshair(ui: &mut Ui<Hit>) {
    let (w, h) = ui.size_dp();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (len, th) = (9.0, 2.0);
    for (col, grow) in [(black(0.55), 1.0), (white(0.9), 0.0)] {
        ui.fill(
            Rect::new(
                cx - len - grow,
                cy - th / 2.0 - grow,
                2.0 * (len + grow),
                th + 2.0 * grow,
            ),
            col,
        );
        ui.fill(
            Rect::new(
                cx - th / 2.0 - grow,
                cy - len - grow,
                th + 2.0 * grow,
                2.0 * (len + grow),
            ),
            col,
        );
    }
}

/// The twelve edges of the aimed block's cell, projected as the renderer
/// projects the world.
fn outline(ui: &mut Ui<Hit>, size: (f32, f32), c: &Controls, cell: [i32; 3]) {
    let eye = c.eye();
    let view = Mat4::look_to_rh(eye, look_dir(c.yaw, c.pitch), Vec3::Y);
    let aspect = size.0 / size.1.max(1.0);
    let proj = Mat4::perspective_rh(super::FOV_Y.to_radians(), aspect, 0.1, 2000.0);
    let vp = proj * view;
    let e = 0.004;
    let corner = |i: usize| {
        let o = |bit: usize, v: i32| v as f32 + if i >> bit & 1 == 1 { 1.0 + e } else { -e };
        Vec3::new(o(0, cell[0]), o(1, cell[1]), o(2, cell[2]))
    };
    let clip: Vec<Vec4> = (0..8).map(|i| vp * corner(i).extend(1.0)).collect();
    let near = 0.05;
    // A side of the cell faces the eyes when they are beyond its plane.
    let faces = |axis: usize, high: bool| {
        let e = [eye.x, eye.y, eye.z][axis];
        let c = cell[axis] as f32;
        if high { e > c + 1.0 } else { e < c }
    };
    for a in 0..8usize {
        for bit in 0..3 {
            let b = a | 1 << bit;
            if b == a {
                continue;
            }
            // An edge shows when one of the two sides it borders faces the
            // eyes; the others are behind the block.
            let seen = (0..3)
                .filter(|k| *k != bit)
                .any(|k| faces(k, a >> k & 1 == 1));
            if !seen {
                continue;
            }
            let (mut p, mut q) = (clip[a], clip[b]);
            // Cut the part behind the eyes.
            if p.w < near && q.w < near {
                continue;
            }
            if p.w < near {
                p = p + (q - p) * ((near - p.w) / (q.w - p.w));
            } else if q.w < near {
                q = q + (p - q) * ((near - q.w) / (p.w - q.w));
            }
            let px = |v: Vec4| {
                (
                    (v.x / v.w * 0.5 + 0.5) * size.0,
                    (0.5 - v.y / v.w * 0.5) * size.1,
                )
            };
            let w = (ui.scale() * 1.5).max(2.0);
            ui.line_px(px(p), px(q), w, black(0.75));
        }
    }
}

/// One slot: its plate, the item's icon (or its name), how many.
fn slot(ui: &mut Ui<Hit>, p: &mut Play, r: Rect, section: i32, index: i32, active: bool) {
    let picked = p.picked == Some((section, index));
    ui.rounded(r, 6.0, black(if active { 0.55 } else { 0.4 }));
    let stroke = if active || picked { 2.5 } else { 1.0 };
    let edge = if picked {
        [1.0, 0.85, 0.3, 1.0]
    } else {
        white(if active { 0.95 } else { 0.35 })
    };
    ui.border(r, 6.0, stroke, edge);
    ui.hit(r, Hit::Slot(section, index));
    let Some(stack) = p.items.stack(section, index).cloned() else {
        return;
    };
    let icon = p.items.types.get(&stack.id).and_then(|t| t.icon.clone());
    match p.icons.get(&stack.id, icon.as_deref()) {
        Some(uv) => {
            let pad = r.w * 0.12;
            let side = r.w - 2.0 * pad;
            let (w, h) = if uv.aspect >= 1.0 {
                (side, side / uv.aspect)
            } else {
                (side * uv.aspect, side)
            };
            let ir = Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
            ui.image(ir, uv.a, uv.b, white(1.0));
        }
        None => {
            let st = Style::new(Face::SemiBold, 9.0, white(0.9));
            let name: String = display_name(&stack.id).chars().take(7).collect();
            ui.text_centered(r.x + r.w / 2.0, r.y + r.h * 0.3, st, &name);
        }
    }
    if stack.quantity > 1 {
        let st = Style::new(Face::SemiBold, 11.0, white(1.0));
        let t = stack.quantity.to_string();
        let tw = ui.measure(st, &t);
        let (x, y) = (r.x + r.w - tw - 4.0, r.y + r.h - ui.line_h(st) - 1.0);
        let shadow = Style::new(Face::SemiBold, 11.0, black(0.8));
        ui.text(x + 1.0, y + 1.0, shadow, &t);
        ui.text(x, y, st, &t);
    }
    if stack.max_durability > 0.0 && stack.durability < stack.max_durability {
        let f = (stack.durability / stack.max_durability).clamp(0.0, 1.0) as f32;
        let bar = Rect::new(r.x + 5.0, r.y + r.h - 5.0, (r.w - 10.0) * f, 2.5);
        ui.fill(bar, [1.0 - f, f, 0.2, 0.9]);
    }
}

/// The hotbar: centred along the bottom, the active slot lit, the held
/// item's name above it.
fn hotbar(ui: &mut Ui<Hit>, p: &mut Play) {
    let n = p.items.hotbar_size();
    let safe = ui.safe();
    let total = n as f32 * SLOT + (n - 1) as f32 * GAP;
    let x0 = safe.x + (safe.w - total) / 2.0;
    let y = safe.y + safe.h - SLOT - 6.0;
    let active = p.items.slot();
    for i in 0..n {
        let r = Rect::new(x0 + i as f32 * (SLOT + GAP), y, SLOT, SLOT);
        slot(ui, p, r, HOTBAR, i, i == active);
    }
    if let Some(s) = p.items.held().filter(|_| !p.inventory_open) {
        let st = Style::new(Face::SemiBold, 13.0, white(0.95));
        let name = display_name(&s.id);
        let ty = y - ui.line_h(st) - 4.0;
        let shadow = Style::new(Face::SemiBold, 13.0, black(0.7));
        ui.text_centered(safe.x + safe.w / 2.0 + 1.0, ty + 1.0, shadow, &name);
        ui.text_centered(safe.x + safe.w / 2.0, ty, st, &name);
    }
}

/// The inventory: the storage's rows above the hotbar's, on a panel in
/// the middle. A tap picks a stack up, a second tap puts it down.
fn inventory(ui: &mut Ui<Hit>, p: &mut Play) {
    let cap = p.items.sections.get(&STORAGE).map_or(36, |s| s.capacity);
    let cols = p.items.hotbar_size().max(9);
    let rows = (cap + cols - 1) / cols;
    let pad = 12.0;
    let title_h = 26.0;
    let grid_w = cols as f32 * SLOT + (cols - 1) as f32 * GAP;
    let grid_h = rows as f32 * (SLOT + GAP);
    let w = grid_w + 2.0 * pad;
    let h = title_h + grid_h + 10.0 + SLOT + 2.0 * pad;
    let safe = ui.safe();
    // Above the hotbar when it fits, else in the middle.
    let x = safe.x + (safe.w - w) / 2.0;
    let y = (safe.y + (safe.h - SLOT - 12.0 - h) / 2.0).max(safe.y + 4.0);
    let panel = Rect::new(x, y, w, h);
    ui.rounded(panel, 12.0, [0.08, 0.09, 0.12, 0.92]);
    ui.border(panel, 12.0, 1.0, white(0.25));
    ui.hit(panel, Hit::Panel);
    let st = Style::new(Face::SemiBold, 15.0, white(0.95));
    ui.text(x + pad, y + pad - 2.0, st, "Inventory");
    let close = Rect::new(x + w - pad - 24.0, y + pad - 4.0, 24.0, 24.0);
    ui.rounded(close, 6.0, white(0.12));
    ui.text_centered(close.x + close.w / 2.0, close.y + 3.0, st, "x");
    ui.hit(close, Hit::Close);
    let gx = x + pad;
    let gy = y + pad + title_h;
    for i in 0..cap {
        let (cx, cy) = (i % cols, i / cols);
        let r = Rect::new(
            gx + cx as f32 * (SLOT + GAP),
            gy + cy as f32 * (SLOT + GAP),
            SLOT,
            SLOT,
        );
        slot(ui, p, r, STORAGE, i, false);
    }
    let hy = gy + grid_h + 10.0;
    let active = p.items.slot();
    for i in 0..p.items.hotbar_size() {
        let r = Rect::new(gx + i as f32 * (SLOT + GAP), hy, SLOT, SLOT);
        slot(ui, p, r, HOTBAR, i, i == active);
    }
}

impl Play {
    /// A tap or click at `at` (pixels): whether the HUD took it.
    pub fn press(&mut self, at: (f32, f32)) -> bool {
        let hit = self
            .hud_hits
            .iter()
            .find(|(r, _)| r.contains(at))
            .map(|h| h.1);
        if !self.inventory_open {
            // Only the hotbar takes taps; the world gets the rest.
            if let Some(Hit::Slot(HOTBAR, i)) = hit {
                self.choose_slot(i);
                return true;
            }
            return false;
        }
        match hit {
            Some(Hit::Slot(sec, i)) => {
                // The inventory's own hotbar row is drawn after the bar
                // below it: both are the same slots.
                match self.picked.take() {
                    None if self.items.stack(sec, i).is_some() => self.picked = Some((sec, i)),
                    None => {}
                    Some(from) if from == (sec, i) => {}
                    Some(from) => self.move_stack(from, (sec, i)),
                }
            }
            Some(Hit::Close) | None => {
                self.inventory_open = false;
                self.picked = None;
            }
            Some(Hit::Panel) => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::items::{ItemType, Stack};

    fn play() -> Play {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut p = Play::new(tx, None, [0.0; 3]);
        p.items.types.insert(
            "Rock_Stone".into(),
            ItemType {
                icon: None,
                block: Some(3),
                max_stack: 100,
            },
        );
        let s = Stack {
            id: "Rock_Stone".into(),
            quantity: 12,
            durability: 0.0,
            max_durability: 0.0,
        };
        let mut u = crate::play::items::Section {
            capacity: 36,
            ..Default::default()
        };
        u.slots.insert(5, s);
        p.items.sections.insert(STORAGE, u);
        p
    }

    fn layout(p: &mut Play, size: (f32, f32)) {
        let mut ui: Ui<Hit> = Ui::new(size, true);
        hotbar(&mut ui, p);
        if p.inventory_open {
            inventory(&mut ui, p);
        }
        p.hud_hits = ui.finish().1;
    }

    fn centre(p: &Play, h: Hit) -> (f32, f32) {
        let r = p.hud_hits.iter().find(|x| x.1 == h).unwrap().0;
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    #[test]
    fn a_tap_on_the_hotbar_chooses_the_slot() {
        let mut p = play();
        let size = (2400.0, 1080.0);
        layout(&mut p, size);
        assert!(p.press(centre(&p, Hit::Slot(HOTBAR, 4))));
        assert_eq!(p.items.slot(), 4);
        // The world is not the HUD's.
        assert!(!p.press((1200.0, 300.0)));
    }

    #[test]
    fn the_inventory_moves_a_stack_to_the_hotbar() {
        let mut p = play();
        let size = (2400.0, 1080.0);
        p.inventory_open = true;
        layout(&mut p, size);
        let at = centre(&p, Hit::Slot(STORAGE, 5));
        assert!(p.press(at));
        assert_eq!(p.picked, Some((STORAGE, 5)));
        layout(&mut p, size);
        // The first hit for a hotbar slot is the inventory's own row.
        let to = centre(&p, Hit::Slot(HOTBAR, 2));
        assert!(p.press(to));
        assert_eq!(p.items.stack(HOTBAR, 2).map(|s| s.quantity), Some(12));
        assert!(p.items.stack(STORAGE, 5).is_none());
        // A tap off the panel closes it.
        layout(&mut p, size);
        assert!(p.press((5.0, 5.0)));
        assert!(!p.inventory_open);
    }

    #[test]
    fn every_hit_of_the_inventory_is_on_screen() {
        for size in [(2400.0, 1080.0), (1280.0, 720.0), (1080.0, 2160.0)] {
            let mut p = play();
            p.inventory_open = true;
            layout(&mut p, size);
            for (r, h) in &p.hud_hits {
                assert!(
                    r.x >= 0.0
                        && r.y >= 0.0
                        && r.x + r.w <= size.0 + 0.5
                        && r.y + r.h <= size.1 + 0.5,
                    "{size:?} {h:?} {r:?}"
                );
            }
        }
    }
}
