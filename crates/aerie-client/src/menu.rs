//! The screens before the game, laid out with the UI toolkit (`ui/`) after
//! the Aerie launcher design: the first-run steps (sign in, download, the
//! failure screen) as one card over the mountain scene, then the home
//! (`home.rs`) where the person picks where to play and joins.

mod home;

use std::time::{Duration, Instant, SystemTime};

use crate::gfx::UiVertex;
use crate::platform;
use crate::setup::Setup;
use crate::touch::popup;
use crate::ui::art::{self, Shape};
use crate::ui::theme::{Color, LIGHT, Launcher, NIGHT, control, radius, rgba, size, space};
use crate::ui::{Face, Look, Rect, Style, Ui, launcher_colors};

/// The port of an address typed without one.
pub const DEFAULT_PORT: u16 = 5540;
pub const MAX_ADDRESS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    SignIn,
    Download,
    Server,
    Failed,
}

/// What the person asked for that the app must do.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Join(String),
    /// Start a world on this device and join it.
    Host,
    /// Run the official Hytale client on this device (aerie-loader).
    Official,
    Retry,
    /// Open this link in the browser.
    OpenLink(String),
    /// Put this text on the clipboard.
    CopyCode(String),
    /// The address field was tapped: bring up the keyboard on it.
    EditAddress,
    /// The answer to "Download Bedrock buttons?": save it, and download them
    /// when it is yes.
    BedrockButtons(bool),
}

/// Where Join on the home goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// The server whose address is typed on the card.
    Server,
    /// A world hosted on this device.
    Local,
    /// The official Hytale client, run on this device by aerie-loader.
    Official,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Field,
    Join,
    Host,
    Official,
    /// A destination picked on the home.
    Pick(Dest),
    Retry,
    OpenLink,
    /// The browser sign-in page.
    OpenBrowser,
    CopyCode,
    /// The question about Bedrock's buttons.
    Ask(popup::Hit),
}

/// The sign-in code and where to use it.
#[derive(Clone)]
struct SignIn {
    code: String,
    link: String,
    open_link: String,
    minutes: u64,
    /// The browser sign-in page, when there is one.
    browser: Option<String>,
}

pub struct Menu {
    pub screen: Screen,
    status: String,
    code: Option<SignIn>,
    /// The connection is lost and the worker is waiting to try again.
    retrying: bool,
    /// A short message under the sign-in buttons, and until when.
    note: Option<(String, Instant)>,
    /// Show the "Copy code" button.
    pub can_copy: bool,
    /// The account's player name, once known.
    pub user: Option<String>,
    done: u64,
    total: Option<u64>,
    /// When the first byte of this run arrived, and how many bytes it held already.
    began: Option<(Instant, u64)>,
    unpacking: bool,
    pub address: String,
    pub error: Option<String>,
    /// A touch screen has been seen: the field is edited with the system keyboard.
    pub touch: bool,
    /// The cursor in the address, in characters (the address is ASCII).
    pub cursor: usize,
    /// The system keyboard is up on the address.
    pub editing: bool,
    /// Numbers the menu's own changes to the address, for the keyboard's editor.
    pub generation: i32,
    /// Where the window is not safe to draw (left, top, right, bottom, in pixels).
    pub insets: [f32; 4],
    /// A line kept at the bottom of every screen (the last start was cut short).
    pub notice: Option<String>,
    /// Bedrock's buttons have not been asked about yet: the question comes
    /// over the download screen (or the server choice when there was nothing
    /// to download), on a touch screen, before the world.
    pub ask_buttons: bool,
    /// The world hosted on this device is starting: what it is doing.
    pub hosting: Option<String>,
    /// What the official client's start is doing, while it is not running yet.
    pub official: Option<String>,
    /// Where Join goes on the home.
    pub dest: Dest,
    /// The server joined last and when (from the app's folder).
    pub last: Option<(String, SystemTime)>,
    /// The dark look (the system asks for it).
    pub dark: bool,
    hits: Vec<(Rect, Hit)>,
    opened: Instant,
}

