//! What the touch controls are drawn with: Bedrock's buttons (when the player
//! agreed and they arrived intact), else icons picked at run time from the
//! game's own Assets.zip, else plain shapes and labels. The pictures go into
//! one RGBA sheet the renderer uploads beside the UI atlas; a vertex points
//! into it with a texture coordinate offset by [`SHEET_U`] (see `shader.wgsl`).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use aerie_assets::pack::Pack;
use image::RgbaImage;

/// Width and height of the sheet, in texels.
pub const SIZE: u32 = 1024;
/// One cell per picture.
const CELL: u32 = 128;
/// A picture's longest side in its cell (the rest is padding).
const FIT: u32 = 124;
/// The controls' pictures take the top half of the sheet; item icons the
/// bottom half, in smaller cells (`item_icon`).
const HALF: u32 = SIZE / 2;
const ITEM_CELL: u32 = 64;
/// How many item icons the bottom half holds.
pub const ITEM_ICONS: u32 = (SIZE / ITEM_CELL) * (HALF / ITEM_CELL);
/// Added to the u coordinate of a vertex that samples the sheet.
pub const SHEET_U: f32 = 2.0;

/// A picture the controls use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// The joystick's frame and knob.
    Stick,
    Knob,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    Up,
    Down,
    Sprint,
    Settings,
    /// The play buttons: no picture of their own yet (a label on a plate).
    Break,
    Place,
    Inventory,
    Fly,
    /// The plate other icons are drawn on.
    Plate,
}

/// Bedrock's buttons by the manifest's names (`assets/bedrock-buttons.json`):
/// whole buttons, plate included, up and pressed; the gear is an icon alone.
const BEDROCK: &[(&str, Icon, bool)] = &[
    ("stick", Icon::Stick, false),
    ("stick_knob", Icon::Knob, false),
    ("dpad_up", Icon::DpadUp, false),
    ("dpad_up_pressed", Icon::DpadUp, true),
    ("dpad_down", Icon::DpadDown, false),
    ("dpad_down_pressed", Icon::DpadDown, true),
    ("dpad_left", Icon::DpadLeft, false),
    ("dpad_left_pressed", Icon::DpadLeft, true),
    ("dpad_right", Icon::DpadRight, false),
    ("dpad_right_pressed", Icon::DpadRight, true),
    ("up", Icon::Up, false),
    ("up_pressed", Icon::Up, true),
    ("down", Icon::Down, false),
    ("down_pressed", Icon::Down, true),
    ("sprint", Icon::Sprint, false),
    ("sprint_pressed", Icon::Sprint, true),
    ("settings", Icon::Settings, false),
];

/// The names the manifest must hold.
#[cfg(test)]
pub const BEDROCK_NAMES: &[&str] = &[
    "stick",
    "stick_knob",
    "dpad_up",
    "dpad_up_pressed",
    "dpad_down",
    "dpad_down_pressed",
    "dpad_left",
    "dpad_left_pressed",
    "dpad_right",
    "dpad_right_pressed",
    "up",
    "up_pressed",
    "down",
    "down_pressed",
    "sprint",
    "sprint_pressed",
    "settings",
];

/// Where the game keeps the icons the fallback uses, in Assets.zip: for each
/// picture, the entries tried in order (the first one found is used). Read
/// at run time from the player's own copy; nothing of it is in the project.
const GAME: &[(Icon, bool, &[&str])] = &[
    (
        Icon::Plate,
        false,
        &["Common/UI/Custom/Common/SecondaryButton@2x.png"],
    ),
    (
        Icon::Plate,
        true,
        &[
            "Common/UI/Custom/Common/SecondaryButtonPressed@2x.png",
            "Common/UI/Custom/Common/SecondaryButtonHovered@2x.png",
        ],
    ),
    (
        Icon::DpadUp,
        false,
        &["Common/UI/Custom/Common/InputIconKeyUp_White@2x.png"],
    ),
    (
        Icon::DpadDown,
        false,
        &["Common/UI/Custom/Common/InputIconKeyDown_White@2x.png"],
    ),
    (
        Icon::DpadLeft,
        false,
        &["Common/UI/Custom/Common/InputIconKeyLeft_White@2x.png"],
    ),
    (
        Icon::DpadRight,
        false,
        &["Common/UI/Custom/Common/InputIconKeyRight_White@2x.png"],
    ),
    (
        Icon::Sprint,
        false,
        &["Common/UI/Custom/Common/RunicArrow@2x.png"],
    ),
    (
        Icon::Settings,
        false,
        &["Common/UI/Custom/Common/IconMaskSettings@2x.png"],
    ),
];

