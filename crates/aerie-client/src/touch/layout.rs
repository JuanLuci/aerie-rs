// Adapted from the Starling MIT snapshot (`crates/horizon-client-render/src/touch/layout.rs` at
// 97dd36553a), itself adapted from Starling's `android` branch (Vasysik and the Starling
// contributors). Copyright (c) 2026 Ludovic Marie and the Horizon contributors, MIT licence
// (`LICENSES/MIT-Horizon.txt`). Rewritten for Aerie's free camera: see THIRD_PARTY_NOTICES.md.

//! The touch layout: which on-screen controls exist, where each one sits for
//! each movement scheme, and the player's saved choices (`touch.json` in the
//! app's folder). Centres are fractions of the surface; sizes are fractions of
//! the layout unit (see [`super::TouchControls::unit`]), so a control stays
//! square on a wide phone and keeps its physical size on a tablet. Nothing
//! here reads input or draws.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// How the camera is moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// A joystick, analogue.
    #[default]
    Joystick,
    /// Four arrows; the middle flies down.
    Dpad,
}

impl Mode {
    #[cfg(test)]
    pub const ALL: [Self; 2] = [Self::Joystick, Self::Dpad];

    /// This mode's row in [`Settings::layouts`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// The on-screen controls. The order is the index into a layout row and into
/// `visibility`, so new controls go at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Move,
    /// Faster flight while held (or toggled).
    Sprint,
    Up,
    Down,
    /// Opens the touch settings.
    Settings,
    /// Breaks the block aimed at while held.
    Break,
    /// Places the held block (or uses what is aimed at).
    Place,
    /// Opens the inventory.
    Inventory,
    /// Starts or stops flying.
    Fly,
    /// Uses the block aimed at (doors, chests, benches).
    Use,
    /// Drops one of the held item.
    Drop,
    /// The held weapon's first ability (shown only when it has one).
    Ability,
}

pub const CONTROLS: usize = Control::ALL.len();

impl Control {
    pub const ALL: [Self; 12] = [
        Self::Move,
        Self::Sprint,
        Self::Up,
        Self::Down,
        Self::Settings,
        Self::Break,
        Self::Place,
        Self::Inventory,
        Self::Fly,
        Self::Use,
        Self::Drop,
        Self::Ability,
    ];
}

/// Where one control sits: its centre (0..1 of the surface), its size (a
/// fraction of the layout unit) and its opacity.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub center: [f32; 2],
    pub size: f32,
    pub opacity: f32,
}

impl Placement {
    pub const fn new(x: f32, y: f32, size: f32) -> Self {
        Self {
            center: [x, y],
            size,
            opacity: 0.7,
        }
    }

    /// Brings a value read from disk back on screen and into range.
    pub fn sanitize(&mut self) {
        self.size = finite_or(self.size, 0.15).clamp(0.05, 0.5);
        self.opacity = finite_or(self.opacity, 0.7).clamp(0.1, 1.0);
        for c in &mut self.center {
            *c = finite_or(*c, 0.5).clamp(0.02, 0.98);
        }
    }
}

/// `visibility` values: the scheme decides, always shown, always hidden.
pub const FOLLOW_SCHEME: u8 = 0;
pub const SHOWN: u8 = 1;
pub const HIDDEN: u8 = 2;

/// Which art the buttons are drawn with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ButtonArt {
    /// Not asked yet: the popup asks before anything is downloaded.
    #[default]
    Ask,
    /// Bedrock's touch buttons, downloaded on the device (the player agreed).
    Bedrock,
    /// Icons from the game's own Assets.zip.
    Game,
}

/// The player's touch settings, saved as JSON. Missing fields take their
/// defaults, so later options never reset a saved file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// Mirrors every control left to right.
    pub left_handed: bool,
    pub sprint_button: bool,
    /// The sprint button toggles instead of holding.
    pub sprint_toggle: bool,
    /// Pushing the joystick past its rim sprints.
    pub sprint_with_joystick: bool,
    /// The joystick appears where the finger lands, inside the dynamic area.
    pub dynamic_joystick: bool,
    /// The dynamic area's width, from the joystick's edge of the surface.
    pub dynamic_area_x: f32,
    /// The dynamic area's height, centred on the joystick (1: all of it).
    pub dynamic_area_y: f32,
    /// Per control: [`FOLLOW_SCHEME`], [`SHOWN`] or [`HIDDEN`].
    #[serde(deserialize_with = "visibility_or_short")]
    pub visibility: [u8; CONTROLS],
    /// One row of placements per [`Mode`], indexed by [`Control`].
    #[serde(deserialize_with = "layouts_or_short")]
    pub layouts: [[Placement; CONTROLS]; 2],
    /// Look speed of a drag: 1 turns 180 degrees across the long side.
    pub sensitivity: f32,
    pub sensitivity_horizontal: f32,
    pub sensitivity_vertical: f32,
    /// Scales every control without changing the saved sizes (0.5 to 2).
    pub button_scale: f32,
    pub button_art: ButtonArt,
    /// How frames reach the screen (kept here, with the panel's other
    /// choices).
    pub pacing: Pacing,
    /// How much of the world look is drawn.
    pub effects: Effects,
    /// Holding a finger still on the world breaks what is under it (off:
    /// the Break button breaks; a look thumb that rests a moment broke
    /// blocks out of sight).
    pub hold_to_break: bool,
}

