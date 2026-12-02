//! Lays out and draws interface controls the way the documents describe
//! them: `LayoutMode` (stacks from the top, left, right or bottom, centred
//! ones, or free placement by anchors), `Anchor` (sizes and margins),
//! `Padding`, `FlexWeight`, `Visible`; backgrounds of a colour or a picture
//! stretched in nine parts; labels with their style; buttons in their
//! default or hovered look. Units are the documents' own: pixels of a
//! 1920x1080 screen, scaled to the window.

use super::eval::{Node, Val};
use super::{Library, Pic};
use crate::ui::font::{self, Face};
use crate::ui::{Style, Ui};

/// A box in screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bx {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Bx {
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.1 >= self.y && p.0 < self.x + self.w && p.1 < self.y + self.h
    }
}

/// The scale of the documents' units on a screen of `size` pixels.
pub fn scale_for(size: (f32, f32)) -> f32 {
    (size.0 / 1920.0).min(size.1 / 1080.0).max(0.35)
}

#[derive(Clone, Copy, Default, Debug)]
struct Anchor {
    left: Option<f32>,
    right: Option<f32>,
    top: Option<f32>,
    bottom: Option<f32>,
    width: Option<f32>,
    height: Option<f32>,
    min_w: Option<f32>,
    max_w: Option<f32>,
}

fn anchor_of(v: Option<&Val>) -> Anchor {
    let mut a = Anchor::default();
    let Some(Val::Tuple(f)) = v else { return a };
    for (k, v) in f {
        let Some(n) = v.num().map(|n| n as f32) else {
            continue;
        };
        match k.as_str() {
            "Left" => a.left = Some(n),
            "Right" => a.right = Some(n),
            "Top" => a.top = Some(n),
            "Bottom" => a.bottom = Some(n),
            "Width" => a.width = Some(n),
            "Height" => a.height = Some(n),
            "MinWidth" => a.min_w = Some(n),
            "MaxWidth" => a.max_w = Some(n),
            "Horizontal" => (a.left, a.right) = (Some(n), Some(n)),
            "Vertical" => (a.top, a.bottom) = (Some(n), Some(n)),
            "Full" => {
                (a.left, a.right, a.top, a.bottom) = (Some(n), Some(n), Some(n), Some(n));
            }
            _ => {}
        }
    }
    a
}

/// Left, top, right, bottom.
fn padding_of(v: Option<&Val>) -> [f32; 4] {
    let mut p = [0.0; 4];
    let Some(Val::Tuple(f)) = v else { return p };
    for (k, v) in f {
        let Some(n) = v.num().map(|n| n as f32) else {
            continue;
        };
        match k.as_str() {
            "Full" => p = [n; 4],
            "Horizontal" => (p[0], p[2]) = (n, n),
            "Vertical" => (p[1], p[3]) = (n, n),
            "Left" => p[0] = n,
            "Top" => p[1] = n,
            "Right" => p[2] = n,
            "Bottom" => p[3] = n,
            _ => {}
        }
    }
    p
}

fn visible(n: &Node) -> bool {
    n.get("Visible").and_then(Val::truthy) != Some(false)
}

fn mode(n: &Node) -> &str {
    n.get("LayoutMode").and_then(Val::word).unwrap_or("Full")
}

fn flex(n: &Node) -> f32 {
    n.get("FlexWeight").and_then(Val::num).unwrap_or(0.0) as f32
}

fn is_column(m: &str) -> bool {
    matches!(m, "Top" | "Bottom" | "Middle" | "TopScrolling")
}

fn is_row(m: &str) -> bool {
    matches!(
        m,
        "Left" | "Right" | "Center" | "LeftWrap" | "LeftCenterWrap"
    )
}

fn is_text(kind: &str) -> bool {
    matches!(kind, "Label" | "TextButton" | "HotkeyLabel" | "TimerLabel")
}

/// How a label's text looks.
#[derive(Clone, Copy, Debug)]
struct TextLook {
    size: f32,
    color: [f32; 4],
    bold: bool,
    upper: bool,
    /// -1 start, 0 centre, 1 end.
    h: i8,
    v: i8,
    wrap: bool,
}

fn align(v: Option<&Val>) -> Option<i8> {
    match v.and_then(Val::word)? {
        "Start" | "Left" | "Top" => Some(-1),
        "Center" => Some(0),
        "End" | "Right" | "Bottom" => Some(1),
        _ => None,
    }
}