impl Menu {
    pub fn new(screen: Screen) -> Self {
        Self {
            screen,
            status: String::new(),
            code: None,
            retrying: false,
            note: None,
            can_copy: platform::CAN_COPY,
            user: None,
            done: 0,
            total: None,
            began: None,
            unpacking: false,
            address: String::new(),
            error: None,
            touch: cfg!(target_os = "android"),
            cursor: 0,
            editing: false,
            generation: 0,
            insets: [0.0; 4],
            notice: None,
            ask_buttons: false,
            hosting: None,
            official: None,
            dest: Dest::Server,
            last: None,
            dark: false,
            hits: Vec::new(),
            opened: Instant::now(),
        }
    }

    /// Takes in what the setup worker says.
    pub fn apply(&mut self, s: Setup) {
        // Anything but "retrying" means the connection is back.
        self.retrying = matches!(s, Setup::Retrying);
        match s {
            Setup::Status(t) => self.status = t,
            Setup::Retrying => {}
            Setup::Code {
                code,
                link,
                open_link,
                minutes,
                browser,
            } => {
                self.screen = Screen::SignIn;
                self.status.clear();
                self.code = Some(SignIn {
                    code,
                    link,
                    open_link,
                    minutes,
                    browser,
                });
            }
            Setup::SignedIn(name) => {
                self.user = Some(name);
                self.screen = Screen::Download;
                self.status = "Starting the download...".into();
            }
            Setup::Progress { done, total } => {
                self.screen = Screen::Download;
                self.began.get_or_insert((Instant::now(), done));
                self.done = done;
                self.total = total;
            }
            Setup::Unpacking => {
                self.screen = Screen::Download;
                self.unpacking = true;
            }
            Setup::Ready => self.screen = Screen::Server,
            Setup::Failed(why) => {
                self.screen = Screen::Failed;
                self.error = Some(why);
            }
        }
    }

    /// Starts the steps again (after a failure); a download resumes.
    pub fn restart(&mut self) {
        let (address, touch, can_copy, notice, ask) = (
            std::mem::take(&mut self.address),
            self.touch,
            self.can_copy,
            self.notice.take(),
            self.ask_buttons,
        );
        let (last, dark) = (self.last.take(), self.dark);
        *self = Self::new(Screen::SignIn);
        self.last = last;
        self.dark = dark;
        self.ask_buttons = ask;
        self.cursor = address.chars().count();
        self.address = address;
        self.touch = touch;
        self.can_copy = can_copy;
        self.notice = notice;
        self.status = "Starting...".into();
    }

    pub fn type_char(&mut self, c: char) {
        if self.screen == Screen::Server && allowed(c) && self.address.len() < MAX_ADDRESS {
            self.cursor = self.cursor.min(self.address.len());
            self.address.insert(self.cursor, c.to_ascii_lowercase());
            self.cursor += 1;
            self.error = None;
            self.dest = Dest::Server;
        }
    }

    pub fn backspace(&mut self) {
        self.cursor = self.cursor.min(self.address.len());
        if self.cursor > 0 {
            self.cursor -= 1;
            self.address.remove(self.cursor);
        }
    }

    /// The keyboard's editor says the field is now `text` with the cursor at `cursor`
    /// (characters). Only what an address has is taken. Returns true when what is kept differs
    /// from what was said, so the editor has to be told (`platform::update_text`).
    pub fn set_address(&mut self, text: &str, cursor: usize) -> bool {
        if self.screen != Screen::Server {
            return false;
        }
        let before: Vec<char> = text.chars().collect();
        let mut kept = String::new();
        let mut at = 0;
        for (i, c) in before.iter().enumerate() {
            if i == cursor {
                at = kept.len();
            }
            if allowed(*c) && kept.len() < MAX_ADDRESS {
                kept.push(c.to_ascii_lowercase());
            }
        }
        if cursor >= before.len() {
            at = kept.len();
        }
        let changed = kept != text || at != cursor;
        if kept != self.address {
            self.error = None;
            self.dest = Dest::Server;
        }
        self.address = kept;
        self.cursor = at;
        changed
    }