/// The world look's costly parts: all of them, or none of the bloom, the
/// sunshafts and the sun's shadows (for slower devices).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effects {
    #[default]
    Full,
    Light,
}

/// How frames are handed to the screen: `Fifo` waits for the display (the
/// frame rate is its refresh rate), `Mailbox` and `Immediate` do not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pacing {
    #[default]
    Fifo,
    Mailbox,
    Immediate,
}

impl Pacing {
    pub const ALL: [Pacing; 3] = [Pacing::Fifo, Pacing::Mailbox, Pacing::Immediate];

    pub fn label(self) -> &'static str {
        match self {
            Pacing::Fifo => "Fifo",
            Pacing::Mailbox => "Mailbox",
            Pacing::Immediate => "Immediate",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        let mut layouts = [default_row(); 2];
        // The D-pad sits where the joystick does; down is its middle.
        layouts[Mode::Dpad.index()][Control::Down as usize] = Placement::new(0.14, 0.72, 0.113);
        layouts[Mode::Dpad.index()][Control::Up as usize] = Placement::new(0.90, 0.74, 0.17);
        Self {
            mode: Mode::Joystick,
            left_handed: false,
            sprint_button: true,
            sprint_toggle: false,
            sprint_with_joystick: false,
            dynamic_joystick: false,
            dynamic_area_x: 0.35,
            dynamic_area_y: 1.0,
            visibility: [FOLLOW_SCHEME; CONTROLS],
            layouts,
            sensitivity: 1.5,
            sensitivity_horizontal: 1.0,
            sensitivity_vertical: 1.0,
            button_scale: 1.0,
            button_art: ButtonArt::Ask,
            pacing: Pacing::Fifo,
            effects: Effects::Full,
            hold_to_break: false,
        }
    }
}

/// The factory placements of the joystick scheme.
fn default_row() -> [Placement; CONTROLS] {
    [
        Placement::new(0.14, 0.72, 0.34), // Move
        Placement::new(0.78, 0.84, 0.13), // Sprint
        Placement::new(0.90, 0.56, 0.17), // Up (jumps while walking)
        Placement::new(0.90, 0.82, 0.17), // Down
        Placement::new(0.96, 0.07, 0.10), // Settings
        Placement::new(0.78, 0.45, 0.15), // Break
        Placement::new(0.90, 0.33, 0.15), // Place
        Placement::new(0.25, 0.93, 0.10), // Inventory
        Placement::new(0.78, 0.25, 0.11), // Fly
        Placement::new(0.66, 0.36, 0.14), // Use
        Placement::new(0.27, 0.79, 0.10), // Drop
        Placement::new(0.66, 0.58, 0.13), // Ability
    ]
}

/// A file saved before some controls existed has shorter rows: what it has
/// is kept, the new controls get their factory values.
fn visibility_or_short<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[u8; CONTROLS], D::Error> {
    let v: Vec<u8> = Deserialize::deserialize(d)?;
    let mut out = [FOLLOW_SCHEME; CONTROLS];
    for (o, x) in out.iter_mut().zip(v) {
        *o = x;
    }
    Ok(out)
}

fn layouts_or_short<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<[[Placement; CONTROLS]; 2], D::Error> {
    let v: Vec<Vec<Placement>> = Deserialize::deserialize(d)?;
    let mut out = Settings::default().layouts;
    for (row, saved) in out.iter_mut().zip(v) {
        for (o, p) in row.iter_mut().zip(saved) {
            *o = p;
        }
    }
    Ok(out)
}

impl Settings {
    /// Reads `path`; a missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Self {
        let mut s: Self = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.sanitize();
        s
    }

    /// Writes `path` through a temporary file, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temp, path)
    }

    pub fn sanitize(&mut self) {
        for v in &mut self.visibility {
            if *v > HIDDEN {
                *v = FOLLOW_SCHEME;
            }
        }
        for p in self.layouts.iter_mut().flatten() {
            p.sanitize();
        }
        for v in [
            &mut self.sensitivity,
            &mut self.sensitivity_horizontal,
            &mut self.sensitivity_vertical,
        ] {
            *v = finite_or(*v, 1.0).clamp(0.1, 4.0);
        }
        self.button_scale = finite_or(self.button_scale, 1.0).clamp(0.5, 2.0);
        self.dynamic_area_x = finite_or(self.dynamic_area_x, 0.35).clamp(0.0, 1.0);
        self.dynamic_area_y = finite_or(self.dynamic_area_y, 1.0).clamp(0.0, 1.0);
    }

    pub fn visible(&self, c: Control) -> bool {
        match self.visibility[c as usize] {
            SHOWN => return true,
            HIDDEN => return false,
            _ => {}
        }
        match c {
            Control::Sprint => {
                self.sprint_button && self.mode != Mode::Dpad && !self.sprint_with_joystick
            }
            _ => true,
        }
    }

    /// Where a control is in the current scheme, mirrored for left hands.
    pub fn placement(&self, c: Control) -> Placement {
        let mut p = self.layouts[self.mode.index()][c as usize];
        if self.left_handed {
            p.center[0] = 1.0 - p.center[0];
        }
        p
    }
}