fn look_of(style: Option<&Val>, base: TextLook) -> TextLook {
    let mut t = base;
    let Some(s) = style else { return t };
    if let Some(n) = s.fnum("FontSize") {
        t.size = n as f32;
    }
    if let Some(Val::Color(c)) = s.field("TextColor") {
        t.color = *c;
    }
    if let Some(b) = s.field("RenderBold").and_then(Val::truthy) {
        t.bold = b;
    }
    if let Some(b) = s.field("RenderUppercase").and_then(Val::truthy) {
        t.upper = b;
    }
    if let Some(b) = s.field("Wrap").and_then(Val::truthy) {
        t.wrap = b;
    }
    if let Some(a) = align(s.field("HorizontalAlignment")).or(align(s.field("Alignment"))) {
        t.h = a;
    }
    if let Some(a) = align(s.field("VerticalAlignment")) {
        t.v = a;
    }
    t
}

const PLAIN: TextLook = TextLook {
    size: 16.0,
    color: [1.0, 1.0, 1.0, 1.0],
    bold: false,
    upper: false,
    h: -1,
    v: -1,
    wrap: false,
};

/// A button's look in a state (`Default`, `Hovered`, `Pressed`), falling
/// back to `Default`.
fn state<'a>(n: &'a Node, st: &str) -> Option<&'a Val> {
    let s = n.get("Style")?;
    s.field(st).or_else(|| s.field("Default"))
}

fn text_look(n: &Node, hovered: bool) -> TextLook {
    match n.kind.as_str() {
        "TextButton" => {
            let st = state(n, if hovered { "Hovered" } else { "Default" });
            let base = TextLook { v: 0, ..PLAIN };
            look_of(st.and_then(|s| s.field("LabelStyle")), base)
        }
        _ => look_of(n.get("Style"), PLAIN),
    }
}

/// A label's text as shown: markup tags (`<color is="#be1717">`, `<b>`)
/// taken out, each character with the colour a tag gives it.
fn runs_of(lib: &Library, n: &Node, look: &TextLook) -> (String, Vec<Option<u32>>) {
    let t = match n.get("Text") {
        Some(Val::Str(s)) => s.clone(),
        Some(Val::Text(k)) => lib.text(k, &[]),
        _ => String::new(),
    };
    let t = if look.upper { t.to_uppercase() } else { t };
    if !t.contains('<') {
        let n = t.chars().count();
        return (t, vec![None; n]);
    }
    let translate = |k: &str| lib.has_text(k).then(|| lib.text(k, &[]));
    let runs = aerie_game::markup::parse(&t, &translate, &|_| None);
    let mut plain = String::new();
    let mut colors = Vec::new();
    for r in runs {
        colors.extend(std::iter::repeat_n(r.style.color, r.text.chars().count()));
        plain.push_str(&r.text);
    }
    (plain, colors)
}

fn text_of(lib: &Library, n: &Node, look: &TextLook) -> String {
    runs_of(lib, n, look).0
}

fn face(look: &TextLook) -> Face {
    if look.bold {
        Face::SemiBold
    } else {
        Face::Regular
    }
}

fn line_h(size: f32) -> f32 {
    (size * 1.3).round()
}

/// The lines of a label's text for a width (units).
fn lines(lib: &Library, n: &Node, look: &TextLook, max_w: f32) -> Vec<String> {
    let t = text_of(lib, n, look);
    if t.is_empty() {
        return Vec::new();
    }
    if look.wrap && max_w > 0.0 {
        font::wrap(face(look), look.size, &t, max_w)
    } else {
        t.split('\n').map(str::to_owned).collect()
    }
}

