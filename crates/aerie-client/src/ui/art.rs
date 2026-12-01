//! The launcher's drawings: the mountain scene behind every screen, the
//! player on the rock, the Aerie mark and the rail's icons. Shapes are
//! given in the coordinates of the design they come from and placed with a
//! [`Fit`].

use super::theme::{Color, Launcher, rgba};
use super::{Rect, Ui};

/// Design coordinates to dp: a uniform scale and an offset.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub k: f32,
    pub x: f32,
    pub y: f32,
}

impl Fit {
    /// A `w` by `h` drawing covering a `size` dp screen, centred, cut where
    /// it overflows (an SVG's "slice").
    pub fn cover(w: f32, h: f32, size: (f32, f32)) -> Self {
        let k = (size.0 / w).max(size.1 / h);
        Self {
            k,
            x: (size.0 - w * k) / 2.0,
            y: (size.1 - h * k) / 2.0,
        }
    }

    pub fn p(&self, p: (f32, f32)) -> (f32, f32) {
        (self.x + p.0 * self.k, self.y + p.1 * self.k)
    }

    fn all(&self, pts: &[(f32, f32)]) -> Vec<(f32, f32)> {
        pts.iter().map(|&p| self.p(p)).collect()
    }
}

/// Which drawing of the scene: the wide one for a phone held sideways or
/// the taller one for a desktop window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Phone,
    Desk,
}

