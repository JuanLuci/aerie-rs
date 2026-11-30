//! The free camera and what moves it: WASD and the mouse on a desktop, the
//! touch controls (`touch/`) on a touch screen: a joystick or D-pad moves,
//! a drag on the world looks, two buttons fly up and down and one goes fast.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use aerie_assets::pack::Pack;
use glam::Vec3;
use winit::keyboard::KeyCode;

use crate::gfx::{UiVertex, look_dir};
use crate::touch::art::{Art, Icon};
use crate::touch::popup::{self, Hit, Overlay, Panel};
use crate::touch::{ButtonArt, Settings, TouchControls, aim, bedrock};
use crate::ui::Ui;

/// Radians per pixel of mouse motion.
const MOUSE_LOOK: f32 = 0.0025;
/// The touch settings, in the app's folder.
const TOUCH_FILE: &str = "touch.json";

pub struct Controls {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// Blocks per second.
    pub speed: f32,
    held: Vec<KeyCode>,
    pub touch: TouchControls,
    overlay: Overlay,
    art: Art,
    /// The fallback icons found in Assets.zip (kept to switch back to them).
    game_icons: Vec<((Icon, bool), image::RgbaImage)>,
    /// The app's folder: the settings and Bedrock's buttons live there.
    data: Option<PathBuf>,
    fetching: Option<mpsc::Receiver<Result<(), String>>>,
    /// Whether anything but the network moved the camera.
    pub moved: bool,
    /// Set once a touch has been seen (at once on a phone): the controls are
    /// drawn then.
    pub touch_seen: bool,
}

impl Controls {
    pub fn new() -> Self {
        Self {
            pos: [0.0, 100.0, 0.0],
            yaw: 0.0,
            pitch: -0.3,
            speed: 14.0,
            held: Vec::new(),
            touch: TouchControls::default(),
            overlay: Overlay::default(),
            art: Art::plain(),
            game_icons: Vec::new(),
            data: None,
            fetching: None,
            moved: false,
            touch_seen: cfg!(target_os = "android"),
        }
    }

    /// Reads the touch settings from the app's folder `data` and picks the
    /// button art: Bedrock's if chosen and present, else the game's icons
    /// from `pack`.
    pub fn setup_touch(&mut self, data: &Path, pack: Option<&Pack>) {
        self.touch.settings = Settings::load(&data.join(TOUCH_FILE));
        self.data = Some(data.to_owned());
        self.game_icons = pack.map(Art::read_game).unwrap_or_default();
        self.pick_art();
    }

    fn save(&self) {
        if let Some(d) = &self.data
            && let Err(e) = self.touch.settings.save(&d.join(TOUCH_FILE))
        {
            log::warn!("could not save the touch settings: {e}");
        }
    }

    /// Draws with what the settings ask for and what is there; starts the
    /// download of Bedrock's buttons when they were chosen and are missing.
    fn pick_art(&mut self) {
        if self.touch.settings.button_art == ButtonArt::Bedrock
            && let Some(data) = self.data.clone()
        {
            if let Some(files) = bedrock::load(&data, &bedrock::Manifest::builtin()) {
                self.art = Art::bedrock(&files);
                return;
            }
            if self.fetching.is_none() {
                self.fetching = Some(bedrock::start(data));
            }
        }
        // Declined, not asked yet, offline or not arrived yet.
        self.art = Art::game(&self.game_icons);
    }

    pub fn eye(&self) -> Vec3 {
        Vec3::new(self.pos[0] as f32, self.pos[1] as f32, self.pos[2] as f32)
    }

    pub fn key(&mut self, code: KeyCode, down: bool) {
        self.held.retain(|k| *k != code);
        if down {
            self.held.push(code);
        }
    }

    /// Turns the camera: `dx` right, `dy` down, in radians.
    pub fn turn(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx;
        self.pitch = (self.pitch - dy).clamp(-1.55, 1.55);
        self.moved = true;
    }

