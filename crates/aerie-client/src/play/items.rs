//! The player's items: the item types the server defines (`UpdateItems`:
//! name, icon, the block an item places, how many stack) and the inventory
//! it sends (`UpdatePlayerInventory`, section by section) with the active
//! hotbar slot (spec 14).

use std::collections::{BTreeMap, HashMap};

use aerie_protocol::proto;

/// Inventory sections by the ids the protocol uses.
pub const HOTBAR: i32 = -1;
pub const STORAGE: i32 = -2;
pub const UTILITY: i32 = -5;
/// The armour section (one slot per piece).
pub const ARMOR: i32 = -3;

/// What the client needs of an item type.
#[derive(Clone, Debug, Default)]
pub struct ItemType {
    /// The icon's path in the assets (`Icons/ItemsGenerated/x.png`).
    pub icon: Option<String>,
    /// The block it places, if any.
    pub block: Option<i32>,
    pub max_stack: i32,
    /// The resource types it counts as, with how much of each (recipes).
    pub resources: Vec<(String, i32)>,
    /// Its tags (recipes that take any item with a tag).
    pub tags: Vec<i32>,
    /// The gather types its tool specs name (`Tool.Specs`).
    pub gathers: Vec<String>,
    pub weapon: bool,
    /// `InteractionConfig.DisplayOutlines` (true when it has no config).
    pub outlines: bool,
    /// `InteractionConfig.UseDistance`, by game mode.
    pub use_distance: Option<Vec<(proto::GameMode, f32)>>,
    /// Its model and texture (dropped, held), and the model's scale.
    pub model: Option<String>,
    pub texture: Option<String>,
    pub scale: f32,
    /// The animations the player plays holding it (`PlayerAnimationsId`).
    pub animations: Option<String>,
    /// The light it gives held or dropped (block light levels, 0..=15),
    /// when it places no block (a block's own light counts then).
    pub light: Option<[u8; 3]>,
    /// A utility (a torch): held in the left hand.
    pub utility: bool,
    /// The particle effects on its model held (`Particles`), and in first
    /// person (`FirstPersonParticles`).
    pub particles: std::sync::Arc<Vec<proto::ModelParticle>>,
    pub fp_particles: std::sync::Arc<Vec<proto::ModelParticle>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub id: String,
    pub quantity: i32,
    pub durability: f64,
    pub max_durability: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Section {
    pub capacity: i32,
    pub slots: BTreeMap<i32, Stack>,
}

impl Section {
    pub fn of(s: &proto::InventorySection) -> Self {
        let slots = s
            .items
            .iter()
            .flatten()
            .filter(|(_, i)| i.quantity > 0 && !i.item_id.is_empty())
            .map(|(k, i)| {
                (
                    *k,
                    Stack {
                        id: i.item_id.clone(),
                        quantity: i.quantity,
                        durability: i.durability,
                        max_durability: i.max_durability,
                    },
                )
            })
            .collect();
        Self {
            capacity: s.capacity as i32,
            slots,
        }
    }
}

#[derive(Default)]
pub struct Items {
    pub types: HashMap<String, ItemType>,
    pub sections: HashMap<i32, Section>,
    /// The active slot of each section that has one (the hotbar).
    pub active: HashMap<i32, i32>,
    /// Grows with every change, for whoever draws the items.
    pub version: u64,
}

impl Items {
    /// `UpdateItems`: types added or replaced, or taken away.
    pub fn update_types(&mut self, m: &proto::UpdateItems) {
        if m.r#type == proto::UpdateType::INIT {
            self.types.clear();
        }
        let remove = m.r#type == proto::UpdateType::REMOVE;
        for (name, it) in m.items.iter().flatten() {
            if remove {
                self.types.remove(name);
                continue;
            }
            self.types.insert(
                name.clone(),
                ItemType {
                    icon: it.icon.clone(),
                    block: (it.block_id > 0).then_some(it.block_id),
                    light: it
                        .light
                        .as_ref()
                        .map(|l| [l.red, l.green, l.blue].map(|c| c.clamp(0, 15) as u8))
                        .filter(|l| l.iter().any(|c| *c > 0)),
                    utility: it.utility.is_some(),
                    max_stack: it.max_stack.max(1),
                    resources: it
                        .resource_types
                        .iter()
                        .flatten()
                        .filter_map(|r| Some((r.id.clone()?, r.quantity)))
                        .collect(),
                    tags: it.tag_indexes.clone().unwrap_or_default(),
                    gathers: it
                        .tool
                        .iter()
                        .flat_map(|t| t.specs.iter().flatten())
                        .filter_map(|s| s.gather_type.clone())
                        .collect(),
                    weapon: it.weapon.is_some(),
                    outlines: it
                        .interaction_config
                        .as_ref()
                        .is_none_or(|c| c.display_outlines),
                    use_distance: it
                        .interaction_config
                        .as_ref()
                        .and_then(|c| c.use_distance.clone()),
                    model: it.model.clone(),
                    texture: it.texture.clone(),
                    scale: it.scale,
                    animations: it.player_animations_id.clone(),
                    particles: std::sync::Arc::new(it.particles.clone().unwrap_or_default()),
                    fp_particles: std::sync::Arc::new(
                        it.first_person_particles.clone().unwrap_or_default(),
                    ),
                },
            );
        }
        for name in m.removed_items.iter().flatten() {
            self.types.remove(name);
        }
        self.version += 1;
    }