/// Which set the controls are drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bedrock,
    Game,
    /// Nothing found: shapes and labels.
    Plain,
}

/// The shared sheet: pixels and a version that grows with every change.
struct Sheet {
    px: Vec<u8>,
    version: u64,
}

static SHEET: Mutex<Option<Sheet>> = Mutex::new(None);

fn sheet() -> MutexGuard<'static, Option<Sheet>> {
    let mut g = SHEET.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| Sheet {
        px: vec![0; (SIZE * SIZE * 4) as usize],
        version: 1,
    });
    g
}

/// Gives `f` the sheet's version and its RGBA pixels; the renderer uploads
/// them when the version changed.
pub fn with_sheet<R>(f: impl FnOnce(u64, &[u8]) -> R) -> R {
    let g = sheet();
    let s = g.as_ref().unwrap();
    f(s.version, &s.px)
}

/// A picture's place in the sheet, as texture coordinates already offset by
/// [`SHEET_U`]: top-left and bottom-right; and its aspect (width / height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Uv {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub aspect: f32,
}

/// The pictures of one style, placed in the sheet.
pub struct Art {
    pub style: Style,
    uvs: HashMap<(Icon, bool), Uv>,
}

impl Art {
    /// No pictures: shapes and labels.
    pub fn plain() -> Self {
        Self {
            style: Style::Plain,
            uvs: HashMap::new(),
        }
    }

    /// Bedrock's buttons from their verified files (name to PNG bytes).
    pub fn bedrock(files: &HashMap<String, Vec<u8>>) -> Self {
        let pics = BEDROCK
            .iter()
            .filter_map(|(name, icon, pressed)| {
                let img = decode(files.get(*name)?)?;
                Some(((*icon, *pressed), img))
            })
            .collect();
        Self::place(Style::Bedrock, pics)
    }

    /// The fallback icons, read from the game's Assets.zip.
    pub fn read_game(pack: &Pack) -> Vec<((Icon, bool), RgbaImage)> {
        GAME.iter()
            .filter_map(|(icon, pressed, names)| {
                let img = names
                    .iter()
                    .find_map(|n| pack.read(n).ok().and_then(|b| decode(&b)))?;
                Some(((*icon, *pressed), img))
            })
            .collect()
    }

    /// The fallback from pictures [`Self::read_game`] found. The icons become
    /// white shapes (their alpha kept), so dark and coloured ones read alike
    /// on the plate; the plates stay as they are.
    pub fn game(pics: &[((Icon, bool), RgbaImage)]) -> Self {
        if pics.is_empty() {
            return Self::plain();
        }
        let pics = pics
            .iter()
            .map(|(key, img)| {
                let mut img = img.clone();
                if key.0 != Icon::Plate {
                    for p in img.pixels_mut() {
                        p.0[..3].copy_from_slice(&[255, 255, 255]);
                    }
                }
                (*key, img)
            })
            .collect();
        Self::place(Style::Game, pics)
    }

