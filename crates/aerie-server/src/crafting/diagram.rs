//! Diagram benches (spec 09): the armory's window. A diagram has an input
//! slot, some more input slots (the diagram's) and an output slot the
//! server fills; the recipe whose inputs sit in the slots, in order, is
//! the one shown.

use aerie_protocol::proto;

use super::{Bench, Book, Known, json};
use crate::inventory::{self, Inventory, Slot};

/// One diagram a bench offers: an item category of a category.
#[derive(Clone, Debug, Default)]
pub struct ItemCategory {
    pub category: String,
    pub id: String,
    /// Empty for none.
    pub icon: String,
    pub diagram: String,
    pub slots: i32,
    /// One more input slot that no recipe needs to fill.
    pub special: bool,
}

impl ItemCategory {
    /// Input slots: the first one, the diagram's, the special one.
    pub fn inputs(&self) -> usize {
        1 + self.slots.max(0) as usize + self.special as usize
    }
}

/// What a player has put in an open diagram window.
#[derive(Clone, Debug, Default)]
pub struct Diagram {
    pub category: String,
    pub item: String,
    /// The input slots in order (the first is the window's slot 0).
    pub input: Vec<Slot>,
    /// The result shown (the window's last slot).
    pub output: Slot,
    /// The window's data was worked out since the player's inventory last
    /// changed.
    pub settled: bool,
}

impl Diagram {
    /// The window's slots: the inputs, then the output.
    pub fn slots(&self) -> Vec<Slot> {
        let mut v = self.input.clone();
        v.push(self.output.clone());
        v
    }

    /// Which window slots take an item put in them: the first slot always;
    /// the others only once it holds something, and then those that hold
    /// something and the first empty one. The output takes nothing.
    pub fn accepts(&self) -> Vec<bool> {
        let mut v = vec![true];
        let open = self.input.first().is_some_and(Option::is_some);
        let mut gap = true;
        for s in self.input.iter().skip(1) {
            if !open {
                v.push(false);
            } else if s.is_some() {
                v.push(true);
            } else if gap {
                gap = false;
                v.push(true);
            } else {
                v.push(false);
            }
        }
        v.push(false);
        v
    }
}

