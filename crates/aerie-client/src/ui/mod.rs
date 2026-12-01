//! A small immediate-mode UI toolkit for the launcher screens.
//!
//! * Layout is in dp: a screen is as many dp wide as its pixels divided by
//!   [`Ui::scale`], which grows with the screen so a phone and a desktop
//!   window show the same screen at the same relative size.
//! * Text is TrueType (`font.rs`): glyphs are rasterised once per face and
//!   size into one atlas, rounded corners likewise, so a frame is a single
//!   textured draw.
//! * One function draws and hit-tests: every interactive widget gives the
//!   hit it stands for while it is drawn, and [`Ui::finish`] hands back the
//!   shapes and the hit rectangles of that same pass. A dry [`Ui`] lays out
//!   and records hits without touching the atlas (tests, no GPU).

pub mod art;
pub mod atlas;
pub mod font;
pub mod theme;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use atlas::{Atlas, Slot, WHITE_UV};
pub use font::Face;
use font::GlyphCache;
use theme::{Color, DARK, Launcher, radius, rgba, space};

use crate::gfx::UiVertex;

/// A rectangle. Drawing calls take dp; the hit rectangles of
/// [`Ui::finish`] are in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
}

/// What the cache of glyphs and corners lives in: one per process, shared by
/// every screen and by the renderer, which uploads it.
struct Res {
    atlas: Atlas,
    glyphs: GlyphCache,
    /// Corner masks by (radius, stroke) in pixels.
    corners: HashMap<(u32, u32), Slot>,
}

static RES: Mutex<Option<Res>> = Mutex::new(None);

fn res() -> MutexGuard<'static, Option<Res>> {
    let mut g = RES.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| Res {
        atlas: Atlas::new(),
        glyphs: GlyphCache::default(),
        corners: HashMap::new(),
    });
    g
}

/// Gives `f` the atlas version and its pixels (`atlas::SIZE` squared bytes);
/// the renderer uploads them when the version changed.
pub fn with_atlas<R>(f: impl FnOnce(u64, &[u8]) -> R) -> R {
    let g = res();
    let r = g.as_ref().unwrap();
    f(r.atlas.version, &r.atlas.px)
}

/// A piece of text: face, size (dp) and colour.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub face: Face,
    pub size: f32,
    pub color: Color,
}

impl Style {
    pub fn new(face: Face, size: f32, color: Color) -> Self {
        Self { face, size, color }
    }
}

/// How a button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// The one main action.
    Primary,
    Secondary,
}

/// The colours of the screens, from the palette.
pub struct Colors {
    pub plate: Color,
    pub plate_soft: Color,
    pub rule: Color,
    pub ink: Color,
    pub ink_soft: Color,
    pub muted: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub danger: Color,
    pub warn: Color,
}

pub fn colors() -> Colors {
    let p = &DARK;
    Colors {
        plate: rgba(p.plate, 1.0),
        plate_soft: rgba(p.plate_soft, 1.0),
        rule: rgba(p.rule, 1.0),
        ink: rgba(p.ink, 1.0),
        ink_soft: rgba(p.ink_soft, 1.0),
        muted: rgba(p.muted, 1.0),
        accent: rgba(p.accent, 1.0),
        on_accent: rgba(p.on_accent, 1.0),
        danger: rgba(p.danger, 1.0),
        warn: rgba(p.warn, 1.0),
    }
}

/// The colours of the launcher's screens in `t` (light or dark), for the
/// widgets that take theirs from [`Colors`] (fields, buttons, the popup).
pub fn launcher_colors(t: &Launcher) -> Colors {
    Colors {
        plate: rgba(t.track, 1.0),
        plate_soft: rgba(t.panel, 0.97),
        rule: rgba(t.rule, 1.0),
        ink: rgba(t.ink, 1.0),
        ink_soft: rgba(t.ink2, 1.0),
        muted: rgba(t.muted, 1.0),
        accent: rgba(t.accent, 1.0),
        on_accent: rgba(t.accent_ink, 1.0),
        danger: rgba(t.danger, 1.0),
        warn: rgba(t.warn, 1.0),
    }
}

/// dp to pixels for a screen of `size` pixels: the shorter side is about
/// 540 dp, never below 1 and never above 4, in steps of an eighth.
pub fn scale_for(size: (f32, f32)) -> f32 {
    let s = (size.0.min(size.1) / 540.0).clamp(1.0, 4.0);
    (s * 8.0).round() / 8.0
}

