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
use crate::touch::{ButtonArt, Pacing, Settings, TouchControls, aim, bedrock};
use crate::ui::Ui;

/// Radians per pixel of mouse motion.
const MOUSE_LOOK: f32 = 0.0025;
/// Two presses of the jump key closer than this start or stop flying.
const DOUBLE_JUMP: std::time::Duration = std::time::Duration::from_millis(300);

/// What the player asks for this frame, beyond looking around: how to
/// move (each -1 to 1), and the actions since the last frame.
#[derive(Clone, Debug, Default)]
pub struct Intent {
    pub forward: f32,
    pub right: f32,
    pub up: f32,
    pub sprint: bool,
    /// Jump held (space, or the up button while walking).
    pub jump: bool,
    /// Breaking is held, and where (a touch hold: a point of the screen,
    /// 0..1; `None`: the crosshair).
    pub breaking: bool,
    pub break_at: Option<[f32; 2]>,
    /// Places (or uses) asked for since the last frame, and where.
    pub place: u32,
    pub place_at: Option<[f32; 2]>,
    /// A hotbar slot chosen (number keys), or scrolled by this many.
    pub select: Option<i32>,
    pub scroll: i32,
    pub inventory: bool,
    pub fly: bool,
    /// Use the block aimed at (F, or the touch prompt), since the last frame.
    pub use_block: bool,
    /// The bindings still down (spec client-09: a held button may start
    /// its chain again): place (secondary), use, pick.
    pub place_held: bool,
    pub use_held: bool,
    pub pick_held: bool,
    /// The break (primary) button and the pick button went down since the
    /// last frame (a click quicker than a frame still counts).
    pub break_pressed: bool,
    pub pick: bool,
    /// Q: the held weapon's first ability (its signature move); left Alt:
    /// dodge. Pressed since the last frame, and down now.
    pub ability1: bool,
    /// G: drop one of the held item; with Ctrl, the whole stack.
    pub drop: bool,
    pub drop_all: bool,
    pub ability1_held: bool,
    pub dodge: bool,
    pub dodge_held: bool,
    /// F3: the debug screen; F4: the frame graph (toggled).
    pub debug_screen: bool,
    pub debug_graph: bool,
}
/// The touch settings, in the app's folder.
pub const TOUCH_FILE: &str = "touch.json";