/// The size a control would take, in units, given `avail` width.
fn measure(lib: &Library, n: &Node, avail: f32) -> (f32, f32) {
    let a = anchor_of(n.get("Anchor"));
    let p = padding_of(n.get("Padding"));
    let outer = a
        .width
        .unwrap_or(avail - a.left.unwrap_or(0.0) - a.right.unwrap_or(0.0));
    let inner = outer - p[0] - p[2];
    let (mut cw, mut ch) = (0.0f32, 0.0f32);
    if is_text(&n.kind) {
        let look = text_look(n, false);
        let ls = lines(lib, n, &look, inner);
        for l in &ls {
            cw = cw.max(font::width(face(&look), look.size, l));
        }
        ch = ls.len() as f32 * line_h(look.size);
    }
    let m = mode(n);
    for c in n.children.iter().filter(|c| visible(c)) {
        let ca = anchor_of(c.get("Anchor"));
        let (w, h) = measure(lib, c, inner);
        let w = w + ca.left.unwrap_or(0.0).max(0.0) + ca.right.unwrap_or(0.0).max(0.0);
        let h = h + ca.top.unwrap_or(0.0).max(0.0) + ca.bottom.unwrap_or(0.0).max(0.0);
        if is_column(m) {
            cw = cw.max(w);
            ch += h;
        } else if is_row(m) {
            cw += w;
            ch = ch.max(h);
        } else {
            cw = cw.max(w);
            ch = ch.max(h);
        }
    }
    let mut w = a.width.unwrap_or(cw + p[0] + p[2]);
    let h = a.height.unwrap_or(ch + p[1] + p[3]);
    if let Some(min) = a.min_w {
        w = w.max(min);
    }
    if let Some(max) = a.max_w {
        w = w.min(max);
    }
    (w, h)
}

/// A drawn page: the shapes, and where each control that takes a click is.
pub struct Drawn {
    pub hits: Vec<(Bx, Vec<usize>)>,
    /// Where each control with an id was drawn (pixels).
    pub boxes: Vec<(Bx, String)>,
}

/// What an item slot (`ItemSlot`, its `Section` and `Index`) shows.
#[derive(Clone, Debug, Default)]
pub struct SlotView {
    /// The icon's path from the top of the assets.
    pub icon: Option<String>,
    /// The item's name, when there is no icon.
    pub name: Option<String>,
    pub quantity: i32,
    /// The active or picked slot: drawn in gold.
    pub lit: bool,
    /// Durability left, 0..1, when worn.
    pub wear: Option<f32>,
}

/// An item slot at `p` (pixels): the game's slot picture, the item's icon,
/// how many, its wear, a gold edge when lit, a number in the corner. `s` is
/// pixels per interface unit (a slot is 73 units across).
pub fn draw_slot<H>(
    lib: &Library,
    ui: &mut Ui<H>,
    p: Bx,
    v: &SlotView,
    s: f32,
    label: Option<&str>,
    hovered: bool,
) {
    let us = ui.scale();
    match lib.picture("/Common/UI/ItemQualities/Slots/SlotDefault.png") {
        Some(pic) => patch_px(ui, &pic, p, [8.0 * s; 4], [8.0; 4], [1.0; 4]),
        None => ui.fill_px(p.x, p.y, p.w, p.h, [0.02, 0.03, 0.05, 0.8]),
    }
    if hovered {
        ui.fill_px(p.x, p.y, p.w, p.h, [1.0, 1.0, 1.0, 0.06]);
    }
    if let Some(l) = label {
        let st = Style::new(
            Face::SemiBold,
            12.0 * s / us,
            crate::ui::theme::rgba(0x96a9be, 1.0),
        );
        ui.text((p.x + 5.0 * s) / us, (p.y + 3.0 * s) / us, st, l);
    }
    let icon = v
        .icon
        .as_deref()
        .and_then(|i| lib.picture(&format!("/{i}")));
    if let Some(pic) = icon {
        let side = p.w.min(p.h) * 0.74;
        let (w, h) = if pic.w >= pic.h {
            (side, side * pic.h / pic.w)
        } else {
            (side * pic.w / pic.h, side)
        };
        let (x, y) = (p.x + (p.w - w) / 2.0, p.y + (p.h - h) / 2.0);
        ui.image_px((x, y), (x + w, y + h), pic.a, pic.b, [1.0; 4]);
    } else if let Some(name) = &v.name {
        let st = Style::new(Face::Regular, 11.0 * s / us, [0.85, 0.85, 0.85, 1.0]);
        let short: String = name.chars().take(8).collect();
        ui.text((p.x + 5.0 * s) / us, (p.y + p.h * 0.4) / us, st, &short);
    }
    if let Some(f) = v.wear {
        let (x, y, w) = (p.x + p.w * 0.12, p.y + p.h * 0.86, p.w * 0.76);
        ui.fill_px(x, y, w, 3.0 * s, [0.0, 0.0, 0.0, 0.7]);
        ui.fill_px(x, y, w * f, 3.0 * s, [1.0 - f, 0.3 + 0.5 * f, 0.1, 1.0]);
    }
    if v.quantity > 1 {
        let size = 17.0 * s;
        let t = v.quantity.to_string();
        let tw = font::width(Face::SemiBold, size, &t);
        let (x, y) = (p.x + p.w - tw - 5.0 * s, p.y + p.h - size * 1.35);
        let sh = Style::new(Face::SemiBold, size / us, [0.0, 0.0, 0.0, 0.85]);
        ui.text((x + 1.5) / us, (y + 1.5) / us, sh, &t);
        let st = Style::new(Face::SemiBold, size / us, [1.0; 4]);
        ui.text(x / us, y / us, st, &t);
    }
    if v.lit {
        let t = (2.5 * s).max(1.5);
        let gold = crate::ui::theme::rgba(0xe8a93b, 1.0);
        ui.fill_px(p.x, p.y, p.w, t, gold);
        ui.fill_px(p.x, p.y + p.h - t, p.w, t, gold);
        ui.fill_px(p.x, p.y, t, p.h, gold);
        ui.fill_px(p.x + p.w - t, p.y, t, p.h, gold);
    }
}

