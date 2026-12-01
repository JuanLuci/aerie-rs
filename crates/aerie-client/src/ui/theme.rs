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

/// The colours of a backdrop scene: sky, sun, three ranges of mountains,
/// the rock the player stands on.
pub struct Scene {
    pub sky1: u32,
    pub sky2: u32,
    pub sky3: u32,
    pub sun: u32,
    pub far: u32,
    pub mid: u32,
    pub near: u32,
    pub rock: u32,
    pub rock_top: u32,
    pub ground: u32,
    /// How much the stars show, 0 to 1.
    pub stars: f32,
    /// Text drawn straight on the sky.
    pub on_scene: u32,
}

/// The launcher's look (the Aerie launcher design): ink and glass over a
/// mountain scene, light (dawn) or dark (night).
pub struct Launcher {
    pub ink: u32,
    pub ink2: u32,
    pub muted: u32,
    /// The frosted panels over the scene and their edge.
    pub glass: (u32, f32),
    pub line: (u32, f32),
    /// Opaque panels (dialogs, the code) and tracks.
    pub panel: u32,
    pub track: u32,
    pub rule: u32,
    pub accent: u32,
    pub accent_ink: u32,
    pub amber: u32,
    pub amber_deep: u32,
    /// What the avatar's letter is drawn in.
    pub amber_ink: u32,
    pub danger: u32,
    pub warn: u32,
    pub scene: Scene,
}

pub const LIGHT: Launcher = Launcher {
    ink: 0x16324f,
    ink2: 0x3a5670,
    muted: 0x5e7891,
    glass: (0xf6fafd, 0.74),
    line: (0xffffff, 0.92),
    panel: 0xf6fafd,
    track: 0xe3edf6,
    rule: 0xd3e2ef,
    accent: 0x2f6fa3,
    accent_ink: 0xffffff,
    amber: 0xf2a65a,
    amber_deep: 0xd98a3f,
    amber_ink: 0x3a1e05,
    danger: 0xb3412f,
    warn: 0x7a4210,
    scene: Scene {
        sky1: 0xbbd6ee,
        sky2: 0xe4eef7,
        sky3: 0xf9dcbd,
        sun: 0xfce6cf,
        far: 0xa3c0da,
        mid: 0x6593bb,
        near: 0x2f6390,
        rock: 0x24507a,
        rock_top: 0x3b76a8,
        ground: 0x1a3a58,
        stars: 0.0,
        on_scene: 0x16324f,
    },
};

pub const NIGHT: Launcher = Launcher {
    ink: 0xe6f0f9,
    ink2: 0xa9bfd3,
    muted: 0x8ba3ba,
    glass: (0x0c1826, 0.62),
    line: (0x96bee1, 0.2),
    panel: 0x152739,
    track: 0x1c3147,
    rule: 0x253b52,
    accent: 0x6fa8d8,
    accent_ink: 0x0b1626,
    amber: 0xf2a65a,
    amber_deep: 0xd98a3f,
    amber_ink: 0x3a1e05,
    danger: 0xf07a68,
    warn: 0xf7c18c,
    scene: Scene {
        sky1: 0x0a1424,
        sky2: 0x1a2f4d,
        sky3: 0x4b3f5a,
        sun: 0x7c5b70,
        far: 0x2a4566,
        mid: 0x1e3755,
        near: 0x142841,
        rock: 0x10233a,
        rock_top: 0x1e3b5c,
        ground: 0x0a1828,
        stars: 0.9,
        on_scene: 0xe6f0f9,
    },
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