/// One drawing of the scene, in its own coordinates.
struct Drawing {
    size: (f32, f32),
    /// Where the middle sky colour and the low one sit, 0 at the top.
    stops: (f32, f32),
    /// The sun's glow: centre and radii as fractions of the size.
    sun: (f32, f32, f32),
    far: &'static [(f32, f32)],
    snow: &'static [(f32, f32)],
    mid: &'static [(f32, f32)],
    near: &'static [(f32, f32)],
    birds: [&'static [(f32, f32)]; 2],
    rock: &'static [(f32, f32)],
    rock_top: &'static [(f32, f32)],
    /// The twigs of the nest: where they meet and where each ends.
    nest: ((f32, f32), [(f32, f32); 3], f32),
    /// The player: top-left and height.
    figure: (f32, f32, f32),
    stars: &'static [(f32, f32, f32)],
}

const PHONE: Drawing = Drawing {
    size: (915.0, 412.0),
    stops: (0.55, 1.0),
    sun: (0.66, 0.74, 0.42),
    far: &[
        (80.0, 300.0),
        (170.0, 222.0),
        (230.0, 252.0),
        (320.0, 168.0),
        (400.0, 236.0),
        (460.0, 204.0),
        (540.0, 266.0),
        (620.0, 190.0),
        (700.0, 136.0),
        (780.0, 210.0),
        (850.0, 178.0),
        (915.0, 220.0),
    ],
    snow: &[
        (700.0, 136.0),
        (712.0, 152.0),
        (704.0, 160.0),
        (694.0, 150.0),
    ],
    mid: &[
        (80.0, 344.0),
        (200.0, 280.0),
        (290.0, 306.0),
        (390.0, 244.0),
        (470.0, 296.0),
        (560.0, 276.0),
        (650.0, 318.0),
        (760.0, 258.0),
        (850.0, 296.0),
        (915.0, 280.0),
    ],
    near: &[
        (80.0, 368.0),
        (180.0, 334.0),
        (270.0, 362.0),
        (370.0, 326.0),
        (470.0, 366.0),
        (560.0, 352.0),
        (660.0, 384.0),
        (770.0, 350.0),
        (860.0, 372.0),
        (915.0, 356.0),
    ],
    birds: [
        &[
            (612.0, 86.0),
            (626.0, 81.0),
            (620.0, 88.0),
            (640.0, 86.0),
            (625.0, 92.0),
        ],
        &[
            (650.0, 66.0),
            (660.0, 62.0),
            (656.0, 67.0),
            (670.0, 66.0),
            (659.0, 70.0),
        ],
    ],
    rock: &[
        (108.0, 262.0),
        (150.0, 240.0),
        (230.0, 232.0),
        (300.0, 238.0),
        (332.0, 252.0),
        (300.0, 276.0),
        (250.0, 306.0),
        (200.0, 296.0),
        (150.0, 300.0),
        (120.0, 284.0),
    ],
    rock_top: &[
        (150.0, 240.0),
        (230.0, 232.0),
        (300.0, 238.0),
        (332.0, 252.0),
        (270.0, 256.0),
        (200.0, 250.0),
    ],
    nest: (
        (236.0, 252.0),
        [(228.0, 242.0), (240.0, 240.0), (248.0, 244.0)],
        2.0,
    ),
    figure: (186.0, 134.0, 116.0),
    stars: &[
        (140.0, 40.0, 1.2),
        (260.0, 88.0, 1.0),
        (380.0, 30.0, 1.4),
        (470.0, 110.0, 1.0),
        (560.0, 52.0, 1.2),
        (700.0, 96.0, 1.0),
        (610.0, 140.0, 0.9),
        (330.0, 150.0, 0.9),
        (820.0, 128.0, 1.1),
    ],
};

const DESK: Drawing = Drawing {
    size: (1440.0, 900.0),
    stops: (0.32, 0.55),
    sun: (0.64, 0.5, 0.35),
    far: &[
        (84.0, 420.0),
        (230.0, 300.0),
        (330.0, 350.0),
        (470.0, 230.0),
        (600.0, 330.0),
        (700.0, 290.0),
        (820.0, 380.0),
        (950.0, 260.0),
        (1080.0, 170.0),
        (1190.0, 280.0),
        (1300.0, 230.0),
        (1440.0, 320.0),
    ],
    snow: &[
        (1080.0, 170.0),
        (1098.0, 192.0),
        (1086.0, 204.0),
        (1070.0, 190.0),
    ],
    mid: &[
        (84.0, 480.0),
        (260.0, 390.0),
        (400.0, 430.0),
        (560.0, 340.0),
        (690.0, 410.0),
        (840.0, 380.0),
        (980.0, 450.0),
        (1150.0, 370.0),
        (1300.0, 420.0),
        (1440.0, 390.0),
    ],
    near: &[
        (84.0, 540.0),
        (240.0, 480.0),
        (380.0, 520.0),
        (540.0, 470.0),
        (700.0, 530.0),
        (860.0, 505.0),
        (1010.0, 560.0),
        (1180.0, 500.0),
        (1330.0, 540.0),
        (1440.0, 515.0),
    ],
    birds: [
        &[
            (960.0, 120.0),
            (980.0, 113.0),
            (972.0, 123.0),
            (1000.0, 120.0),
            (979.0, 129.0),
        ],
        &[
            (1010.0, 92.0),
            (1024.0, 87.0),
            (1018.0, 94.0),
            (1038.0, 92.0),
            (1023.0, 98.0),
        ],
    ],
    rock: &[
        (200.0, 418.0),
        (262.0, 386.0),
        (380.0, 374.0),
        (480.0, 382.0),
        (528.0, 402.0),
        (482.0, 436.0),
        (410.0, 476.0),
        (340.0, 462.0),
        (270.0, 468.0),
        (226.0, 448.0),
    ],
    rock_top: &[
        (262.0, 386.0),
        (380.0, 374.0),
        (480.0, 382.0),
        (528.0, 402.0),
        (436.0, 408.0),
        (330.0, 398.0),
    ],
    nest: (
        (392.0, 400.0),
        [(381.0, 386.0), (398.0, 383.0), (409.0, 389.0)],
        2.5,
    ),
    figure: (318.0, 222.0, 172.0),
    stars: &[
        (220.0, 80.0, 1.6),
        (400.0, 170.0, 1.3),
        (590.0, 60.0, 1.8),
        (730.0, 210.0, 1.3),
        (870.0, 100.0, 1.6),
        (1100.0, 60.0, 1.3),
        (960.0, 250.0, 1.2),
        (520.0, 280.0, 1.2),
        (1290.0, 140.0, 1.4),
    ],
};

fn c(hex: u32) -> Color {
    rgba(hex, 1.0)
}

/// The scene over the whole screen; with `figure`, the player stands on
/// the rock. Returns how the drawing was placed.
pub fn scene<H>(ui: &mut Ui<H>, t: &Launcher, shape: Shape, figure: bool) -> Fit {
    let d = match shape {
        Shape::Phone => &PHONE,
        Shape::Desk => &DESK,
    };
    let s = &t.scene;
    let (w, h) = ui.size_dp();
    let fit = Fit::cover(d.size.0, d.size.1, (w, h));
    // The sky: three colours top to bottom, and the low sun's glow.
    let y = |f: f32| fit.y + d.size.1 * fit.k * f;
    ui.fill(Rect::new(0.0, 0.0, w, y(0.0).max(0.0)), c(s.sky1));
    ui.vgradient(
        Rect::new(0.0, y(0.0), w, y(d.stops.0) - y(0.0)),
        c(s.sky1),
        c(s.sky2),
    );
    ui.vgradient(
        Rect::new(0.0, y(d.stops.0), w, y(d.stops.1) - y(d.stops.0)),
        c(s.sky2),
        c(s.sky3),
    );
    ui.fill(Rect::new(0.0, y(d.stops.1), w, h - y(d.stops.1)), c(s.sky3));
    let (sx, sy, sr) = d.sun;
    ui.glow(
        fit.p((d.size.0 * sx, d.size.1 * sy)),
        d.size.0 * sr * fit.k,
        d.size.1 * sr * fit.k,
        c(s.sun),
    );
    if s.stars > 0.0 {
        for &(x, y, r) in d.stars {
            ui.disc(fit.p((x, y)), r * fit.k, rgba(0xffffff, s.stars));
        }
    }
    // The ranges, far to near, down past the bottom of the screen.
    let bottom = h.max(fit.y + d.size.1 * fit.k);
    // The ranges start behind the rail; on a wider screen they reach its edge.
    let reach = |pts: &[(f32, f32)]| {
        let mut v = fit.all(pts);
        if let Some(first) = v.first_mut() {
            first.0 = first.0.min(0.0);
        }
        if let Some(last) = v.last_mut() {
            last.0 = last.0.max(w);
        }
        v
    };
    ui.ridge(&reach(d.far), bottom, c(s.far));
    ui.poly(&fit.all(d.snow), rgba(s.sky2, 0.8));
    ui.ridge(&reach(d.mid), bottom, c(s.mid));
    ui.ridge(&reach(d.near), bottom, c(s.near));
    for b in d.birds {
        ui.poly(&fit.all(b), rgba(s.ground, 0.7));
    }
    // The rock and the nest on it.
    ui.poly(&fit.all(d.rock), c(s.rock));
    ui.poly(&fit.all(d.rock_top), c(s.rock_top));
    let (root, ends, stroke) = d.nest;
    for e in ends {
        ui.line(
            fit.p(root),
            fit.p(e),
            stroke * fit.k,
            rgba(t.amber_deep, 0.8),
        );
    }
    if figure {
        let (x, y, fh) = d.figure;
        let p = fit.p((x, y));
        player(ui, p.0, p.1, fh * fit.k, t);
    }
    fit
}

/// The player, a blocky figure `h` dp tall with its top-left at `(x, y)`.
pub fn player<H>(ui: &mut Ui<H>, x: f32, y: f32, h: f32, t: &Launcher) {
    // Drawn on a 60 by 120 grid.
    let k = h / 120.0;
    let shirt = c(t.accent);
    let skin = c(t.amber);
    let mut part = |px: f32, py: f32, pw: f32, ph: f32, color: Color| {
        ui.rounded(
            Rect::new(x + px * k, y + py * k, pw * k, ph * k),
            2.0 * k,
            color,
        );
    };
    part(18.0, 0.0, 24.0, 24.0, skin);
    part(18.0, 0.0, 24.0, 7.0, c(t.amber_deep));
    part(22.0, 12.0, 4.0, 4.0, c(0x16324f));
    part(34.0, 12.0, 4.0, 4.0, c(0x16324f));
    part(16.0, 26.0, 28.0, 40.0, shirt);
    part(4.0, 26.0, 10.0, 36.0, skin);
    part(46.0, 26.0, 10.0, 36.0, skin);
    part(4.0, 26.0, 10.0, 14.0, shirt);
    part(46.0, 26.0, 10.0, 14.0, shirt);
    part(16.0, 68.0, 13.0, 50.0, c(t.scene.ground));
    part(31.0, 68.0, 13.0, 50.0, c(t.scene.ground));
}

/// A point on a cubic curve.
fn bezier(p: [(f32, f32); 4], t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * p[0].0 + b * p[1].0 + c * p[2].0 + d * p[3].0,
        a * p[0].1 + b * p[1].1 + c * p[2].1 + d * p[3].1,
    )
}

