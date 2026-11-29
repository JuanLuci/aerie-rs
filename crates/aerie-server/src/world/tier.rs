//! Tier upgrades of crafting benches (spec 09): the level a bench block
//! has, the upgrade a window asks for and runs, what it costs and what it
//! leaves in the block.

use aerie_protocol::proto;

use crate::support::World;

use super::{Entry, Ground, Hub, Inner, Outgoing, Pos, View, sound_3d_packet};
use crate::crafting::Upgrade;

/// What a bench block remembers: its level and the items spent on
/// upgrading it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct BenchBlock {
    pub level: i32,
    pub items: Vec<(String, i32)>,
}

impl BenchBlock {
    /// The text a saved world keeps it in: the level, then the items.
    pub fn to_text(&self) -> String {
        let mut t = format!("level {}\n", self.level);
        for (item, n) in &self.items {
            t += &format!("item {item} {n}\n");
        }
        t
    }

    pub fn load(&mut self, line: &str) {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w[..] {
            ["level", n] => self.level = n.parse().unwrap_or(1),
            ["item", item, n] => {
                if let Ok(n) = n.parse() {
                    self.items.push((item.to_owned(), n));
                }
            }
            _ => {}
        }
    }
}

impl Hub {
    /// The level of the bench block at `at` (new benches start at 1).
    pub(super) fn bench_level(&self, g: &Inner, at: Pos) -> i32 {
        g.benches.get(&at).map_or(1, |b| b.level.max(1))
    }

    /// The state a bench block goes back to when its window closes: the
    /// state of its level when its block has one, else `default`.
    pub(super) fn rest_state(&self, g: &Inner, ground: &Ground, at: Pos) -> String {
        let level = self.bench_level(g, at);
        if level > 1 {
            let state = format!("Tier{level}");
            let (cur, _) = View {
                g,
                ground,
                hub_rules: &self.rules,
            }
            .block(at.0, at.1, at.2);
            if self
                .rules
                .block(cur)
                .is_some_and(|b| b.states.iter().any(|(n, _)| *n == state))
            {
                return state;
            }
        }
        "default".into()
    }

    /// Switches the bench block to the state of its new level: found in
    /// the states of its base block (the block the bench was placed as),
    /// whatever state it is in now.
    fn set_tier_state(
        &self,
        g: &mut Inner,
        ground: &Ground,
        at: Pos,
        state: &str,
        out: &mut Outgoing,
    ) {
        let (cur, rot) = View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(at.0, at.1, at.2);
        let Some(base) = self.rules.base(cur) else {
            return;
        };
        let Some(&(_, to)) = base.states.iter().find(|(n, _)| n == state) else {
            return;
        };
        let how = super::How {
            quiet: true,
            ..Default::default()
        };
        self.change(g, ground, at, to, rot, how, out);
    }

    /// Sends the block at `at` to the players again, as it is (what the
    /// official server does when a window of an upgraded bench closes and
    /// its block is already in the state of its level).
    pub(super) fn resend_cell(&self, g: &mut Inner, ground: &Ground, at: Pos) {
        let (block, rot) = View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(at.0, at.1, at.2);
        // The block's other parts go with it.
        let mut cells = vec![[0, 0, 0]];
        cells.extend(
            self.rules
                .cells(block, rot)
                .into_iter()
                .filter(|c| *c != [0, 0, 0]),
        );
        let tick = g.tick;
        for c in cells {
            let (sec, index) = super::section_of(at.0 + c[0], at.1 + c[1], at.2 + c[2]);
            g.sections.entry(sec).or_default().add(tick, index);
            g.touched.insert(sec);
        }
    }

    /// The client asked to upgrade the bench: it must not be upgrading
    /// already, have something to upgrade to and the materials (creative
    /// players need none). Crafts in the queue are cancelled and the work
    /// starts.
    pub(super) fn tier_upgrade_action(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        out: &mut Outgoing,
    ) {
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let Some(w) = e.window.clone() else { return };
        let Some((key, at)) = w.block.clone() else {
            return;
        };
        if e.queue.upgrade.is_some() {
            return;
        }
        let Some((mats, seconds)) = w.bench.upgrade_cost() else {
            return;
        };
        if !e.creative && !self.can_pay(e, mats) {
            return;
        }
        e.queue.upgrade = Some(Upgrade { seconds, done: 0.0 });
        self.cancel_crafting(e);
        let (_, rot) = View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(at.0, at.1, at.2);
        self.set_block_state(g, ground, at, "BenchUpgrading", out);
        if w.bench.upgrade_sound > 0 {
            // The centre of the block the window was opened on.
            let opened = self.blocks.get(&key.to_lowercase()).copied().unwrap_or(0);
            let center = self.block_center(opened, rot, at);
            if let Ok(p) = sound_3d_packet(w.bench.upgrade_sound, proto::SoundCategory::SFX, center)
            {
                out.all.push(p);
            }
        }
    }

