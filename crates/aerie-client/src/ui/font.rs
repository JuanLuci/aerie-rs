//! TrueType text: the bundled faces, measuring, wrapping and the cache of
//! rasterised glyphs (one entry per face, size and character, packed in the
//! atlas). `ab_glyph` outlines and rasterises; it does no shaping, which is
//! fine for Latin, Cyrillic and Greek.

use std::collections::HashMap;
use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};

use super::atlas::{Atlas, Slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Regular,
    SemiBold,
    /// Codes and counts.
    Mono,
}

static REGULAR: &[u8] = include_bytes!("../../assets/fonts/Geist-Regular.ttf");
static SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Geist-SemiBold.ttf");
static MONO: &[u8] = include_bytes!("../../assets/fonts/GeistMono-Regular.ttf");

fn font(face: Face) -> &'static FontRef<'static> {
    static FONTS: OnceLock<[FontRef<'static>; 3]> = OnceLock::new();
    let f = FONTS.get_or_init(|| {
        let load = |b: &'static [u8]| FontRef::try_from_slice(b).expect("a bundled font loads");
        [load(REGULAR), load(SEMIBOLD), load(MONO)]
    });
    &f[face as usize]
}

/// The scale that makes one em `px` pixels tall.
fn scale(f: &FontRef<'_>, px: f32) -> PxScale {
    let upem = f.units_per_em().unwrap_or(1000.0);
    PxScale::from(px * f.height_unscaled() / upem)
}

/// Sizes are cached to a quarter pixel.
fn quant(px: f32) -> u32 {
    (px * 4.0).round().max(4.0) as u32
}

/// Ascent and descent (positive) of a face at `px`.
pub fn metrics(face: Face, px: f32) -> (f32, f32) {
    let f = font(face);
    let s = f.as_scaled(scale(f, px));
    (s.ascent(), -s.descent())
}

/// The width of `text` on one line.
pub fn width(face: Face, px: f32, text: &str) -> f32 {
    let f = font(face);
    let s = f.as_scaled(scale(f, px));
    let mut w = 0.0;
    let mut prev = None;
    for c in text.chars() {
        let id = s.glyph_id(c);
        if let Some(p) = prev {
            w += s.kern(p, id);
        }
        w += s.h_advance(id);
        prev = Some(id);
    }
    w
}

/// Cuts `text` into lines no wider than `max` (pixels): at spaces where it
/// can, inside a word when the word alone is too wide (an address).
pub fn wrap(face: Face, px: f32, text: &str, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let space = width(face, px, " ");
    let mut cur_w = 0.0;
    for word in text.split_whitespace() {
        let mut word = word.to_owned();
        let mut ww = width(face, px, &word);
        while ww > max && word.chars().count() > 1 {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            // The longest head that fits (at least one character).
            let mut cut = word
                .char_indices()
                .map(|(i, _)| i)
                .skip(1)
                .collect::<Vec<_>>();
            cut.push(word.len());
            let mut head = cut[0];
            for &i in &cut {
                if width(face, px, &word[..i]) > max {
                    break;
                }
                head = i;
            }
            lines.push(word[..head].to_owned());
            word = word[head..].to_owned();
            ww = width(face, px, &word);
        }
        if !cur.is_empty() && cur_w + space + ww > max {
            lines.push(std::mem::take(&mut cur));
        }
        if cur.is_empty() {
            cur_w = ww;
        } else {
            cur.push(' ');
            cur_w += space + ww;
        }
        cur.push_str(&word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// The end of `text` that fits in `max` pixels (a field shows what was typed
/// last).
pub fn tail(face: Face, px: f32, text: &str, max: f32) -> &str {
    // Linear search from the front; addresses are short.
    for (i, _) in text.char_indices() {
        if width(face, px, &text[i..]) <= max {
            return &text[i..];
        }
    }
    &text[text.len()..]
}

/// A glyph in the atlas and where it sits against the pen.
#[derive(Clone, Copy, Debug)]
pub struct Cached {
    pub slot: Slot,
    /// Offset of the bitmap's top-left from the pen on the baseline, pixels.
    pub dx: i32,
    pub dy: i32,
}

#[derive(Default)]
pub struct GlyphCache {
    map: HashMap<(Face, u32, char), Option<Cached>>,
}

impl GlyphCache {
    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// The glyph for `c` (None for a blank), rasterised on first use. Returns
    /// `Err(())` when the atlas is full.
    pub fn get(
        &mut self,
        atlas: &mut Atlas,
        face: Face,
        px: f32,
        c: char,
    ) -> Result<Option<Cached>, ()> {
        let key = (face, quant(px), c);
        if let Some(g) = self.map.get(&key) {
            return Ok(*g);
        }
        let f = font(face);
        let sc = scale(f, key.1 as f32 / 4.0);
        let g = f.glyph_id(c).with_scale_and_position(sc, point(0.0, 0.0));
        let out = match f.outline_glyph(g) {
            None => None,
            Some(o) => {
                let b = o.px_bounds();
                let (w, h) = (
                    (b.max.x - b.min.x).ceil() as u32,
                    (b.max.y - b.min.y).ceil() as u32,
                );
                if w == 0 || h == 0 {
                    None
                } else {
                    let slot = atlas.alloc(w, h).ok_or(())?;
                    let mut cov = vec![0u8; (w * h) as usize];
                    o.draw(|x, y, v| {
                        if x < w && y < h {
                            cov[(y * w + x) as usize] = (v * 255.0).round() as u8;
                        }
                    });
                    atlas.put(slot, &cov);
                    Some(Cached {
                        slot,
                        dx: b.min.x.floor() as i32,
                        dy: b.min.y.floor() as i32,
                    })
                }
            }
        };
        self.map.insert(key, out);
        Ok(out)
    }
}

/// How far the pen moves after `c` (and the kerning before the next).
pub fn advance(face: Face, px: f32, c: char, next: Option<char>) -> f32 {
    let f = font(face);
    let s = f.as_scaled(scale(f, px));
    let id = s.glyph_id(c);
    let mut a = s.h_advance(id);
    if let Some(n) = next {
        a += s.kern(id, s.glyph_id(n));
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_in_proportion_to_the_size() {
        let a = width(Face::Regular, 16.0, "Join the server");
        let b = width(Face::Regular, 32.0, "Join the server");
        assert!((b / a - 2.0).abs() < 0.02, "{a} {b}");
        assert!(a > 60.0 && a < 150.0, "{a}");
        // The code face has equal widths.
        assert_eq!(
            width(Face::Mono, 20.0, "iiii"),
            width(Face::Mono, 20.0, "WWWW")
        );
        assert!(width(Face::SemiBold, 16.0, "Join") > width(Face::Regular, 16.0, "Jo"));
    }

    #[test]
    fn wraps_at_spaces_and_cuts_long_words() {
        let w = width(Face::Regular, 16.0, "aaaa bbbb") - 1.0;
        let lines = wrap(Face::Regular, 16.0, "aaaa bbbb cccc", w);
        assert_eq!(lines, ["aaaa", "bbbb", "cccc"]);
        let long = "x".repeat(60);
        let cut = wrap(Face::Regular, 16.0, &long, 100.0);
        assert!(cut.len() > 1);
        assert!(cut.iter().all(|l| width(Face::Regular, 16.0, l) <= 100.0));
        assert_eq!(cut.concat(), long);
        assert!(wrap(Face::Regular, 16.0, "", 100.0).is_empty());
    }

    #[test]
    fn the_tail_keeps_the_end_in_view() {
        let t = "play.example.org:5540";
        let max = width(Face::Regular, 16.0, "ple.org:5540");
        let shown = tail(Face::Regular, 16.0, t, max);
        assert!(shown.ends_with("org:5540") && shown.len() < t.len());
        assert_eq!(tail(Face::Regular, 16.0, t, 10_000.0), t);
    }

    #[test]
    fn every_printable_character_and_some_accents_have_glyphs() {
        let mut atlas = Atlas::new();
        let mut cache = GlyphCache::default();
        for c in (' '..='~').chain("áéíõçñüßЖжΩλ".chars()) {
            let g = cache.get(&mut atlas, Face::Regular, 18.0, c).unwrap();
            assert_eq!(g.is_none(), c == ' ', "{c}");
        }
        // Asking again gives the same slot and draws nothing new.
        let v = atlas.version;
        let g = cache.get(&mut atlas, Face::Regular, 18.0, 'a').unwrap();
        let g2 = cache.get(&mut atlas, Face::Regular, 18.0, 'a').unwrap();
        assert_eq!(g.unwrap().slot, g2.unwrap().slot);
        assert_eq!(atlas.version, v);
    }
}