pub struct Ui<H> {
    dry: bool,
    size: (f32, f32),
    scale: f32,
    verts: Vec<UiVertex>,
    hits: Vec<(Rect, H)>,
    /// The part of the screen content may use, dp.
    safe: Rect,
    res: Option<MutexGuard<'static, Option<Res>>>,
    pub c: Colors,
}

impl<H> Ui<H> {
    /// A pass over a screen of `size` pixels. `dry` lays out and records
    /// hits but draws nothing.
    pub fn new(size: (f32, f32), dry: bool) -> Self {
        Self {
            dry,
            size,
            scale: scale_for(size),
            verts: Vec::new(),
            hits: Vec::new(),
            safe: Rect::new(0.0, 0.0, size.0 / scale_for(size), size.1 / scale_for(size)),
            res: if dry { None } else { Some(res()) },
            c: colors(),
        }
    }

    /// Keeps content clear of `insets` (left, top, right, bottom, pixels): the
    /// cutout, the bars, the keyboard. The backdrop still fills the window.
    pub fn set_insets(&mut self, insets: [f32; 4]) {
        let (w, h) = self.size_dp();
        let [l, t, r, b] = insets.map(|v| v / self.scale);
        self.safe = Rect::new(l, t, (w - l - r).max(1.0), (h - t - b).max(1.0));
    }

    /// The safe area, dp.
    pub fn safe(&self) -> Rect {
        self.safe
    }

    /// Lines of `s` no wider than `max_w` dp.
    pub fn wrap(&self, style: Style, max_w: f32, s: &str) -> Vec<String> {
        font::wrap(style.face, style.size * self.scale, s, max_w * self.scale)
    }

    /// Pixels per dp.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The screen in dp.
    pub fn size_dp(&self) -> (f32, f32) {
        (self.size.0 / self.scale, self.size.1 / self.scale)
    }

    /// The shapes to draw and the hit rectangles (pixels, later ones on top
    /// first), both from this pass.
    pub fn finish(mut self) -> (Vec<UiVertex>, Vec<(Rect, H)>) {
        self.hits.reverse();
        (self.verts, self.hits)
    }

    /// The centred column most screens put their content in: its left edge
    /// and width, dp.
    pub fn column(&self) -> (f32, f32) {
        let s = self.safe;
        let cw = (s.w - 2.0 * space::XL)
            .min(theme::COLUMN)
            .max(120.0)
            .min(s.w);
        (s.x + (s.w - cw) / 2.0, cw)
    }

    // ---- shapes ----

    fn px(&self, dp: f32) -> f32 {
        (dp * self.scale).round()
    }

    fn quad(&mut self, a: (f32, f32), b: (f32, f32), uv0: [f32; 2], uv1: [f32; 2], color: Color) {
        let ndc = |x: f32, y: f32, u: f32, v: f32| UiVertex {
            pos: [x / self.size.0 * 2.0 - 1.0, 1.0 - y / self.size.1 * 2.0],
            uv: [u, v],
            color,
        };
        let (p, q, r, s) = (
            ndc(a.0, a.1, uv0[0], uv0[1]),
            ndc(b.0, a.1, uv1[0], uv0[1]),
            ndc(b.0, b.1, uv1[0], uv1[1]),
            ndc(a.0, b.1, uv0[0], uv1[1]),
        );
        self.verts.extend([p, q, r, p, r, s]);
    }

    /// A picture quad in pixels, `uv0` and `uv1` its texture corners (the
    /// interface documents' sheet, `uidoc`).
    pub fn image_px(
        &mut self,
        a: (f32, f32),
        b: (f32, f32),
        uv0: [f32; 2],
        uv1: [f32; 2],
        color: Color,
    ) {
        if self.dry || color[3] <= 0.0 || b.0 <= a.0 || b.1 <= a.1 {
            return;
        }
        self.quad(a, b, uv0, uv1, color);
    }

    /// A pixel rectangle of one colour, in pixels.
    pub fn fill_px(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        self.flat(x, y, w, h, color);
    }

    /// A pixel rectangle of one colour.
    fn flat(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        if self.dry || w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        self.quad((x, y), (x + w, y + h), WHITE_UV, WHITE_UV, color);
    }

