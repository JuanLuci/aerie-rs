//! The home, after the Aerie launcher design: the mountain scene with the
//! player on the rock, the navigation rail on the left edge, and the
//! destination card with Join on its right end. A phone held sideways gets
//! the recent destinations above the card; a desktop window gets them as a
//! list under it.
//!
//! What the client cannot back yet is left out (profiles, news, ping and
//! player counts) or shown dimmed and inert (the rail's other tabs).

use std::time::SystemTime;

use super::{DEFAULT_PORT, Dest, Hit, Menu, ago, with_port};
use crate::ui::art::{self, Icon, Shape};
use crate::ui::theme::{Color, Launcher, rgba};
use crate::ui::{Face, Rect, Style, Ui};

/// Sizes of the home in dp: the design's, times `u`.
pub struct Metrics {
    /// dp per unit of the design.
    pub u: f32,
    /// The rail's width.
    pub rail: f32,
    /// From the screen's edge (or the rail's) to the first content.
    pub gutter: f32,
    /// The big panels' corners.
    pub radius: f32,
    tab: (f32, f32),
    tab_font: f32,
    icon: f32,
    avatar: f32,
    avatar_font: f32,
    rail_pad: f32,
    brand_top: f32,
    mark: f32,
    brand_font: f32,
    /// From the right edge, from the top, height, text size, side padding.
    news: (f32, f32, f32, f32, f32),
    card: CardSizes,
}

/// The destination card.
struct CardSizes {
    /// From the rail, from the right edge; its height.
    left: f32,
    right: f32,
    h: f32,
    join_w: f32,
    pad: f32,
    kick: f32,
    name: f32,
    facts: f32,
    join: f32,
    sub: f32,
    play: f32,
}

impl Metrics {
    pub fn for_screen<H>(ui: &Ui<H>, shape: Shape) -> Self {
        let safe = ui.safe();
        let (_, h) = ui.size_dp();
        match shape {
            Shape::Phone => {
                let u = (h / 412.0).min(safe.w / 640.0).clamp(0.7, 1.6);
                Self {
                    u,
                    rail: 76.0 * u,
                    gutter: 20.0 * u,
                    radius: 22.0 * u,
                    tab: (60.0 * u, 52.0 * u),
                    tab_font: 11.0 * u,
                    icon: 18.0 * u,
                    avatar: 40.0 * u,
                    avatar_font: 16.0 * u,
                    rail_pad: 14.0 * u,
                    brand_top: 18.0 * u,
                    mark: 22.0 * u,
                    brand_font: 17.0 * u,
                    news: (16.0 * u, 16.0 * u, 34.0 * u, 12.5 * u, 14.0 * u),
                    card: CardSizes {
                        left: 288.0 * u,
                        right: 16.0 * u,
                        h: 122.0 * u,
                        join_w: 168.0 * u,
                        pad: 24.0 * u,
                        kick: 10.5 * u,
                        name: 36.0 * u,
                        facts: 13.0 * u,
                        join: 26.0 * u,
                        sub: 11.0 * u,
                        play: 18.0 * u,
                    },
                }
            }
            Shape::Desk => {
                let (w, _) = ui.size_dp();
                let u = (h / 900.0).min(w / 1440.0).clamp(0.5, 1.2);
                Self {
                    u,
                    rail: 84.0 * u,
                    gutter: 28.0 * u,
                    radius: 22.0 * u,
                    tab: (64.0 * u, 56.0 * u),
                    tab_font: 11.5 * u,
                    icon: 20.0 * u,
                    avatar: 44.0 * u,
                    avatar_font: 18.0 * u,
                    rail_pad: 16.0 * u,
                    brand_top: 26.0 * u,
                    mark: 26.0 * u,
                    brand_font: 21.0 * u,
                    news: (24.0 * u, 22.0 * u, 36.0 * u, 13.0 * u, 16.0 * u),
                    card: CardSizes {
                        left: 556.0 * u,
                        right: 24.0 * u,
                        h: 150.0 * u,
                        join_w: 240.0 * u,
                        pad: 32.0 * u,
                        kick: 11.0 * u,
                        name: 46.0 * u,
                        facts: 14.0 * u,
                        join: 32.0 * u,
                        sub: 12.0 * u,
                        play: 22.0 * u,
                    },
                }
            }
        }
    }
}