/// A picture in nine parts at `p` (pixels): `border` the screen sizes of
/// its borders (left, top, right, bottom), `tex` the same borders in the
/// picture's units; the corners keep their size, the rest stretches.
pub fn patch_px<H>(
    ui: &mut Ui<H>,
    pic: &Pic,
    p: Bx,
    border: [f32; 4],
    tex: [f32; 4],
    tint: [f32; 4],
) {
    if p.w <= 0.0 || p.h <= 0.0 {
        return;
    }
    let bx = |v: f32| v.min(p.w / 2.0);
    let by = |v: f32| v.min(p.h / 2.0);
    let xs = [
        p.x,
        p.x + bx(border[0]),
        p.x + p.w - bx(border[2]),
        p.x + p.w,
    ];
    let ys = [
        p.y,
        p.y + by(border[1]),
        p.y + p.h - by(border[3]),
        p.y + p.h,
    ];
    let du = (pic.b[0] - pic.a[0]) / pic.w;
    let dv = (pic.b[1] - pic.a[1]) / pic.h;
    let us = [
        pic.a[0],
        pic.a[0] + tex[0] * du,
        pic.b[0] - tex[2] * du,
        pic.b[0],
    ];
    let vs = [
        pic.a[1],
        pic.a[1] + tex[1] * dv,
        pic.b[1] - tex[3] * dv,
        pic.b[1],
    ];
    for j in 0..3 {
        for i in 0..3 {
            ui.image_px(
                (xs[i], ys[j]),
                (xs[i + 1], ys[j + 1]),
                [us[i], vs[j]],
                [us[i + 1], vs[j + 1]],
                tint,
            );
        }
    }
}

/// Where the items come from: section and slot to what to show.
pub type Items<'a> = &'a dyn Fn(i32, i32) -> SlotView;

struct Pass<'a, H> {
    lib: &'a Library,
    items: Items<'a>,
    ui: &'a mut Ui<H>,
    s: f32,
    cursor: Option<(f32, f32)>,
    hits: Vec<(Bx, Vec<usize>)>,
    boxes: Vec<(Bx, String)>,
}

/// Draws `roots` over the whole screen of `size` pixels.
pub fn draw<H>(
    lib: &Library,
    ui: &mut Ui<H>,
    roots: &[crate::uidoc::eval::Node],
    size: (f32, f32),
    cursor: Option<(f32, f32)>,
    items: Items,
) -> Drawn {
    draw_at(lib, ui, roots, size, cursor, items, scale_for(size))
}

/// The scale that makes what `roots` hold (their children's sizes) fill
/// a screen of `size` pixels, for touch screens, where the desktop's scale
/// leaves it too small to read.
pub fn fit_scale(lib: &Library, roots: &[Node], size: (f32, f32)) -> f32 {
    let (mut w, mut h) = (0.0f32, 0.0f32);
    for r in roots.iter().filter(|r| visible(r)) {
        for c in r.children.iter().filter(|c| visible(c)) {
            let (cw, ch) = measure(lib, c, 1920.0);
            let a = anchor_of(c.get("Anchor"));
            // Bars along the screen's edges do not count.
            if a.width.is_none() && a.height.is_some_and(|h| h < 60.0) {
                continue;
            }
            w = w.max(cw);
            h = h.max(ch);
        }
    }
    if w <= 0.0 || h <= 0.0 {
        return scale_for(size);
    }
    (size.0 / (w + 60.0))
        .min(size.1 / (h + 60.0))
        .max(scale_for(size))
}