/// Whether `p` lies in the rectangle `[x, y, w, h]` (edges included).
pub fn contains([x, y, w, h]: [f32; 4], p: [f32; 2]) -> bool {
    (x..=x + w).contains(&p[0]) && (y..=y + h).contains(&p[1])
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("aerie-touch-{name}-{}.json", std::process::id()))
    }

    #[test]
    fn indices_match_layout_rows() {
        for (i, m) in Mode::ALL.into_iter().enumerate() {
            assert_eq!(m.index(), i);
        }
        for (i, c) in Control::ALL.into_iter().enumerate() {
            assert_eq!(c as usize, i);
        }
    }

    #[test]
    fn the_scheme_decides_the_sprint_button() {
        let mut s = Settings::default();
        assert!(s.visible(Control::Sprint));
        s.mode = Mode::Dpad;
        assert!(!s.visible(Control::Sprint));
        s.mode = Mode::Joystick;
        s.sprint_with_joystick = true;
        assert!(!s.visible(Control::Sprint));
        s.visibility[Control::Sprint as usize] = SHOWN;
        assert!(s.visible(Control::Sprint));
        s.visibility[Control::Up as usize] = HIDDEN;
        assert!(!s.visible(Control::Up));
    }

    #[test]
    fn settings_survive_a_save() {
        let mut s = Settings {
            mode: Mode::Dpad,
            left_handed: true,
            button_art: ButtonArt::Game,
            ..Settings::default()
        };
        s.visibility[Control::Settings as usize] = HIDDEN;
        let file = temp_file("save");
        s.save(&file).unwrap();
        let read = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read, s);
    }

    #[test]
    fn missing_bad_or_partial_files_fall_back_to_defaults() {
        assert_eq!(Settings::load(&temp_file("absent")), Settings::default());
        let file = temp_file("bad");
        std::fs::write(&file, b"{ not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
        std::fs::write(&file, br#"{"mode":"dpad","button_art":"bedrock"}"#).unwrap();
        let read = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read.mode, Mode::Dpad);
        assert_eq!(read.button_art, ButtonArt::Bedrock);
        assert_eq!(read.layouts, Settings::default().layouts);
        assert_eq!(read.sensitivity, Settings::default().sensitivity);
    }

    #[test]
    fn sanitize_brings_values_back_in_range() {
        let mut s = Settings {
            sensitivity: f32::INFINITY,
            sensitivity_horizontal: 9.0,
            sensitivity_vertical: 0.0,
            button_scale: f32::NAN,
            dynamic_area_x: -1.0,
            ..Settings::default()
        };
        s.visibility[0] = 9;
        s.layouts[0][0] = Placement {
            center: [f32::NAN, 7.0],
            size: 0.0,
            opacity: f32::INFINITY,
        };
        s.sanitize();
        assert_eq!(s.visibility[0], FOLLOW_SCHEME);
        assert_eq!(s.layouts[0][0].center, [0.5, 0.98]);
        assert_eq!(s.layouts[0][0].size, 0.05);
        assert_eq!(s.layouts[0][0].opacity, 0.7);
        assert_eq!(
            [
                s.sensitivity,
                s.sensitivity_horizontal,
                s.sensitivity_vertical
            ],
            [1.0, 4.0, 0.1]
        );
        assert_eq!([s.button_scale, s.dynamic_area_x], [1.0, 0.0]);
    }

    #[test]
    fn a_file_from_before_the_new_controls_keeps_its_choices() {
        let mut s = Settings::default();
        s.layouts[0][Control::Up as usize].center = [0.5, 0.5];
        s.visibility[Control::Down as usize] = HIDDEN;
        let mut v = serde_json::to_value(&s).unwrap();
        // Five controls, as saved before.
        for row in v["layouts"].as_array_mut().unwrap() {
            row.as_array_mut().unwrap().truncate(5);
        }
        v["visibility"].as_array_mut().unwrap().truncate(5);
        let file = temp_file("short");
        std::fs::write(&file, serde_json::to_vec(&v).unwrap()).unwrap();
        let read = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read.layouts[0][Control::Up as usize].center, [0.5, 0.5]);
        assert_eq!(read.visibility[Control::Down as usize], HIDDEN);
        assert_eq!(
            read.layouts[0][Control::Break as usize],
            Settings::default().layouts[0][Control::Break as usize]
        );
    }

    #[test]
    fn left_hands_mirror() {
        let mut s = Settings::default();
        let right = s.placement(Control::Up).center;
        s.left_handed = true;
        assert_eq!(s.placement(Control::Up).center, [1.0 - right[0], right[1]]);
    }

    #[test]
    fn factory_placements_are_already_sane() {
        let s = Settings::default();
        for row in s.layouts {
            for p in row {
                let mut q = p;
                q.sanitize();
                assert_eq!(q, p);
            }
        }
    }
}