    /// Whether the question about Bedrock's buttons is up (it takes every tap,
    /// and the world waits for the answer).
    pub fn asking(&self) -> bool {
        self.ask_buttons && self.touch && matches!(self.screen, Screen::Download | Screen::Server)
    }

    pub fn enter(&mut self) -> Option<Action> {
        if self.asking() {
            return None;
        }
        match (self.screen, self.dest) {
            (Screen::Server, Dest::Server) if !self.address.trim().is_empty() => {
                Some(Action::Join(self.address.trim().to_owned()))
            }
            (Screen::Server, Dest::Local) if self.hosting.is_none() => Some(Action::Host),
            (Screen::Server, Dest::Official) => Some(Action::Official),
            (Screen::Failed, _) => Some(Action::Retry),
            _ => None,
        }
    }

    /// A click or a tap at `p` (pixels), as laid out by the last `draw`.
    pub fn press(&mut self, p: (f32, f32)) -> Option<Action> {
        let hit = self.hits.iter().find(|(r, _)| r.contains(p))?.1;
        match hit {
            Hit::Ask(popup::Hit::Eula) => Some(Action::OpenLink(popup::EULA_URL.to_owned())),
            Hit::Ask(popup::Hit::Download) => {
                self.ask_buttons = false;
                Some(Action::BedrockButtons(true))
            }
            Hit::Ask(popup::Hit::NoThanks) => {
                self.ask_buttons = false;
                Some(Action::BedrockButtons(false))
            }
            Hit::Ask(_) => None,
            Hit::Field => {
                self.dest = Dest::Server;
                Some(Action::EditAddress)
            }
            Hit::Pick(d) => {
                self.dest = d;
                None
            }
            Hit::Join => self.enter(),
            Hit::Host if self.hosting.is_none() => Some(Action::Host),
            Hit::Host => None,
            Hit::Official => Some(Action::Official),
            Hit::Retry => Some(Action::Retry),
            Hit::OpenLink => Some(Action::OpenLink(self.code.as_ref()?.open_link.clone())),
            Hit::OpenBrowser => Some(Action::OpenLink(self.code.as_ref()?.browser.clone()?)),
            Hit::CopyCode => Some(Action::CopyCode(self.code.as_ref()?.code.clone())),
        }
    }

