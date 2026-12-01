//! Item icons, read from the player's own Assets.zip when an item is first
//! shown and kept in the bottom half of the touch controls' picture sheet
//! (`touch::art::item_icon`), which the UI pass already samples.

use std::collections::HashMap;

use aerie_assets::pack::Pack;

use crate::touch::art::{self, ITEM_ICONS, Uv};

#[derive(Default)]
pub struct Icons {
    pack: Option<Pack>,
    /// Item id to its picture (`None`: it has none, or it cannot be read).
    placed: HashMap<String, Option<Uv>>,
    next: u32,
}

impl Icons {
    pub fn new(pack: Option<Pack>) -> Self {
        Self {
            pack,
            ..Self::default()
        }
    }

    /// The picture of `item`, whose icon is at `path` in the assets.
    pub fn get(&mut self, item: &str, path: Option<&str>) -> Option<Uv> {
        if let Some(uv) = self.placed.get(item) {
            return *uv;
        }
        let img = path.and_then(|p| self.read(p));
        let uv = match img {
            Some(img) => {
                if self.next >= ITEM_ICONS {
                    // Full: start over; what is on screen comes back next frame.
                    self.placed.clear();
                    self.next = 0;
                }
                let uv = art::item_icon(self.next, Some(&img));
                self.next += 1;
                uv
            }
            None => None,
        };
        self.placed.insert(item.to_owned(), uv);
        uv
    }

    fn read(&self, path: &str) -> Option<image::RgbaImage> {
        let pack = self.pack.as_ref()?;
        let path = path.trim_start_matches('/');
        [format!("Common/{path}"), path.to_owned()]
            .iter()
            .find_map(|p| pack.read(p).ok())
            .and_then(|b| art::decode(&b))
    }
}
