//! The panels: the question asked before Bedrock's buttons are downloaded
//! (once, on the setup screens: [`ask`]; again in the game only when they
//! were chosen in the settings and are missing or damaged), and the small
//! touch settings panel where the choice (and the movement scheme) can be
//! changed later.

use super::layout::{ButtonArt, Effects, Mode, Pacing};
use crate::ui::theme::{control, size, space};
use crate::ui::{Face, Look, Rect, Style, Ui};

/// The owner's wording, exactly.
pub const TITLE: &str = "Download Bedrock buttons?";
pub const TEXT_BEFORE: &str = "By clicking you are agreeing with ";
pub const TEXT_LINK: &str = "Mojang's EULA";
pub const TEXT_AFTER: &str = "!";
pub const DOWNLOAD: &str = "Download";
pub const NO_THANKS: &str = "No thanks";
pub const EULA_URL: &str = "https://www.minecraft.net/en-us/eula";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    /// Download Bedrock's buttons?
    Consent,
    /// The touch settings.
    Settings,
}

/// What a tap on a panel lands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Eula,
    Download,
    NoThanks,
    Art(ButtonArt),
    Mode(Mode),
    Pacing(Pacing),
    Effects(Effects),
    /// Holding a finger on the world breaks under it, or not.
    HoldToBreak(bool),
    Close,
    /// The card itself: the tap is taken, nothing happens.
    Card,
    /// Outside the card: closes the settings (the question stays).
    Outside,
}

/// What the settings panel shows as chosen, and the frame pacings the
/// screen offers (the row is left out when there is only one).
#[derive(Clone, Copy, Debug)]
pub struct Choices<'a> {
    pub art: ButtonArt,
    pub mode: Mode,
    pub pacing: Pacing,
    pub offered: &'a [Pacing],
    pub effects: Effects,
    pub hold_to_break: bool,
}

#[derive(Default)]
pub struct Overlay {
    pub panel: Option<Panel>,
    hits: Vec<(Rect, Hit)>,
}

impl Overlay {
    /// What a tap at `p` (pixels) lands on, as laid out by the last draw.
    pub fn press(&self, p: (f32, f32)) -> Option<Hit> {
        self.panel?;
        self.hits.iter().find(|(r, _)| r.contains(p)).map(|h| h.1)
    }

    /// Draws the open panel, if any, over what `ui` holds and remembers its
    /// hit rectangles.
    pub fn draw(&mut self, now: Choices, under: Ui<Hit>) -> Ui<Hit> {
        let mut ui = under;
        let Some(panel) = self.panel else {
            self.hits.clear();
            return ui;
        };
        match panel {
            Panel::Consent => ask(&mut ui, |h| h),
            Panel::Settings => {
                let (w, h, cw) = shade(&mut ui, Hit::Outside);
                settings(&mut ui, w, h, cw, now);
            }
        }
        ui
    }

    /// Takes the hits of the pass `ui` finished with.
    pub fn take_hits(&mut self, hits: Vec<(Rect, Hit)>) {
        self.hits = hits;
    }
}

/// Dims what is under a panel and takes every tap on it (`outside`); the
/// surface in dp and the card's width.
fn shade<H: Copy>(ui: &mut Ui<H>, outside: H) -> (f32, f32, f32) {
    let (w, h) = ui.size_dp();
    ui.fill(Rect::new(0.0, 0.0, w, h), [0.0, 0.0, 0.0, 0.55]);
    ui.hit(Rect::new(0.0, 0.0, w, h), outside);
    (w, h, (w - 2.0 * space::XL).clamp(200.0, 440.0))
}

/// The question, over whatever `ui` holds (the game or a setup screen), its
/// taps named by `map`: everything under it is covered until it is answered.
pub fn ask<H: Copy>(ui: &mut Ui<H>, map: impl Fn(Hit) -> H) {
    let (w, h, cw) = shade(ui, map(Hit::Outside));
    consent(ui, w, h, cw, &map);
}

/// The card's plate, centred; its rectangle.
fn card<H: Copy>(ui: &mut Ui<H>, w: f32, h: f32, cw: f32, ch: f32, hit: H) -> Rect {
    let r = Rect::new((w - cw) / 2.0, ((h - ch) / 2.0).max(space::S), cw, ch);
    ui.rounded(r, 16.0, ui.c.plate_soft);
    ui.border(r, 16.0, 1.0, ui.c.rule);
    ui.hit(r, hit);
    r
}

/// Two buttons side by side at `y`; the first is the main one.
fn pair<H: Copy>(ui: &mut Ui<H>, x: f32, y: f32, w: f32, a: (&str, H, Look), b: (&str, H, Look)) {
    let gap = space::M;
    let bw = (w - gap) / 2.0;
    ui.button(
        Rect::new(x, y, bw, control::BUTTON),
        a.0,
        a.2,
        size::LABEL,
        a.1,
    );
    ui.button(
        Rect::new(x + bw + gap, y, bw, control::BUTTON),
        b.0,
        b.2,
        size::LABEL,
        b.1,
    );
}