    pub fn mouse(&mut self, dx: f32, dy: f32) {
        self.turn(dx * MOUSE_LOOK, dy * MOUSE_LOOK);
    }

    pub fn scroll(&mut self, lines: f32) {
        self.speed = (self.speed * 1.2f32.powf(lines)).clamp(2.0, 400.0);
    }

    /// A finger went down (`phase` 0), moved (1) or went up (2), at `at`
    /// pixels of a `size` surface. A link to open, when the finger asked for one.
    pub fn touch(
        &mut self,
        phase: u8,
        id: u64,
        at: (f32, f32),
        size: (f32, f32),
    ) -> Option<String> {
        self.touch_seen = true;
        let point = [at.0 / size.0.max(1.0), at.1 / size.1.max(1.0)];
        if phase == 0
            && let Some(hit) = self.overlay.press(at)
        {
            self.touch.ignore(id);
            return self.act(hit);
        }
        let d = self.touch.update(id, point, phase == 0, phase >= 2);
        if d != [0.0; 2] {
            let t = aim::camera_delta(d, size.0, size.1, &self.touch.settings);
            self.turn(t[0], t[1]);
        }
        None
    }

    /// A mouse click at `at` pixels: whether a panel took it, and a link to open.
    pub fn click(&mut self, at: (f32, f32)) -> (bool, Option<String>) {
        match self.overlay.press(at) {
            Some(hit) => (true, self.act(hit)),
            None => (false, None),
        }
    }

    /// Whether a panel is open (it takes the taps and clicks).
    #[allow(dead_code)]
    pub fn panel_open(&self) -> bool {
        self.overlay.panel.is_some()
    }

    /// Opens a panel (the screenshots show them).
    pub fn open_panel(&mut self, p: Panel) {
        self.overlay.panel = Some(p);
    }

    fn act(&mut self, hit: Hit) -> Option<String> {
        let panel = self.overlay.panel;
        match hit {
            Hit::Eula => return Some(popup::EULA_URL.to_owned()),
            Hit::Download => {
                self.touch.settings.button_art = ButtonArt::Bedrock;
                self.overlay.panel = None;
                self.save();
                self.pick_art();
            }
            Hit::NoThanks => {
                // From the settings, "no thanks" keeps what was there before.
                if self.touch.settings.button_art == ButtonArt::Ask {
                    self.touch.settings.button_art = ButtonArt::Game;
                    self.save();
                }
                self.overlay.panel = None;
                self.pick_art();
            }
            // Bedrock's buttons are only fetched after the question.
            Hit::Art(ButtonArt::Bedrock) => {
                if self.touch.settings.button_art != ButtonArt::Bedrock {
                    self.overlay.panel = Some(Panel::Consent);
                }
            }
            Hit::Art(a) => {
                self.touch.settings.button_art = a;
                self.save();
                self.pick_art();
            }
            Hit::Mode(m) => {
                self.touch.settings.mode = m;
                self.touch.clear();
                self.save();
            }
            Hit::Close => self.overlay.panel = None,
            Hit::Outside if panel == Some(Panel::Settings) => self.overlay.panel = None,
            Hit::Outside | Hit::Card => {}
        }
        None
    }

