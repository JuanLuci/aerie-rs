//! The look: colours, type scale, spacing and radii, in dp. The values are
//! the dark palette and the scales of the design system the toolkit follows
//! (see THIRD_PARTY_NOTICES.md), trimmed to what the launcher screens use.

pub type Color = [f32; 4];

/// `0xRRGGBB` (as designed, in sRGB) and an opacity, as the linear colour the
/// renderer expects for an sRGB target.
pub fn rgba(hex: u32, alpha: f32) -> Color {
    let c = |shift: u32| {
        let v = ((hex >> shift) & 0xff) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [c(16), c(8), c(0), alpha]
}

/// The palette: one of each role (not every role is used by a screen yet).
#[allow(dead_code)]
pub struct Palette {
    pub page: u32,
    /// Fields, tracks, plates.
    pub plate_soft: u32,
    /// Buttons and pressed plates.
    pub plate: u32,
    pub surface: u32,
    /// Outlines and rules.
    pub rule: u32,
    pub ink: u32,
    pub ink_soft: u32,
    pub muted: u32,
    /// The main action, links, progress.
    pub accent: u32,
    pub on_accent: u32,
    pub danger: u32,
    pub success: u32,
    pub warn: u32,
}

pub const DARK: Palette = Palette {
    page: 0x0d0e13,
    plate_soft: 0x181a22,
    plate: 0x20222c,
    surface: 0x16181f,
    rule: 0x2d303b,
    ink: 0xecedf3,
    ink_soft: 0xc5c7d1,
    muted: 0x8b8f9c,
    accent: 0x9a86ff,
    on_accent: 0x0d0e13,
    danger: 0xf07a68,
    success: 0x45c27a,
    warn: 0xf0b84f,
};

/// Text sizes, dp.
pub mod size {
    pub const CAPTION: f32 = 14.0;
    pub const BODY: f32 = 16.0;
    pub const LABEL: f32 = 17.0;
    pub const HEADING: f32 = 24.0;
    pub const DISPLAY: f32 = 44.0;
}

/// Spacing scale, dp.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
}

/// Corner radii, dp.
pub mod radius {
    pub const CONTROL: f32 = 10.0;
    pub const PILL: f32 = 999.0;
}

/// Control heights, dp. At least 48 where a finger lands.
pub mod control {
    pub const BUTTON: f32 = 48.0;
    pub const FIELD: f32 = 52.0;
    pub const KEY: f32 = 40.0;
    pub const BAR: f32 = 10.0;
}

/// The widest a column of text or controls gets, dp.
pub const COLUMN: f32 = 560.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_becomes_linear() {
        assert_eq!(rgba(0xffffff, 0.5), [1.0, 1.0, 1.0, 0.5]);
        assert_eq!(rgba(0x000000, 1.0), [0.0, 0.0, 0.0, 1.0]);
        let mid = rgba(0x808080, 1.0)[0];
        assert!((mid - 0.2158).abs() < 0.001, "{mid}");
    }
}