fn consent<H: Copy>(ui: &mut Ui<H>, w: f32, h: f32, cw: f32, map: &impl Fn(Hit) -> H) {
    let pad = space::XL;
    let inner = cw - 2.0 * pad;
    let title = Style::new(Face::SemiBold, size::HEADING, ui.c.ink);
    let body = Style::new(Face::Regular, size::BODY, ui.c.ink_soft);
    let link = Style::new(Face::SemiBold, size::BODY, ui.c.accent);
    let one_line =
        ui.measure(body, TEXT_BEFORE) + ui.measure(link, TEXT_LINK) + ui.measure(body, TEXT_AFTER)
            <= inner;
    let lines = if one_line { 1.0 } else { 2.0 };
    let ch = pad
        + ui.line_h(title)
        + space::M
        + lines * ui.line_h(body)
        + space::XL
        + control::BUTTON
        + pad;
    let r = card(ui, w, h, cw, ch, map(Hit::Card));
    let cx = r.x + r.w / 2.0;
    let mut y = r.y + pad;
    ui.text_centered(cx, y, title, TITLE);
    y += ui.line_h(title) + space::M;
    // "By clicking you are agreeing with Mojang's EULA!", the link tappable.
    let before = ui.measure(body, TEXT_BEFORE.trim_end());
    let space_w = ui.measure(body, TEXT_BEFORE) - before;
    let lw = ui.measure(link, TEXT_LINK);
    let after = ui.measure(body, TEXT_AFTER);
    let (lx, ly) = if one_line {
        let x = cx - (before + space_w + lw + after) / 2.0;
        ui.text(x, y, body, TEXT_BEFORE);
        (x + before + space_w, y)
    } else {
        ui.text_centered(cx, y, body, TEXT_BEFORE.trim_end());
        y += ui.line_h(body);
        (cx - (lw + after) / 2.0, y)
    };
    ui.text(lx, ly, link, TEXT_LINK);
    ui.text(lx + lw, ly, body, TEXT_AFTER);
    // Underlined, and a finger-sized target around it.
    let lh = ui.line_h(link);
    ui.fill(Rect::new(lx, ly + lh - 3.0, lw, 1.0), ui.c.accent);
    let extra = ((control::BUTTON - lh) / 2.0).max(0.0);
    ui.hit(
        Rect::new(
            lx - space::S,
            ly - extra,
            lw + 2.0 * space::S,
            lh + 2.0 * extra,
        ),
        map(Hit::Eula),
    );
    y = ly + lh + space::XL;
    pair(
        ui,
        r.x + pad,
        y,
        inner,
        (DOWNLOAD, map(Hit::Download), Look::Primary),
        (NO_THANKS, map(Hit::NoThanks), Look::Secondary),
    );
}