pub struct Controls {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// Blocks per second.
    pub speed: f32,
    /// The camera behind the player (V) instead of at its eyes.
    pub third_person: bool,
    /// Where the aim's ray starts when not at the eyes (third person:
    /// over the shoulder, on the camera's line).
    pub aim_from: Option<[f64; 3]>,
    held: Vec<KeyCode>,
    pub touch: TouchControls,
    /// The frame pacings the screen offers (the app fills it in).
    pub pacings: Vec<Pacing>,
    overlay: Overlay,
    art: Art,
    /// The fallback icons found in Assets.zip (kept to switch back to them).
    game_icons: Vec<((Icon, bool), image::RgbaImage)>,
    /// The app's folder: the settings and Bedrock's buttons live there.
    data: Option<PathBuf>,
    fetching: Option<mpsc::Receiver<Result<(), String>>>,
    /// What Bedrock's buttons must be (the built-in manifest; tests swap it).
    manifest: bedrock::Manifest,
    /// Whether anything but the network moved the camera.
    pub moved: bool,
    /// Set once a touch has been seen (at once on a phone): the controls are
    /// drawn then.
    pub touch_seen: bool,
    /// The player walks and acts (`play`): `update` leaves the moving to it
    /// and fills `intent`. Off: the free camera.
    pub playing: bool,
    pub intent: Intent,
    /// Mouse buttons held: break (left), place (right), pick (middle).
    mouse_break: bool,
    mouse_place: bool,
    mouse_pick: bool,
    last_jump: Option<std::time::Instant>,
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
            pacings: Vec::new(),
            overlay: Overlay::default(),
            art: Art::plain(),
            game_icons: Vec::new(),
            data: None,
            fetching: None,
            manifest: bedrock::Manifest::builtin(),
            moved: false,
            touch_seen: cfg!(target_os = "android"),
            playing: false,
            intent: Intent::default(),
            mouse_break: false,
            mouse_place: false,
            mouse_pick: false,
            last_jump: None,
            third_person: false,
            aim_from: None,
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
            if let Some(files) = bedrock::load(&data, &self.manifest) {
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

    /// The touch prompt asked to use the block aimed at.
    pub fn use_block(&mut self) {
        self.intent.use_block = true;
    }

    /// Lets go of every held key (a screen took the keyboard).
    pub fn release_keys(&mut self) {
        self.held.clear();
    }

    pub fn key(&mut self, code: KeyCode, down: bool) {
        let repeat = down && self.held.contains(&code);
        self.held.retain(|k| *k != code);
        if down {
            self.held.push(code);
        }
        if !down || repeat {
            return;
        }
        const DIGITS: [KeyCode; 9] = [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ];
        if let Some(n) = DIGITS.iter().position(|k| *k == code) {
            self.intent.select = Some(n as i32);
        }
        match code {
            KeyCode::KeyE | KeyCode::Tab => self.intent.inventory = true,
            // F uses what is aimed at (doors, benches, chests), as in the
            // game; flying is a double jump.
            KeyCode::KeyF => self.intent.use_block = true,
            KeyCode::KeyQ => self.intent.ability1 = true,
            KeyCode::KeyG => {
                self.intent.drop = true;
                self.intent.drop_all = self.held.contains(&KeyCode::ControlLeft)
                    || self.held.contains(&KeyCode::ControlRight);
            }
            KeyCode::KeyV => self.third_person = !self.third_person,
            KeyCode::AltLeft => self.intent.dodge = true,
            KeyCode::F3 => self.intent.debug_screen = true,
            KeyCode::F4 => self.intent.debug_graph = true,
            KeyCode::Space => {
                let now = std::time::Instant::now();
                if self.last_jump.is_some_and(|t| now - t < DOUBLE_JUMP) {
                    self.intent.fly = true;
                    self.last_jump = None;
                } else {
                    self.last_jump = Some(now);
                }
            }
            _ => {}
        }
    }

    /// A mouse button while the mouse is grabbed: left breaks while held,
    /// right places.
    pub fn mouse_button(&mut self, left: bool, down: bool) {
        if left {
            self.mouse_break = down;
            self.intent.break_pressed |= down;
        } else {
            self.mouse_place = down;
            if down {
                self.intent.place += 1;
                self.intent.place_at = None;
            }
        }
    }

    /// The middle mouse button: pick the block aimed at.
    pub fn mouse_pick(&mut self, down: bool) {
        self.mouse_pick = down;
        self.intent.pick |= down;
    }

    /// Lets go of every mouse button (the mouse was released).
    pub fn release_mouse(&mut self) {
        self.mouse_break = false;
        self.mouse_place = false;
        self.mouse_pick = false;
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
        if self.playing {
            // Down the wheel is the next slot.
            self.intent.scroll -= lines.signum() as i32;
            return;
        }
        self.speed = (self.speed * 1.2f32.powf(lines)).clamp(2.0, 400.0);
    }

    /// Takes this frame's actions (the movement stays until the next update).
    pub fn take_actions(&mut self) -> Intent {
        let i = self.intent.clone();
        self.intent.place = 0;
        self.intent.place_at = None;
        self.intent.select = None;
        self.intent.scroll = 0;
        self.intent.inventory = false;
        self.intent.fly = false;
        self.intent.use_block = false;
        self.intent.break_pressed = false;
        self.intent.pick = false;
        self.intent.ability1 = false;
        self.intent.dodge = false;
        self.intent.drop = false;
        self.intent.drop_all = false;
        self.intent.debug_screen = false;
        self.intent.debug_graph = false;
        i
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

    /// Whether Bedrock's buttons are in the app's folder and intact.
    fn buttons_installed(&self) -> bool {
        self.data
            .as_deref()
            .is_some_and(|d| bedrock::installed(d, &self.manifest))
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
            // Already there and intact: just used. Missing or damaged: the
            // question first, since only then is anything downloaded.
            Hit::Art(ButtonArt::Bedrock) => {
                if self.touch.settings.button_art != ButtonArt::Bedrock {
                    if self.buttons_installed() {
                        self.touch.settings.button_art = ButtonArt::Bedrock;
                        self.save();
                        self.pick_art();
                    } else {
                        self.overlay.panel = Some(Panel::Consent);
                    }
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
            Hit::Pacing(p) => {
                self.touch.settings.pacing = p;
                self.save();
            }
            Hit::Effects(e) => {
                self.touch.settings.effects = e;
                self.save();
            }
            Hit::HoldToBreak(on) => {
                self.touch.settings.hold_to_break = on;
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
        // The first choice is asked on the setup screens (`menu.rs`), never
        // here: not asked yet draws the game's icons and asks nothing.
        let t = self.touch.poll();
        let held = |k: KeyCode| self.held.contains(&k);
        let key = |a: KeyCode, b: KeyCode| held(a) as i32 as f32 - held(b) as i32 as f32;
        let fwd = (key(KeyCode::KeyW, KeyCode::KeyS) + t.stick[1]).clamp(-1.0, 1.0);
        let right = (key(KeyCode::KeyD, KeyCode::KeyA) + t.stick[0]).clamp(-1.0, 1.0);
        let up = (held(KeyCode::Space) || t.up) as i32 as f32
            - (held(KeyCode::ShiftLeft) || held(KeyCode::KeyC) || t.down) as i32 as f32;
        let sprint = held(KeyCode::ControlLeft) || held(KeyCode::ShiftRight) || t.sprint;
        if self.playing {
            let i = &mut self.intent;
            (i.forward, i.right, i.up, i.sprint) = (fwd, right, up, sprint);
            i.jump = held(KeyCode::Space) || t.up;
            i.breaking = self.mouse_break || t.break_held || t.hold.is_some();
            i.break_at = t.hold;
            if t.place {
                i.place += 1;
                i.place_at = None;
            }
            if let Some(at) = t.tap {
                // A tap on the world places (or uses) where it landed.
                i.place += 1;
                i.place_at = Some(at);
            }
            i.inventory |= t.inventory;
            i.fly |= t.fly;
            i.use_block |= t.use_block;
            i.drop |= t.drop;
            i.ability1 |= t.ability;
            i.place_held = self.mouse_place;
            i.use_held = held(KeyCode::KeyF);
            i.ability1_held = held(KeyCode::KeyQ);
            i.dodge_held = held(KeyCode::AltLeft);
            i.pick_held = self.mouse_pick;
            return;
        }
        let mut speed = self.speed;
        if sprint {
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
        let now = popup::Choices {
            art: s.button_art,
            mode: s.mode,
            pacing: s.pacing,
            offered: &self.pacings,
            effects: s.effects,
            hold_to_break: s.hold_to_break,
        };
        let ui = self.overlay.draw(now, ui);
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

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aerie-input-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SIZE: (f32, f32) = (2400.0, 1080.0);

    /// Taps the gear and waits a frame: the settings panel is open.
    fn open_settings(c: &mut Controls) {
        let gear = c.touch.placement(crate::touch::Control::Settings).center;
        c.touch(0, 1, (gear[0] * SIZE.0, gear[1] * SIZE.1), SIZE);
        c.update(0.0, SIZE, 2.625);
        assert_eq!(c.overlay.panel, Some(Panel::Settings));
    }

    fn tap(c: &mut Controls, id: u64, hit: Hit) -> Option<String> {
        let at = find(c, SIZE, |c, p| c.overlay.press(p) == Some(hit));
        c.touch(0, id, at, SIZE)
    }

    #[test]
    fn the_first_choice_is_never_asked_in_the_game() {
        let dir = temp("first");
        let mut c = Controls::new();
        c.setup_touch(&dir, None);
        c.touch_seen = true;
        assert_eq!(c.touch.settings.button_art, ButtonArt::Ask);
        for _ in 0..3 {
            c.update(0.0, SIZE, 2.625);
            let _ = c.ui(SIZE);
        }
        assert!(
            !c.panel_open(),
            "not asked yet is asked on the setup screens"
        );
        assert_eq!(c.art_style(), crate::touch::art::Style::Plain);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_choice_already_made_brings_no_popup_in_the_game() {
        let dir = temp("chosen");
        for art in [ButtonArt::Game, ButtonArt::Bedrock] {
            // As the setup screen saves it.
            let s = Settings {
                button_art: art,
                ..Settings::default()
            };
            s.save(&dir.join(TOUCH_FILE)).unwrap();
            let mut c = Controls::new();
            c.manifest = bedrock::install_fake(&dir);
            c.setup_touch(&dir, None);
            c.touch_seen = true;
            c.update(0.0, SIZE, 2.625);
            let _ = c.ui(SIZE);
            assert!(!c.panel_open(), "{art:?}");
            assert_eq!(c.touch.settings.button_art, art);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installed_buttons_are_switched_back_to_without_a_popup() {
        let dir = temp("installed");
        let s = Settings {
            button_art: ButtonArt::Game,
            ..Settings::default()
        };
        s.save(&dir.join(TOUCH_FILE)).unwrap();
        let mut c = Controls::new();
        c.manifest = bedrock::install_fake(&dir);
        c.setup_touch(&dir, None);
        c.touch_seen = true;
        c.update(0.0, SIZE, 2.625);
        open_settings(&mut c);
        tap(&mut c, 2, Hit::Art(ButtonArt::Bedrock));
        assert_eq!(c.overlay.panel, Some(Panel::Settings), "no question");
        assert_eq!(c.touch.settings.button_art, ButtonArt::Bedrock);
        assert_eq!(c.art_style(), crate::touch::art::Style::Bedrock);
        assert!(c.fetching.is_none(), "nothing downloaded");
        assert_eq!(
            Settings::load(&dir.join(TOUCH_FILE)).button_art,
            ButtonArt::Bedrock,
            "saved"
        );
        // Back to the game's icons, then a damaged file: now it asks.
        tap(&mut c, 3, Hit::Art(ButtonArt::Game));
        assert_eq!(c.touch.settings.button_art, ButtonArt::Game);
        std::fs::write(bedrock::folder(&dir).join("up.png"), b"changed").unwrap();
        tap(&mut c, 4, Hit::Art(ButtonArt::Bedrock));
        assert_eq!(c.overlay.panel, Some(Panel::Consent));
        assert_eq!(c.touch.settings.button_art, ButtonArt::Game);
        // Taps on the world go to the question while it is open.
        assert_eq!(c.touch(0, 5, (5.0, 5.0), SIZE), None);
        assert!(c.panel_open());
        assert_eq!(tap(&mut c, 6, Hit::Eula).as_deref(), Some(popup::EULA_URL));
        // "No thanks" keeps what was there.
        tap(&mut c, 7, Hit::NoThanks);
        assert!(!c.panel_open());
        assert_eq!(c.touch.settings.button_art, ButtonArt::Game);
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
