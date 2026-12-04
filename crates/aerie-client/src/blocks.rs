//! What the client knows about each block type: how it is drawn, how it hides
//! its neighbours and which textures and model it uses. The textures and
//! models come from the player's own `Assets.zip`, read at run time when a
//! block first shows up in a section, and packed into one atlas.

use std::collections::HashMap;
use std::sync::Arc;

use aerie_assets::pack::Pack;
use aerie_protocol::proto;

use crate::mips::{self, LEVELS};
use crate::model::{self, Shape};

/// Atlas tiles are 32x32; block textures are one tile (other sizes are
/// scaled to it), a model's texture takes as many whole tiles as it covers.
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
    /// A cube drawn with transparent parts (glass, ice): its faces are drawn
    /// against anything but itself and solid cubes.
    Cutout,
    /// Only a model: hides nothing.
    Model,
}

/// Where a texture sits in the atlas, in tiles.
pub type Spot = [u16; 2];

/// One of a cube's texture sets, picked by `weight` (block textures list
/// several, the block's position chooses).
#[derive(Clone, Debug)]
pub struct CubeLook {
    pub weight: f32,
    /// Atlas tile of each face (`FACES` order).
    pub tiles: [Spot; FACES],
}

/// How a model block is drawn.
#[derive(Clone, Debug)]
pub struct ModelLook {
    pub shape: Arc<Shape>,
    /// The model's textures (weight, atlas spot of its top-left texel).
    pub textures: Vec<(f32, Spot)>,
    pub scale: f32,
    pub random: proto::RandomRotation,
    /// Colour the model is multiplied by.
    pub tint: [u8; 3],
    /// Per quad of `shape`: a face of a closed box whose texels are all
    /// opaque in every texture (drawn in the opaque pass, one-sided).
    pub opaque: Arc<Vec<bool>>,
}

#[derive(Clone, Debug)]
pub struct BlockInfo {
    pub kind: Kind,
    /// Cube faces (empty for a model, or until its textures are read).
    pub cube: Vec<CubeLook>,
    /// Colour each face is multiplied by (the type's tint; white if none).
    pub tint: [[u8; 3]; FACES],
    /// How much of each face's tint is the biome's colour instead, in
    /// percent (`BiomeTint`).
    pub biome: [u8; FACES],
    pub model: Option<ModelLook>,
    /// A model that more of the same block hides (leaves inside a canopy).
    pub hides_own: bool,
    /// How light passes (spec 38): 0 solid, 1 semitransparent, 2 cutout,
    /// 3 transparent.
    pub opacity: u8,
    /// The light the block gives, red, green and blue, 0..=15.
    pub light: [u8; 3],
    /// How wind moves its model (`ShaderType`: 1 wind, 2 attached, 3
    /// random, 4 fractal; 0 none).
    pub wind: u8,
    /// How its cube faces are lit (`ShadingMode`): 0 standard, 1 flat (no
    /// face exposure), 2 full bright (light 1 everywhere), 3 reflective.
    pub shading: u8,
    /// The particle effects it keeps running (a torch's flame), known
    /// once its model is read.
    pub fx: Arc<Vec<BlockFx>>,
}

/// A particle effect a block keeps running (spec client-03).
#[derive(Clone, Debug)]
pub struct BlockFx {
    pub system: String,
    /// Where, in the model's space (blocks, before its scale): its target
    /// node's centre, or the model's origin.
    pub at: glam::Vec3,
    /// `PositionOffset`, blocks, in the model's turned frame.
    pub offset: glam::Vec3,
    pub scale: f32,
    pub tint: [f32; 3],
}

impl BlockInfo {
    pub fn air() -> Self {
        Self {
            kind: Kind::Air,
            cube: Vec::new(),
            tint: [[255; 3]; FACES],
            biome: [0; FACES],
            model: None,
            hides_own: false,
            opacity: 3,
            light: [0; 3],
            wind: 0,
            shading: 0,
            fx: Arc::new(Vec::new()),
        }
    }
}