    /// The address as the keyboard's editor holds it.
    pub fn field(&self) -> platform::TextField<'_> {
        platform::TextField {
            text: &self.address,
            cursor: self.cursor.min(self.address.len()),
            anchor: self.cursor.min(self.address.len()),
            max: MAX_ADDRESS,
            suggest: false,
            generation: self.generation,
        }
    }

    /// Says something short on the sign-in screen (it fades after a while).
    pub fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now() + Duration::from_secs(4)));
    }

    /// The look in use.
    fn look(&self) -> &'static Launcher {
        if self.dark { &NIGHT } else { &LIGHT }
    }

    /// Lays out and draws the screen for a window of `size` pixels, and
    /// remembers what a tap lands on.
    pub fn draw(&mut self, size: (f32, f32)) -> Vec<UiVertex> {
        let t = self.look();
        let mut ui: Ui<Hit> = Ui::new(size, false);
        ui.set_colors(launcher_colors(t));
        // The scene fills the window; the content stays in the safe area
        // (clear of the cutout, the bars and the keyboard).
        ui.set_insets(self.insets);
        let shape = shape_for(ui.size_dp());
        let m = home::Metrics::for_screen(&ui, shape);
        if self.screen == Screen::Server {
            self.home(&mut ui, t, shape, &m);
        } else {
            // One card at a time over the scene, the rock left empty.
            art::scene(&mut ui, t, shape, false);
            self.steps(&mut ui, t, size, &m);
        }
        if let Some(n) = self.notice.clone() {
            home::news(&mut ui, t, &m, &n);
        }
        if self.asking() {
            popup::ask(&mut ui, Hit::Ask);
        }
        let (verts, hits) = ui.finish();
        self.hits = hits;
        verts
    }

    /// A first-run step: its content on a card in the middle, the mark in
    /// the corner when there is room for it.
    fn steps(&mut self, ui: &mut Ui<Hit>, t: &Launcher, size: (f32, f32), m: &home::Metrics) {
        // Measured first, so the card can be centred.
        let mut dry: Ui<Hit> = Ui::new(size, true);
        dry.set_insets(self.insets);
        let h = self.step(&mut dry, 0.0);
        let safe = ui.safe();
        let (x0, cw) = ui.column();
        let pad = space::XL;
        let top = safe.y + ((safe.h - h - 2.0 * pad) / 2.0).max(0.0) + pad;
        let card = Rect::new(x0 - pad, top - pad, cw + 2.0 * pad, h + 2.0 * pad);
        let (glass, a) = t.glass;
        ui.rounded(card, m.radius, rgba(glass, (a + 0.14).min(1.0)));
        ui.border(card, m.radius, 1.0, rgba(t.line.0, t.line.1));
        let brand = home::brand_rect(ui, m, safe.x + m.gutter);
        if brand.y + brand.h + space::S < card.y || brand.x + brand.w + space::S < card.x {
            home::brand(ui, t, m, brand);
        }
        self.step(ui, top);
    }

    /// The content of a first-run step from `y`; the y below it.
    fn step(&mut self, ui: &mut Ui<Hit>, y: f32) -> f32 {
        match self.screen {
            Screen::SignIn => self.sign_in(ui, y),
            Screen::Download => self.download(ui, y),
            Screen::Failed => self.failed(ui, y),
            Screen::Server => y,
        }
    }

    /// A heading, wrapped to the column; the y below it.
    fn heading(ui: &mut Ui<Hit>, y: f32, text: &str) -> f32 {
        let (x0, cw) = ui.column();
        let st = Style::new(Face::SemiBold, size::HEADING, ui.c.ink);
        ui.paragraph(x0 + cw / 2.0, y, cw, st, text) + space::M
    }

    fn lines(ui: &mut Ui<Hit>, y: f32, text: &str, size: f32, color: Color) -> f32 {
        let (x0, cw) = ui.column();
        let st = Style::new(Face::Regular, size, color);
        ui.paragraph(x0 + cw / 2.0, y, cw, st, text)
    }

    fn sign_in(&mut self, ui: &mut Ui<Hit>, mut y: f32) -> f32 {
        let (x0, cw) = ui.column();
        let cx = x0 + cw / 2.0;
        y = Self::heading(ui, y, "Sign in with your Hytale account");
        let Some(SignIn {
            code,
            link,
            minutes,
            browser,
            ..
        }) = self.code.clone()
        else {
            let t = if self.retrying {
                "Connection lost, retrying..."
            } else if self.status.is_empty() {
                "Asking for a sign-in code..."
            } else {
                &self.status
            };
            let color = if self.retrying {
                ui.c.warn
            } else {
                ui.c.ink_soft
            };
            return Self::lines(ui, y, t, size::BODY, color);
        };
        // The browser sign-in first: the page comes back to the app.
        if browser.is_some() {
            y = Self::lines(
                ui,
                y,
                "Sign in in your browser; Aerie carries on by itself when you are done.",
                size::BODY,
                ui.c.ink_soft,
            );
            y += space::M;
            let label = Style::new(Face::SemiBold, size::LABEL, ui.c.ink);
            let w = (ui.measure(label, "Sign in with the browser") + 2.0 * space::XL)
                .max(220.0)
                .min(cw);
            ui.button(
                Rect::new(cx - w / 2.0, y, w, control::BUTTON),
                "Sign in with the browser",
                Look::Primary,
                size::LABEL,
                Hit::OpenBrowser,
            );
            y += control::BUTTON + space::L;
        }
        let intro = if browser.is_some() {
            "Or, on another device, open this page and type the code:"
        } else {
            "Open this page and type the code:"
        };
        y = Self::lines(ui, y, intro, size::BODY, ui.c.ink_soft);
        y = Self::lines(ui, y + space::XS, &link, size::BODY, ui.c.accent);
        y += space::M;
        // The code, big, on a plate.
        let big = Style::new(Face::Mono, size::DISPLAY, ui.c.ink);
        let (bw, bh) = (
            ui.measure(big, &code) + 2.0 * space::XL,
            ui.line_h(big) + space::L,
        );
        let plate = Rect::new(cx - bw / 2.0, y, bw, bh);
        ui.rounded(plate, radius::CONTROL, ui.c.plate_soft);
        ui.border(plate, radius::CONTROL, 1.0, ui.c.rule);
        ui.text_centered(cx, y + space::L / 2.0, big, &code);
        y += bh + space::L;
        // Big buttons: the page opens with the code filled in.
        let mut buttons = if browser.is_some() {
            vec![("Open code page", Hit::OpenLink, Look::Secondary)]
        } else {
            vec![("Open sign-in page", Hit::OpenLink, Look::Primary)]
        };
        if self.can_copy {
            buttons.push(("Copy code", Hit::CopyCode, Look::Secondary));
        }
        let label = Style::new(Face::SemiBold, size::LABEL, ui.c.ink);
        let widths: Vec<f32> = buttons
            .iter()
            .map(|(t, _, _)| (ui.measure(label, t) + 2.0 * space::XL).max(140.0))
            .collect();
        let gap = space::M;
        let total = widths.iter().sum::<f32>() + gap * (buttons.len() - 1) as f32;
        if total <= cw {
            let mut x = cx - total / 2.0;
            for ((text, hit, look), w) in buttons.into_iter().zip(widths) {
                ui.button(
                    Rect::new(x, y, w, control::BUTTON),
                    text,
                    look,
                    size::LABEL,
                    hit,
                );
                x += w + gap;
            }
            y += control::BUTTON;
        } else {
            // Narrow: one under the other, as wide as the column.
            for (text, hit, look) in buttons {
                ui.button(
                    Rect::new(x0, y, cw, control::BUTTON),
                    text,
                    look,
                    size::LABEL,
                    hit,
                );
                y += control::BUTTON + gap;
            }
            y -= gap;
        }
        y += space::M;
        if let Some((text, until)) = &self.note
            && Instant::now() < *until
        {
            y = Self::lines(ui, y, text, size::BODY, ui.c.warn);
        }
        let dots = ".".repeat((self.opened.elapsed().as_secs() % 3 + 1) as usize);
        let (waiting, color) = if self.retrying {
            ("Connection lost, retrying...".to_owned(), ui.c.warn)
        } else if !self.status.is_empty() {
            // The browser came back: the sign-in is being finished.
            (self.status.clone(), ui.c.ink_soft)
        } else {
            (format!("Waiting for you to sign in{dots}"), ui.c.ink_soft)
        };
        y = Self::lines(ui, y, &waiting, size::BODY, color);
        Self::lines(
            ui,
            y + space::XS,
            &format!("The code works for {minutes} minutes."),
            size::CAPTION,
            ui.c.muted,
        )
    }

    fn download(&mut self, ui: &mut Ui<Hit>, mut y: f32) -> f32 {
        let (x0, cw) = ui.column();
        if let Some(name) = &self.user {
            y = Self::lines(
                ui,
                y,
                &format!("Signed in as {name}"),
                size::BODY,
                ui.c.ink_soft,
            );
            y += space::M;
        }
        let title = if self.unpacking {
            "Unpacking the game files..."
        } else {
            "Downloading the game files"
        };
        y = Self::heading(ui, y, title);
        if self.unpacking {
            return y;
        }
        let w = cw.min(480.0);
        let frac = match self.total {
            Some(t) if t > 0 => (self.done as f32 / t as f32).clamp(0.0, 1.0),
            _ => 0.0,
        };
        ui.bar(Rect::new(x0 + (cw - w) / 2.0, y, w, control::BAR), frac);
        y += control::BAR + space::L;
        let mb = self.done as f64 / 1e6;
        let rate = self
            .began
            .map(|(t, base)| (self.done - base) as f64 / 1e6 / t.elapsed().as_secs_f64().max(0.5));
        let line = match (self.total, rate) {
            (Some(t), Some(r)) if self.done > 0 => format!(
                "{mb:.0} of {:.0} MB  ({:.0}%)  {r:.1} MB/s",
                t as f64 / 1e6,
                frac * 100.0
            ),
            (Some(t), _) => format!("0 of {:.0} MB", t as f64 / 1e6),
            (None, _) if self.done > 0 => format!("{mb:.0} MB"),
            _ => self.status.clone(),
        };
        y = Self::lines(ui, y, &line, size::BODY, ui.c.ink);
        if self.retrying {
            y = Self::lines(
                ui,
                y + space::M,
                "Connection lost, retrying...",
                size::BODY,
                ui.c.warn,
            );
        }
        Self::lines(
            ui,
            y + space::XL,
            "This happens once. If it stops, open the app again: it continues where it left off.",
            size::CAPTION,
            ui.c.muted,
        )
    }

    fn failed(&mut self, ui: &mut Ui<Hit>, mut y: f32) -> f32 {
        let (x0, cw) = ui.column();
        let cx = x0 + cw / 2.0;
        y = Self::heading(ui, y, "Something went wrong");
        let why = self.error.clone().unwrap_or_default();
        y = Self::lines(ui, y, &why, size::BODY, ui.c.danger);
        let bw = 200.0;
        ui.button(
            Rect::new(cx - bw / 2.0, y + space::XL, bw, control::BUTTON),
            "Try again",
            Look::Primary,
            size::LABEL,
            Hit::Retry,
        );
        y + space::XL + control::BUTTON
    }
}

