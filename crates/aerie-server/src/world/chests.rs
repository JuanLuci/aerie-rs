//! Containers near a bench (spec 09): which ones a bench reads, in what
//! order, the materials its window lists from them, and inputs taken from
//! them after the player's own inventory.

use aerie_protocol::proto;

use crate::crafting::{Bench, Kind};
use crate::support::World;

use super::{Entry, Ground, Hub, Inner, Pos, View};

/// The section ids the chests near a bench take while inputs are taken
/// (the first chest, then one lower each).
const FIRST_CHEST: i32 = -1000;
/// The official defaults of the gameplay config's crafting settings.
pub(super) const CHEST_LIMIT: usize = 100;
const HORIZONTAL: i32 = 14;
const VERTICAL: i32 = 6;

impl Hub {
    /// The containers a bench at `at` reads, nearest first (squared
    /// distance from the bench's cell to the container's): those whose
    /// cell lies within the bench's hitbox grown by 14 blocks across and
    /// 6 up and down, at most 100. Only main cells count (not the other
    /// cells of a large container).
    pub(super) fn chests_near(&self, g: &Inner, ground: &Ground, at: Pos) -> Vec<Pos> {
        let view = View {
            g,
            ground,
            hub_rules: &self.rules,
        };
        let (block, rot) = view.block(at.0, at.1, at.2);
        let b = self.rules.bounds_exact(block, rot);
        // The official search first takes the cuboid of the radii grown by
        // the hitbox's largest side less one around the cell...
        let grow = (b[3] - b[0]).max(b[4] - b[1]).max(b[5] - b[2]) - 1.0;
        let reach = [
            HORIZONTAL as f64 + grow,
            VERTICAL as f64 + grow,
            HORIZONTAL as f64 + grow,
        ];
        // ...then keeps those in the hitbox's cells grown by the radii.
        let lo = [
            at.0 + b[0].floor() as i32 - HORIZONTAL,
            (at.1 + b[1].floor() as i32 - VERTICAL).max(0),
            at.2 + b[2].floor() as i32 - HORIZONTAL,
        ];
        let hi = [
            at.0 + b[3].ceil() as i32 - 1 + HORIZONTAL,
            (at.1 + b[4].ceil() as i32 - 1 + VERTICAL).min(crate::support::WORLD_HEIGHT - 1),
            at.2 + b[5].ceil() as i32 - 1 + HORIZONTAL,
        ];
        let mut found = Vec::new();
        for x in lo[0]..=hi[0] {
            for z in lo[2]..=hi[2] {
                for y in lo[1]..=hi[1] {
                    let d = [x - at.0, y - at.1, z - at.2];
                    if (0..3).any(|a| d[a].abs() as f64 > reach[a]) {
                        continue;
                    }
                    let (id, _) = view.block(x, y, z);
                    if id == 0 || self.rules.container(id).is_none() {
                        continue;
                    }
                    if g.filler_at((x, y, z)) != 0 {
                        continue;
                    }
                    let d2 = d.iter().map(|v| (*v as i64) * (*v as i64)).sum::<i64>();
                    found.push((d2, (x, y, z)));
                }
            }
        }
        found.sort();
        found.truncate(CHEST_LIMIT);
        found.into_iter().map(|(_, p)| p).collect()
    }

    /// The materials a bench window lists from its chests (its extra
    /// resources): each item kept in them that the bench's next upgrade
    /// takes (by item or resource type) or that one of its recipes takes
    /// (by item or resource type), summed per item, in the order of the
    /// official server's map.
    pub(super) fn chest_materials(
        &self,
        g: &Inner,
        bench: &Bench,
        chests: &[Pos],
    ) -> Vec<proto::ItemQuantity> {
        let upgrade = bench
            .upgrade_cost()
            .map(|(m, _)| m.to_vec())
            .unwrap_or_default();
        let (items, resources) = self.book.bench_materials(&bench.id);
        let wanted = |item: &str| {
            let res = self.book.resources_of(item);
            upgrade.iter().any(|m| {
                m.item.as_deref() == Some(item)
                    || m.resource.as_ref().is_some_and(|r| res.contains(r))
            }) || items.contains(item)
                || res.iter().any(|r| resources.contains(r))
        };
        let mut sums: Vec<(String, i32)> = Vec::new();
        for c in chests {
            for st in g.containers.get(c).into_iter().flatten().flatten() {
                if !wanted(&st.item) {
                    continue;
                }
                match sums.iter_mut().find(|(i, _)| *i == st.item) {
                    Some(s) => s.1 += st.n,
                    None => sums.push((st.item.clone(), st.n)),
                }
            }
        }
        let keys: Vec<String> = sums.iter().map(|(i, _)| i.clone()).collect();
        open_map_order(&keys)
            .into_iter()
            .map(|i| proto::ItemQuantity {
                item_id: sums[i].0.clone(),
                quantity: sums[i].1,
            })
            .collect()
    }

