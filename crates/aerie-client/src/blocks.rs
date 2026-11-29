//! What the client knows about each block type: how it is drawn and which
//! texture each face uses. The textures come from the player's own
//! `Assets.zip`, read at run time and packed into one atlas.

use std::collections::HashMap;

use aerie_assets::pack::Pack;
use aerie_protocol::proto;

/// Textures are 32x32 in the assets; any other size is scaled to it.
pub const TILE: u32 = 32;
pub const ATLAS_COLUMNS: u32 = 32;

/// Faces in the order the mesh uses: +X, -X, +Y, -Y, +Z, -Z.
pub const FACES: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Not drawn, lets everything show through.
    Air,
    /// A full cube that hides what is behind it.
    Solid,
    /// A cube drawn with transparent parts (leaves, glass): its faces are
    /// drawn against anything but itself.
    Cutout,
}

#[derive(Clone, Debug)]
pub struct BlockInfo {
    pub kind: Kind,
    /// Atlas tile of each face (`FACES` order).
    pub tiles: [u32; FACES],
    /// Colour each face is multiplied by (the type's tint; white if none).
    pub tint: [[u8; 3]; FACES],
}

pub struct Blocks {
    pub info: HashMap<u16, BlockInfo>,
    /// The atlas, RGBA8, `ATLAS_COLUMNS` tiles wide.
    pub atlas: Vec<u8>,
    pub atlas_size: (u32, u32),
    names: HashMap<String, u32>,
    pack: Option<Pack>,
    loaded: Vec<Vec<u8>>,
    changed: bool,
}

impl Blocks {
    pub fn new(pack: Option<Pack>) -> Self {
        let mut b = Self {
            info: HashMap::new(),
            atlas: Vec::new(),
            atlas_size: (0, 0),
            names: HashMap::new(),
            pack,
            loaded: Vec::new(),
            changed: true,
        };
        // Tile 0: the stand-in for a texture that cannot be read.
        b.loaded.push(missing_tile());
        b
    }

    /// The atlas tile of a texture path of the assets (`BlockTextures/x.png`).
    fn tile(&mut self, path: &str) -> u32 {
        if let Some(&t) = self.names.get(path) {
            return t;
        }
        let tile = self
            .read_tile(path)
            .map(|px| {
                self.loaded.push(px);
                self.changed = true;
                self.loaded.len() as u32 - 1
            })
            .unwrap_or(0);
        self.names.insert(path.to_owned(), tile);
        tile
    }

    fn read_tile(&self, path: &str) -> Option<Vec<u8>> {
        let pack = self.pack.as_ref()?;
        let bytes = pack.read(&format!("Common/{path}")).ok()?;
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let img = if img.dimensions() == (TILE, TILE) {
            img
        } else {
            image::imageops::resize(&img, TILE, TILE, image::imageops::FilterType::Nearest)
        };
        Some(img.into_raw())
    }

    /// Takes the block types of an `UpdateBlockTypes` packet in.
    pub fn update(&mut self, u: &proto::UpdateBlockTypes) {
        if u.r#type == proto::UpdateType::REMOVE {
            for (id, _) in u.block_types.iter().flatten() {
                self.info.remove(&(*id as u16));
            }
            return;
        }
        for (id, t) in u.block_types.iter().flatten() {
            let info = self.describe(*id, t);
            self.info.insert(*id as u16, info);
        }
    }

    fn describe(&mut self, id: i32, t: &proto::BlockType) -> BlockInfo {
        let air = BlockInfo {
            kind: Kind::Air,
            tiles: [0; FACES],
            tint: [[255; 3]; FACES],
        };
        if id == 0 || t.draw_type == proto::DrawType::EMPTY {
            return air;
        }
        let cube = t.draw_type == proto::DrawType::CUBE;
        // A cube's textures; a model's own texture stands in for them.
        let faces: Option<[Option<&str>; FACES]> = match t.cube_textures.as_deref() {
            Some([first, ..]) if cube => Some([
                first.right.as_deref(),
                first.left.as_deref(),
                first.top.as_deref(),
                first.bottom.as_deref(),
                first.back.as_deref(),
                first.front.as_deref(),
            ]),
            _ => t
                .model_texture
                .as_deref()
                .and_then(|m| m.first())
                .and_then(|m| m.texture.as_deref())
                .map(|p| [Some(p); FACES]),
        };
        let any = faces.and_then(|f| f.iter().flatten().next().copied());
        let mut tiles = [0; FACES];
        if let Some(f) = faces {
            for (i, p) in f.iter().enumerate() {
                if let Some(p) = p.or(any) {
                    tiles[i] = self.tile(p);
                }
            }
        }
        let mut tint = [[255u8; 3]; FACES];
        if let Some(c) = &t.tint {
            let col = |v: i32| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
            // An unset tint is 0 (black) or all ones: both leave the colour.
            let set = |v: i32| v != 0 && v != -1;
            let order = [c.right, c.left, c.top, c.bottom, c.back, c.front];
            for (i, v) in order.into_iter().enumerate() {
                if set(v) {
                    tint[i] = col(v);
                }
            }
        }
        let kind = if t.opacity == proto::Opacity::SOLID && cube {
            Kind::Solid
        } else {
            Kind::Cutout
        };
        BlockInfo { kind, tiles, tint }
    }

    /// Packs the tiles read so far into the atlas; returns whether it changed.
    pub fn build_atlas(&mut self) -> bool {
        let n = self.loaded.len() as u32;
        let rows = n.div_ceil(ATLAS_COLUMNS);
        let (w, h) = (ATLAS_COLUMNS * TILE, rows * TILE);
        if !self.changed {
            return false;
        }
        self.changed = false;
        let mut atlas = vec![0u8; (w * h * 4) as usize];
        for (i, px) in self.loaded.iter().enumerate() {
            let (tx, ty) = (i as u32 % ATLAS_COLUMNS, i as u32 / ATLAS_COLUMNS);
            for row in 0..TILE {
                let src = (row * TILE * 4) as usize;
                let dst = (((ty * TILE + row) * w + tx * TILE) * 4) as usize;
                atlas[dst..dst + (TILE * 4) as usize]
                    .copy_from_slice(&px[src..src + (TILE * 4) as usize]);
            }
        }
        self.atlas = atlas;
        self.atlas_size = (w, h);
        true
    }
}

/// Magenta and black squares.
fn missing_tile() -> Vec<u8> {
    let mut v = Vec::with_capacity((TILE * TILE * 4) as usize);
    for y in 0..TILE {
        for x in 0..TILE {
            let on = (x / 8 + y / 8) % 2 == 0;
            v.extend_from_slice(if on {
                &[255, 0, 255, 255]
            } else {
                &[0, 0, 0, 255]
            });
        }
    }
    v
}