/// [`draw`] at `s` pixels per unit.
pub fn draw_at<H>(
    lib: &Library,
    ui: &mut Ui<H>,
    roots: &[crate::uidoc::eval::Node],
    size: (f32, f32),
    cursor: Option<(f32, f32)>,
    items: Items,
    s: f32,
) -> Drawn {
    let mut p = Pass {
        lib,
        items,
        ui,
        s,
        cursor,
        hits: Vec::new(),
        boxes: Vec::new(),
    };
    let screen = Bx {
        x: 0.0,
        y: 0.0,
        w: size.0 / s,
        h: size.1 / s,
    };
    let mut path = Vec::new();
    for (i, r) in roots.iter().enumerate() {
        if !visible(r) {
            continue;
        }
        path.push(i);
        let b = place_free(lib, r, screen, false);
        p.node(r, b, &mut path);
        path.pop();
    }
    Drawn {
        hits: p.hits,
        boxes: p.boxes,
    }
}

/// Where a child goes in `inner` by its anchors alone (`Full`), or centred
/// at its own size (`centred`, `CenterMiddle`).
fn place_free(lib: &Library, c: &Node, inner: Bx, centred: bool) -> Bx {
    let a = anchor_of(c.get("Anchor"));
    let natural = if centred || a.width.is_none() || a.height.is_none() {
        Some(measure(lib, c, inner.w))
    } else {
        None
    };
    let axis =
        |start: f32, len: f32, lo: Option<f32>, hi: Option<f32>, size: Option<f32>, nat: f32| {
            match size.or(if centred { Some(nat) } else { None }) {
                Some(sz) => match (lo, hi) {
                    (Some(l), _) => (start + l, sz),
                    (None, Some(h)) => (start + len - h - sz, sz),
                    (None, None) => (start + (len - sz) / 2.0, sz),
                },
                None => {
                    let (l, h) = (lo.unwrap_or(0.0), hi.unwrap_or(0.0));
                    (start + l, len - l - h)
                }
            }
        };
    let nat = natural.unwrap_or((0.0, 0.0));
    let (x, w) = axis(inner.x, inner.w, a.left, a.right, a.width, nat.0);
    let (y, h) = axis(inner.y, inner.h, a.top, a.bottom, a.height, nat.1);
    Bx { x, y, w, h }
}