    /// Looks up the chests of the player's bench window again (when its
    /// window opens and whenever its extra resources are sent again) and
    /// returns what goes in the extra resources; `None` for a window that
    /// reads no chests.
    pub(super) fn feed_extra(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
    ) -> Option<Vec<proto::ItemQuantity>> {
        let w = g.players.get(&pid)?.window.as_ref()?;
        if matches!(w.kind, Kind::Pocket | Kind::Container) {
            return None;
        }
        let (_, at) = w.block.clone()?;
        let bench = w.bench.clone();
        let chests = self.chests_near(g, ground, at);
        let list = self.chest_materials(g, &bench, &chests);
        if let Some(w) = g.players.get_mut(&pid).and_then(|e| e.window.as_mut()) {
            w.chests = chests;
        }
        Some(list)
    }

    /// Runs `f` with the chests of the player's bench window joined to its
    /// inventory, `order` being the sections inputs are taken from in turn
    /// (backpack, storage, hotbar, then each chest). The chests' contents
    /// go back to them, and players with one of them open see the change.
    pub(super) fn with_chests<R>(
        &self,
        g: &mut Inner,
        pid: i32,
        f: impl FnOnce(&mut Entry, &[i32]) -> R,
    ) -> Option<R> {
        let Inner {
            players,
            containers,
            ..
        } = &mut *g;
        let e = players.get_mut(&pid)?;
        let chests = e
            .window
            .as_ref()
            .map(|w| w.chests.clone())
            .unwrap_or_default();
        let mut order = crate::inventory::CRAFTING_ORDER.to_vec();
        for (k, c) in chests.iter().enumerate() {
            let id = FIRST_CHEST - k as i32;
            e.inv
                .attach(id, containers.get(c).cloned().unwrap_or_default());
            order.push(id);
        }
        let r = f(e, &order);
        let mut changed = Vec::new();
        for (k, c) in chests.iter().enumerate() {
            let slots = e.inv.detach(FIRST_CHEST - k as i32).unwrap_or_default();
            if containers.get(c).map_or(!slots.is_empty(), |s| *s != slots) {
                containers.insert(*c, slots.clone());
                changed.push((*c, slots));
            }
        }
        e.inv_dirty.retain(|s| *s > FIRST_CHEST);
        for (at, slots) in changed {
            for e in players.values_mut() {
                if let Some(w) = e.window.as_mut().filter(|w| {
                    w.kind == Kind::Container && w.block.as_ref().is_some_and(|b| b.1 == at)
                }) {
                    w.slots = slots.clone();
                    w.dirty = true;
                }
            }
        }
        Some(r)
    }
}

/// The order the official server's open addressing map of materials lists
/// string keys put in it in this order: a table made for 16 keys at 3/4
/// load, the keys' `String` hashes mixed (`h * 0x9E3779B9`, then
/// `h ^ h >>> 16`), linear probing, grown by rehashing from the top slot
/// down, read from the last slot down.
fn open_map_order(keys: &[String]) -> Vec<usize> {
    let java = |s: &str| {
        s.encode_utf16()
            .fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32))
    };
    let mix = |h: u32| {
        let h = h.wrapping_mul(0x9E37_79B9);
        h ^ (h >> 16)
    };
    let array_size = |n: usize| {
        ((n as f64 / 0.75).ceil() as usize)
            .next_power_of_two()
            .max(2)
    };
    let max_fill = |n: usize| ((n as f64 * 0.75).ceil() as usize).min(n - 1);
    let put = |table: &mut Vec<Option<usize>>, i: usize| {
        let mask = table.len() - 1;
        let mut p = mix(java(&keys[i])) as usize & mask;
        while table[p].is_some() {
            p = (p + 1) & mask;
        }
        table[p] = Some(i);
    };
    let mut table: Vec<Option<usize>> = vec![None; array_size(16)];
    for i in 0..keys.len() {
        put(&mut table, i);
        if i >= max_fill(table.len()) {
            let mut grown = vec![None; array_size(i + 2)];
            for k in table.iter().rev().flatten() {
                put(&mut grown, *k);
            }
            table = grown;
        }
    }
    table.into_iter().rev().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materials_list_in_the_map_order() {
        let keys: Vec<String> = [
            "Ingredient_Bar_Copper",
            "Ingredient_Bar_Iron",
            "Wood_Oak_Trunk",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let order = open_map_order(&keys);
        assert_eq!(order.len(), 3);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2]);
        // Many keys grow the table and keep every one.
        let many: Vec<String> = (0..40).map(|i| format!("Item_{i}")).collect();
        let mut o = open_map_order(&many);
        o.sort();
        assert_eq!(o, (0..40).collect::<Vec<_>>());
    }
}
