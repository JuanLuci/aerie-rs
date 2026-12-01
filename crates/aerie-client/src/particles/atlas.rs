//! The particle textures, packed into one square sheet as they are first
//! needed: shelves of rows, a pixel of gap around each picture. Large
//! pictures are halved until they fit a quarter of the sheet. The pixels
//! stay on the CPU side only until the renderer has taken them.

use std::collections::HashMap;

use aerie_assets::pack::Pack;

/// A picture in the sheet: its corners in UV (0..1), and its size in pixels
/// as it was drawn (the frames inside it are found from that).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub uv: [f32; 4],
    pub px: (u32, u32),
    /// How much the picture was shrunk to fit (1: not at all).
    pub shrink: u32,
}

/// Pixels waiting to go to the GPU: where, how big, RGBA8.
pub struct Upload {
    pub at: (u32, u32),
    pub size: (u32, u32),
    pub px: Vec<u8>,
}

pub struct Atlas {
    pub size: u32,
    pack: Option<Pack>,
    by_path: HashMap<String, Option<u16>>,
    pub spots: Vec<Spot>,
    /// Every picture placed so far, for a renderer that starts over (a new
    /// window on Android): (where, size, path).
    placed: Vec<((u32, u32), (u32, u32), String)>,
    pub pending: Vec<Upload>,
    /// Some pictures already went to a renderer (a new one needs them all).
    pub taken: bool,
    shelf_y: u32,
    shelf_h: u32,
    shelf_x: u32,
    full_logged: bool,
}

const GAP: u32 = 1;

impl Atlas {
    pub fn new(pack: Option<Pack>, size: u32) -> Self {
        let mut a = Self {
            size,
            pack,
            by_path: HashMap::new(),
            spots: Vec::new(),
            placed: Vec::new(),
            pending: Vec::new(),
            taken: false,
            shelf_y: 0,
            shelf_h: 0,
            shelf_x: 0,
            full_logged: false,
        };
        // Spot 0: a soft round dot, for spawners whose texture is missing.
        let dot = soft_dot(32);
        let s = a.put(&dot, 32, 32, 1);
        if let Some(s) = s {
            a.spots.push(s);
        }
        a
    }

    /// The spot of a texture (`Particles/...png` under `Common/`), read and
    /// placed the first time it is asked for.
    pub fn get(&mut self, path: &str) -> Option<u16> {
        if let Some(s) = self.by_path.get(path) {
            return *s;
        }
        let spot = self.load(path);
        if spot.is_none() {
            log::debug!("particle texture {path} not available");
        }
        self.by_path.insert(path.to_owned(), spot);
        spot
    }

    fn read(&self, path: &str) -> Option<image::RgbaImage> {
        let bytes = self.pack.as_ref()?.read(&format!("Common/{path}")).ok()?;
        Some(image::load_from_memory(&bytes).ok()?.to_rgba8())
    }

    fn load(&mut self, path: &str) -> Option<u16> {
        let mut img = self.read(path)?;
        let limit = self.size / 4;
        let mut shrink = 1;
        while img.width() > limit || img.height() > limit {
            let (w, h) = ((img.width() / 2).max(1), (img.height() / 2).max(1));
            img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
            shrink *= 2;
        }
        let (w, h) = img.dimensions();
        let spot = self.put(img.as_raw(), w, h, shrink)?;
        let i = self.spots.len() as u16;
        let at = self.pending.last().map_or((0, 0), |u| u.at);
        self.placed.push((at, (w, h), path.to_owned()));
        self.spots.push(spot);
        Some(i)
    }

    /// Finds room for a `w` x `h` picture and queues its pixels.
    fn put(&mut self, px: &[u8], w: u32, h: u32, shrink: u32) -> Option<Spot> {
        if self.shelf_x + w + GAP > self.size {
            self.shelf_y += self.shelf_h + GAP;
            self.shelf_x = 0;
            self.shelf_h = 0;
        }
        if self.shelf_y + h > self.size || w > self.size {
            if !self.full_logged {
                self.full_logged = true;
                log::warn!("the particle texture sheet is full");
            }
            return None;
        }
        let at = (self.shelf_x, self.shelf_y);
        self.shelf_x += w + GAP;
        self.shelf_h = self.shelf_h.max(h);
        self.pending.push(Upload {
            at,
            size: (w, h),
            px: px.to_vec(),
        });
        let s = self.size as f32;
        Some(Spot {
            uv: [
                at.0 as f32 / s,
                at.1 as f32 / s,
                (at.0 + w) as f32 / s,
                (at.1 + h) as f32 / s,
            ],
            px: (w, h),
            shrink,
        })
    }

    /// A renderer that has none of the pictures yet: they are all read and
    /// queued again (rare: a new window).
    pub fn reupload(&mut self) {
        self.pending.clear();
        let dot = soft_dot(32);
        self.pending.push(Upload {
            at: (0, 0),
            size: (32, 32),
            px: dot,
        });
        let placed = std::mem::take(&mut self.placed);
        for (at, size, path) in &placed {
            if let Some(img) = self.read(path) {
                let img = if img.dimensions() == *size {
                    img
                } else {
                    image::imageops::resize(
                        &img,
                        size.0,
                        size.1,
                        image::imageops::FilterType::Triangle,
                    )
                };
                self.pending.push(Upload {
                    at: *at,
                    size: *size,
                    px: img.into_raw(),
                });
            }
        }
        self.placed = placed;
    }
}

/// A white dot whose alpha falls off to the edge.
fn soft_dot(n: u32) -> Vec<u8> {
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    let c = (n as f32 - 1.0) / 2.0;
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt() / c;
            let a = (1.0 - d).clamp(0.0, 1.0);
            px.extend_from_slice(&[255, 255, 255, (a * a * 255.0) as u8]);
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_go_on_shelves_without_overlapping() {
        let mut a = Atlas::new(None, 128);
        let s1 = a.put(&[0; 40 * 20 * 4], 40, 20, 1).unwrap();
        let s2 = a.put(&[0; 40 * 30 * 4], 40, 30, 1).unwrap();
        // Third one does not fit the first shelf (32 + 41 + 41 + 40 > 128).
        let s3 = a.put(&[0; 40 * 10 * 4], 40, 10, 1).unwrap();
        assert_eq!(a.pending[1].at, (33, 0));
        assert_eq!(a.pending[2].at, (74, 0));
        assert_eq!(a.pending[3].at, (0, 33));
        assert!(s1.uv[2] <= s2.uv[0]);
        assert!(s3.uv[1] >= 32.0 / 128.0);
        // No room left for something taller than the rest of the sheet.
        assert!(a.put(&[0; 10 * 100 * 4], 10, 100, 1).is_none());
    }
}