/// What a block type needs read from the assets before it can be drawn.
struct Wanted {
    /// Each texture set: weight and the six faces' paths (`FACES` order).
    cube: Vec<(f32, [Option<String>; FACES])>,
    /// Grayscale picture laid over the sides, tinted like the top.
    side_mask: Option<String>,
    model: Option<String>,
    /// An animation the model rests at the end of (a door's open state,
    /// a chest's lid): played once, it holds its last pose.
    model_pose: Option<String>,
    model_textures: Vec<(f32, String)>,
    /// The particle effects it runs, their nodes still to be found.
    fx: Vec<proto::ModelParticle>,
}

/// An image placed in the atlas.
struct Placed {
    at: Spot,
    /// Size in tiles.
    tiles: (u32, u32),
    px: image::RgbaImage,
}

pub struct Blocks {
    pub info: HashMap<u16, BlockInfo>,
    /// The atlas and its mip levels (RGBA8, `ATLAS_COLUMNS` tiles wide),
    /// level 0 first; empty until `build_atlas`.
    pub levels: Vec<Vec<u8>>,
    pub atlas_size: (u32, u32),
    /// How many of `placed` are drawn into `levels`.
    drawn: usize,
    wanted: HashMap<u16, Wanted>,
    /// Images by path (or composed name), `None` when they cannot be read.
    images: HashMap<String, Option<Spot>>,
    models: HashMap<String, Option<Arc<Shape>>>,
    pack: Option<Pack>,
    placed: Vec<Placed>,
    /// Rows of the atlas grid, a bit per taken tile.
    taken: Vec<u64>,
    /// Pictures made narrower to fit the atlas: their texels' scale.
    texel_scale: HashMap<String, f32>,
    /// Each block type's name (the debug screen shows it).
    names: HashMap<u16, String>,
    /// The character creator's gradient sets, and gradients read.
    gradient_sets: Option<serde_json::Value>,
    gradients: HashMap<String, Option<Vec<[u8; 3]>>>,
}

impl Blocks {
    pub fn new(pack: Option<Pack>) -> Self {
        let mut b = Self {
            info: HashMap::new(),
            levels: Vec::new(),
            atlas_size: (0, 0),
            drawn: 0,
            wanted: HashMap::new(),
            images: HashMap::new(),
            models: HashMap::new(),
            pack,
            placed: Vec::new(),
            taken: Vec::new(),
            texel_scale: HashMap::new(),
            gradient_sets: None,
            names: HashMap::new(),
            gradients: HashMap::new(),
        };
        // Tile (0, 0): the stand-in for a texture that cannot be read.
        b.place(missing_tile());
        b
    }

    /// Finds room for `w` x `h` tiles, top rows first.
    fn find_room(&mut self, w: u32, h: u32) -> Spot {
        let w = w.min(ATLAS_COLUMNS);
        let mask = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
        let mut y = 0usize;
        loop {
            while self.taken.len() < y + h as usize {
                self.taken.push(0);
            }
            for x in 0..=(ATLAS_COLUMNS - w) {
                let m = mask << x;
                if (y..y + h as usize).all(|r| self.taken[r] & m == 0) {
                    for r in y..y + h as usize {
                        self.taken[r] |= m;
                    }
                    return [x as u16, y as u16];
                }
            }
            y += 1;
        }
    }

    fn place(&mut self, px: image::RgbaImage) -> Spot {
        let tiles = (px.width().div_ceil(TILE), px.height().div_ceil(TILE));
        let at = self.find_room(tiles.0, tiles.1);
        self.placed.push(Placed { at, tiles, px });
        at
    }

    fn read_image(&self, path: &str) -> Option<image::RgbaImage> {
        let pack = self.pack.as_ref()?;
        let bytes = pack.read(&format!("Common/{path}")).ok()?;
        Some(image::load_from_memory(&bytes).ok()?.to_rgba8())
    }

