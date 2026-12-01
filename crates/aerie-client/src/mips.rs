//! Mip levels for the block atlas. Every 32x32 tile gets its own chain, so a smaller level of the
//! atlas is still made of whole tiles (a texel of a tile never mixes with its neighbour's), and
//! cutout tiles (leaves, grass blades) keep the share of their pixels that pass the alpha test,
//! so they do not wither away with distance. Colours are averaged in linear light, weighted by
//! alpha, so the colour hidden under a transparent pixel does not tint the edge.
//!
//! The coverage-preserving alpha scale is the published technique for mip-mapped cutouts
//! (rescale alpha per level until the same share passes the test); the code is written here.

use crate::blocks::TILE;

/// Levels of an atlas of tiles of `TILE` pixels: down to one pixel per tile.
pub const LEVELS: u32 = TILE.ilog2() + 1;

/// The alpha test of `shader.wgsl`.
const CUTOFF: u8 = 128;

fn to_linear(c: u8) -> f32 {
    use std::sync::OnceLock;
    static T: OnceLock<[f32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        std::array::from_fn(|i| {
            let x = i as f32 / 255.0;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        })
    })[c as usize]
}

fn to_srgb(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5) as u8
}

/// One tile, `edge` x `edge` RGBA8 pixels.
type Tile = Vec<[u8; 4]>;

/// The next level of a tile: 2x2 blocks averaged.
fn halve(t: &Tile, edge: usize) -> Tile {
    let n = edge / 2;
    let mut out = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            let block = [
                t[2 * y * edge + 2 * x],
                t[2 * y * edge + 2 * x + 1],
                t[(2 * y + 1) * edge + 2 * x],
                t[(2 * y + 1) * edge + 2 * x + 1],
            ];
            let weight: f32 = block.iter().map(|p| p[3] as f32).sum();
            let mut rgb = [0.0f32; 3];
            for p in block {
                // Fully transparent blocks have no colour of their own: average them all alike.
                let w = if weight > 0.0 {
                    p[3] as f32 / weight
                } else {
                    0.25
                };
                for c in 0..3 {
                    rgb[c] += w * to_linear(p[c]);
                }
            }
            out.push([
                to_srgb(rgb[0]),
                to_srgb(rgb[1]),
                to_srgb(rgb[2]),
                (weight / 4.0 + 0.5) as u8,
            ]);
        }
    }
    out
}

/// The share of pixels that pass the alpha test when their alpha is multiplied by `k`.
fn coverage(t: &Tile, k: f32) -> f32 {
    let pass = t
        .iter()
        .filter(|p| (p[3] as f32 * k).min(255.0) >= CUTOFF as f32)
        .count();
    pass as f32 / t.len() as f32
}