    /// `UpdatePlayerInventory`: every section it carries replaces ours.
    pub fn update_inventory(&mut self, m: &proto::UpdatePlayerInventory) {
        let all = [
            (STORAGE, &m.storage),
            (-3, &m.armor),
            (HOTBAR, &m.hotbar),
            (-5, &m.utility),
            (-8, &m.tools),
            (-9, &m.backpack),
        ];
        for (id, s) in all {
            if let Some(s) = s {
                self.sections.insert(id, Section::of(s));
            }
        }
        self.version += 1;
    }

    pub fn set_active(&mut self, section: i32, slot: i32) {
        self.active.insert(section, slot);
        self.version += 1;
    }

    /// The active slot of `section` (-1: none).
    pub fn active_of(&self, section: i32) -> i32 {
        self.active.get(&section).copied().unwrap_or(-1)
    }

    /// The active hotbar slot.
    pub fn slot(&self) -> i32 {
        self.active.get(&HOTBAR).copied().unwrap_or(0)
    }

    /// How many slots the hotbar has (9 until the server says).
    pub fn hotbar_size(&self) -> i32 {
        self.sections
            .get(&HOTBAR)
            .map_or(9, |s| s.capacity)
            .clamp(1, 12)
    }

    pub fn stack(&self, section: i32, slot: i32) -> Option<&Stack> {
        self.sections.get(&section)?.slots.get(&slot)
    }

    /// What the player holds: the stack in the active hotbar slot.
    pub fn held(&self) -> Option<&Stack> {
        self.stack(HOTBAR, self.slot())
    }

    /// The block the held item places, if it places one.
    pub fn held_block(&self) -> Option<i32> {
        self.types.get(&self.held()?.id)?.block
    }

    /// The local side of a move the server is told about (spec 14): the
    /// stack (or `quantity` of it) goes to the other slot, merging with the
    /// same item or swapping with another. The server's inventory packet
    /// that follows has the last word.
    pub fn predict_move(&mut self, from: (i32, i32), quantity: i32, to: (i32, i32)) {
        if from == to {
            return;
        }
        let Some(mut a) = self.stack(from.0, from.1).cloned() else {
            return;
        };
        let max = self.types.get(&a.id).map_or(100, |t| t.max_stack);
        let quantity = quantity.clamp(1, a.quantity);
        let target = self.stack(to.0, to.1).cloned();
        match target {
            Some(mut b) if b.id == a.id => {
                let n = quantity.min(max - b.quantity).max(0);
                b.quantity += n;
                a.quantity -= n;
                self.put(to, Some(b));
                self.put(from, (a.quantity > 0).then_some(a));
            }
            Some(b) if quantity == a.quantity => {
                self.put(to, Some(a));
                self.put(from, Some(b));
            }
            Some(_) => return,
            None => {
                let mut moved = a.clone();
                moved.quantity = quantity;
                a.quantity -= quantity;
                self.put(to, Some(moved));
                self.put(from, (a.quantity > 0).then_some(a));
            }
        }
        self.version += 1;
    }

    fn put(&mut self, at: (i32, i32), s: Option<Stack>) {
        let sec = self.sections.entry(at.0).or_default();
        match s {
            Some(s) => {
                sec.slots.insert(at.1, s);
            }
            None => {
                sec.slots.remove(&at.1);
            }
        }
    }
}

/// An item id as a short name for the screen: `Rock_Stone_Brick` reads
/// "Stone Brick" (the first word is the item's family).
pub fn display_name(id: &str) -> String {
    let words: Vec<&str> = id.split('_').filter(|w| !w.is_empty()).collect();
    let words = if words.len() > 1 {
        &words[1..]
    } else {
        &words[..]
    };
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(id: &str, quantity: i32) -> Stack {
        Stack {
            id: id.into(),
            quantity,
            durability: 0.0,
            max_durability: 0.0,
        }
    }

    fn items() -> Items {
        let mut it = Items::default();
        it.types.insert(
            "Rock_Stone".into(),
            ItemType {
                icon: None,
                block: Some(5),
                max_stack: 100,
                ..Default::default()
            },
        );
        it.put((HOTBAR, 0), Some(stack("Rock_Stone", 60)));
        it.put((STORAGE, 3), Some(stack("Rock_Stone", 70)));
        it.put((STORAGE, 4), Some(stack("Tool_Pickaxe", 1)));
        it
    }

    #[test]
    fn the_held_item_and_its_block() {
        let mut it = items();
        assert_eq!(it.held_block(), Some(5));
        it.set_active(HOTBAR, 1);
        assert_eq!(it.held(), None);
        assert_eq!(it.held_block(), None);
    }

    #[test]
    fn moves_merge_split_and_swap() {
        let mut it = items();
        // Merging stops at the stack size.
        it.predict_move((STORAGE, 3), 70, (HOTBAR, 0));
        assert_eq!(it.stack(HOTBAR, 0).unwrap().quantity, 100);
        assert_eq!(it.stack(STORAGE, 3).unwrap().quantity, 30);
        // Half into an empty slot.
        it.predict_move((STORAGE, 3), 15, (HOTBAR, 2));
        assert_eq!(it.stack(HOTBAR, 2).unwrap().quantity, 15);
        assert_eq!(it.stack(STORAGE, 3).unwrap().quantity, 15);
        // A whole stack onto another item swaps them.
        it.predict_move((STORAGE, 4), 1, (HOTBAR, 2));
        assert_eq!(it.stack(HOTBAR, 2).unwrap().id, "Tool_Pickaxe");
        assert_eq!(it.stack(STORAGE, 4).unwrap().id, "Rock_Stone");
    }

    #[test]
    fn names_read_well() {
        assert_eq!(display_name("Rock_Stone_Brick"), "Stone Brick");
        assert_eq!(display_name("Torch"), "Torch");
    }
}