    /// A block texture as one tile.
    fn tile_image(&self, path: &str) -> Option<image::RgbaImage> {
        let img = self.read_image(path)?;
        Some(if img.dimensions() == (TILE, TILE) {
            img
        } else {
            image::imageops::resize(&img, TILE, TILE, image::imageops::FilterType::Nearest)
        })
    }

    /// The atlas tile of a block texture (`BlockTextures/x.png`).
    /// A texture outside the block types (crack stages) in the atlas, and
    /// whether it was not there yet (the atlas must be built again).
    pub fn extra_tile(&mut self, path: &str) -> (Spot, bool) {
        let new = !self.images.contains_key(path);
        (self.tile(path), new)
    }

    fn tile(&mut self, path: &str) -> Spot {
        if let Some(t) = self.images.get(path) {
            return t.unwrap_or([0, 0]);
        }
        let spot = self.tile_image(path).map(|px| self.place(px));
        self.images.insert(path.to_owned(), spot);
        spot.unwrap_or([0, 0])
    }

    /// A side texture with a grayscale mask laid over it in `tint`.
    fn masked_tile(&mut self, side: &str, mask: &str, tint: [u8; 3]) -> Spot {
        let key = format!("{side}|{mask}|{tint:?}");
        if let Some(t) = self.images.get(&key) {
            return t.unwrap_or([0, 0]);
        }
        let spot = match (self.tile_image(side), self.tile_image(mask)) {
            (Some(mut base), Some(m)) => {
                for (p, q) in base.pixels_mut().zip(m.pixels()) {
                    let a = q[3] as f32 / 255.0;
                    for c in 0..3 {
                        let over = q[c] as f32 * tint[c] as f32 / 255.0;
                        p[c] = (p[c] as f32 * (1.0 - a) + over * a) as u8;
                    }
                    p[3] = p[3].max(q[3]);
                }
                Some(self.place(base))
            }
            (Some(base), None) => Some(self.place(base)),
            _ => None,
        };
        self.images.insert(key, spot);
        spot.unwrap_or([0, 0])
    }

    /// A block type's name.
    pub fn name(&self, id: u16) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    /// A file of the assets at their root (`Cosmetics/...`).
    pub fn read_root(&self, path: &str) -> Option<Vec<u8>> {
        self.pack.as_ref()?.read(path).ok()
    }