/// Which drawing of the home a screen of `size` dp gets: the phone's for a
/// screen held sideways (wider than about 1.85 to 1) or upright, the
/// desktop's for a window.
fn shape_for(size: (f32, f32)) -> Shape {
    let (w, h) = size;
    if w >= h && w / h < 1.85 {
        Shape::Desk
    } else {
        Shape::Phone
    }
}

/// How long ago `when` was, in a few words.
fn ago(when: SystemTime, now: SystemTime) -> String {
    let s = now.duration_since(when).map_or(0, |d| d.as_secs());
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        86_400..172_800 => "yesterday".into(),
        172_800..1_209_600 => format!("{} days ago", s / 86_400),
        _ => format!("{} weeks ago", s / 604_800),
    }
}

/// The characters an address has.
fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '[' | ']')
}

/// `host` or `host:port` as the connection wants it: the default port added
/// when there is none.
pub fn with_port(s: &str) -> String {
    let s = s.trim();
    // `[::1]:5540` and `[::1]` (IPv6), `name:5540`, `name`.
    let has_port = match s.rfind(':') {
        Some(i) if s.starts_with('[') => s[..i].ends_with(']'),
        Some(i) => {
            !s[..i].contains(':')
                && s[i + 1..].chars().all(|c| c.is_ascii_digit())
                && i + 1 < s.len()
        }
        None => false,
    };
    if has_port {
        s.to_owned()
    } else {
        format!("{s}:{DEFAULT_PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_default_port_only_when_missing() {
        assert_eq!(with_port("play.example.org"), "play.example.org:5540");
        assert_eq!(with_port(" 10.0.0.2:5521 "), "10.0.0.2:5521");
        assert_eq!(with_port("[::1]"), "[::1]:5540");
        assert_eq!(with_port("[::1]:6000"), "[::1]:6000");
    }

    #[test]
    fn typing_is_limited_to_what_an_address_has() {
        let mut m = Menu::new(Screen::Server);
        for c in "Play.Example.org:5540 /?".chars() {
            m.type_char(c);
        }
        assert_eq!(m.address, "play.example.org:5540");
        m.backspace();
        assert_eq!(m.address, "play.example.org:554");
        assert_eq!(m.enter(), Some(Action::Join("play.example.org:554".into())));
        let mut other = Menu::new(Screen::SignIn);
        other.type_char('a');
        assert!(other.address.is_empty());
    }

    #[test]
    fn the_keyboards_edits_keep_only_what_an_address_has() {
        let mut m = Menu::new(Screen::Server);
        // "Pl ay.org" typed with the cursor at the end: the space goes, the cursor follows.
        assert!(m.set_address("Pl ay.org", 9));
        assert_eq!(m.address, "play.org");
        assert_eq!(m.cursor, 8);
        // A clean edit in the middle changes nothing for the editor.
        assert!(!m.set_address("play.org", 4));
        assert_eq!(m.cursor, 4);
        m.type_char('x');
        assert_eq!(m.address, "playx.org");
        m.backspace();
        m.backspace();
        assert_eq!(m.address, "pla.org");
        assert_eq!(m.cursor, 3);
        let mut other = Menu::new(Screen::SignIn);
        assert!(!other.set_address("abc", 3));
        assert!(other.address.is_empty());
    }

    #[test]
    fn the_content_keeps_inside_the_safe_area() {
        let mut m = Menu::new(Screen::Server);
        m.insets = [200.0, 50.0, 100.0, 30.0];
        m.draw((1920.0, 1080.0));
        for (r, _) in &m.hits {
            assert!(r.x >= 200.0 && r.x + r.w <= 1920.0 - 100.0, "{r:?}");
            assert!(r.y >= 50.0 && r.y + r.h <= 1080.0 - 30.0, "{r:?}");
        }
        assert!(!m.hits.is_empty());
    }

    #[test]
    fn the_sign_in_buttons_open_the_filled_in_page_and_copy_the_code() {
        let mut m = Menu::new(Screen::SignIn);
        m.can_copy = true;
        m.apply(Setup::Code {
            code: "ABCD".into(),
            link: "https://example.invalid/x".into(),
            open_link: "https://example.invalid/x?code=ABCD".into(),
            minutes: 15,
            browser: None,
        });
        m.draw((1920.0, 1080.0));
        let tap = |m: &mut Menu, want: Hit| {
            let (r, _) = m.hits.iter().find(|(_, h)| *h == want).unwrap().clone();
            assert!(r.h >= 80.0, "a tap target a finger can hit");
            m.press((r.x + 1.0, r.y + 1.0))
        };
        assert_eq!(
            tap(&mut m, Hit::OpenLink),
            Some(Action::OpenLink(
                "https://example.invalid/x?code=ABCD".into()
            ))
        );
        assert_eq!(
            tap(&mut m, Hit::CopyCode),
            Some(Action::CopyCode("ABCD".into()))
        );
        // A lost connection shows and clears itself.
        m.apply(Setup::Retrying);
        assert!(m.retrying);
        m.apply(Setup::Status("x".into()));
        assert!(!m.retrying);
    }

    #[test]
    fn the_browser_sign_in_comes_first_and_the_code_stays() {
        let mut m = Menu::new(Screen::SignIn);
        m.apply(Setup::Code {
            code: "ABCD".into(),
            link: "https://example.invalid/x".into(),
            open_link: "https://example.invalid/x?code=ABCD".into(),
            minutes: 15,
            browser: Some("https://example.invalid/auth?x=1".into()),
        });
        m.draw((1920.0, 1080.0));
        let at = |m: &Menu, want: Hit| m.hits.iter().find(|(_, h)| *h == want).unwrap().0;
        let (b, c) = (at(&m, Hit::OpenBrowser), at(&m, Hit::OpenLink));
        assert!(b.y < c.y, "the browser button is above the code's");
        assert_eq!(
            m.press((b.x + 1.0, b.y + 1.0)),
            Some(Action::OpenLink("https://example.invalid/auth?x=1".into()))
        );
        m.apply(Setup::Status("Finishing the sign-in...".into()));
        assert_eq!(m.screen, Screen::SignIn);
    }

    #[test]
    fn follows_the_worker_and_taps_land_on_the_field() {
        let mut m = Menu::new(Screen::SignIn);
        m.apply(Setup::Code {
            code: "ABCD".into(),
            link: "https://example.invalid/x".into(),
            open_link: "https://example.invalid/x?code=ABCD".into(),
            minutes: 15,
            browser: None,
        });
        assert_eq!(m.screen, Screen::SignIn);
        m.apply(Setup::SignedIn("Someone".into()));
        assert_eq!(m.screen, Screen::Download);
        m.apply(Setup::Progress {
            done: 5,
            total: Some(10),
        });
        m.apply(Setup::Ready);
        assert_eq!(m.screen, Screen::Server);
        m.touch = true;
        m.draw((1920.0, 1080.0));
        let (r, _) = m
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::Field)
            .unwrap()
            .clone();
        assert_eq!(m.press((r.x + 1.0, r.y + 1.0)), Some(Action::EditAddress));
        m.type_char('q');
        assert_eq!(m.address, "q");
        let (j, _) = m
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::Join)
            .unwrap()
            .clone();
        assert_eq!(
            m.press((j.x + 1.0, j.y + 1.0)),
            Some(Action::Join("q".into()))
        );
        m.apply(Setup::Failed("no network".into()));
        m.draw((1920.0, 1080.0));
        let (r, _) = m
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::Retry)
            .unwrap()
            .clone();
        assert_eq!(m.press((r.x + 1.0, r.y + 1.0)), Some(Action::Retry));
    }

    /// Where `want` was laid out, tapped.
    fn tap_on(m: &mut Menu, want: Hit) -> Option<Action> {
        let (r, _) = *m.hits.iter().find(|(_, h)| *h == want).unwrap();
        m.press((r.x + r.w / 2.0, r.y + r.h / 2.0))
    }

    #[test]
    fn the_buttons_question_comes_over_the_download_and_is_answered_once() {
        let mut m = Menu::new(Screen::SignIn);
        m.touch = true;
        m.ask_buttons = true;
        // Not over the sign-in.
        assert!(!m.asking());
        m.apply(Setup::SignedIn("Someone".into()));
        m.apply(Setup::Progress {
            done: 5,
            total: Some(10),
        });
        assert!(m.asking());
        m.draw((2400.0, 1080.0));
        // Its words and its targets, over the screen.
        for hit in [popup::Hit::Eula, popup::Hit::Download, popup::Hit::NoThanks] {
            assert!(m.hits.iter().any(|(_, h)| *h == Hit::Ask(hit)), "{hit:?}");
        }
        assert_eq!(m.press((2.0, 2.0)), None, "the screen under it is covered");
        assert_eq!(
            tap_on(&mut m, Hit::Ask(popup::Hit::Eula)),
            Some(Action::OpenLink(popup::EULA_URL.into()))
        );
        assert!(m.asking());
        assert_eq!(
            tap_on(&mut m, Hit::Ask(popup::Hit::Download)),
            Some(Action::BedrockButtons(true))
        );
        assert!(!m.asking());
        m.apply(Setup::Unpacking);
        m.apply(Setup::Ready);
        m.draw((2400.0, 1080.0));
        assert!(!m.hits.iter().any(|(_, h)| matches!(h, Hit::Ask(_))));
    }

    #[test]
    fn with_the_game_files_already_there_the_server_choice_asks_first() {
        let mut m = Menu::new(Screen::Server);
        m.touch = true;
        m.ask_buttons = true;
        m.address = "play.example.org".into();
        m.draw((1080.0, 2160.0));
        assert!(m.asking());
        // Joining waits for the answer.
        assert_eq!(m.enter(), None);
        assert_eq!(
            tap_on(&mut m, Hit::Ask(popup::Hit::NoThanks)),
            Some(Action::BedrockButtons(false))
        );
        assert_eq!(m.enter(), Some(Action::Join("play.example.org".into())));
        // Kept across a retry once answered; a desktop is not asked.
        m.restart();
        assert!(!m.ask_buttons);
        let mut desk = Menu::new(Screen::Server);
        desk.touch = false;
        desk.ask_buttons = true;
        assert!(!desk.asking());
    }
}