impl Book {
    /// The item category `category.item` of a bench.
    fn item_category<'a>(
        &self,
        bench: &'a Bench,
        category: &str,
        item: &str,
    ) -> Option<&'a ItemCategory> {
        bench
            .item_categories
            .iter()
            .find(|i| i.category == category && i.id == item)
    }

    /// A fresh diagram for a category (empty slots), if the bench has it.
    pub fn diagram_for(&self, bench: &Bench, category: &str, item: &str) -> Option<Diagram> {
        let c = self.item_category(bench, category, item)?;
        Some(Diagram {
            category: category.to_owned(),
            item: item.to_owned(),
            input: vec![None; c.inputs()],
            output: None,
            settled: false,
        })
    }

    /// The diagram a window opens on: the first category's first item
    /// category.
    pub fn diagram_first(&self, bench: &Bench) -> Option<Diagram> {
        let (cat, _, _) = bench.categories.first()?;
        let c = bench.item_categories.iter().find(|i| &i.category == cat)?;
        self.diagram_for(bench, &c.category, &c.id)
    }

    /// The recipes the bench makes in the diagram's category.
    fn diagram_recipes(&self, bench: &Bench, d: &Diagram) -> Vec<&proto::CraftingRecipe> {
        let key = format!("{}.{}", d.category, d.item);
        self.bench_recipes(bench.kind, &bench.id)
            .into_iter()
            .filter(|(_, r)| {
                r.bench_requirement
                    .iter()
                    .flatten()
                    .any(|b| b.categories.iter().flatten().any(|c| *c == key))
            })
            .map(|(_, r)| r)
            .collect()
    }

    /// The recipes the slots can still become, and whether every slot that
    /// has to be filled is.
    fn diagram_collect(
        &self,
        bench: &Bench,
        d: &Diagram,
        known: &Known,
    ) -> (Vec<&proto::CraftingRecipe>, bool) {
        let mut found = Vec::new();
        let mut full = true;
        if d.input.first().is_none_or(Option::is_none) {
            return (found, false);
        }
        let Some(cat) = self.item_category(bench, &d.category, &d.item) else {
            return (found, false);
        };
        let cap = d.input.len();
        for r in self.diagram_recipes(bench, d) {
            let ins = r.inputs.as_deref().unwrap_or(&[]);
            if ins.len() != cap && (!cat.special || ins.len() + 1 != cap) {
                continue;
            }
            if r.knowledge_required && !r.id.as_deref().is_some_and(|id| known.contains(id)) {
                continue;
            }
            let mut fits = true;
            for (i, s) in d.input.iter().enumerate() {
                match s {
                    Some(st) => {
                        if !ins.get(i).is_some_and(|m| self.matches(m, &st.item)) {
                            fits = false;
                            break;
                        }
                    }
                    None => {
                        if !cat.special && i == cap - 1 {
                            full = false;
                        }
                    }
                }
            }
            if fits {
                found.push(r);
            }
        }
        (found, full)
    }

    /// Hotbar-then-storage indexes of the stacks some recipe takes in
    /// input slot `slot`.
    fn diagram_hints(
        &self,
        recipes: &[&proto::CraftingRecipe],
        slot: usize,
        inv: &Inventory,
    ) -> Vec<i32> {
        let mut out = Vec::new();
        let mut i = 0;
        for (sec, n) in [(inventory::HOTBAR, 9), (inventory::STORAGE, 36)] {
            for s in 0..n {
                if let Some(st) = inv.get(sec, s)
                    && recipes.iter().any(|r| {
                        r.inputs
                            .as_deref()
                            .and_then(|ins| ins.get(slot))
                            .is_some_and(|m| self.matches(m, &st.item))
                    })
                {
                    out.push(i);
                }
                i += 1;
            }
        }
        out
    }

    fn hints_json(h: &[i32]) -> String {
        let v: Vec<String> = h.iter().map(i32::to_string).collect();
        format!("[{}]", v.join(","))
    }

    /// Works out the output for the slots (stored in the diagram) and
    /// returns the window's `slots` data.
    pub fn diagram_refresh(
        &self,
        bench: &Bench,
        d: &mut Diagram,
        known: &Known,
        inv: &Inventory,
    ) -> String {
        let (found, full) = self.diagram_collect(bench, d, known);
        let json = self.diagram_slots(bench, d, &found, inv);
        d.output = match found.as_slice() {
            [r] if full => r
                .outputs
                .iter()
                .flatten()
                .find_map(|o| Some((o.item_id.as_deref()?, o.quantity)))
                .map(|(item, n)| self.stack(item, if n <= 0 { 1 } else { n })),
            _ => None,
        };
        json
    }

    /// The window's `slots` data for the recipes the slots can become:
    /// without any, only the hints for the first slot, from every recipe
    /// of the category.
    pub fn diagram_slots(
        &self,
        bench: &Bench,
        d: &Diagram,
        found: &[&proto::CraftingRecipe],
        inv: &Inventory,
    ) -> String {
        if found.is_empty() {
            let all = self.diagram_recipes(bench, d);
            return format!(
                "[{{\"inventoryHints\":{}}}]",
                Self::hints_json(&self.diagram_hints(&all, 0, inv))
            );
        }
        let mut parts = Vec::new();
        for (i, s) in d.input.iter().enumerate() {
            let mut o = Vec::new();
            if s.is_none() {
                o.push(format!(
                    "\"inventoryHints\":{}",
                    Self::hints_json(&self.diagram_hints(found, i, inv))
                ));
            }
            let required = match found {
                [r] => r
                    .inputs
                    .as_deref()
                    .and_then(|ins| ins.get(i))
                    .map_or(-1, |m| m.quantity),
                _ => -1,
            };
            o.push(format!("\"requiredAmount\":{required}"));
            parts.push(format!("{{{}}}", o.join(",")));
        }
        format!("[{}]", parts.join(","))
    }

    /// The `slots` data when only the inventory changed: the hints for the
    /// first slot.
    pub fn diagram_hints_only(&self, bench: &Bench, d: &Diagram, inv: &Inventory) -> String {
        self.diagram_slots(bench, d, &[], inv)
    }

    /// The recipe shown, if the slots make exactly one.
    pub fn diagram_recipe(&self, bench: &Bench, d: &Diagram, known: &Known) -> Option<String> {
        let (found, full) = self.diagram_collect(bench, d, known);
        match found.as_slice() {
            [r] if full => r.id.clone(),
            _ => None,
        }
    }

    /// Takes one unit of a recipe's inputs, each from the slot of its own
    /// place (the first material from the first slot...). Nothing is
    /// taken unless every slot has enough; what was taken.
    pub fn diagram_take(&self, recipe: &str, input: &mut [Slot]) -> Option<Vec<(String, i32)>> {
        let r = self.recipes.get(recipe)?;
        let ins = r.inputs.as_deref().unwrap_or(&[]);
        if ins.len() > input.len() {
            return None;
        }
        let mut takes = Vec::new();
        for (m, s) in ins.iter().zip(input.iter()) {
            let Some(st) = s else { return None };
            let per = self.units(m, &st.item)?.max(1);
            let need = (m.quantity + per - 1) / per;
            let n = st.n.min(need);
            if m.quantity - n * per != 0 {
                return None;
            }
            takes.push(n);
        }
        let mut taken = Vec::new();
        for (n, s) in takes.into_iter().zip(input.iter_mut()) {
            let st = s.take()?;
            taken.push((st.item.clone(), n));
            if st.n > n {
                *s = Some(st.with_n(st.n - n));
            }
        }
        Some(taken)
    }

    /// The window's `categories` data entry of a diagram bench's category.
    pub(super) fn item_categories_json(&self, bench: &Bench, category: &str) -> String {
        let items: Vec<String> = bench
            .item_categories
            .iter()
            .filter(|i| i.category == category)
            .map(|i| {
                let opt = |s: &str| if s.is_empty() { "null".into() } else { json(s) };
                format!(
                    "{{\"id\":{},\"icon\":{},\"diagram\":{},\"slots\":{},\"specialSlot\":{}}}",
                    json(&i.id),
                    opt(&i.icon),
                    opt(&i.diagram),
                    i.slots,
                    i.special
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Stack;

    fn mat(item: Option<&str>, res: Option<&str>, q: i32) -> proto::MaterialQuantity {
        proto::MaterialQuantity {
            item_id: item.map(Into::into),
            item_tag: i32::MIN,
            resource_type_id: res.map(Into::into),
            quantity: q,
        }
    }

    /// A bench with one diagram of two slots and a special slot, and one
    /// recipe of three inputs.
    fn setup() -> (Book, Bench) {
        let mut b = Book::default();
        b.recipes.insert(
            "Club".into(),
            proto::CraftingRecipe {
                id: Some("Club".into()),
                inputs: Some(vec![
                    mat(Some("Bar"), None, 4),
                    mat(None, Some("Wood"), 6),
                    mat(Some("Fibre"), None, 2),
                ]),
                outputs: Some(vec![mat(Some("Club"), None, 1)]),
                bench_requirement: Some(vec![proto::BenchRequirement {
                    r#type: proto::BenchType::DIAGRAM_CRAFTING,
                    id: "Armory".into(),
                    categories: Some(vec!["Weapons.Club".into()]),
                    required_tier_level: 0,
                    required_augment_tags: None,
                }]),
                ..Default::default()
            },
        );
        b.items.insert(
            "Log".into(),
            super::super::ItemInfo {
                resources: vec![("Wood".into(), 1)],
                ..Default::default()
            },
        );
        let bench = Bench {
            kind: proto::BenchType::DIAGRAM_CRAFTING.0,
            id: "Armory".into(),
            categories: vec![("Weapons".into(), String::new(), String::new())],
            item_categories: vec![ItemCategory {
                category: "Weapons".into(),
                id: "Club".into(),
                slots: 2,
                special: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        (b, bench)
    }

    fn stack(item: &str, n: i32) -> Slot {
        Some(Stack::new(item, n, 0.0))
    }

    #[test]
    fn diagram_slots_and_filters() {
        let (b, bench) = setup();
        let mut d = b.diagram_first(&bench).unwrap();
        assert_eq!(d.input.len(), 4, "first, two, special");
        assert_eq!(d.accepts(), [true, false, false, false, false]);
        d.input[0] = stack("Bar", 4);
        assert_eq!(d.accepts(), [true, true, false, false, false]);
        d.input[1] = stack("Log", 6);
        assert_eq!(d.accepts(), [true, true, true, false, false]);
    }

    #[test]
    fn diagram_shows_the_recipe_and_takes_each_slot_its_own() {
        let (b, bench) = setup();
        let known = Known::default();
        let inv = Inventory::default();
        let mut d = b.diagram_first(&bench).unwrap();
        assert_eq!(
            b.diagram_refresh(&bench, &mut d, &known, &inv),
            "[{\"inventoryHints\":[]}]"
        );
        d.input[0] = stack("Bar", 5);
        let json = b.diagram_refresh(&bench, &mut d, &known, &inv);
        assert!(
            json.starts_with(
                "[{\"requiredAmount\":4},{\"inventoryHints\":[],\"requiredAmount\":6}"
            )
        );
        assert_eq!(d.output.as_ref().map(|s| s.item.as_str()), Some("Club"));
        // A wrong item in the second slot: no recipe, no output.
        d.input[1] = stack("Fibre", 6);
        b.diagram_refresh(&bench, &mut d, &known, &inv);
        assert!(d.output.is_none());
        // Enough in each slot: one unit is taken, the rest stays.
        d.input[1] = stack("Log", 9);
        d.input[2] = stack("Fibre", 2);
        let taken = b.diagram_take("Club", &mut d.input).unwrap();
        assert_eq!(
            taken,
            vec![("Bar".into(), 4), ("Log".into(), 6), ("Fibre".into(), 2)]
        );
        assert_eq!(d.input[0], stack("Bar", 1));
        assert_eq!(d.input[1], stack("Log", 3));
        assert_eq!(d.input[2], None);
        // Short in one slot: nothing is taken.
        let before = d.input.clone();
        assert_eq!(b.diagram_take("Club", &mut d.input), None);
        assert_eq!(d.input, before);
    }
}