    /// A file of the assets under `Common/`.
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.pack.as_ref()?.read(&format!("Common/{path}")).ok()
    }

    /// An entity's texture in the atlas: where, how much its texels were
    /// scaled to fit, and whether it was not there yet (the atlas must be
    /// built again).
    pub fn entity_texture(&mut self, path: &str) -> Option<(Spot, f32, bool)> {
        let new = !self.images.contains_key(path);
        let spot = self.model_texture(path)?;
        let scale = self.texel_scale.get(path).copied().unwrap_or(1.0);
        Some((spot, scale, new))
    }

    /// The same for a greyscale texture coloured by a gradient (`set` and
    /// `id` in the character creator's gradient sets): each texel's grey
    /// picks the gradient's colour, its alpha stays.
    pub fn tinted_texture(&mut self, path: &str, set: &str, id: &str) -> Option<(Spot, f32, bool)> {
        let key = format!("{path}|{set}|{id}");
        if !self.images.contains_key(&key) {
            let lut = self.gradient(set, id);
            let spot = match (self.read_image(path), lut) {
                (Some(mut px), Some(lut)) if !lut.is_empty() => {
                    for p in px.pixels_mut() {
                        if p[3] == 0 {
                            continue;
                        }
                        let c = lut[p[0] as usize * (lut.len() - 1) / 255];
                        p[0] = c[0];
                        p[1] = c[1];
                        p[2] = c[2];
                    }
                    let w = px.width();
                    let px = if w > ATLAS_COLUMNS * TILE {
                        self.texel_scale
                            .insert(key.clone(), (ATLAS_COLUMNS * TILE) as f32 / w as f32);
                        let h = (px.height() * ATLAS_COLUMNS * TILE / w).max(1);
                        image::imageops::resize(
                            &px,
                            ATLAS_COLUMNS * TILE,
                            h,
                            image::imageops::FilterType::Nearest,
                        )
                    } else {
                        px
                    };
                    Some(self.place(px))
                }
                _ => None,
            };
            match spot {
                Some(s) => {
                    self.images.insert(key.clone(), Some(s));
                }
                // No gradient: the texture as it is.
                None => return self.entity_texture(path),
            }
            let scale = self.texel_scale.get(&key).copied().unwrap_or(1.0);
            return Some((spot?, scale, true));
        }
        let spot = self.images.get(&key).copied().flatten()?;
        let scale = self.texel_scale.get(&key).copied().unwrap_or(1.0);
        Some((spot, scale, false))
    }

    /// A gradient's colours, left to right (the first row of its picture).
    fn gradient(&mut self, set: &str, id: &str) -> Option<Vec<[u8; 3]>> {
        let key = format!("{set}|{id}");
        if let Some(g) = self.gradients.get(&key) {
            return g.clone();
        }
        let g = (|| {
            if self.gradient_sets.is_none() {
                let bytes = self
                    .pack
                    .as_ref()?
                    .read("Cosmetics/CharacterCreator/GradientSets.json")
                    .ok()?;
                self.gradient_sets = serde_json::from_slice(&bytes).ok();
            }
            let sets = self.gradient_sets.as_ref()?.as_array()?;
            let s = sets
                .iter()
                .find(|s| s.get("Id").and_then(|v| v.as_str()) == Some(set))?;
            let tex = s
                .get("Gradients")?
                .get(id)?
                .get("Texture")?
                .as_str()?
                .to_owned();
            let img = self.read_image(&tex)?;
            Some(
                (0..img.width())
                    .map(|x| {
                        let p = img.get_pixel(x, 0);
                        [p[0], p[1], p[2]]
                    })
                    .collect(),
            )
        })();
        self.gradients.insert(key, g.clone());
        g
    }

    /// A model's texture, whole, in as many tiles as it covers.
    fn model_texture(&mut self, path: &str) -> Option<Spot> {
        if let Some(t) = self.images.get(path) {
            return *t;
        }
        let spot = self.read_image(path).map(|px| {
            // Keep atlas rows within bounds: wider pictures are not used by blocks.
            if px.width() > ATLAS_COLUMNS * TILE {
                let h = px.height() * ATLAS_COLUMNS * TILE / px.width();
                self.texel_scale.insert(
                    path.to_owned(),
                    (ATLAS_COLUMNS * TILE) as f32 / px.width() as f32,
                );
                let px = image::imageops::resize(
                    &px,
                    ATLAS_COLUMNS * TILE,
                    h.max(1),
                    image::imageops::FilterType::Nearest,
                );
                self.place(px)
            } else {
                self.place(px)
            }
        });
        self.images.insert(path.to_owned(), spot);
        spot
    }

    /// A model posed as an animation ends (its last frame), flat.
    fn posed_model(&mut self, path: &str, anim: &str) -> Option<Arc<Shape>> {
        let key = format!("{path}|{anim}");
        if let Some(m) = self.models.get(&key) {
            return m.clone();
        }
        let shape = (|| {
            let rig = crate::rig::Rig::parse(&self.read(path)?).ok()?;
            let a = crate::rig::Anim::parse(&self.read(anim)?).ok()?;
            // Its last key (sampling at the very end would wrap back to
            // the first one).
            let pose = crate::rig::pose(&rig, &[(&a, a.last_key(), 1.0)]);
            let quads = crate::rig::faces(&rig, &pose)
                .map(|(pos, q)| {
                    let n = (pos[1] - pos[0]).cross(pos[3] - pos[0]).normalize_or_zero();
                    crate::model::Quad {
                        pos,
                        tex: q.tex,
                        normal: if n == glam::Vec3::ZERO { q.normal } else { n },
                        shaded: q.shaded,
                        closed: q.closed,
                    }
                })
                .collect();
            Some(Arc::new(Shape { quads }))
        })();
        if shape.is_none() {
            log::warn!("model {path} posed by {anim}: not read");
        }
        self.models.insert(key, shape.clone());
        shape
    }

    fn model(&mut self, path: &str) -> Option<Arc<Shape>> {
        if let Some(m) = self.models.get(path) {
            return m.clone();
        }
        let m = self
            .pack
            .as_ref()
            .and_then(|p| p.read(&format!("Common/{path}")).ok())
            .and_then(|b| match model::parse(&b) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    log::warn!("model {path}: {e}");
                    None
                }
            });
        self.models.insert(path.to_owned(), m.clone());
        m
    }

    /// Takes the block types of an `UpdateBlockTypes` packet in.
    pub fn update(&mut self, u: &proto::UpdateBlockTypes) {
        if u.r#type == proto::UpdateType::REMOVE {
            for (id, _) in u.block_types.iter().flatten() {
                self.info.remove(&(*id as u16));
                self.wanted.remove(&(*id as u16));
            }
            return;
        }
        for (id, t) in u.block_types.iter().flatten() {
            if let Some(n) = &t.name {
                self.names.insert(*id as u16, n.clone());
            }
            let (info, wanted) = describe(*id, t);
            self.info.insert(*id as u16, info);
            match wanted {
                Some(w) => {
                    self.wanted.insert(*id as u16, w);
                }
                None => {
                    self.wanted.remove(&(*id as u16));
                }
            }
        }
    }

    /// Places the textures of the drawn fluids in the atlas (read once:
    /// the same path keeps its tile); returns whether any was new.
    pub fn fluid_textures(&mut self, t: &mut crate::fluids::FluidTable) -> bool {
        let before = self.placed.len();
        for f in t.kinds.values_mut().filter(|f| f.drawn) {
            let any = f.paths.iter().flatten().next().cloned();
            for (face, p) in f.paths.clone().iter().enumerate() {
                if let Some(p) = p.as_ref().or(any.as_ref()) {
                    f.tiles[face] = self.tile(p);
                }
            }
        }
        self.placed.len() != before
    }

    /// Whether block `id`'s textures and model are still to be read.
    pub fn unread(&self, id: u16) -> bool {
        self.wanted.contains_key(&id)
    }

    /// Reads what the blocks among `ids` need to be drawn (textures, models)
    /// and have not got yet; returns whether anything changed.
    pub fn load(&mut self, ids: &[u16]) -> bool {
        let mut seen = vec![false; 65536];
        let mut todo = Vec::new();
        for &id in ids {
            if !seen[id as usize] {
                seen[id as usize] = true;
                if self.wanted.contains_key(&id) {
                    todo.push(id);
                }
            }
        }
        for id in &todo {
            let Some(w) = self.wanted.remove(id) else {
                continue;
            };
            let top_tint = self.info.get(id).map_or([255; 3], |i| i.tint[2]);
            let mut cube = Vec::new();
            for (weight, paths) in &w.cube {
                let any = paths.iter().flatten().next().cloned();
                let mut tiles = [[0u16; 2]; FACES];
                for (f, p) in paths.iter().enumerate() {
                    let Some(p) = p.as_ref().or(any.as_ref()) else {
                        continue;
                    };
                    tiles[f] = match &w.side_mask {
                        Some(m) if f != 2 && f != 3 => self.masked_tile(p, m, top_tint),
                        _ => self.tile(p),
                    };
                }
                cube.push(CubeLook {
                    weight: *weight,
                    tiles,
                });
            }
            let shape = match (&w.model, &w.model_pose) {
                (Some(m), Some(a)) => self.posed_model(m, a).or_else(|| self.model(m)),
                (Some(m), None) => self.model(m),
                _ => None,
            };
            let model = shape.map(|shape| {
                let textures: Vec<(f32, Spot)> = w
                    .model_textures
                    .iter()
                    .filter_map(|(wt, p)| self.model_texture(p).map(|s| (*wt, s)))
                    .collect();
                (shape, textures)
            });
            let fx = if w.fx.is_empty() {
                Vec::new()
            } else {
                let rig = w.model.as_ref().and_then(|path| {
                    let b = self.pack.as_ref()?.read(&format!("Common/{path}")).ok()?;
                    crate::rig::Rig::parse(&b).ok()
                });
                fx_of(&w.fx, rig.as_ref(), w.model.is_some())
            };
            let Some(info) = self.info.get_mut(id) else {
                continue;
            };
            info.fx = Arc::new(fx);
            info.cube = cube;
            if let (Some(m), Some((shape, textures))) = (info.model.as_mut(), model) {
                let opaque = shape
                    .quads
                    .iter()
                    .map(|q| {
                        q.closed
                            && !textures.is_empty()
                            && textures.iter().all(|(_, spot)| {
                                self.placed
                                    .iter()
                                    .find(|p| p.at == *spot)
                                    .is_some_and(|p| opaque_texels(&p.px, &q.tex))
                            })
                    })
                    .collect();
                m.opaque = Arc::new(opaque);
                m.shape = shape;
                m.textures = textures;
            }
        }
        !todo.is_empty()
    }

    /// Draws the images read since the last call into the atlas and its mip
    /// levels; returns whether it changed. Images keep their place, so the
    /// atlas only grows and earlier images are not drawn again.
    pub fn build_atlas(&mut self) -> bool {
        if self.drawn == self.placed.len() && !self.levels.is_empty() {
            return false;
        }
        let rows = self.taken.len().max(1) as u32;
        let w = ATLAS_COLUMNS * TILE;
        // Rows are added at the bottom: each level just gets longer.
        for l in 0..LEVELS {
            if self.levels.len() <= l as usize {
                self.levels.push(Vec::new());
            }
            let len = ((w >> l) * ((rows * TILE) >> l) * 4) as usize;
            self.levels[l as usize].resize(len, 0);
        }
        for p in &self.placed[self.drawn..] {
            // The image in whole tiles, with its own mip levels.
            let (tw, th) = (p.tiles.0 * TILE, p.tiles.1 * TILE);
            let mut px = vec![0u8; (tw * th * 4) as usize];
            let pw = p.px.width().min(tw);
            for row in 0..p.px.height().min(th) {
                let src = (row * p.px.width() * 4) as usize;
                let dst = (row * tw * 4) as usize;
                px[dst..dst + (pw * 4) as usize]
                    .copy_from_slice(&p.px.as_raw()[src..src + (pw * 4) as usize]);
            }
            for (l, level) in mips::atlas_levels(&px, (tw, th)).iter().enumerate() {
                let (lw, aw) = ((tw >> l) as usize, (w >> l) as usize);
                let (x0, y0) = (
                    (p.at[0] as usize * TILE as usize) >> l,
                    (p.at[1] as usize * TILE as usize) >> l,
                );
                for row in 0..(th >> l) as usize {
                    let dst = ((y0 + row) * aw + x0) * 4;
                    self.levels[l][dst..dst + lw * 4]
                        .copy_from_slice(&level[row * lw * 4..(row + 1) * lw * 4]);
                }
            }
        }
        self.drawn = self.placed.len();
        self.atlas_size = (w, rows * TILE);
        true
    }
}