fn hex(c: u32) -> Color {
    rgba(c, 1.0)
}

fn glass(t: &Launcher) -> Color {
    rgba(t.glass.0, t.glass.1)
}

fn edge(t: &Launcher) -> Color {
    rgba(t.line.0, t.line.1)
}

/// `c` at `a` of its opacity.
fn fade(c: Color, a: f32) -> Color {
    [c[0], c[1], c[2], c[3] * a]
}

/// `s` cut to `w` dp, with an ellipsis when it was cut.
fn clip<H>(ui: &Ui<H>, st: Style, w: f32, s: &str) -> String {
    if ui.measure(st, s) <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    for c in s.chars() {
        out.push(c);
        if ui.measure(st, &format!("{out}…")) > w {
            out.pop();
            break;
        }
    }
    format!("{}…", out.trim_end())
}

/// Wrapped to `w` dp, at most `max` lines (the last cut short when more).
fn wrap_max<H>(ui: &Ui<H>, st: Style, w: f32, s: &str, max: usize) -> Vec<String> {
    let mut lines = ui.wrap(st, w, s);
    if lines.len() > max {
        let rest = lines[max - 1..].join(" ");
        lines.truncate(max - 1);
        lines.push(clip(ui, st, w, &rest));
    }
    lines
}

/// Where the mark and the name go, with their left edge at `x`.
pub fn brand_rect<H>(ui: &Ui<H>, m: &Metrics, x: f32) -> Rect {
    let st = Style::new(Face::SemiBold, m.brand_font, [0.0; 4]);
    let w = m.mark + 8.0 * m.u + ui.measure(st, "Aerie");
    Rect::new(x, ui.safe().y + m.brand_top, w, m.mark)
}

/// The Aerie mark and name, straight on the sky.
pub fn brand<H>(ui: &mut Ui<H>, t: &Launcher, m: &Metrics, r: Rect) {
    let on = hex(t.scene.on_scene);
    art::mark(ui, r.x, r.y, m.mark, hex(t.accent), on);
    let st = Style::new(Face::SemiBold, m.brand_font, on);
    ui.text(
        r.x + m.mark + 8.0 * m.u,
        r.y + (r.h - ui.line_h(st)) / 2.0,
        st,
        "Aerie",
    );
}

/// The news line in the top right corner, wrapped when long.
pub fn news<H>(ui: &mut Ui<H>, t: &Launcher, m: &Metrics, text: &str) {
    let safe = ui.safe();
    let (right, top, h, font, pad) = m.news;
    let st = Style::new(Face::Regular, font, hex(t.ink));
    let dot = 7.0 * m.u;
    let max = (safe.w * 0.45).max(160.0);
    let lines = wrap_max(ui, st, max - 2.0 * pad - dot - 8.0 * m.u, text, 3);
    let tw = lines.iter().map(|l| ui.measure(st, l)).fold(0.0, f32::max);
    let lh = ui.line_h(st);
    let bh = h.max(lines.len() as f32 * lh + (h - lh));
    let bw = tw + 2.0 * pad + dot + 8.0 * m.u;
    let r = Rect::new(safe.x + safe.w - right - bw, safe.y + top, bw, bh);
    let rad = if lines.len() > 1 {
        12.0 * m.u
    } else {
        bh / 2.0
    };
    ui.rounded(r, rad, glass(t));
    ui.border(r, rad, 1.0, edge(t));
    let mut y = r.y + (bh - lines.len() as f32 * lh) / 2.0;
    ui.disc(
        (r.x + pad + dot / 2.0, y + lh / 2.0),
        dot / 2.0,
        hex(t.amber),
    );
    for l in &lines {
        ui.text(r.x + pad + dot + 8.0 * m.u, y, st, l);
        y += lh;
    }
}

/// What the card shows for the destination picked.
struct Card {
    kick: String,
    /// Errors and states come in their own colour.
    facts: (String, Color),
    join: &'static str,
    ready: bool,
    hit: Hit,
}