    /// Moves the camera for `dt` seconds on a `size` surface of `dp` pixels per dp.
    pub fn update(&mut self, dt: f32, size: (f32, f32), dp: f32) {
        self.touch.viewport(size.0, size.1, dp);
        if let Some(r) = self.fetching.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.fetching = None;
            if r.is_ok() {
                self.pick_art();
            }
        }
        if self.touch.settings_requested {
            self.touch.settings_requested = false;
            self.overlay.panel = Some(Panel::Settings);
        }
        // Asked once, before anything is downloaded, when touch is in use.
        if self.touch_seen
            && self.touch.settings.button_art == ButtonArt::Ask
            && self.overlay.panel.is_none()
        {
            self.overlay.panel = Some(Panel::Consent);
        }
        let t = self.touch.poll();
        let held = |k: KeyCode| self.held.contains(&k);
        let key = |a: KeyCode, b: KeyCode| held(a) as i32 as f32 - held(b) as i32 as f32;
        let fwd = key(KeyCode::KeyW, KeyCode::KeyS) + t.stick[1];
        let right = key(KeyCode::KeyD, KeyCode::KeyA) + t.stick[0];
        let up = (held(KeyCode::Space) || t.up) as i32 as f32
            - (held(KeyCode::ShiftLeft) || held(KeyCode::KeyC) || t.down) as i32 as f32;
        let mut speed = self.speed;
        if held(KeyCode::ControlLeft) || t.sprint {
            speed *= 4.0;
        }
        if fwd == 0.0 && right == 0.0 && up == 0.0 {
            return;
        }
        let v = motion(self.yaw, self.pitch, fwd, right, up) * speed * dt;
        for i in 0..3 {
            self.pos[i] += v[i] as f64;
        }
        self.moved = true;
    }

    /// The touch controls and any open panel, as shapes for the UI pass.
    pub fn ui(&mut self, size: (f32, f32)) -> Vec<UiVertex> {
        let mut ui: Ui<Hit> = Ui::new(size, false);
        if self.touch_seen {
            self.touch.draw(&mut ui, &self.art);
        }
        let s = &self.touch.settings;
        let ui = self.overlay.draw(s.button_art, s.mode, ui);
        let (verts, hits) = ui.finish();
        self.overlay.take_hits(hits);
        verts
    }

    /// Waits up to `limit` for a download of Bedrock's buttons under way (the
    /// screenshots, which draw one frame).
    pub fn wait_for_buttons(&mut self, limit: std::time::Duration) {
        if let Some(rx) = self.fetching.take()
            && let Ok(Ok(())) = rx.recv_timeout(limit)
        {
            self.pick_art();
        }
    }

    /// Which set the buttons are drawn with now (for the log and screenshots).
    pub fn art_style(&self) -> crate::touch::art::Style {
        self.art.style
    }
}