/// The client's view of one block type, and what to read for it later.
fn describe(id: i32, t: &proto::BlockType) -> (BlockInfo, Option<Wanted>) {
    use proto::DrawType as D;
    if id == 0 || matches!(t.draw_type, D::EMPTY | D::GIZMO_CUBE) {
        return (BlockInfo::air(), None);
    }
    let cube = matches!(t.draw_type, D::CUBE | D::CUBE_WITH_MODEL);
    let with_model = matches!(t.draw_type, D::MODEL | D::CUBE_WITH_MODEL);
    let mut tint = [[255u8; 3]; FACES];
    if let Some(c) = &t.tint {
        let col = |v: i32| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        // An unset tint is 0 (black) or all ones: both leave the colour.
        let set = |v: i32| v != 0 && v != -1;
        // `FACES` order: east (right), west (left), up, down, south (front), north (back).
        let order = [c.right, c.left, c.top, c.bottom, c.front, c.back];
        for (i, v) in order.into_iter().enumerate() {
            if set(v) {
                tint[i] = col(v);
            }
        }
    }
    let mut biome = [0u8; FACES];
    if let Some(b) = &t.biome_tint {
        let order = [b.right, b.left, b.top, b.bottom, b.front, b.back];
        for (i, v) in order.into_iter().enumerate() {
            biome[i] = v.clamp(0, 100) as u8;
        }
    }
    let mut wanted = Wanted {
        cube: Vec::new(),
        side_mask: None,
        model: None,
        model_pose: None,
        model_textures: Vec::new(),
        fx: t.particles.clone().unwrap_or_default(),
    };
    if cube {
        for set in t.cube_textures.iter().flatten() {
            let o = |s: &Option<String>| s.clone();
            wanted.cube.push((
                set.weight.max(0.0),
                [
                    o(&set.right),
                    o(&set.left),
                    o(&set.top),
                    o(&set.bottom),
                    o(&set.front),
                    o(&set.back),
                ],
            ));
        }
        if wanted.cube.is_empty() {
            wanted.cube.push((
                1.0,
                std::array::from_fn(|_| Some("BlockTextures/Unknown.png".into())),
            ));
        }
        wanted.side_mask = t.cube_side_mask_texture.clone();
    }
    let mut model = None;
    if with_model && let Some(path) = t.model.clone() {
        wanted.model = Some(path);
        // A state shown by its model's animation (a door opened in or
        // out): the model as the animation leaves it.
        wanted.model_pose = t.model_animation.clone().filter(|_| !t.looping);
        wanted.model_textures = t
            .model_texture
            .iter()
            .flatten()
            .filter_map(|m| Some((m.weight.max(0.0), m.texture.clone()?)))
            .collect();
        model = Some(ModelLook {
            shape: Arc::new(Shape::default()),
            textures: Vec::new(),
            scale: if t.model_scale > 0.0 {
                t.model_scale
            } else {
                1.0
            },
            random: t.random_rotation,
            tint: tint[2],
            opaque: Arc::new(Vec::new()),
        });
    }
    let kind = if cube {
        if t.opacity == proto::Opacity::SOLID {
            Kind::Solid
        } else {
            Kind::Cutout
        }
    } else if model.is_some() {
        Kind::Model
    } else {
        Kind::Air
    };
    let hides_own = kind == Kind::Model && t.opacity != proto::Opacity::TRANSPARENT;
    (
        BlockInfo {
            kind,
            cube: Vec::new(),
            tint,
            biome,
            model,
            hides_own,
            opacity: t.opacity.0.clamp(0, 3) as u8,
            light: t.light.as_ref().map_or([0; 3], |l| {
                [l.red, l.green, l.blue].map(|c| c.clamp(0, 15) as u8)
            }),
            wind: t
                .shader_effect
                .iter()
                .flatten()
                .map(|e| e.0)
                .find(|e| (1..=4).contains(e))
                .unwrap_or(0) as u8,
            shading: t.cube_shading_mode.0.clamp(0, 3) as u8,
            fx: Arc::new(fx_of(
                t.particles.as_deref().unwrap_or_default(),
                None,
                with_model && t.model.is_some(),
            )),
        },
        Some(wanted),
    )
}