    /// Writes `pics` into the shared sheet (replacing what was there).
    fn place(style: Style, pics: Vec<((Icon, bool), RgbaImage)>) -> Self {
        let mut uvs = HashMap::new();
        let mut g = sheet();
        let s = g.as_mut().unwrap();
        s.px[..(SIZE * HALF * 4) as usize].fill(0);
        let per_row = SIZE / CELL;
        for (i, (key, img)) in pics.into_iter().enumerate() {
            let i = i as u32;
            if i >= per_row * (HALF / CELL) {
                break;
            }
            let img = fit(img);
            let (w, h) = img.dimensions();
            let (x0, y0) = (
                (i % per_row) * CELL + (CELL - w) / 2,
                (i / per_row) * CELL + (CELL - h) / 2,
            );
            for (x, y, p) in img.enumerate_pixels() {
                let o = (((y0 + y) * SIZE + x0 + x) * 4) as usize;
                s.px[o..o + 4].copy_from_slice(&p.0);
            }
            let sz = SIZE as f32;
            // Half a texel in, so the linear filter never reaches the padding.
            uvs.insert(
                key,
                Uv {
                    a: [SHEET_U + (x0 as f32 + 0.5) / sz, (y0 as f32 + 0.5) / sz],
                    b: [
                        SHEET_U + ((x0 + w) as f32 - 0.5) / sz,
                        ((y0 + h) as f32 - 0.5) / sz,
                    ],
                    aspect: w as f32 / h as f32,
                },
            );
        }
        s.version += 1;
        Self { style, uvs }
    }

    /// A picture, the pressed one falling back to the one at rest.
    pub fn get(&self, icon: Icon, pressed: bool) -> Option<Uv> {
        self.uvs
            .get(&(icon, pressed))
            .or_else(|| self.uvs.get(&(icon, false)))
            .copied()
    }

    /// A whole button (plate included), drawn as it is: Bedrock's.
    pub fn button(&self, icon: Icon, pressed: bool) -> Option<Uv> {
        if self.style != Style::Bedrock || icon == Icon::Settings {
            return None;
        }
        self.get(icon, pressed)
    }

    /// An icon drawn on a plate.
    pub fn glyph(&self, icon: Icon) -> Option<Uv> {
        let icon = match (self.style, icon) {
            (Style::Game, Icon::Up) => Icon::DpadUp,
            (Style::Game, Icon::Down) => Icon::DpadDown,
            (Style::Bedrock, Icon::Settings) | (Style::Game, _) => icon,
            _ => return None,
        };
        self.get(icon, false)
    }

    /// The plate under glyphs, when the set has one.
    pub fn plate(&self, pressed: bool) -> Option<Uv> {
        (self.style == Style::Game)
            .then(|| self.get(Icon::Plate, pressed))
            .flatten()
    }
}

/// Puts an item's icon in cell `n` of the sheet's bottom half (below
/// [`ITEM_ICONS`]) and gives its place; `None` clears the cell.
pub fn item_icon(n: u32, img: Option<&RgbaImage>) -> Option<Uv> {
    if n >= ITEM_ICONS {
        return None;
    }
    let per_row = SIZE / ITEM_CELL;
    let (cx, cy) = ((n % per_row) * ITEM_CELL, HALF + (n / per_row) * ITEM_CELL);
    let mut g = sheet();
    let s = g.as_mut().unwrap();
    for y in cy..cy + ITEM_CELL {
        let o = ((y * SIZE + cx) * 4) as usize;
        s.px[o..o + (ITEM_CELL * 4) as usize].fill(0);
    }
    s.version += 1;
    let img = img?;
    let (w, h) = img.dimensions();
    let long = w.max(h).max(1);
    let fit = ITEM_CELL - 4;
    let img = if long != fit {
        let (nw, nh) = ((w * fit / long).max(1), (h * fit / long).max(1));
        let filter = if long < fit {
            image::imageops::FilterType::Nearest
        } else {
            image::imageops::FilterType::Triangle
        };
        image::imageops::resize(img, nw, nh, filter)
    } else {
        img.clone()
    };
    let (w, h) = img.dimensions();
    let (x0, y0) = (cx + (ITEM_CELL - w) / 2, cy + (ITEM_CELL - h) / 2);
    for (x, y, p) in img.enumerate_pixels() {
        let o = (((y0 + y) * SIZE + x0 + x) * 4) as usize;
        s.px[o..o + 4].copy_from_slice(&p.0);
    }
    let sz = SIZE as f32;
    Some(Uv {
        a: [SHEET_U + (x0 as f32 + 0.5) / sz, (y0 as f32 + 0.5) / sz],
        b: [
            SHEET_U + ((x0 + w) as f32 - 0.5) / sz,
            ((y0 + h) as f32 - 0.5) / sz,
        ],
        aspect: w as f32 / h as f32,
    })
}

pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()
        .map(|i| i.to_rgba8())
}

/// Brings a picture to at most [`FIT`] on its long side: small pixel art grows
/// by a whole factor (sharp edges), large pictures shrink smoothly.
fn fit(img: RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let long = w.max(h).max(1);
    if long > FIT {
        let (nw, nh) = ((w * FIT / long).max(1), (h * FIT / long).max(1));
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
    } else if long * 2 <= FIT {
        let k = FIT / long;
        image::imageops::resize(&img, w * k, h * k, image::imageops::FilterType::Nearest)
    } else {
        img
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, c: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba(c));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_fit_their_cells() {
        assert_eq!(fit(RgbaImage::new(22, 22)).dimensions(), (110, 110));
        assert_eq!(fit(RgbaImage::new(64, 64)).dimensions(), (64, 64));
        assert_eq!(fit(RgbaImage::new(512, 256)).dimensions(), (124, 62));
        assert_eq!(fit(RgbaImage::new(48, 48)).dimensions(), (96, 96));
    }

    #[test]
    fn bedrock_buttons_are_whole_and_game_icons_sit_on_a_plate() {
        // Made-up pictures under the manifest's names.
        let mut files = HashMap::new();
        files.insert("up".to_owned(), png(22, 22, [1, 2, 3, 255]));
        files.insert("up_pressed".to_owned(), png(22, 22, [4, 5, 6, 255]));
        files.insert("settings".to_owned(), png(14, 14, [7, 8, 9, 255]));
        files.insert("broken".to_owned(), b"not a png".to_vec());
        let a = Art::bedrock(&files);
        assert_eq!(a.style, Style::Bedrock);
        let (up, held) = (a.button(Icon::Up, false), a.button(Icon::Up, true));
        assert!(up.is_some() && held.is_some() && up != held);
        // No pressed picture: the one at rest.
        assert!(a.button(Icon::Down, false).is_none());
        assert!(a.button(Icon::Settings, false).is_none());
        assert!(a.glyph(Icon::Settings).is_some());
        assert!(a.plate(false).is_none());
        let uv = up.unwrap();
        assert!(uv.a[0] >= SHEET_U && uv.b[0] <= SHEET_U + 1.0 && uv.b[1] <= 1.0);
        // The sheet holds the picture where the coordinates say.
        with_sheet(|_, px| {
            let x = ((uv.a[0] - SHEET_U) * SIZE as f32) as usize + 2;
            let y = (uv.a[1] * SIZE as f32) as usize + 2;
            let o = (y * SIZE as usize + x) * 4;
            assert!(px[o..o + 4] == [1, 2, 3, 255] || px[o..o + 4] == [4, 5, 6, 255]);
        });

        let plate = decode(&png(78, 78, [20, 20, 30, 255])).unwrap();
        let arrow = decode(&png(48, 48, [255, 255, 255, 255])).unwrap();
        let g = Art::game(&[
            ((Icon::Plate, false), plate),
            ((Icon::DpadUp, false), arrow),
        ]);
        assert_eq!(g.style, Style::Game);
        assert!(g.button(Icon::Up, false).is_none());
        assert_eq!(g.glyph(Icon::Up), g.get(Icon::DpadUp, false));
        assert!(g.plate(true).is_some());
        assert!(g.glyph(Icon::Settings).is_none());
        assert_eq!(Art::game(&[]).style, Style::Plain);
    }
}