impl<H> Pass<'_, H> {
    fn px(&self, b: Bx) -> Bx {
        Bx {
            x: b.x * self.s,
            y: b.y * self.s,
            w: b.w * self.s,
            h: b.h * self.s,
        }
    }

    fn node(&mut self, n: &Node, b: Bx, path: &mut Vec<usize>) {
        let pb = self.px(b);
        let hovered = self.cursor.is_some_and(|c| pb.contains(c));
        if let Some(id) = &n.id {
            self.boxes.push((pb, id.clone()));
        }
        // The look: a button's state, else its own background.
        let bg = match n.kind.as_str() {
            "TextButton" | "Button" | "TabButton" => {
                let st = state(n, if hovered { "Hovered" } else { "Default" });
                st.and_then(|s| s.field("Background")).cloned()
            }
            _ => None,
        };
        if let Some(v) = n.get("Background") {
            self.background(v, b);
        }
        if let Some(v) = bg {
            self.background(&v, b);
        }
        if matches!(
            n.kind.as_str(),
            "TextButton" | "Button" | "TabButton" | "ItemSlot"
        ) {
            self.hits.push((pb, path.clone()));
        }
        if n.kind == "ItemSlot" {
            self.item_slot(n, b, hovered);
        }
        let p = padding_of(n.get("Padding"));
        let inner = Bx {
            x: b.x + p[0],
            y: b.y + p[1],
            w: (b.w - p[0] - p[2]).max(0.0),
            h: (b.h - p[1] - p[3]).max(0.0),
        };
        if is_text(&n.kind) {
            self.text(n, inner, hovered);
        }
        self.children(n, inner, path);
    }

    fn children(&mut self, n: &Node, inner: Bx, path: &mut Vec<usize>) {
        let m = mode(n).to_owned();
        let kids: Vec<(usize, &Node)> = n
            .children
            .iter()
            .enumerate()
            .filter(|(_, c)| visible(c))
            .collect();
        if is_column(&m) || is_row(&m) {
            let col = is_column(&m);
            // Main-axis sizes (with margins), the flexible ones' weights.
            let mut sizes = Vec::new();
            let (mut fixed, mut weights) = (0.0, 0.0);
            for (_, c) in &kids {
                let a = anchor_of(c.get("Anchor"));
                let (before, after, size) = if col {
                    (a.top.unwrap_or(0.0), a.bottom.unwrap_or(0.0), a.height)
                } else {
                    (a.left.unwrap_or(0.0), a.right.unwrap_or(0.0), a.width)
                };
                let f = flex(c);
                let main = match size {
                    Some(s) => s,
                    None if f > 0.0 => 0.0,
                    None => {
                        let (w, h) = measure(self.lib, c, inner.w);
                        if col { h } else { w }
                    }
                };
                if size.is_none() && f > 0.0 {
                    weights += f;
                }
                fixed += main + before + after;
                sizes.push((before, main, after, if size.is_none() { f } else { 0.0 }));
            }
            let len = if col { inner.h } else { inner.w };
            let free = (len - fixed).max(0.0);
            let mut pos = match m.as_str() {
                "Bottom" | "Right" if weights == 0.0 => free,
                "Middle" | "Center" | "LeftCenterWrap" if weights == 0.0 => free / 2.0,
                _ => 0.0,
            };
            let centred_cross = matches!(m.as_str(), "Middle" | "Center" | "LeftCenterWrap");
            for ((i, c), (before, main, after, f)) in kids.iter().zip(sizes) {
                let main = if f > 0.0 { free * f / weights } else { main };
                pos += before;
                let a = anchor_of(c.get("Anchor"));
                let (cross_start, cross_len) = if col {
                    (inner.x, inner.w)
                } else {
                    (inner.y, inner.h)
                };
                let (lo, hi, size) = if col {
                    (a.left, a.right, a.width)
                } else {
                    (a.top, a.bottom, a.height)
                };
                let size = size.or_else(|| {
                    centred_cross.then(|| {
                        let (w, h) = measure(self.lib, c, inner.w);
                        if col { w } else { h }
                    })
                });
                let (cs, cl) = match size {
                    Some(sz) => match (lo, hi) {
                        (Some(l), _) => (cross_start + l, sz),
                        // Only a bottom offset: against the bottom, centred row or not
                        // (the respawn page's button sits 40 above its panel's foot).
                        (None, Some(h)) => (cross_start + cross_len - h - sz, sz),
                        _ if centred_cross => (cross_start + (cross_len - sz) / 2.0, sz),
                        _ => (cross_start, sz),
                    },
                    None => {
                        let (l, h) = (lo.unwrap_or(0.0), hi.unwrap_or(0.0));
                        (cross_start + l, cross_len - l - h)
                    }
                };
                let b = if col {
                    Bx {
                        x: cs,
                        y: inner.y + pos,
                        w: cl,
                        h: main,
                    }
                } else {
                    Bx {
                        x: inner.x + pos,
                        y: cs,
                        w: main,
                        h: cl,
                    }
                };
                pos += main + after;
                path.push(*i);
                self.node(c, b, path);
                path.pop();
            }
        } else {
            let centred = matches!(m.as_str(), "CenterMiddle" | "MiddleCenter");
            for (i, c) in kids {
                let b = place_free(self.lib, c, inner, centred);
                path.push(i);
                self.node(c, b, path);
                path.pop();
            }
        }
    }

    /// An item slot: the slot picture, the item's icon, how many, its wear.
    fn item_slot(&mut self, n: &Node, b: Bx, hovered: bool) {
        let num = |k: &str| n.get(k).and_then(Val::num).unwrap_or(0.0) as i32;
        let v = (self.items)(num("Section"), num("Index"));
        let label = match n.get("Label") {
            Some(Val::Str(t)) => Some(t.clone()),
            _ => None,
        };
        let pb = self.px(b);
        draw_slot(self.lib, self.ui, pb, &v, self.s, label.as_deref(), hovered);
    }

    fn text(&mut self, n: &Node, inner: Bx, hovered: bool) {
        let look = text_look(n, hovered);
        let ls = lines(self.lib, n, &look, inner.w);
        if ls.is_empty() {
            return;
        }
        let lh = line_h(look.size);
        let total = ls.len() as f32 * lh;
        let y0 = match look.v {
            -1 => inner.y,
            0 => inner.y + (inner.h - total) / 2.0,
            _ => inner.y + inner.h - total,
        };
        let us = self.ui.scale();
        let size_dp = look.size * self.s / us;
        // Where each line starts in the whole text, for its colours.
        let (plain, colors) = runs_of(self.lib, n, &look);
        let chars: Vec<char> = plain.chars().collect();
        let mut at = 0usize;
        for (i, l) in ls.iter().enumerate() {
            let w = font::width(face(&look), look.size, l);
            let x = match look.h {
                -1 => inner.x,
                0 => inner.x + (inner.w - w) / 2.0,
                _ => inner.x + inner.w - w,
            };
            let y = y0 + i as f32 * lh;
            // The toolkit's line box is 1.35 of the size; ours 1.3, centred.
            let dy = (lh - look.size * 1.35) / 2.0;
            let lc: Vec<char> = l.chars().collect();
            let start = (at..chars.len())
                .find(|&k| chars[k..].starts_with(&lc))
                .unwrap_or(at);
            at = start + lc.len();
            // The line in pieces of one colour each.
            let mut px = x;
            let mut k = 0;
            while k < lc.len() {
                let c = colors.get(start + k).copied().flatten();
                let mut e = k + 1;
                while e < lc.len() && colors.get(start + e).copied().flatten() == c {
                    e += 1;
                }
                let piece: String = lc[k..e].iter().collect();
                let color = c.map_or(look.color, |v| {
                    let ch = |sh: u32| ((v >> sh) & 255) as f32 / 255.0;
                    [ch(16), ch(8), ch(0), look.color[3]]
                });
                let st = Style::new(face(&look), size_dp, color);
                self.ui
                    .text(px * self.s / us, (y + dy) * self.s / us, st, &piece);
                px += font::width(face(&look), look.size, &piece);
                k = e;
            }
        }
    }

    /// A background: a colour, a picture's path, or a tuple of a picture
    /// (its nine-part borders, a tint) or a colour, maybe at its own anchor.
    fn background(&mut self, v: &Val, b: Bx) {
        match v {
            Val::Color(c) => {
                let p = self.px(b);
                self.ui.fill_px(p.x, p.y, p.w, p.h, *c);
            }
            Val::Str(path) => {
                if let Some(pic) = self.lib.picture(path) {
                    self.patch(&pic, b, [0.0; 4], [1.0; 4]);
                }
            }
            Val::Tuple(_) => {
                let b = match v.field("Anchor") {
                    Some(a @ Val::Tuple(_)) => {
                        let n = Node {
                            kind: "Group".into(),
                            id: None,
                            props: vec![("Anchor".into(), a.clone())],
                            children: Vec::new(),
                        };
                        place_free(self.lib, &n, b, false)
                    }
                    _ => b,
                };
                let tint = match v.field("Color") {
                    Some(Val::Color(c)) => Some(*c),
                    _ => None,
                };
                match v.field("TexturePath") {
                    Some(Val::Str(path)) => {
                        let Some(pic) = self.lib.picture(path) else {
                            return;
                        };
                        let all = v.fnum("Border").map(|n| n as f32);
                        let hb = v
                            .fnum("HorizontalBorder")
                            .map(|n| n as f32)
                            .or(all)
                            .unwrap_or(0.0);
                        let vb = v
                            .fnum("VerticalBorder")
                            .map(|n| n as f32)
                            .or(all)
                            .unwrap_or(0.0);
                        self.patch(&pic, b, [hb, vb, hb, vb], tint.unwrap_or([1.0; 4]));
                    }
                    _ => {
                        if let Some(c) = tint {
                            let p = self.px(b);
                            self.ui.fill_px(p.x, p.y, p.w, p.h, c);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// A picture in nine parts over `b` (units), borders in units.
    fn patch(&mut self, pic: &Pic, b: Bx, border: [f32; 4], tint: [f32; 4]) {
        let p = self.px(b);
        let screen = border.map(|v| v * self.s);
        patch_px(self.ui, pic, p, screen, border, tint);
    }
}