/// A block's particle effects placed on its model (`rig`, when read):
/// each at its target node's centre in the model's rest pose, else at the
/// model's origin (a cube's centre without a model).
fn fx_of(
    list: &[proto::ModelParticle],
    rig: Option<&crate::rig::Rig>,
    model: bool,
) -> Vec<BlockFx> {
    let pose = rig.map(|r| crate::rig::pose(r, &[]));
    list.iter()
        .filter_map(|p| {
            let system = p.system_id.clone()?;
            let at = match (rig, &pose, &p.target_node_name) {
                (Some(r), Some(pose), Some(n)) => r
                    .by_name
                    .get(n)
                    .map(|&i| pose.world[i].transform_point3(r.nodes[i].offset / model::UNIT)),
                _ => None,
            };
            let at = at.unwrap_or(if model {
                glam::Vec3::ZERO
            } else {
                glam::Vec3::new(0.0, 0.5, 0.0)
            });
            Some(BlockFx {
                system,
                at,
                offset: p.position_offset.map_or(glam::Vec3::ZERO, glam::Vec3::from),
                scale: if p.scale > 0.0 { p.scale } else { 1.0 },
                tint: p.color.as_ref().map_or([1.0; 3], |c| {
                    [c.red, c.green, c.blue].map(|v| (v as u8) as f32 / 255.0)
                }),
            })
        })
        .collect()
}

