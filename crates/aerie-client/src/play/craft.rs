//! Pocket crafting (spec 09): the recipes the server defines, those made
//! without a bench (`Fieldcraft`), what each takes and how much of it the
//! player has, and the window the inventory opens to craft them.

use std::collections::{BTreeMap, HashMap, HashSet};

use aerie_protocol::proto;

use super::items::{HOTBAR, Items, STORAGE};

/// The bench id of crafting from the inventory.
pub const POCKET: &str = "Fieldcraft";
/// The id of the window the client opens itself.
pub const WINDOW: i32 = 0;

/// What an input asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    Item(String),
    Resource(String),
    Tag(i32),
}

#[derive(Clone, Debug)]
pub struct Recipe {
    pub id: String,
    /// The item made and how many.
    pub output: (String, i32),
    pub inputs: Vec<(Need, i32)>,
    knowledge: bool,
    pocket: bool,
}

/// A bench window the server opened (spec 09): its id, the bench and its
/// recipes by category.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    pub window: i32,
    /// The bench's item (its name in the game's texts).
    pub item: Option<String>,
    /// The name's translation key, as the window data gives it.
    pub name: Option<String>,
    pub recipes: Vec<String>,
}

impl Bench {
    /// From an `OpenWindow`'s data (JSON).
    pub fn parse(window: i32, data: &str) -> Option<Bench> {
        let v: serde_json::Value = serde_json::from_str(data).ok()?;
        let mut recipes: Vec<String> = Vec::new();
        for c in v.get("categories")?.as_array()? {
            for r in c
                .get("craftableRecipes")
                .and_then(|r| r.as_array())
                .into_iter()
                .flatten()
            {
                if let Some(r) = r.as_str()
                    && !recipes.iter().any(|x| x == r)
                {
                    recipes.push(r.to_owned());
                }
            }
        }
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
        Some(Bench {
            window,
            item: s("blockItemId"),
            name: s("name"),
            recipes,
        })
    }
}

#[derive(Default)]
pub struct Crafting {
    recipes: BTreeMap<String, Recipe>,
    known: HashSet<String>,
    /// Resource types: their icon.
    pub resources: HashMap<String, Option<String>>,
    /// The recipe chosen on the screen.
    pub selected: Option<String>,
    /// The bench window open now (its recipes replace the pocket's).
    pub bench: Option<Bench>,
}

fn recipe(id: &str, r: &proto::CraftingRecipe) -> Option<Recipe> {
    let out = r
        .primary_output
        .as_ref()
        .or_else(|| r.outputs.as_ref()?.first())?;
    let input = |m: &proto::MaterialQuantity| {
        let need = if let Some(i) = &m.item_id {
            Need::Item(i.clone())
        } else if let Some(t) = &m.resource_type_id {
            Need::Resource(t.clone())
        } else {
            Need::Tag(m.item_tag)
        };
        (need, m.quantity.max(1))
    };
    Some(Recipe {
        id: id.to_owned(),
        output: (out.item_id.clone()?, out.quantity.max(1)),
        inputs: r.inputs.iter().flatten().map(input).collect(),
        knowledge: r.knowledge_required,
        pocket: r.bench_requirement.iter().flatten().any(|b| b.id == POCKET),
    })
}

impl Crafting {
    pub fn update_recipes(&mut self, m: &proto::UpdateRecipes) {
        if m.r#type == proto::UpdateType::INIT {
            self.recipes.clear();
        }
        for (id, r) in m.recipes.iter().flatten() {
            if m.r#type == proto::UpdateType::REMOVE {
                self.recipes.remove(id);
            } else if let Some(r) = recipe(id, r) {
                self.recipes.insert(id.clone(), r);
            }
        }
        for id in m.removed_recipes.iter().flatten() {
            self.recipes.remove(id);
        }
    }

    pub fn update_known(&mut self, m: &proto::UpdateKnownRecipes) {
        self.known = m.known.iter().flatten().map(|(k, _)| k.clone()).collect();
    }

    pub fn update_resources(&mut self, m: &proto::UpdateResourceTypes) {
        if m.r#type == proto::UpdateType::INIT {
            self.resources.clear();
        }
        for (id, r) in m.resource_types.iter().flatten() {
            self.resources.insert(id.clone(), r.icon.clone());
        }
    }

    /// The recipes the screen offers: the open bench's, else those the
    /// inventory can make, in a steady order.
    pub fn pocket(&self) -> Vec<&Recipe> {
        if let Some(b) = &self.bench {
            return b
                .recipes
                .iter()
                .filter_map(|id| self.recipes.get(id))
                .filter(|r| !r.knowledge || self.known.contains(&r.id))
                .collect();
        }
        self.recipes
            .values()
            .filter(|r| r.pocket && (!r.knowledge || self.known.contains(&r.id)))
            .collect()
    }

    /// The window crafting goes to: the bench's, or the pocket one.
    pub fn window(&self) -> i32 {
        self.bench.as_ref().map_or(WINDOW, |b| b.window)
    }

    pub fn chosen(&self) -> Option<&Recipe> {
        let id = self.selected.as_ref()?;
        self.recipes.get(id)
    }

    /// How much of `need` the player carries.
    pub fn have(&self, need: &Need, items: &Items) -> i32 {
        let mut n = 0;
        for sec in [-9, STORAGE, HOTBAR] {
            let Some(s) = items.sections.get(&sec) else {
                continue;
            };
            for st in s.slots.values() {
                let t = items.types.get(&st.id);
                n += match need {
                    Need::Item(i) if *i == st.id => st.quantity,
                    Need::Resource(r) => t.map_or(0, |t| {
                        t.resources
                            .iter()
                            .filter(|(id, _)| id == r)
                            .map(|(_, q)| q * st.quantity)
                            .sum()
                    }),
                    Need::Tag(tag) => {
                        if t.is_some_and(|t| t.tags.contains(tag)) {
                            st.quantity
                        } else {
                            0
                        }
                    }
                    _ => 0,
                };
            }
        }
        n
    }

    /// Whether the player has every input of `r`.
    #[cfg(test)]
    pub fn can_make(&self, r: &Recipe, items: &Items) -> bool {
        r.inputs.iter().all(|(n, q)| self.have(n, items) >= *q)
    }
}