    fn px_rect(&self, r: Rect) -> (f32, f32, f32, f32) {
        let (x, y) = (self.px(r.x), self.px(r.y));
        (x, y, self.px(r.x + r.w) - x, self.px(r.y + r.h) - y)
    }

    pub fn fill(&mut self, r: Rect, color: Color) {
        let (x, y, w, h) = self.px_rect(r);
        self.flat(x, y, w, h, color);
    }

    /// A quarter-circle mask of radius `r` px (a ring of width `stroke`
    /// when it is not 0), arc centred at its bottom-right corner.
    fn corner(&mut self, r: u32, stroke: u32) -> Option<Slot> {
        for _ in 0..2 {
            let res = self.res.as_mut()?.as_mut()?;
            if let Some(s) = res.corners.get(&(r, stroke)) {
                return Some(*s);
            }
            if let Some(slot) = res.atlas.alloc(r, r) {
                let mut cov = vec![0u8; (r * r) as usize];
                let rf = r as f32;
                for j in 0..r {
                    for i in 0..r {
                        let d =
                            ((i as f32 + 0.5 - rf).powi(2) + (j as f32 + 0.5 - rf).powi(2)).sqrt();
                        let outer = (rf - d + 0.5).clamp(0.0, 1.0);
                        let v = if stroke == 0 {
                            outer
                        } else {
                            let inner = (rf - stroke as f32 - d + 0.5).clamp(0.0, 1.0);
                            (outer - inner).max(0.0)
                        };
                        cov[(j * r + i) as usize] = (v * 255.0).round() as u8;
                    }
                }
                res.atlas.put(slot, &cov);
                res.corners.insert((r, stroke), slot);
                return Some(slot);
            }
            // Full: start over (this frame's earlier pieces may glitch once).
            res.atlas.clear();
            res.glyphs.clear();
            res.corners.clear();
        }
        None
    }

    /// The four corners of a rounded shape, ring or solid.
    fn corners(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: f32, color: Color) {
        let Some(slot) = self.corner(r as u32, stroke as u32) else {
            return;
        };
        let (a, b) = slot.uv();
        // Top-left as stored; the others mirror the texture coordinates.
        self.quad((x, y), (x + r, y + r), a, b, color);
        self.quad((x + w, y), (x + w - r, y + r), a, b, color);
        self.quad((x, y + h), (x + r, y + h - r), a, b, color);
        self.quad((x + w, y + h), (x + w - r, y + h - r), a, b, color);
    }

    /// A picture from another texture the UI pass samples (the touch
    /// controls' sheet, `touch::art`): `a` and `b` are its texture
    /// coordinates as that module gives them, tinted by `color`.
    pub fn image(&mut self, r: Rect, a: [f32; 2], b: [f32; 2], color: Color) {
        let (x, y, w, h) = (
            r.x * self.scale,
            r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
        );
        if self.dry || w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        self.quad((x, y), (x + w, y + h), a, b, color);
    }