/// Magenta and black squares.
/// Whether every texel of `px` under a face's texel corners is opaque.
fn opaque_texels(px: &image::RgbaImage, tex: &[[f32; 2]; 4]) -> bool {
    let lo = tex
        .iter()
        .fold([f32::MAX; 2], |m, t| [m[0].min(t[0]), m[1].min(t[1])]);
    let hi = tex
        .iter()
        .fold([f32::MIN; 2], |m, t| [m[0].max(t[0]), m[1].max(t[1])]);
    let (x0, y0) = (lo[0].floor().max(0.0) as u32, lo[1].floor().max(0.0) as u32);
    let (x1, y1) = (
        (hi[0].ceil() as u32).min(px.width()),
        (hi[1].ceil() as u32).min(px.height()),
    );
    if x0 >= x1 || y0 >= y1 {
        return false;
    }
    (y0..y1).all(|y| (x0..x1).all(|x| px.get_pixel(x, y).0[3] >= 250))
}

fn missing_tile() -> image::RgbaImage {
    image::RgbaImage::from_fn(TILE, TILE, |x, y| {
        if (x / 8 + y / 8) % 2 == 0 {
            image::Rgba([255, 0, 255, 255])
        } else {
            image::Rgba([0, 0, 0, 255])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_atlas_packs_pictures_in_whole_tiles() {
        let mut b = Blocks::new(None);
        let big = b.place(image::RgbaImage::new(64, 96));
        let small = b.place(image::RgbaImage::new(32, 32));
        let wide = b.place(image::RgbaImage::new(1024, 32));
        assert_eq!(big, [1, 0]);
        // Next to it, on the first row.
        assert_eq!(small, [3, 0]);
        // A full row: below everything else.
        assert_eq!(wide, [0, 3]);
        assert!(b.build_atlas());
        assert_eq!(b.atlas_size, (1024, 4 * 32));
        assert!(!b.build_atlas());
        assert_eq!(b.levels.len() as u32, LEVELS);
        assert_eq!(b.levels[0].len(), 1024 * 128 * 4);
        assert_eq!(b.levels[1].len(), 512 * 64 * 4);
        // The stand-in tile at (0, 0): magenta in the corner, at every level.
        assert_eq!(&b.levels[0][..4], &[255, 0, 255, 255]);
        assert_eq!(&b.levels[2][..4], &[255, 0, 255, 255]);
        // Growing keeps what was drawn.
        let tall = b.place(image::RgbaImage::from_pixel(
            32,
            64,
            image::Rgba([1, 2, 3, 255]),
        ));
        let row = b.place(image::RgbaImage::from_pixel(
            1024,
            32,
            image::Rgba([4, 5, 6, 255]),
        ));
        assert_eq!((tall, row), ([4, 0], [0, 4]));
        assert!(b.build_atlas());
        assert_eq!(b.atlas_size, (1024, 5 * 32));
        assert_eq!(&b.levels[0][..4], &[255, 0, 255, 255]);
        let at = (4 * 32) * 4;
        assert_eq!(&b.levels[0][at..at + 4], &[1, 2, 3, 255]);
        let at = (4 * 32 * 1024) * 4;
        assert_eq!(&b.levels[0][at..at + 4], &[4, 5, 6, 255]);
        assert_eq!(b.levels[1].len(), 512 * 80 * 4);
    }
}