    /// Whether the player's backpack, storage and hotbar hold the items.
    fn can_pay(&self, e: &Entry, mats: &[(String, i32)]) -> bool {
        let mut after = e.inv.clone();
        mats.iter()
            .all(|(item, n)| after.take_units(|i| (i == item).then_some(1), *n) == 0)
    }

    /// One tick of the upgrade a player's bench runs (spec 09): the
    /// progress the window shows, and at the end the materials taken, the
    /// level up, the block in the state of its new level, the sound. `true`
    /// while an upgrade runs: crafts wait.
    pub(super) fn tier_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        dt: f32,
        out: &mut Outgoing,
    ) -> bool {
        let Some(e) = g.players.get_mut(&pid) else {
            return false;
        };
        let Some(up) = e.queue.upgrade.as_mut() else {
            return false;
        };
        if dt > 0.0 {
            up.done += dt;
        }
        let pct = if up.seconds <= 0.0 {
            1.0
        } else {
            (up.done / up.seconds).min(1.0)
        };
        let finished = up.done >= up.seconds;
        if let Some(w) = e.window.as_mut() {
            w.progress_of("tierUpgradeProgress", pct);
        }
        if !finished {
            return true;
        }
        e.queue.upgrade = None;
        let Some(w) = e.window.clone() else {
            return true;
        };
        let Some(at) = w.block.as_ref().map(|(_, at)| *at) else {
            return true;
        };
        let mut level = self.bench_level(g, at);
        let Some(e) = g.players.get_mut(&pid) else {
            return true;
        };
        let mut upgraded = false;
        if let Some((mats, _)) = w.bench.upgrade_cost() {
            let mats = mats.to_vec();
            let before = e.inv.clone();
            let paid = e.creative || {
                let ok = self.can_pay(e, &mats);
                if ok {
                    for (item, n) in &mats {
                        e.inv.take_units(|i| (i == item).then_some(1), *n);
                    }
                }
                ok
            };
            if paid {
                let changed = e.inv.changed_since(&before);
                e.inv_dirty.extend(changed);
                upgraded = true;
                level += 1;
                let b = g.benches.entry(at).or_insert_with(|| BenchBlock {
                    level: 1,
                    items: Vec::new(),
                });
                b.level = level;
                if !e.creative {
                    let mut items = mats;
                    items.append(&mut b.items);
                    b.items = items;
                }
            }
        }
        if upgraded {
            self.set_tier_state(g, ground, at, &format!("Tier{level}"), out);
            if w.bench.upgraded_sound > 0 {
                let c = [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5];
                if let Ok(p) = sound_3d_packet(w.bench.upgraded_sound, proto::SoundCategory::SFX, c)
                {
                    out.all.push(p);
                }
            }
        }
        if let Some(wm) = g.players.get_mut(&pid).and_then(|e| e.window.as_mut()) {
            wm.bench.tier = level;
            wm.data.set("tierLevel", level.to_string());
            wm.progress_of("tierUpgradeProgress", 0.0);
            wm.extra_dirty = true;
            wm.data.set("needRebuild", "true".into());
            wm.dirty = true;
        }
        true
    }

    /// A bench block that goes away drops what was spent on upgrading it.
    pub(super) fn drop_bench(&self, g: &mut Inner, at: Pos, out: &mut Outgoing) {
        let Some(b) = g.benches.remove(&at) else {
            return;
        };
        let mut stacks = Vec::new();
        for (item, mut n) in b.items {
            let max = self.book.max_stack(&item).max(1);
            while n > 0 {
                let k = n.min(max);
                stacks.push((item.clone(), k));
                n -= k;
            }
        }
        if !stacks.is_empty() {
            out.drops.push((
                stacks,
                [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5],
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bench_block_keeps_its_level_and_items_in_text() {
        let b = BenchBlock {
            level: 3,
            items: vec![("Ingredient_Bar_Iron".into(), 20), ("Rock".into(), 5)],
        };
        let mut back = BenchBlock::default();
        for l in b.to_text().lines() {
            back.load(l);
        }
        assert_eq!(back, b);
    }
}