impl Menu {
    /// The address without its port: the name the destination goes by.
    fn host_part(&self) -> Option<&str> {
        let a = self.address.trim();
        if a.is_empty() {
            return None;
        }
        // `name:port` and `[v6]:port` lose the port; a bare v6 stays whole.
        Some(match a.rfind(':') {
            Some(i) if a.starts_with('[') && a[..i].ends_with(']') => &a[..i],
            Some(i) if !a[..i].contains(':') => &a[..i],
            _ => a,
        })
    }

    /// When the address on the card was last joined.
    fn last_played(&self) -> Option<String> {
        let (addr, when) = self.last.as_ref()?;
        (addr == self.address.trim()).then(|| ago(*when, SystemTime::now()))
    }

    fn card_for(&self, t: &Launcher, compact: bool) -> Card {
        let error = self
            .error
            .as_ref()
            .filter(|_| compact)
            .map(|e| (e.clone(), hex(t.danger)));
        match self.dest {
            Dest::Server => {
                let how = if self.touch {
                    "Tap the address to change it."
                } else {
                    "Type the address and press Enter."
                };
                Card {
                    kick: match self.last_played() {
                        Some(ago) => format!("Last played {ago}"),
                        None => "Server address".into(),
                    },
                    facts: error.unwrap_or_else(|| {
                        (
                            format!("{how} Without a port, {DEFAULT_PORT} is used."),
                            hex(t.ink2),
                        )
                    }),
                    join: "Join",
                    ready: !self.address.trim().is_empty(),
                    hit: Hit::Join,
                }
            }
            Dest::Local => {
                let facts = match &self.hosting {
                    Some(h) => (h.clone(), hex(t.ink)),
                    None => (
                        format!(
                            "A world hosted here. Others on the same network join it at this device's address (port {DEFAULT_PORT})."
                        ),
                        hex(t.ink2),
                    ),
                };
                Card {
                    kick: "On this device".into(),
                    facts: error.unwrap_or(facts),
                    join: if self.hosting.is_some() {
                        "Starting"
                    } else {
                        "Join"
                    },
                    ready: self.hosting.is_none(),
                    hit: Hit::Host,
                }
            }
            Dest::Official => Card {
                kick: "Official client (beta)".into(),
                facts: error.unwrap_or_else(|| match &self.official {
                    Some(s) => (s.clone(), hex(t.ink)),
                    None => (
                        "Hytale's own client, run on this device. The first start downloads its macOS build (about 2 GB).".into(),
                        hex(t.ink2),
                    ),
                }),
                join: if self.official.is_some() { "Starting" } else { "Play" },
                ready: self.official.is_none(),
                hit: Hit::Official,
            },
        }
    }

    /// The home: the scene, the rail, the card and the destinations.
    pub(super) fn home(&mut self, ui: &mut Ui<Hit>, t: &Launcher, shape: Shape, m: &Metrics) {
        art::scene(ui, t, shape, true);
        let safe = ui.safe();
        self.rail(ui, t, m);
        let left = safe.x + m.rail;
        let right = safe.x + safe.w;
        let logo = brand_rect(ui, m, left + m.gutter);
        // Too little room beside the scene (upright): the card takes the width.
        let narrow =
            right - m.card.right - (left + m.card.left) < 2.0 * (m.card.join_w + 2.0 * m.card.pad);
        let card_x = if narrow {
            left + m.gutter
        } else {
            left + m.card.left
        };
        let card_w = right - m.card.right - card_x;
        let u = m.u;
        match shape {
            Shape::Phone => {
                // Bottom up: the card, the recent strip, an error over them.
                let bottom = safe.y + safe.h;
                let card = Rect::new(card_x, bottom - 20.0 * u - m.card.h, card_w, m.card.h);
                let strip_y = card.y - 12.0 * u - 36.0 * u;
                let roomy = strip_y > logo.y + logo.h + 8.0 * u;
                let mut top = card.y;
                if roomy {
                    self.recent(ui, t, m, card_x, strip_y, card_w);
                    top = strip_y;
                }
                let boxed = self.error.is_some()
                    && roomy
                    && self.error_box(ui, t, m, card_x, card_w, logo.y + logo.h, top);
                self.card(ui, t, m, card, !boxed);
                if logo.y + logo.h + 8.0 * u <= card.y {
                    brand(ui, t, m, logo);
                }
            }
            Shape::Desk => {
                brand(ui, t, m, logo);
                let card = Rect::new(card_x, safe.y + 296.0 * u, card_w, m.card.h);
                let boxed = self.error.is_some()
                    && self.error_box(ui, t, m, card_x, card_w, logo.y + logo.h, card.y);
                self.card(ui, t, m, card, !boxed);
                let list_x = left + m.gutter;
                let list = Rect::new(
                    list_x,
                    card.y + card.h + 54.0 * u,
                    right - m.card.right - list_x,
                    0.0,
                );
                if list.y + 200.0 * u < safe.y + safe.h {
                    self.list(ui, t, m, list);
                }
            }
        }
    }