/// The velocity direction for forward, right and up amounts: forward along
/// the view, right level with the ground (to the camera's right), up straight up.
fn motion(yaw: f32, pitch: f32, fwd: f32, right: f32, up: f32) -> Vec3 {
    let f = look_dir(yaw, pitch);
    // The camera's right: forward turned a quarter clockwise seen from above.
    let r = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
    f * fwd + r * right + Vec3::Y * up
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_is_to_the_right_of_where_the_camera_looks() {
        for yaw in [0.0f32, 0.7, -2.0, 3.0] {
            for pitch in [0.0f32, 1.2, -1.2] {
                let f = look_dir(yaw, pitch);
                let r = motion(yaw, pitch, 0.0, 1.0, 0.0);
                // forward x up points right in a right-handed frame.
                let expect = f.cross(Vec3::Y).normalize();
                assert!(
                    (r - expect).length() < 1e-5,
                    "yaw {yaw} pitch {pitch}: {r} vs {expect}"
                );
            }
        }
        // Yaw 0 looks toward -Z: right is +X.
        assert!((motion(0.0, 0.0, 0.0, 1.0, 0.0) - Vec3::X).length() < 1e-6);
    }

    #[test]
    fn the_d_key_and_the_stick_both_fly_right() {
        let mut c = Controls::new();
        c.touch_seen = false;
        c.touch.settings.button_art = ButtonArt::Game;
        c.key(KeyCode::KeyD, true);
        c.update(1.0, (2400.0, 1080.0), 2.625);
        assert!(c.pos[0] > 1.0 && c.pos[2].abs() < 1e-4);
        c.key(KeyCode::KeyD, false);
        let x = c.pos[0];
        let home = c.touch.placement(crate::touch::Control::Move).center;
        let at = |p: [f32; 2]| (p[0] * 2400.0, p[1] * 1080.0);
        c.touch(0, 1, at(home), (2400.0, 1080.0));
        c.touch(1, 1, at([home[0] + 0.1, home[1]]), (2400.0, 1080.0));
        c.update(1.0, (2400.0, 1080.0), 2.625);
        assert!(c.pos[0] > x + 1.0, "{} -> {}", x, c.pos[0]);
    }

    #[test]
    fn a_drag_right_turns_right_and_the_up_button_flies_up() {
        let mut c = Controls::new();
        c.touch.settings.button_art = ButtonArt::Game;
        let size = (2400.0, 1080.0);
        c.update(0.0, size, 2.625);
        c.touch(0, 1, (1500.0, 500.0), size);
        c.touch(1, 1, (1700.0, 500.0), size);
        assert!(c.yaw < 0.0, "a positive yaw turns left");
        let up = c.touch.placement(crate::touch::Control::Up).center;
        c.touch(0, 2, (up[0] * size.0, up[1] * size.1), size);
        let y = c.pos[1];
        c.update(0.5, size, 2.625);
        assert!(c.pos[1] > y);
    }

    #[test]
    fn the_question_comes_once_and_the_answer_is_saved() {
        let dir = std::env::temp_dir().join(format!("aerie-input-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let size = (2400.0, 1080.0);
        let mut c = Controls::new();
        c.setup_touch(&dir, None);
        c.touch_seen = true;
        c.update(0.0, size, 2.625);
        assert!(c.panel_open());
        let _ = c.ui(size);
        // Taps on the world go to the panel while it is open.
        assert_eq!(c.touch(0, 1, (5.0, 5.0), size), None);
        assert!(c.panel_open());
        // The link.
        let eula = find(&mut c, size, |c, p| c.overlay.press(p) == Some(Hit::Eula));
        assert_eq!(c.touch(0, 2, eula, size).as_deref(), Some(popup::EULA_URL));
        let no = find(&mut c, size, |c, p| {
            c.overlay.press(p) == Some(Hit::NoThanks)
        });
        c.touch(0, 3, no, size);
        assert!(!c.panel_open());
        assert_eq!(c.touch.settings.button_art, ButtonArt::Game);
        c.update(0.0, size, 2.625);
        assert!(!c.panel_open(), "asked once");
        // Saved, and changed later from the settings button.
        let mut again = Controls::new();
        again.setup_touch(&dir, None);
        again.touch_seen = true;
        again.update(0.0, size, 2.625);
        assert_eq!(again.touch.settings.button_art, ButtonArt::Game);
        assert!(!again.panel_open(), "not asked again after a restart");
        let gear = again
            .touch
            .placement(crate::touch::Control::Settings)
            .center;
        again.touch(0, 1, (gear[0] * size.0, gear[1] * size.1), size);
        again.update(0.0, size, 2.625);
        assert_eq!(again.overlay.panel, Some(Panel::Settings));
        let bedrock = find(&mut again, size, |c, p| {
            c.overlay.press(p) == Some(Hit::Art(ButtonArt::Bedrock))
        });
        again.touch(0, 2, bedrock, size);
        // Choosing Bedrock asks the question first.
        assert_eq!(again.overlay.panel, Some(Panel::Consent));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A point (pixels) where `pred` holds, from the last laid-out panel.
    fn find(
        c: &mut Controls,
        size: (f32, f32),
        pred: impl Fn(&Controls, (f32, f32)) -> bool,
    ) -> (f32, f32) {
        let _ = c.ui(size);
        let mut y = 0.0;
        while y < size.1 {
            let mut x = 0.0;
            while x < size.0 {
                if pred(c, (x, y)) {
                    return (x, y);
                }
                x += 8.0;
            }
            y += 8.0;
        }
        panic!("not on screen");
    }
}