fn settings(ui: &mut Ui<Hit>, w: f32, h: f32, cw: f32, now: Choices) {
    let Choices {
        art,
        mode,
        pacing,
        effects,
        hold_to_break,
        ..
    } = now;
    let pacings = if now.offered.len() > 1 {
        now.offered
    } else {
        &[]
    };
    let pad = space::XL;
    let title = Style::new(Face::SemiBold, size::HEADING, ui.c.ink);
    let label = Style::new(Face::Regular, size::CAPTION, ui.c.muted);
    let row = ui.line_h(label) + space::XS + control::BUTTON + space::L;
    let n = if pacings.is_empty() { 4 } else { 5 };
    let height =
        |rows: usize| pad + ui.line_h(title) + space::L + rows as f32 * row + control::BUTTON + pad;
    // Too tall for the screen (a phone on its side): two columns.
    let two = height(n) > h - 2.0 * space::S && w >= 2.0 * cw;
    let (cols, card_w) = if two {
        (2, (2.0 * cw).min(w - 2.0 * space::S))
    } else {
        (1, cw)
    };
    let per_col = n.div_ceil(cols);
    let r = card(ui, w, h, card_w, height(per_col), Hit::Card);
    let inner = r.w - 2.0 * pad;
    let col_w = (inner - (cols - 1) as f32 * pad) / cols as f32;
    let cx = r.x + r.w / 2.0;
    let top = r.y + pad;
    ui.text_centered(cx, top, title, "Touch controls");
    let first = top + ui.line_h(title) + space::L;
    let look = |on: bool| if on { Look::Primary } else { Look::Secondary };
    for i in 0..n {
        let x = r.x + pad + (i / per_col) as f32 * (col_w + pad);
        let mut y = first + (i % per_col) as f32 * row;
        let heading = [
            "Buttons",
            "Movement",
            "Effects",
            "Hold to break",
            "Frame pacing",
        ][i];
        ui.text(x, y, label, heading);
        y += ui.line_h(label) + space::XS;
        match i {
            0 => pair(
                ui,
                x,
                y,
                col_w,
                (
                    "Bedrock",
                    Hit::Art(ButtonArt::Bedrock),
                    look(art == ButtonArt::Bedrock),
                ),
                (
                    "Game icons",
                    Hit::Art(ButtonArt::Game),
                    look(art != ButtonArt::Bedrock),
                ),
            ),
            1 => pair(
                ui,
                x,
                y,
                col_w,
                (
                    "Joystick",
                    Hit::Mode(Mode::Joystick),
                    look(mode == Mode::Joystick),
                ),
                ("D-pad", Hit::Mode(Mode::Dpad), look(mode == Mode::Dpad)),
            ),
            2 => pair(
                ui,
                x,
                y,
                col_w,
                (
                    "Full",
                    Hit::Effects(Effects::Full),
                    look(effects == Effects::Full),
                ),
                (
                    "Light",
                    Hit::Effects(Effects::Light),
                    look(effects == Effects::Light),
                ),
            ),
            3 => pair(
                ui,
                x,
                y,
                col_w,
                ("Off", Hit::HoldToBreak(false), look(!hold_to_break)),
                ("On", Hit::HoldToBreak(true), look(hold_to_break)),
            ),
            _ => {
                let gap = space::M;
                let k = pacings.len() as f32;
                let bw = (col_w - gap * (k - 1.0)) / k;
                for (j, p) in pacings.iter().enumerate() {
                    ui.button(
                        Rect::new(x + j as f32 * (bw + gap), y, bw, control::BUTTON),
                        p.label(),
                        look(*p == pacing),
                        size::LABEL,
                        Hit::Pacing(*p),
                    );
                }
            }
        }
    }
    ui.button(
        Rect::new(
            r.x + pad,
            first + per_col as f32 * row,
            inner,
            control::BUTTON,
        ),
        "Close",
        Look::Secondary,
        size::LABEL,
        Hit::Close,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laid_out(panel: Panel, size: (f32, f32)) -> Overlay {
        let mut o = Overlay {
            panel: Some(panel),
            ..Overlay::default()
        };
        let now = Choices {
            art: ButtonArt::Ask,
            mode: Mode::Joystick,
            pacing: Pacing::Fifo,
            offered: &Pacing::ALL,
            effects: Effects::Full,
            hold_to_break: false,
        };
        let ui = o.draw(now, Ui::new(size, true));
        let (_, hits) = ui.finish();
        o.take_hits(hits);
        o
    }

    fn centre_of(o: &Overlay, hit: Hit) -> (f32, f32) {
        let r = o.hits.iter().find(|h| h.1 == hit).unwrap().0;
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    #[test]
    fn the_question_has_the_owners_words_and_its_targets() {
        assert_eq!(TITLE, "Download Bedrock buttons?");
        assert_eq!(
            format!("{TEXT_BEFORE}{TEXT_LINK}{TEXT_AFTER}"),
            "By clicking you are agreeing with Mojang's EULA!"
        );
        assert_eq!((DOWNLOAD, NO_THANKS), ("Download", "No thanks"));
        assert_eq!(EULA_URL, "https://www.minecraft.net/en-us/eula");
        for size in [
            (2400.0, 1080.0),
            (1080.0, 2160.0),
            (2560.0, 1600.0),
            (640.0, 360.0),
        ] {
            let o = laid_out(Panel::Consent, size);
            for hit in [Hit::Eula, Hit::Download, Hit::NoThanks] {
                assert_eq!(o.press(centre_of(&o, hit)), Some(hit), "{size:?}");
            }
            // The card takes a tap between its parts; outside it is outside.
            assert_eq!(o.press((2.0, 2.0)), Some(Hit::Outside));
        }
        let closed = Overlay::default();
        assert_eq!(closed.press((10.0, 10.0)), None);
    }

    #[test]
    fn the_settings_offer_both_button_sets_and_both_schemes() {
        for size in [(2400.0, 1080.0), (915.0, 412.0)] {
            let o = laid_out(Panel::Settings, size);
            for hit in [
                Hit::Art(ButtonArt::Bedrock),
                Hit::Art(ButtonArt::Game),
                Hit::Mode(Mode::Joystick),
                Hit::Mode(Mode::Dpad),
                Hit::Pacing(Pacing::Fifo),
                Hit::Pacing(Pacing::Mailbox),
                Hit::Pacing(Pacing::Immediate),
                Hit::Effects(Effects::Full),
                Hit::Effects(Effects::Light),
                Hit::HoldToBreak(false),
                Hit::HoldToBreak(true),
                Hit::Close,
            ] {
                let (x, y) = centre_of(&o, hit);
                assert!(
                    y > 0.0 && y < size.1,
                    "{hit:?} off the screen at {y} ({size:?})"
                );
                assert_eq!(o.press((x, y)), Some(hit));
            }
        }
    }
}