    /// The rail down the left edge: the account on top, the tabs, Settings
    /// at the foot. Only Play is built; the others are dimmed and take no
    /// taps.
    fn rail(&self, ui: &mut Ui<Hit>, t: &Launcher, m: &Metrics) {
        let safe = ui.safe();
        let (_, h) = ui.size_dp();
        let w = safe.x + m.rail;
        ui.fill(Rect::new(0.0, 0.0, w, h), glass(t));
        ui.fill(
            Rect::new(w - 1.0 / ui.scale(), 0.0, 1.0 / ui.scale(), h),
            edge(t),
        );
        let cx = safe.x + m.rail / 2.0;
        let gap = 6.0 * m.u;
        let mut y = safe.y + m.rail_pad;
        if let Some(name) = &self.user {
            let a = Rect::new(cx - m.avatar / 2.0, y, m.avatar, m.avatar);
            ui.rounded(a, 12.0 * m.u, hex(t.amber));
            let st = Style::new(Face::SemiBold, m.avatar_font, hex(t.amber_ink));
            let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
            ui.text_centered(cx, a.y + (a.h - ui.line_h(st)) / 2.0, st, &initial);
        }
        y += m.avatar + gap;
        let tabs = [
            (Icon::Play, "Play"),
            (Icon::Servers, "Servers"),
            (Icon::Profiles, "Profiles"),
            (Icon::Mods, "Mods"),
        ];
        let (tw, th) = m.tab;
        let foot = safe.y + safe.h - m.rail_pad - th;
        let group = tabs.len() as f32 * th + (tabs.len() - 1) as f32 * gap;
        let free = foot - gap - y - group;
        let tab = |ui: &mut Ui<Hit>, y: f32, icon: Icon, label: &str, on: bool| {
            let r = Rect::new(cx - tw / 2.0, y, tw, th);
            let ink = if on {
                ui.rounded(r, 14.0 * m.u, hex(t.accent));
                hex(t.accent_ink)
            } else {
                // Not built yet.
                fade(hex(t.ink2), 0.45)
            };
            let st = Style::new(Face::Regular, m.tab_font, ink);
            let lh = ui.line_h(st);
            let iy = y + (th - m.icon - 3.0 * m.u - lh) / 2.0;
            art::icon(ui, icon, cx - m.icon / 2.0, iy, m.icon, 1.0, ink);
            ui.text_centered(cx, iy + m.icon + 3.0 * m.u, st, label);
        };
        if free >= 0.0 {
            let mut ty = y + free / 2.0;
            for (i, (icon, label)) in tabs.into_iter().enumerate() {
                tab(ui, ty, icon, label, i == 0);
                ty += th + gap;
            }
            tab(ui, foot, Icon::Settings, "Settings", false);
        } else if y + th <= safe.y + safe.h {
            // Short (the keyboard is up): only where the person is.
            tab(ui, y, Icon::Play, "Play", true);
        }
    }