    /// A straight line from `a` to `b` (pixels), `width` pixels wide.
    pub fn line_px(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Color) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy);
        if self.dry || len < 0.01 || color[3] <= 0.0 {
            return;
        }
        // Half the width across the line, both ways.
        let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
        let v = |x: f32, y: f32| UiVertex {
            pos: [x / self.size.0 * 2.0 - 1.0, 1.0 - y / self.size.1 * 2.0],
            uv: WHITE_UV,
            color,
        };
        let (p, q, r, s) = (
            v(a.0 + nx, a.1 + ny),
            v(b.0 + nx, b.1 + ny),
            v(b.0 - nx, b.1 - ny),
            v(a.0 - nx, a.1 - ny),
        );
        self.verts.extend([p, q, r, p, r, s]);
    }

    /// A point in dp as the vertex of a shape of one colour.
    fn vert(&self, p: (f32, f32), color: Color) -> UiVertex {
        UiVertex {
            pos: [
                p.0 * self.scale / self.size.0 * 2.0 - 1.0,
                1.0 - p.1 * self.scale / self.size.1 * 2.0,
            ],
            uv: WHITE_UV,
            color,
        }
    }

    /// A triangle, its corners in dp, each with its own colour (the
    /// colours blend across it).
    pub fn tri_shaded(&mut self, p: [(f32, f32); 3], c: [Color; 3]) {
        if self.dry || c.iter().all(|c| c[3] <= 0.0) {
            return;
        }
        let v = [
            self.vert(p[0], c[0]),
            self.vert(p[1], c[1]),
            self.vert(p[2], c[2]),
        ];
        self.verts.extend(v);
    }

    /// A triangle of one colour, corners in dp.
    pub fn tri(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: Color) {
        self.tri_shaded([a, b, c], [color; 3]);
    }

    /// A polygon (dp) as a fan around its centre: right for shapes every
    /// edge of which the centre sees (convex ones, leaves, rocks).
    pub fn poly(&mut self, pts: &[(f32, f32)], color: Color) {
        if pts.len() < 3 {
            return;
        }
        let n = pts.len() as f32;
        let c = pts
            .iter()
            .fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
        for i in 0..pts.len() {
            self.tri(c, pts[i], pts[(i + 1) % pts.len()], color);
        }
    }

    /// The area under a ridge line (dp, left to right) down to `bottom`.
    pub fn ridge(&mut self, pts: &[(f32, f32)], bottom: f32, color: Color) {
        for w in pts.windows(2) {
            let (p, q) = (w[0], w[1]);
            self.tri(p, q, (q.0, bottom), color);
            self.tri(p, (q.0, bottom), (p.0, bottom), color);
        }
    }

    /// A straight stroke `width` dp wide from `a` to `b` (dp).
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Color) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 0.0 {
            return;
        }
        let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
        let (p, q) = ((a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny));
        let (r, s) = ((b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny));
        self.tri(p, q, r, color);
        self.tri(p, r, s, color);
    }

    /// A rectangle fading from `top` to `bottom` colour.
    pub fn vgradient(&mut self, r: Rect, top: Color, bottom: Color) {
        let (a, b) = ((r.x, r.y), (r.x + r.w, r.y));
        let (c, d) = ((r.x + r.w, r.y + r.h), (r.x, r.y + r.h));
        self.tri_shaded([a, b, c], [top, top, bottom]);
        self.tri_shaded([a, c, d], [top, bottom, bottom]);
    }

    /// An elliptic glow: `color` at the centre fading to nothing at the
    /// rim, radii in dp.
    pub fn glow(&mut self, c: (f32, f32), rx: f32, ry: f32, color: Color) {
        let rim = [color[0], color[1], color[2], 0.0];
        const N: usize = 48;
        let at = |i: usize| {
            let a = i as f32 / N as f32 * std::f32::consts::TAU;
            (c.0 + rx * a.cos(), c.1 + ry * a.sin())
        };
        for i in 0..N {
            self.tri_shaded([c, at(i), at(i + 1)], [color, rim, rim]);
        }
    }

    /// A filled circle, dp.
    pub fn disc(&mut self, c: (f32, f32), r: f32, color: Color) {
        self.rounded(Rect::new(c.0 - r, c.1 - r, 2.0 * r, 2.0 * r), r, color);
    }

    /// A filled rectangle with rounded corners (`radius` dp).
    pub fn rounded(&mut self, r: Rect, radius: f32, color: Color) {
        let (x, y, w, h) = self.px_rect(r);
        if self.dry || w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        let rad = self.px(radius).min((w.min(h) / 2.0).floor());
        if rad < 1.0 {
            return self.flat(x, y, w, h, color);
        }
        self.corners(x, y, w, h, rad, 0.0, color);
        self.flat(x + rad, y, w - 2.0 * rad, rad, color);
        self.flat(x + rad, y + h - rad, w - 2.0 * rad, rad, color);
        self.flat(x, y + rad, w, h - 2.0 * rad, color);
    }

    /// An outline `stroke` dp wide inside the rectangle.
    pub fn border(&mut self, r: Rect, radius: f32, stroke: f32, color: Color) {
        let (x, y, w, h) = self.px_rect(r);
        if self.dry || w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        let s = self.px(stroke).max(1.0);
        let rad = self.px(radius).min((w.min(h) / 2.0).floor());
        if rad < 1.0 {
            self.flat(x, y, w, s, color);
            self.flat(x, y + h - s, w, s, color);
            self.flat(x, y + s, s, h - 2.0 * s, color);
            self.flat(x + w - s, y + s, s, h - 2.0 * s, color);
            return;
        }
        let s = s.min(rad);
        self.corners(x, y, w, h, rad, s, color);
        self.flat(x + rad, y, w - 2.0 * rad, s, color);
        self.flat(x + rad, y + h - s, w - 2.0 * rad, s, color);
        self.flat(x, y + rad, s, h - 2.0 * rad, color);
        self.flat(x + w - s, y + rad, s, h - 2.0 * rad, color);
    }

    // ---- text ----

    /// Height of a line of `style` text, dp.
    pub fn line_h(&self, style: Style) -> f32 {
        (style.size * 1.35).round()
    }

    /// Width of `s` in dp.
    pub fn measure(&self, style: Style, s: &str) -> f32 {
        font::width(style.face, style.size * self.scale, s) / self.scale
    }

    /// One line with the top-left of its box at `(x, y)` dp. Returns the
    /// width, dp.
    pub fn text(&mut self, x: f32, y: f32, style: Style, s: &str) -> f32 {
        let px = style.size * self.scale;
        let total = font::width(style.face, px, s);
        if self.dry || style.color[3] <= 0.0 {
            return total / self.scale;
        }
        let (asc, desc) = font::metrics(style.face, px);
        let lh = self.px(self.line_h(style));
        let base = (self.px(y) + (lh - (asc + desc)) / 2.0 + asc).round();
        let mut pen = self.px(x);
        let chars: Vec<char> = s.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            let cached = {
                let Some(res) = self.res.as_mut().and_then(|r| r.as_mut()) else {
                    break;
                };
                match res.glyphs.get(&mut res.atlas, style.face, px, c) {
                    Ok(g) => g,
                    Err(()) => {
                        // Atlas full: start over; this glyph is skipped once.
                        res.atlas.clear();
                        res.glyphs.clear();
                        res.corners.clear();
                        None
                    }
                }
            };
            if let Some(g) = cached {
                let (a, b) = g.slot.uv();
                let gx = (pen + g.dx as f32).round();
                let gy = base + g.dy as f32;
                self.quad(
                    (gx, gy),
                    (gx + g.slot.w as f32, gy + g.slot.h as f32),
                    a,
                    b,
                    style.color,
                );
            }
            pen += font::advance(style.face, px, c, chars.get(i + 1).copied());
        }
        total / self.scale
    }

    pub fn text_centered(&mut self, cx: f32, y: f32, style: Style, s: &str) {
        let w = self.measure(style, s);
        self.text(cx - w / 2.0, y, style, s);
    }

    /// Wrapped lines centred on `cx`, none wider than `max_w` dp; returns the
    /// y below the last.
    pub fn paragraph(&mut self, cx: f32, mut y: f32, max_w: f32, style: Style, s: &str) -> f32 {
        let lines = font::wrap(style.face, style.size * self.scale, s, max_w * self.scale);
        for l in lines {
            self.text_centered(cx, y, style, &l);
            y += self.line_h(style);
        }
        y
    }

    // ---- widgets ----

    /// A rectangle that takes taps and gives `hit` back for them.
    pub fn hit(&mut self, r: Rect, hit: H) {
        let (x, y, w, h) = self.px_rect(r);
        self.hits.push((Rect::new(x, y, w, h), hit));
    }

    /// A rounded button with a centred label.
    pub fn button(&mut self, r: Rect, label: &str, look: Look, text_size: f32, hit: H) {
        let (fill, edge, ink) = match look {
            Look::Primary => (self.c.accent, None, self.c.on_accent),
            Look::Secondary => (self.c.plate, Some(self.c.rule), self.c.ink),
        };
        self.rounded(r, radius::CONTROL, fill);
        if let Some(e) = edge {
            self.border(r, radius::CONTROL, 1.0, e);
        }
        let style = Style::new(Face::SemiBold, text_size, ink);
        let ty = r.y + (r.h - self.line_h(style)) / 2.0;
        self.text_centered(r.x + r.w / 2.0, ty, style, label);
        self.hit(r, hit);
    }

    /// Text being edited, without a plate: one line at `(x, y)` no wider
    /// than `w` dp, the hint when it is empty, the caret after `cursor`
    /// characters when `caret`. The part around the cursor stays in view.
    #[allow(clippy::too_many_arguments)]
    pub fn editable(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        (style, text): (Style, &str),
        (hint_style, hint): (Style, &str),
        cursor: usize,
        caret: bool,
    ) {
        let room = w * self.scale;
        let px = style.size * self.scale;
        let caret_h = self.line_h(style) - 4.0;
        let caret_w = (style.size / 12.0).max(1.5);
        if text.is_empty() {
            // A hint too long keeps its start.
            let mut end = 0;
            for (i, c) in hint.char_indices() {
                if font::width(hint_style.face, px, &hint[..i + c.len_utf8()]) > room {
                    break;
                }
                end = i + c.len_utf8();
            }
            let shown = &hint[..end];
            self.text(x, y, hint_style, shown);
            if caret {
                self.fill(Rect::new(x, y + 2.0, caret_w, caret_h), style.color);
            }
            return;
        }
        let at = text
            .char_indices()
            .nth(cursor)
            .map_or(text.len(), |(i, _)| i);
        let (head, rest) = text.split_at(at);
        let head = font::tail(style.face, px, head, room);
        // As much of what follows the cursor as fits beside the head.
        let left = room - font::width(style.face, px, head);
        let mut tail_end = 0;
        for (i, c) in rest.char_indices() {
            if font::width(style.face, px, &rest[..i + c.len_utf8()]) > left {
                break;
            }
            tail_end = i + c.len_utf8();
        }
        let hw = self.text(x, y, style, head);
        self.text(x + hw, y, style, &rest[..tail_end]);
        if caret {
            self.fill(
                Rect::new(x + hw + 1.0, y + 2.0, caret_w, caret_h),
                style.color,
            );
        }
    }

    /// A progress bar, `frac` of the way.
    pub fn bar(&mut self, r: Rect, frac: f32) {
        self.rounded(r, radius::PILL, self.c.plate);
        let w = (r.w * frac.clamp(0.0, 1.0)).max(0.0);
        // A fill narrower than its own height would lose its roundness.
        if w > 0.0 {
            self.rounded(
                Rect::new(r.x, r.y, w.max(r.h), r.h),
                radius::PILL,
                self.c.accent,
            );
        }
    }

    /// Replaces the colours this pass gives widgets.
    pub fn set_colors(&mut self, c: Colors) {
        self.c = c;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_follows_the_screen_and_stays_in_bounds() {
        assert_eq!(scale_for((640.0, 360.0)), 1.0);
        assert_eq!(scale_for((1280.0, 720.0)), 1.375);
        assert_eq!(scale_for((1920.0, 1080.0)), 2.0);
        assert_eq!(scale_for((2400.0, 1080.0)), 2.0);
        assert_eq!(scale_for((7680.0, 4320.0)), 4.0);
    }

    #[test]
    fn a_dry_pass_records_hits_and_draws_nothing() {
        let mut ui: Ui<u8> = Ui::new((1920.0, 1080.0), true);
        ui.button(
            Rect::new(10.0, 10.0, 100.0, 48.0),
            "Join",
            Look::Primary,
            17.0,
            7,
        );
        ui.button(
            Rect::new(10.0, 10.0, 50.0, 48.0),
            "Over",
            Look::Secondary,
            17.0,
            9,
        );
        let (v, hits) = ui.finish();
        assert!(v.is_empty());
        // dp to pixels; the later one answers first where they overlap.
        assert_eq!(hits[1].0, Rect::new(20.0, 20.0, 200.0, 96.0));
        assert_eq!(hits[0].1, 9);
    }

    #[test]
    fn a_pass_draws_text_and_rounded_shapes() {
        let mut ui: Ui<()> = Ui::new((1280.0, 720.0), false);
        ui.rounded(Rect::new(10.0, 10.0, 200.0, 60.0), 12.0, [1.0; 4]);
        let solid = ui.verts.len();
        // Four corners and three bars.
        assert_eq!(solid, 7 * 6);
        ui.border(Rect::new(10.0, 10.0, 200.0, 60.0), 12.0, 1.0, [1.0; 4]);
        assert_eq!(ui.verts.len(), solid + 8 * 6);
        let s = Style::new(Face::Regular, 16.0, [1.0; 4]);
        let w = ui.text(0.0, 0.0, s, "Hello");
        assert_eq!(ui.verts.len(), solid + 8 * 6 + 5 * 6);
        assert!((w - ui.measure(s, "Hello")).abs() < 1e-3);
        // Every vertex is on screen.
        assert!(
            ui.verts
                .iter()
                .all(|v| v.pos[0].abs() <= 1.0 && v.pos[1].abs() <= 1.0)
        );
    }
}