/// Scales alpha so the tile passes the alpha test in about `want` of its pixels.
fn keep_coverage(t: &mut Tile, want: f32) {
    let (mut lo, mut hi) = (0.0f32, 16.0f32);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if coverage(t, mid) < want {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    // `hi` is the smallest scale tried that reaches `want`.
    let k = hi;
    for p in t.iter_mut() {
        p[3] = (p[3] as f32 * k).min(255.0) as u8;
    }
}

/// Every level of the atlas `px` (RGBA8, `dims` pixels, whole tiles), level 0 first; level `l`
/// is `dims >> l` pixels with tiles of `TILE >> l`.
pub fn atlas_levels(px: &[u8], dims: (u32, u32)) -> Vec<Vec<u8>> {
    let (cols, rows) = ((dims.0 / TILE) as usize, (dims.1 / TILE) as usize);
    let mut levels: Vec<Vec<u8>> = (0..LEVELS)
        .map(|l| vec![0u8; ((dims.0 >> l) * (dims.1 >> l) * 4) as usize])
        .collect();
    levels[0].copy_from_slice(px);
    let edge0 = TILE as usize;
    for ty in 0..rows {
        for tx in 0..cols {
            let mut tile: Tile = Vec::with_capacity(edge0 * edge0);
            for y in 0..edge0 {
                for x in 0..edge0 {
                    let at = (((ty * edge0 + y) * dims.0 as usize) + tx * edge0 + x) * 4;
                    tile.push([px[at], px[at + 1], px[at + 2], px[at + 3]]);
                }
            }
            // Only a tile with pixels the test drops is a cutout; one whose
            // pixels all pass (water: translucent all over) keeps its alpha,
            // which blending uses as it is.
            let cutout = tile.iter().any(|p| p[3] < CUTOFF);
            let want = coverage(&tile, 1.0);
            for l in 1..LEVELS as usize {
                let edge = edge0 >> (l - 1);
                tile = halve(&tile, edge);
                if cutout {
                    keep_coverage(&mut tile, want);
                }
                let (e, w) = (edge0 >> l, (dims.0 as usize) >> l);
                for y in 0..e {
                    for x in 0..e {
                        let at = (((ty * e + y) * w) + tx * e + x) * 4;
                        levels[l][at..at + 4].copy_from_slice(&tile[y * e + x]);
                    }
                }
            }
        }
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atlas(tiles: &[Tile]) -> (Vec<u8>, (u32, u32)) {
        // One column of tiles.
        let mut px = Vec::new();
        for t in tiles {
            for p in t {
                px.extend_from_slice(p);
            }
        }
        (px, (TILE, TILE * tiles.len() as u32))
    }

    fn flat(c: [u8; 4]) -> Tile {
        vec![c; (TILE * TILE) as usize]
    }

    #[test]
    fn levels_halve_down_to_a_pixel_per_tile() {
        let (px, dims) = atlas(&[flat([10, 20, 30, 255]), flat([200, 100, 50, 255])]);
        let l = atlas_levels(&px, dims);
        assert_eq!(l.len() as u32, LEVELS);
        assert_eq!(l[0], px);
        for (i, level) in l.iter().enumerate() {
            assert_eq!(level.len() as u32, (dims.0 >> i) * (dims.1 >> i) * 4);
        }
        // The last level is one pixel per tile, and tiles do not mix.
        let last = &l[LEVELS as usize - 1];
        assert_eq!(&last[..4], &[10, 20, 30, 255]);
        assert_eq!(&last[4..8], &[200, 100, 50, 255]);
    }

    #[test]
    fn translucent_tiles_keep_their_alpha() {
        let (px, dims) = atlas(&[flat([200, 200, 200, 224])]);
        let l = atlas_levels(&px, dims);
        for level in &l {
            assert_eq!(level[3], 224);
        }
    }

    #[test]
    fn colours_average_in_linear_light() {
        // Black and white pixels mix to the sRGB of half the light, not to 128.
        let mut t = flat([0, 0, 0, 255]);
        for (i, p) in t.iter_mut().enumerate() {
            if (i + i / TILE as usize) % 2 == 0 {
                *p = [255, 255, 255, 255];
            }
        }
        let (px, dims) = atlas(&[t]);
        let l = atlas_levels(&px, dims);
        let v = l[1][0];
        assert!((185..=190).contains(&v), "{v}");
    }

    #[test]
    fn transparent_pixels_do_not_tint_the_edge() {
        // Left half opaque green, right half transparent with a red colour under it.
        let mut t = flat([255, 0, 0, 0]);
        for y in 0..TILE as usize {
            for x in 0..TILE as usize / 2 - 1 {
                t[y * TILE as usize + x] = [0, 255, 0, 255];
            }
        }
        let (px, dims) = atlas(&[t]);
        let l = atlas_levels(&px, dims);
        // A level-1 pixel over x = 14 (opaque) and 15 (transparent, red underneath).
        let straddle = |level: usize, x: usize| &l[level][x * 4..x * 4 + 4];
        let p = straddle(1, 7);
        assert_eq!((p[0], p[1]), (0, 255), "{p:?}");
    }

    #[test]
    fn sparse_cutouts_do_not_erode_away() {
        // A sparse grid of single opaque pixels in a transparent tile: a plain average brings
        // their alpha under the test at once, and the tile would vanish with distance.
        let mut t = flat([0, 200, 0, 0]);
        for y in (0..TILE as usize).step_by(4) {
            for x in (0..TILE as usize).step_by(4) {
                t[y * TILE as usize + x] = [0, 200, 0, 255];
            }
        }
        let want = 1.0 / 16.0;
        let (px, dims) = atlas(&[t]);
        let l = atlas_levels(&px, dims);
        for level in 1..=3usize {
            let n = (TILE as usize >> level).pow(2);
            let pass = l[level].chunks(4).filter(|p| p[3] >= CUTOFF).count();
            assert!(
                pass as f32 / n as f32 >= want,
                "level {level}: {pass} of {n}"
            );
        }
    }

    #[test]
    fn a_ramp_keeps_its_share_through_the_levels() {
        // Alpha rising across the tile: half of it passes the test, at every level.
        let t: Tile = (0..TILE * TILE)
            .map(|i| [90, 90, 90, ((i % TILE) * 255 / (TILE - 1)) as u8])
            .collect();
        let (px, dims) = atlas(&[t]);
        let l = atlas_levels(&px, dims);
        for level in 1..=3usize {
            let n = (TILE as usize >> level).pow(2);
            let pass = l[level].chunks(4).filter(|p| p[3] >= CUTOFF).count();
            let share = pass as f32 / n as f32;
            assert!(
                (share - 0.5).abs() <= 2.0 / (TILE as usize >> level) as f32,
                "level {level}: {share}"
            );
        }
    }
}