    /// The destination card: where Join goes and what to know about it,
    /// Join on its right end. `with_error` puts an error in its line.
    fn card(&self, ui: &mut Ui<Hit>, t: &Launcher, m: &Metrics, r: Rect, with_error: bool) {
        let s = &m.card;
        let u = m.u;
        let c = self.card_for(t, with_error);
        ui.rounded(r, m.radius, glass(t));
        ui.border(r, m.radius, 1.0, edge(t));
        // Join, square on its left side.
        let join_w = s.join_w.min(r.w * 0.38);
        let j = Rect::new(r.x + r.w - join_w, r.y, join_w, r.h);
        let (fill, ink) = if c.ready {
            (hex(t.accent), hex(t.accent_ink))
        } else {
            (hex(t.track), fade(hex(t.ink2), 0.8))
        };
        ui.rounded(j, m.radius, fill);
        ui.fill(Rect::new(j.x, j.y, m.radius, j.h), fill);
        let label = Style::new(Face::SemiBold, s.join, ink);
        let sub = (!self.touch && c.ready && c.hit == Hit::Join).then_some("Enter");
        let sub_st = Style::new(Face::Mono, s.sub, fade(ink, 0.9));
        let lh = ui.line_h(label);
        let sub_h = if sub.is_some() {
            ui.line_h(sub_st) + 6.0 * u
        } else {
            0.0
        };
        let ly = j.y + (j.h - lh - sub_h) / 2.0;
        let lw = s.play + 10.0 * u + ui.measure(label, c.join);
        let lx = j.x + (j.w - lw) / 2.0;
        let py = ly + (lh - s.play) / 2.0;
        art::icon(ui, Icon::Play, lx - s.play * 0.05, py, s.play, 1.0, ink);
        ui.text(lx + s.play + 10.0 * u, ly, label, c.join);
        if let Some(k) = sub {
            // The key that does the same, as a key cap.
            let kw = ui.measure(sub_st, k) + 12.0 * u;
            let kh = ui.line_h(sub_st) + 2.0 * u;
            let kr = Rect::new(j.x + (j.w - kw) / 2.0, ly + lh + 4.0 * u, kw, kh);
            ui.border(kr, 5.0 * u, 1.0, fade(ink, 0.7));
            ui.text_centered(kr.x + kw / 2.0, kr.y + u, sub_st, k);
        }
        ui.hit(j, c.hit);
        // The words: what it is, its name, the line under.
        let x = r.x + s.pad;
        let w = j.x - s.pad - x;
        let kick = Style::new(Face::SemiBold, s.kick, hex(t.ink2));
        let mut name = Style::new(Face::SemiBold, s.name, hex(t.ink));
        // A long address gets smaller before it gets cut.
        if self.dest == Dest::Server {
            let full = ui.measure(name, &format!("{} ", self.address));
            if full > w {
                name.size = (s.name * w / full).max(s.name * 0.55);
            }
        }
        let facts = Style::new(Face::Regular, s.facts, c.facts.1);
        let lines = wrap_max(ui, facts, w, &c.facts.0, 2);
        let name_h = ui.line_h(Style {
            size: s.name,
            ..name
        });
        let total = ui.line_h(kick) + name_h + lines.len() as f32 * ui.line_h(facts) + 4.0 * u;
        let mut y = r.y + (r.h - total) / 2.0;
        ui.text(x, y, kick, &clip(ui, kick, w, &c.kick.to_uppercase()));
        y += ui.line_h(kick) + 2.0 * u;
        match self.dest {
            Dest::Server => {
                let blink = (self.opened.elapsed().as_millis() / 500) % 2 == 0;
                let caret = (self.editing || !self.touch) && blink;
                let hint = Style {
                    color: fade(hex(t.ink2), 0.7),
                    ..name
                };
                let cursor = self.cursor.min(self.address.len());
                ui.editable(
                    x,
                    y + (name_h - ui.line_h(name)) / 2.0,
                    w,
                    (name, &self.address),
                    (hint, "host:port"),
                    cursor,
                    caret,
                );
                ui.hit(Rect::new(r.x, r.y, j.x - r.x, r.h), Hit::Field);
            }
            Dest::Local => {
                ui.text(x, y, name, &clip(ui, name, w, "Local world"));
            }
            Dest::Official => {
                ui.text(x, y, name, &clip(ui, name, w, "Hytale"));
            }
        }
        y += name_h + 2.0 * u;
        for l in &lines {
            ui.text(x, y, facts, l);
            y += ui.line_h(facts);
        }
    }

