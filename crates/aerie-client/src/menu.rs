//! The screens before the game: sign in, download, choose a server, and the
//! failure screen, laid out with the UI toolkit (`ui/`).

use std::time::{Duration, Instant};

use crate::gfx::UiVertex;
use crate::platform;
use crate::setup::Setup;
use crate::ui::theme::{Color, control, radius, size, space};
use crate::ui::{Face, Look, Rect, Style, Ui};

/// The port of an address typed without one.
pub const DEFAULT_PORT: u16 = 5540;
const MAX_ADDRESS: usize = 80;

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
    Retry,
    /// Open this link in the browser.
    OpenLink(String),
    /// Put this text on the clipboard.
    CopyCode(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Hit {
    Key(char),
    Delete,
    Clear,
    Join,
    Retry,
    OpenLink,
    CopyCode,
}

/// The sign-in code and where to use it.
#[derive(Clone)]
struct SignIn {
    code: String,
    link: String,
    open_link: String,
    minutes: u64,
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
    user: Option<String>,
    done: u64,
    total: Option<u64>,
    /// When the first byte of this run arrived, and how many bytes it held already.
    began: Option<(Instant, u64)>,
    unpacking: bool,
    pub address: String,
    pub error: Option<String>,
    /// Draw the on-screen keys (a touch screen has been seen).
    pub touch: bool,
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
            } => {
                self.screen = Screen::SignIn;
                self.code = Some(SignIn {
                    code,
                    link,
                    open_link,
                    minutes,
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
        let (address, touch, can_copy) =
            (std::mem::take(&mut self.address), self.touch, self.can_copy);
        *self = Self::new(Screen::SignIn);
        self.address = address;
        self.touch = touch;
        self.can_copy = can_copy;
        self.status = "Starting...".into();
    }

    pub fn type_char(&mut self, c: char) {
        let ok = c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '[' | ']');
        if self.screen == Screen::Server && ok && self.address.len() < MAX_ADDRESS {
            self.address.push(c.to_ascii_lowercase());
            self.error = None;
        }
    }

    pub fn backspace(&mut self) {
        self.address.pop();
    }

    pub fn enter(&mut self) -> Option<Action> {
        match self.screen {
            Screen::Server if !self.address.trim().is_empty() => {
                Some(Action::Join(self.address.trim().to_owned()))
            }
            Screen::Failed => Some(Action::Retry),
            _ => None,
        }
    }

    /// A click or a tap at `p` (pixels), as laid out by the last `draw`.
    pub fn press(&mut self, p: (f32, f32)) -> Option<Action> {
        let hit = self.hits.iter().find(|(r, _)| r.contains(p))?.1.clone();
        match hit {
            Hit::Key(c) => self.type_char(c),
            Hit::Delete => self.backspace(),
            Hit::Clear => self.address.clear(),
            Hit::Join => return self.enter(),
            Hit::Retry => return Some(Action::Retry),
            Hit::OpenLink => {
                let link = self.code.as_ref()?.open_link.clone();
                return Some(Action::OpenLink(link));
            }
            Hit::CopyCode => {
                let code = self.code.as_ref()?.code.clone();
                return Some(Action::CopyCode(code));
            }
        }
        None
    }

    /// Says something short on the sign-in screen (it fades after a while).
    pub fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now() + Duration::from_secs(4)));
    }

    /// Puts text in the address field (a system keyboard, a paste): what an
    /// address cannot hold is dropped.
    #[allow(dead_code)] // the system keyboard (#117) feeds text in here
    pub fn insert_text(&mut self, text: &str) {
        for c in text.chars() {
            self.type_char(c);
        }
    }

    /// Lays out and draws the screen for a window of `size` pixels, and
    /// remembers what a tap lands on.
    pub fn draw(&mut self, size: (f32, f32)) -> Vec<UiVertex> {
        let mut ui: Ui<Hit> = Ui::new(size, false);
        ui.backdrop();
        let (x0, cw) = ui.column();
        let cx = x0 + cw / 2.0;
        let (_, h) = ui.size_dp();
        let mut y = space::XL;
        // A short screen (a phone with the keyboard up) gets a smaller name.
        let name = if h < 400.0 {
            size::HEADING
        } else {
            size::DISPLAY
        };
        let st = Style::new(Face::SemiBold, name, ui.c.ink);
        ui.text_centered(cx, y, st, "Aerie");
        y += ui.line_h(st) + space::M;
        match self.screen {
            Screen::SignIn => self.sign_in(&mut ui, y),
            Screen::Download => self.download(&mut ui, y),
            Screen::Server => self.server(&mut ui, y),
            Screen::Failed => self.failed(&mut ui, y),
        }
        let (verts, hits) = ui.finish();
        self.hits = hits;
        verts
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

    fn sign_in(&mut self, ui: &mut Ui<Hit>, mut y: f32) {
        let (x0, cw) = ui.column();
        let cx = x0 + cw / 2.0;
        y = Self::heading(ui, y, "Sign in with your Hytale account");
        let Some(SignIn {
            code,
            link,
            minutes,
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
            Self::lines(ui, y, t, size::BODY, color);
            return;
        };
        y = Self::lines(
            ui,
            y,
            "Open this page and type the code:",
            size::BODY,
            ui.c.ink_soft,
        );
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
        let mut buttons = vec![("Open sign-in page", Hit::OpenLink, Look::Primary)];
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
        );
    }

    fn download(&mut self, ui: &mut Ui<Hit>, mut y: f32) {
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
            return;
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
        );
    }

    fn server(&mut self, ui: &mut Ui<Hit>, mut y: f32) {
        let (x0, cw) = ui.column();
        y = Self::heading(ui, y, "Choose a server");
        // The field and the Join button side by side.
        let join_w = 96.0;
        let field_w = cw - join_w - space::S;
        let caret = (self.opened.elapsed().as_millis() / 500) % 2 == 0;
        ui.field(
            Rect::new(x0, y, field_w, control::FIELD),
            &self.address,
            "host:port",
            caret,
        );
        let ready = !self.address.trim().is_empty();
        ui.button(
            Rect::new(x0 + field_w + space::S, y, join_w, control::FIELD),
            "Join",
            if ready { Look::Primary } else { Look::Dim },
            size::LABEL,
            Hit::Join,
        );
        y += control::FIELD + space::M;
        if let Some(e) = self.error.clone() {
            y = Self::lines(ui, y, &e, size::BODY, ui.c.danger);
        } else if !self.touch {
            y = Self::lines(
                ui,
                y,
                &format!(
                    "Type the address and press Enter. Without a port, {DEFAULT_PORT} is used."
                ),
                size::CAPTION,
                ui.c.muted,
            );
        }
        if self.touch {
            self.keys(ui, y + space::S);
        }
    }

    /// Letters, digits and the few signs an address has, as touch keys.
    fn keys(&mut self, ui: &mut Ui<Hit>, y: f32) {
        let rows: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm.:_"];
        let (x0, cw) = ui.column();
        let (_, h) = ui.size_dp();
        let gap = space::XS + 2.0;
        let kw = (cw - 9.0 * gap) / 10.0;
        let kh = ((h - y - space::L) / 5.0 - gap).clamp(30.0, control::KEY + 8.0);
        for (r, row) in rows.iter().enumerate() {
            for (i, ch) in row.chars().enumerate() {
                let rect = Rect::new(
                    x0 + i as f32 * (kw + gap),
                    y + r as f32 * (kh + gap),
                    kw,
                    kh,
                );
                ui.button(
                    rect,
                    &ch.to_string(),
                    Look::Secondary,
                    size::LABEL,
                    Hit::Key(ch),
                );
            }
        }
        let r = y + 4.0 * (kh + gap);
        let bw = (cw - gap) / 2.0;
        for (i, (label, hit)) in [("Clear", Hit::Clear), ("Delete", Hit::Delete)]
            .into_iter()
            .enumerate()
        {
            let rect = Rect::new(x0 + i as f32 * (bw + gap), r, bw, kh);
            ui.button(rect, label, Look::Secondary, size::BODY, hit);
        }
    }

    fn failed(&mut self, ui: &mut Ui<Hit>, mut y: f32) {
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
    }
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
    fn the_sign_in_buttons_open_the_filled_in_page_and_copy_the_code() {
        let mut m = Menu::new(Screen::SignIn);
        m.can_copy = true;
        m.apply(Setup::Code {
            code: "ABCD".into(),
            link: "https://example.invalid/x".into(),
            open_link: "https://example.invalid/x?code=ABCD".into(),
            minutes: 15,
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
    fn follows_the_worker_and_taps_land_on_keys() {
        let mut m = Menu::new(Screen::SignIn);
        m.apply(Setup::Code {
            code: "ABCD".into(),
            link: "https://example.invalid/x".into(),
            open_link: "https://example.invalid/x?code=ABCD".into(),
            minutes: 15,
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
            .find(|(_, h)| *h == Hit::Key('q'))
            .unwrap()
            .clone();
        assert_eq!(m.press((r.x + 1.0, r.y + 1.0)), None);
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
}
