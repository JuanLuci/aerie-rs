//! The picture every glyph and rounded corner is cut from: one 8-bit
//! coverage texture packed in shelves, kept on the CPU and uploaded by the
//! renderer when it changed. Flat shapes sample a solid block in its corner.

/// Width and height of the texture, in texels.
pub const SIZE: u32 = 1024;
/// Where the solid white block is (its middle), as a texture coordinate.
pub const WHITE_UV: [f32; 2] = [1.0 / SIZE as f32, 1.0 / SIZE as f32];

/// Where a piece of coverage sits in the texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Slot {
    /// Texture coordinates of the top-left and bottom-right corners.
    pub fn uv(&self) -> ([f32; 2], [f32; 2]) {
        let s = SIZE as f32;
        (
            [self.x as f32 / s, self.y as f32 / s],
            [(self.x + self.w) as f32 / s, (self.y + self.h) as f32 / s],
        )
    }
}

pub struct Atlas {
    pub px: Vec<u8>,
    /// Grows with every change; the renderer uploads when it differs.
    pub version: u64,
    /// Open shelves: top, height, next free x.
    shelves: Vec<(u32, u32, u32)>,
    next_y: u32,
}

impl Atlas {
    pub fn new() -> Self {
        let mut a = Self {
            px: vec![0; (SIZE * SIZE) as usize],
            version: 0,
            shelves: Vec::new(),
            next_y: 0,
        };
        a.clear();
        a
    }

    /// Empties the atlas, keeping only the solid block.
    pub fn clear(&mut self) {
        self.px.fill(0);
        for y in 0..2 {
            for x in 0..2 {
                self.px[(y * SIZE + x) as usize] = 255;
            }
        }
        // The block and a texel of padding make the first shelf.
        self.shelves = vec![(0, 3, 3)];
        self.next_y = 3;
        self.version += 1;
    }

    /// Room for a `w` x `h` piece with a texel of padding around it, or
    /// `None` when the atlas is full.
    pub fn alloc(&mut self, w: u32, h: u32) -> Option<Slot> {
        if w + 1 > SIZE || h + 1 > SIZE {
            return None;
        }
        for s in &mut self.shelves {
            if s.1 > h && SIZE - s.2 > w {
                let slot = Slot {
                    x: s.2,
                    y: s.0,
                    w,
                    h,
                };
                s.2 += w + 1;
                return Some(slot);
            }
        }
        if self.next_y + h + 1 > SIZE {
            return None;
        }
        let top = self.next_y;
        self.shelves.push((top, h + 1, w + 1));
        self.next_y += h + 1;
        Some(Slot { x: 0, y: top, w, h })
    }

    /// Writes `cov` (`slot.w * slot.h` coverage bytes) into the slot.
    pub fn put(&mut self, slot: Slot, cov: &[u8]) {
        for row in 0..slot.h {
            let dst = ((slot.y + row) * SIZE + slot.x) as usize;
            let src = (row * slot.w) as usize;
            self.px[dst..dst + slot.w as usize].copy_from_slice(&cov[src..src + slot.w as usize]);
        }
        self.version += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_do_not_overlap_and_the_white_block_stays() {
        let mut a = Atlas::new();
        let mut slots = Vec::new();
        for i in 0..400 {
            let (w, h) = (5 + i % 17, 8 + i % 11);
            let s = a.alloc(w, h).expect("room");
            a.put(s, &vec![7; (w * h) as usize]);
            slots.push(s);
        }
        for (i, p) in slots.iter().enumerate() {
            for q in &slots[i + 1..] {
                let apart =
                    p.x + p.w <= q.x || q.x + q.w <= p.x || p.y + p.h <= q.y || q.y + q.h <= p.y;
                assert!(apart, "{p:?} overlaps {q:?}");
            }
        }
        assert_eq!(a.px[0], 255);
        assert_eq!(a.px[(SIZE + 1) as usize], 255);
        // A piece never touches the block.
        assert!(slots.iter().all(|s| s.x >= 3 || s.y >= 3));
    }

    #[test]
    fn says_when_it_is_full() {
        let mut a = Atlas::new();
        let mut n = 0;
        while a.alloc(64, 64).is_some() {
            n += 1;
            assert!(n < 1000);
        }
        assert!(n > 100);
        a.clear();
        assert!(a.alloc(64, 64).is_some());
    }
}