    /// The destinations as a strip of chips: the server last typed and the
    /// world on this device.
    fn recent(&self, ui: &mut Ui<Hit>, t: &Launcher, m: &Metrics, x: f32, y: f32, w: f32) {
        let u = m.u;
        let label = Style::new(Face::SemiBold, 10.5 * u, fade(hex(t.scene.on_scene), 0.8));
        let h = 36.0 * u;
        ui.text(x, y + (h - ui.line_h(label)) / 2.0, label, "RECENT");
        let mut cx = x + ui.measure(label, "RECENT") + 12.0 * u;
        let st = Style::new(Face::Regular, 13.0 * u, hex(t.ink));
        let server = self.host_part().unwrap_or("Server").to_owned();
        for (dest, name) in [
            (Dest::Server, server.as_str()),
            (Dest::Local, "Local world"),
            (Dest::Official, "Hytale"),
        ] {
            let room = (x + w - cx - 28.0 * u).min(220.0 * u);
            if room < 40.0 * u {
                break;
            }
            let text = clip(ui, st, room, name);
            let bw = ui.measure(st, &text) + 28.0 * u;
            let r = Rect::new(cx, y, bw, h);
            let rad = 11.0 * u;
            ui.rounded(r, rad, glass(t));
            if self.dest == dest {
                ui.border(r, rad, 2.0 * u, hex(t.accent));
            } else {
                ui.border(r, rad, 1.0, edge(t));
            }
            ui.text(cx + 14.0 * u, y + (h - ui.line_h(st)) / 2.0, st, &text);
            ui.hit(r, Hit::Pick(dest));
            cx += bw + 8.0 * u;
        }
    }

    /// The last error on a panel of its own, its bottom just over `bottom`
    /// and its top below `top_limit`; false when it does not fit.
    #[allow(clippy::too_many_arguments)]
    fn error_box(
        &self,
        ui: &mut Ui<Hit>,
        t: &Launcher,
        m: &Metrics,
        x: f32,
        w: f32,
        top_limit: f32,
        bottom: f32,
    ) -> bool {
        let Some(e) = &self.error else { return false };
        let u = m.u;
        let pad = 14.0 * u;
        let st = Style::new(Face::Regular, m.card.facts, hex(t.danger));
        let lines = wrap_max(ui, st, w - 2.0 * pad - 14.0 * u, e, 4);
        let lh = ui.line_h(st);
        let h = lines.len() as f32 * lh + 2.0 * 10.0 * u;
        let r = Rect::new(x, bottom - 12.0 * u - h, w, h);
        if r.y < top_limit + 8.0 * u {
            return false;
        }
        let (g, a) = t.glass;
        ui.rounded(r, 14.0 * u, rgba(g, (a + 0.14).min(1.0)));
        ui.border(r, 14.0 * u, 1.0, edge(t));
        let mut y = r.y + 10.0 * u;
        ui.disc((x + pad + 3.5 * u, y + lh / 2.0), 3.5 * u, hex(t.danger));
        for l in &lines {
            ui.text(x + pad + 14.0 * u, y, st, l);
            y += lh;
        }
        true
    }