/// The Aerie mark, `size` dp square at `(x, y)`: a feather (`leaf`) and its
/// quill (`stem`).
pub fn mark<H>(ui: &mut Ui<H>, x: f32, y: f32, size: f32, leaf: Color, stem: Color) {
    // Drawn on a 512 grid.
    let k = size / 512.0;
    let at = |p: (f32, f32)| (x + p.0 * k, y + p.1 * k);
    let halves = [
        [
            (372.0, 120.0),
            (440.0, 222.0),
            (344.0, 344.0),
            (196.0, 362.0),
        ],
        [
            (196.0, 362.0),
            (178.0, 262.0),
            (252.0, 150.0),
            (372.0, 120.0),
        ],
    ];
    let mut pts = Vec::new();
    for h in halves {
        for i in 0..12 {
            pts.push(at(bezier(h, i as f32 / 12.0)));
        }
    }
    ui.poly(&pts, leaf);
    let (a, b) = (at((150.0, 406.0)), at((356.0, 146.0)));
    ui.line(a, b, 22.0 * k, stem);
    ui.disc(a, 11.0 * k, stem);
    ui.disc(b, 11.0 * k, stem);
}

/// The rail's icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Servers,
    Profiles,
    Mods,
    Settings,
}

/// `icon`, `size` dp square at `(x, y)`, its lines `stroke` (of a 10 grid)
/// wide.
pub fn icon<H>(ui: &mut Ui<H>, icon: Icon, x: f32, y: f32, size: f32, stroke: f32, color: Color) {
    let k = size / 10.0;
    let at = |p: (f32, f32)| (x + p.0 * k, y + p.1 * k);
    let sw = stroke * k;
    let path = |ui: &mut Ui<H>, pts: &[(f32, f32)], closed: bool| {
        let n = pts.len();
        for i in 0..if closed { n } else { n - 1 } {
            let (a, b) = (at(pts[i]), at(pts[(i + 1) % n]));
            ui.line(a, b, sw, color);
            ui.disc(b, sw / 2.0, color);
        }
        if !closed {
            ui.disc(at(pts[0]), sw / 2.0, color);
        }
    };
    let rect = |ui: &mut Ui<H>, rx: f32, ry: f32, rw: f32, rh: f32, r: f32| {
        ui.border(
            Rect::new(
                x + rx * k - sw / 2.0,
                y + ry * k - sw / 2.0,
                rw * k + sw,
                rh * k + sw,
            ),
            r * k + sw / 2.0,
            sw,
            color,
        );
    };
    match icon {
        Icon::Play => {
            ui.tri(at((2.5, 1.5)), at((8.5, 5.0)), at((2.5, 8.5)), color);
        }
        Icon::Servers => {
            rect(ui, 1.0, 1.6, 8.0, 2.6, 0.6);
            rect(ui, 1.0, 5.8, 8.0, 2.6, 0.6);
        }
        Icon::Profiles => {
            rect(ui, 3.4, 1.0, 3.2, 3.2, 0.0);
            path(ui, &[(1.6, 9.0), (2.6, 5.6), (7.4, 5.6), (8.4, 9.0)], false);
        }
        Icon::Mods => {
            path(
                ui,
                &[
                    (5.0, 1.0),
                    (9.0, 3.0),
                    (9.0, 7.0),
                    (5.0, 9.0),
                    (1.0, 7.0),
                    (1.0, 3.0),
                ],
                true,
            );
        }
        Icon::Settings => {
            rect(ui, 3.0, 3.0, 4.0, 4.0, 2.0);
            for (a, b) in [
                ((5.0, 0.8), (5.0, 2.4)),
                ((5.0, 7.6), (5.0, 9.2)),
                ((0.8, 5.0), (2.4, 5.0)),
                ((7.6, 5.0), (9.2, 5.0)),
                ((2.0, 2.0), (3.1, 3.1)),
                ((6.9, 6.9), (8.0, 8.0)),
                ((8.0, 2.0), (6.9, 3.1)),
                ((3.1, 6.9), (2.0, 8.0)),
            ] {
                ui.line(at(a), at(b), sw, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cover_fit_fills_the_screen_and_keeps_the_middle() {
        let f = Fit::cover(915.0, 412.0, (1200.0, 540.0));
        assert!((f.k - 540.0 / 412.0).abs() < 1e-3);
        // Wider than the drawing: the width fills, the top and bottom are cut.
        let wide = Fit::cover(915.0, 412.0, (2000.0, 540.0));
        assert!(wide.x.abs() < 1e-3 && wide.y < 0.0);
        let mid = wide.p((457.5, 206.0));
        assert!((mid.0 - 1000.0).abs() < 1e-3 && (mid.1 - 270.0).abs() < 1e-3);
    }

    #[test]
    fn the_scene_draws_on_screen() {
        for (shape, size) in [
            (Shape::Phone, (2400.0, 1080.0)),
            (Shape::Desk, (1440.0, 900.0)),
        ] {
            let mut ui: Ui<()> = Ui::new(size, false);
            scene(&mut ui, &super::super::theme::LIGHT, shape, true);
            let (v, _) = ui.finish();
            assert!(v.len() > 300, "{shape:?}: {}", v.len());
        }
    }
}
