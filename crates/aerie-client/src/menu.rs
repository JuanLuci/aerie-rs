//! The screens before the game: sign in, download, choose a server. Plain
//! text and boxes (`text.rs`); the real launcher comes later.

use std::time::{Duration, Instant};

use crate::gfx::UiVertex;
use crate::platform;
use crate::setup::Setup;
use crate::text::{Canvas, LINE, Rect, text_width, wrap};

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const DIM: [f32; 4] = [0.8, 0.85, 0.95, 1.0];
const GOLD: [f32; 4] = [1.0, 0.85, 0.4, 1.0];
const RED: [f32; 4] = [1.0, 0.55, 0.5, 1.0];
const PANEL: [f32; 4] = [0.0, 0.01, 0.04, 0.82];
const BUTTON: [f32; 4] = [0.2, 0.3, 0.5, 0.95];
const KEY: [f32; 4] = [0.15, 0.2, 0.32, 0.92];
const FIELD: [f32; 4] = [0.0, 0.0, 0.0, 0.7];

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

    pub fn draw(&mut self, size: (f32, f32)) -> Vec<UiVertex> {
        let mut c = Canvas::new(size);
        self.hits.clear();
        c.rect(
            Rect {
                x: 0.0,
                y: 0.0,
                w: size.0,
                h: size.1,
            },
            PANEL,
        );
        let u = (size.1 / 200.0).round().max(2.0);
        let m = u * 8.0;
        let mut y = m;
        let cx = size.0 / 2.0;
        c.text_centered(cx, y, u * 2.0, "Aerie", WHITE);
        y += LINE * u * 2.5;
        let cols = (((size.0 - 2.0 * m) / (6.0 * u)) as usize).max(10);
        match self.screen {
            Screen::SignIn => self.sign_in(&mut c, u, y, cols),
            Screen::Download => self.download(&mut c, u, y, cols),
            Screen::Server => self.server(&mut c, u, y, m),
            Screen::Failed => self.failed(&mut c, u, y, cols),
        }
        c.verts
    }

    /// A heading in larger type, wrapped to the screen; the y below it.
    fn heading(c: &mut Canvas, u: f32, y: f32, text: &str) -> f32 {
        let scale = u * 1.5;
        let cols = (((c.size.0 - 16.0 * u) / (6.0 * scale)) as usize).max(8);
        let mut y = y;
        for l in wrap(text, cols) {
            c.text_centered(c.size.0 / 2.0, y, scale, &l, WHITE);
            y += LINE * scale;
        }
        y + LINE * u * 0.8
    }

    fn lines(c: &mut Canvas, u: f32, mut y: f32, text: &str, cols: usize, color: [f32; 4]) -> f32 {
        for l in wrap(text, cols) {
            c.text_centered(c.size.0 / 2.0, y, u, &l, color);
            y += LINE * u;
        }
        y
    }

    fn sign_in(&mut self, c: &mut Canvas, u: f32, mut y: f32, cols: usize) {
        let cx = c.size.0 / 2.0;
        y = Self::heading(c, u, y, "Sign in with your Hytale account");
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
            Self::lines(c, u, y, t, cols, if self.retrying { GOLD } else { DIM });
            return;
        };
        y = Self::lines(c, u, y, "Open this page and type the code:", cols, DIM);
        y = Self::lines(c, u, y + u, &link, cols, GOLD);
        y += u * 2.0;
        let big = u * 3.0;
        c.text_centered(cx, y, big, &code, WHITE);
        y += LINE * big + u * 3.0;
        // Big buttons: the page opens with the code filled in.
        let mut buttons = vec![("Open sign-in page", Hit::OpenLink)];
        if self.can_copy {
            buttons.push(("Copy code", Hit::CopyCode));
        }
        let (scale, bh, pad, gap) = (u * 1.4, u * 22.0, u * 8.0, u * 6.0);
        let widths: Vec<f32> = buttons
            .iter()
            .map(|(t, _)| text_width(t, scale) + 2.0 * pad)
            .collect();
        let total = widths.iter().sum::<f32>() + gap * (buttons.len() - 1) as f32;
        let mut x = (cx - total / 2.0).max(u * 2.0);
        for ((label, hit), w) in buttons.into_iter().zip(widths) {
            let rect = Rect { x, y, w, h: bh };
            c.rect(rect, BUTTON);
            c.text_centered(
                cx_of(rect),
                y + (bh - 7.0 * scale) / 2.0,
                scale,
                label,
                WHITE,
            );
            self.hits.push((rect, hit));
            x += w + gap;
        }
        y += bh + u * 4.0;
        if let Some((text, until)) = &self.note
            && Instant::now() < *until
        {
            y = Self::lines(c, u, y, text, cols, GOLD);
        }
        let dots = ".".repeat((self.opened.elapsed().as_secs() % 3 + 1) as usize);
        let waiting = if self.retrying {
            "Connection lost, retrying...".to_owned()
        } else {
            format!("Waiting for you to sign in{dots}")
        };
        y = Self::lines(
            c,
            u,
            y,
            &waiting,
            cols,
            if self.retrying { GOLD } else { DIM },
        );
        Self::lines(
            c,
            u,
            y + u,
            &format!("The code works for {minutes} minutes."),
            cols,
            DIM,
        );
    }

    fn download(&mut self, c: &mut Canvas, u: f32, mut y: f32, cols: usize) {
        let cx = c.size.0 / 2.0;
        if let Some(name) = &self.user {
            y = Self::lines(c, u, y, &format!("Signed in as {name}"), cols, DIM);
            y += u * 3.0;
        }
        let title = if self.unpacking {
            "Unpacking the game files..."
        } else {
            "Downloading the game files"
        };
        y = Self::heading(c, u, y, title);
        if self.unpacking {
            return;
        }
        let w = (c.size.0 * 0.7).min(120.0 * u);
        let bar = Rect {
            x: cx - w / 2.0,
            y,
            w,
            h: u * 8.0,
        };
        c.rect(bar, FIELD);
        let frac = match self.total {
            Some(t) if t > 0 => (self.done as f32 / t as f32).clamp(0.0, 1.0),
            _ => 0.0,
        };
        c.rect(Rect { w: w * frac, ..bar }, [0.35, 0.75, 0.4, 1.0]);
        y += u * 12.0;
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
        y = Self::lines(c, u, y, &line, cols, WHITE);
        if self.retrying {
            y = Self::lines(
                c,
                u,
                y + u * 2.0,
                "Connection lost, retrying...",
                cols,
                GOLD,
            );
        }
        Self::lines(
            c,
            u,
            y + u * 6.0,
            "This happens once. If it stops, open the app again: it continues where it left off.",
            cols,
            DIM,
        );
    }

    fn server(&mut self, c: &mut Canvas, u: f32, mut y: f32, m: f32) {
        let w = c.size.0;
        let cx = w / 2.0;
        y = Self::heading(c, u, y, "Choose a server");
        // The field and the Join button side by side.
        let bh = u * 14.0;
        let join_w = u * 40.0;
        let field_w = (w - 2.0 * m - join_w - m / 2.0).min(u * 220.0);
        let total = field_w + m / 2.0 + join_w;
        let x0 = cx - total / 2.0;
        let field = Rect {
            x: x0,
            y,
            w: field_w,
            h: bh,
        };
        c.rect(field, FIELD);
        let shown = if self.address.is_empty() {
            c.text(
                field.x + u * 3.0,
                y + (bh - 7.0 * u) / 2.0,
                u,
                "host:port",
                [0.5, 0.55, 0.65, 1.0],
            );
            0.0
        } else {
            // The end of a long address stays visible.
            let max = ((field_w - u * 6.0) / (6.0 * u)) as usize;
            let skip = self.address.chars().count().saturating_sub(max);
            let t: String = self.address.chars().skip(skip).collect();
            c.text(field.x + u * 3.0, y + (bh - 7.0 * u) / 2.0, u, &t, WHITE);
            text_width(&t, u) + u
        };
        if (self.opened.elapsed().as_millis() / 500) % 2 == 0 {
            c.rect(
                Rect {
                    x: field.x + u * 3.0 + shown,
                    y: y + u * 2.0,
                    w: u,
                    h: bh - u * 4.0,
                },
                WHITE,
            );
        }
        let join = Rect {
            x: x0 + field_w + m / 2.0,
            y,
            w: join_w,
            h: bh,
        };
        let ready = !self.address.trim().is_empty();
        c.rect(join, if ready { [0.25, 0.55, 0.3, 1.0] } else { KEY });
        c.text_centered(
            join.x + join.w / 2.0,
            y + (bh - 7.0 * u) / 2.0,
            u * 1.2,
            "Join",
            if ready { WHITE } else { DIM },
        );
        self.hits.push((join, Hit::Join));
        y += bh + u * 3.0;
        let cols = (((w - 2.0 * m) / (6.0 * u)) as usize).max(10);
        if let Some(e) = self.error.clone() {
            y = Self::lines(c, u, y, &e, cols, RED);
        } else if !self.touch {
            y = Self::lines(
                c,
                u,
                y,
                &format!(
                    "Type the address and press Enter. Without a port, {DEFAULT_PORT} is used."
                ),
                cols,
                DIM,
            );
        }
        if self.touch {
            self.keys(c, u, y + u * 2.0, m);
        }
    }

    /// Letters, digits and the few signs an address has, as touch keys.
    fn keys(&mut self, c: &mut Canvas, u: f32, y: f32, m: f32) {
        let rows: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm.:_"];
        let (w, h) = c.size;
        let gap = u * 1.5;
        let kw = ((w - 2.0 * m) / 10.0 - gap).min(u * 30.0);
        let kh = ((h - y - m) / 5.0 - gap).clamp(u * 8.0, u * 22.0);
        let x0 = (w - 10.0 * (kw + gap) + gap) / 2.0;
        for (r, row) in rows.iter().enumerate() {
            for (i, ch) in row.chars().enumerate() {
                let rect = Rect {
                    x: x0 + i as f32 * (kw + gap),
                    y: y + r as f32 * (kh + gap),
                    w: kw,
                    h: kh,
                };
                c.rect(rect, KEY);
                c.text_centered(
                    rect.x + kw / 2.0,
                    rect.y + (kh - 7.0 * u * 1.2) / 2.0,
                    u * 1.2,
                    &ch.to_string(),
                    WHITE,
                );
                self.hits.push((rect, Hit::Key(ch)));
            }
        }
        let r = y + 4.0 * (kh + gap);
        for (i, (label, hit)) in [("Clear", Hit::Clear), ("Delete", Hit::Delete)]
            .into_iter()
            .enumerate()
        {
            let rect = Rect {
                x: x0 + i as f32 * (kw * 2.5 + gap),
                y: r,
                w: kw * 2.5,
                h: kh,
            };
            c.rect(rect, BUTTON);
            c.text_centered(
                rect.x + rect.w / 2.0,
                rect.y + (kh - 7.0 * u) / 2.0,
                u,
                label,
                WHITE,
            );
            self.hits.push((rect, hit));
        }
    }

    fn failed(&mut self, c: &mut Canvas, u: f32, mut y: f32, cols: usize) {
        let cx = c.size.0 / 2.0;
        y = Self::heading(c, u, y, "Something went wrong");
        let why = self.error.clone().unwrap_or_default();
        y = Self::lines(c, u, y, &why, cols, RED);
        let (bw, bh) = (u * 80.0, u * 14.0);
        let rect = Rect {
            x: cx - bw / 2.0,
            y: y + u * 8.0,
            w: bw,
            h: bh,
        };
        c.rect(rect, BUTTON);
        c.text_centered(
            cx,
            rect.y + (bh - 7.0 * u * 1.2) / 2.0,
            u * 1.2,
            "Try again",
            WHITE,
        );
        self.hits.push((rect, Hit::Retry));
    }
}

fn cx_of(r: Rect) -> f32 {
    r.x + r.w / 2.0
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