    /// The destinations as a list on a panel, the desktop's way: the
    /// picked one marked, with its own Join.
    fn list(&self, ui: &mut Ui<Hit>, t: &Launcher, m: &Metrics, r: Rect) {
        let u = m.u;
        let rows: [(Dest, String, String, String); 3] = [
            (
                Dest::Server,
                self.host_part().unwrap_or("Server").to_owned(),
                if self.address.trim().is_empty() {
                    "No address yet".into()
                } else {
                    with_port(&self.address)
                },
                self.last_played().unwrap_or_else(|| "—".into()),
            ),
            (
                Dest::Local,
                "Local world".into(),
                "On this device".into(),
                "—".into(),
            ),
            (
                Dest::Official,
                "Hytale".into(),
                "The official client (beta)".into(),
                "—".into(),
            ),
        ];
        let (tab_h, head_h, row_h) = (44.0 * u, 38.0 * u, 52.0 * u);
        let h = tab_h + 6.0 * u + head_h + rows.len() as f32 * (row_h + 2.0 * u) + 12.0 * u;
        let r = Rect::new(r.x, r.y, r.w, h);
        let (g, a) = t.glass;
        ui.rounded(r, 20.0 * u, rgba(g, (a + 0.16).min(1.0)));
        ui.border(r, 20.0 * u, 1.0, edge(t));
        // The one tab there is, with its count.
        let tab = Style::new(Face::SemiBold, 14.0 * u, hex(t.ink));
        let count = Style::new(Face::Regular, 12.0 * u, hex(t.ink2));
        let tx = r.x + 24.0 * u;
        let tw = ui.measure(tab, "Servers");
        ui.text(tx, r.y + (tab_h - ui.line_h(tab)) / 2.0, tab, "Servers");
        ui.text(
            tx + tw + 8.0 * u,
            r.y + (tab_h - ui.line_h(count)) / 2.0 + u,
            count,
            &rows.len().to_string(),
        );
        let cw = tw + 8.0 * u + ui.measure(count, "2") + 8.0 * u;
        ui.fill(
            Rect::new(tx - 4.0 * u, r.y + tab_h - 2.0 * u, cw, 2.0 * u),
            hex(t.accent),
        );
        ui.fill(
            Rect::new(r.x, r.y + tab_h, r.w, 1.0 / ui.scale()),
            hex(t.rule),
        );
        // Columns: the destination, when it was played, its Join.
        let inner = Rect::new(r.x + 12.0 * u, r.y, r.w - 24.0 * u, h);
        let join_w = 104.0 * u;
        let when_x = inner.x + 16.0 * u + (inner.w - join_w - 28.0 * u) * 0.66;
        let head = Style::new(Face::SemiBold, 11.0 * u, hex(t.ink2));
        let mut y = r.y + tab_h + 6.0 * u;
        let hy = y + (head_h - ui.line_h(head)) / 2.0;
        ui.text(inner.x + 16.0 * u, hy, head, "SERVER");
        ui.text(when_x, hy, head, "LAST PLAYED");
        y += head_h;
        let name_st = Style::new(Face::SemiBold, 13.5 * u, hex(t.ink));
        let addr_st = Style::new(Face::Regular, 12.0 * u, hex(t.ink2));
        let when_st = Style::new(Face::Regular, 13.5 * u, hex(t.ink2));
        for (dest, name, addr, when) in rows {
            let row = Rect::new(inner.x, y, inner.w, row_h);
            let on = self.dest == dest;
            if on {
                ui.rounded(row, 12.0 * u, fade(hex(t.accent), 0.14));
            }
            ui.hit(row, Hit::Pick(dest));
            let mut x = row.x + 16.0 * u;
            if dest == Dest::Local {
                ui.disc((x + 4.0 * u, y + row_h / 2.0), 4.0 * u, hex(t.amber));
            }
            x += 18.0 * u;
            let tw = when_x - x - 12.0 * u;
            let both = ui.line_h(name_st) + ui.line_h(addr_st);
            let ty = y + (row_h - both) / 2.0;
            ui.text(x, ty, name_st, &clip(ui, name_st, tw, &name));
            ui.text(
                x,
                ty + ui.line_h(name_st),
                addr_st,
                &clip(ui, addr_st, tw, &addr),
            );
            ui.text(
                when_x,
                y + (row_h - ui.line_h(when_st)) / 2.0,
                when_st,
                &when,
            );
            if on {
                let c = self.card_for(t, false);
                let jr = Rect::new(
                    row.x + row.w - 12.0 * u - join_w,
                    y + (row_h - 34.0 * u) / 2.0,
                    join_w,
                    34.0 * u,
                );
                let (fill, ink) = if c.ready {
                    (hex(t.accent), hex(t.accent_ink))
                } else {
                    (hex(t.track), hex(t.ink2))
                };
                ui.rounded(jr, 9.0 * u, fill);
                let st = Style::new(Face::SemiBold, 13.0 * u, ink);
                ui.text_centered(
                    jr.x + jr.w / 2.0,
                    jr.y + (jr.h - ui.line_h(st)) / 2.0,
                    st,
                    c.join,
                );
                ui.hit(jr, c.hit);
            }
            y += row_h + 2.0 * u;
        }
    }
}