/// The window action that crafts `quantity` of the recipe `id` in `window`.
pub fn craft_action(window: i32, id: &str, quantity: i32) -> proto::SendWindowAction {
    proto::SendWindowAction {
        id: window,
        action: proto::WindowAction::CraftRecipeAction(Box::new(proto::CraftRecipeAction {
            recipe_id: Some(id.to_owned()),
            quantity,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::items::{ItemType, Section, Stack};

    fn mq(item: Option<&str>, res: Option<&str>, q: i32) -> proto::MaterialQuantity {
        proto::MaterialQuantity {
            item_id: item.map(str::to_owned),
            resource_type_id: res.map(str::to_owned),
            item_tag: 0,
            quantity: q,
        }
    }

    #[test]
    fn a_bench_window_lists_its_categories_recipes_once() {
        let b = Bench::parse(
            3,
            r#"{"type":0,"id":"Builders","name":"server.items.Bench_Builders.name","blockItemId":"Bench_Builders",
               "categories":[{"id":"a","craftableRecipes":["x","y"]},{"id":"b","craftableRecipes":["y","z"]}]}"#,
        )
        .unwrap();
        assert_eq!(b.window, 3);
        assert_eq!(b.recipes, vec!["x", "y", "z"]);
        assert_eq!(b.item.as_deref(), Some("Bench_Builders"));
    }

    #[test]
    fn pocket_recipes_and_what_the_player_has() {
        let r = proto::CraftingRecipe {
            id: Some("Bench".into()),
            inputs: Some(vec![
                mq(None, Some("Wood_Trunk"), 4),
                mq(Some("Rock_Stone"), None, 3),
            ]),
            outputs: None,
            primary_output: Some(mq(Some("Bench_Workbench"), None, 1)),
            bench_requirement: Some(vec![proto::BenchRequirement {
                r#type: proto::BenchType::CRAFTING,
                id: POCKET.into(),
                categories: None,
                required_tier_level: 0,
                required_augment_tags: None,
            }]),
            time_seconds: 0.0,
            knowledge_required: false,
            required_memories_level: 0,
        };
        let mut c = Crafting::default();
        c.update_recipes(&proto::UpdateRecipes {
            r#type: proto::UpdateType::INIT,
            recipes: Some(vec![("Bench".into(), r)]),
            removed_recipes: None,
        });
        assert_eq!(c.pocket().len(), 1);
        let mut items = Items::default();
        items.types.insert(
            "Wood_Oak_Trunk".into(),
            ItemType {
                resources: vec![("Wood_Trunk".into(), 1)],
                ..Default::default()
            },
        );
        let mut s = Section {
            capacity: 9,
            slots: Default::default(),
        };
        let stack = |id: &str, q| Stack {
            id: id.into(),
            quantity: q,
            durability: 0.0,
            max_durability: 0.0,
        };
        s.slots.insert(0, stack("Wood_Oak_Trunk", 5));
        s.slots.insert(1, stack("Rock_Stone", 2));
        items.sections.insert(HOTBAR, s);
        let rec = c.pocket()[0].clone();
        assert_eq!(c.have(&rec.inputs[0].0, &items), 5);
        assert_eq!(c.have(&rec.inputs[1].0, &items), 2);
        assert!(!c.can_make(&rec, &items));
    }
}
