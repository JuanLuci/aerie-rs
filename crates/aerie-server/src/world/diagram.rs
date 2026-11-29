//! The armory's window (spec 09): changes of its slots, the actions of
//! its client (picking a diagram, crafting) and what happens when it
//! closes. The slots and the rules are in `crafting::diagram`.

use aerie_protocol::proto;

use super::{Entry, Ground, Hub, Inner, Outgoing, id, packet, sound_3d_packet};
use crate::messages::Msg;

impl Hub {
    /// The data a diagram window opens with (its slots).
    pub(super) fn diagram_open(&self, e: &Entry, w: &mut crate::crafting::Window) {
        let Some(mut d) = w.diagram.take() else {
            return;
        };
        let json = self
            .book
            .diagram_refresh(&w.bench, &mut d, &e.known, &e.inv);
        w.data.set("slots", json);
        w.diagram = Some(d);
    }

    /// The slots of the player's diagram window changed: with the first
    /// one empty the others go back to the player, the output and the
    /// window's data are worked out again. `inventory_last`: the last
    /// thing that changed was the player's inventory (an item taken out of
    /// the window), whose own listener leaves only the hints of the first
    /// slot in the data.
    pub(super) fn diagram_changed(
        &self,
        e: &mut Entry,
        pid: i32,
        out: &mut Outgoing,
        inventory_last: bool,
    ) {
        let Some(w) = e.window.as_mut() else { return };
        let Some(d) = w.diagram.as_mut() else { return };
        if d.input.first().is_none_or(Option::is_none) {
            let before = e.inv.clone();
            for s in d.input.iter_mut().skip(1) {
                if let Some(st) = s.take() {
                    let left = e.inv.add(&st, self.book.max_stack(&st.item));
                    if left > 0 {
                        out.throws.push((pid, st.with_n(left)));
                    }
                }
            }
            let changed = e.inv.changed_since(&before);
            e.inv_dirty.extend(changed);
        }
        let json = self.book.diagram_refresh(&w.bench, d, &e.known, &e.inv);
        w.data.set("slots", json);
        if inventory_last {
            let json = self.book.diagram_hints_only(&w.bench, d, &e.inv);
            w.data.set("slots", json);
        }
        d.settled = true;
        w.dirty = true;
    }

    /// The player's inventory changed with nothing else going on: the
    /// window's data keeps only the hints of the first slot.
    pub(super) fn diagram_inventory_changed(&self, e: &mut Entry) {
        let Some(w) = e.window.as_mut() else { return };
        let Some(d) = w.diagram.as_mut() else { return };
        if std::mem::take(&mut d.settled) {
            return;
        }
        let json = self.book.diagram_hints_only(&w.bench, d, &e.inv);
        w.data.set("slots", json);
        w.dirty = true;
    }

    /// The window closes: what is in its input slots goes back to the
    /// player.
    pub(super) fn diagram_close(
        &self,
        e: &mut Entry,
        d: crate::crafting::Diagram,
        out: &mut Outgoing,
        pid: i32,
    ) {
        let before = e.inv.clone();
        for st in d.input.into_iter().flatten() {
            let left = e.inv.add(&st, self.book.max_stack(&st.item));
            if left > 0 {
                out.throws.push((pid, st.with_n(left)));
            }
        }
        let changed = e.inv.changed_since(&before);
        e.inv_dirty.extend(changed);
    }

    /// A window action in a diagram window (spec 09).
    pub(super) fn diagram_action(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        action: &proto::WindowAction,
        out: &mut Outgoing,
    ) {
        let say = |out: &mut Outgoing, key: &str| {
            if let Ok(p) = Msg::key(key).packet() {
                out.to.push((pid, p));
            }
        };
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let Some(w) = e.window.clone() else { return };
        let Some(d) = w.diagram.clone() else { return };
        match action {
            proto::WindowAction::CancelCraftingAction(_) => {
                self.cancel_crafting(e);
            }
            proto::WindowAction::UpdateCategoryAction(a) => {
                let Some(next) = self
                    .book
                    .diagram_for(&w.bench, &a.category, &a.item_category)
                else {
                    say(out, "server.ui.diagramcraftingwindow.invalidCategory");
                    if let Ok(p) = packet(id::CLOSE_WINDOW, &proto::CloseWindow { id: w.id }) {
                        out.to.push((pid, p));
                    }
                    self.close_steps(g, ground, pid, out);
                    return;
                };
                let before = e.inv.clone();
                for st in d.input.into_iter().flatten() {
                    let left = e.inv.add(&st, self.book.max_stack(&st.item));
                    if left > 0 {
                        out.throws.push((pid, st.with_n(left)));
                    }
                }
                let changed = e.inv.changed_since(&before);
                e.inv_dirty.extend(changed);
                if let Some(w) = e.window.as_mut() {
                    let mut next = next;
                    next.settled = true;
                    let json = self.book.diagram_hints_only(&w.bench, &next, &e.inv);
                    w.data.set("slots", json);
                    w.diagram = Some(next);
                    w.dirty = true;
                }
            }
            proto::WindowAction::CraftItemAction(_) => {
                if d.output.is_none() {
                    say(out, "server.ui.diagramcraftingwindow.noOutputItem");
                    return;
                }
                let Some(recipe) = self.book.diagram_recipe(&w.bench, &d, &e.known) else {
                    say(out, "server.ui.diagramcraftingwindow.failedVerifyRecipy");
                    return;
                };
                if !self.queue_craft(e, &w, &recipe, 1, false) {
                    return;
                }
                if let Some(j) = e.queue.jobs.back_mut() {
                    j.ordered = true;
                }
                let timed = self.book.seconds(&recipe) > 0.0;
                let left = e.queue.remaining();
                let Some(wm) = e.window.as_mut() else { return };
                wm.data.set("queueSize", left.to_string());
                wm.dirty = true;
                let at = w.block.as_ref().map(|(_, at)| *at);
                if let Some(at) = at {
                    let state = if timed {
                        "CraftCompleted"
                    } else {
                        "CraftCompletedInstant"
                    };
                    if w.bench.completed_sound > 0 {
                        let center = [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5];
                        if let Ok(p) = sound_3d_packet(
                            w.bench.completed_sound,
                            proto::SoundCategory::SFX,
                            center,
                        ) {
                            out.all.push(p);
                        }
                    }
                    // What the player learns is the recipe's own id.
                    if let Some(e) = g.players.get_mut(&pid)
                        && e.known.learn(&recipe)
                    {
                        let uuid = e.uuid;
                        self.save_known(uuid, &e.known);
                        if let Ok(p) = packet(
                            crate::join::settings_id::UPDATE_KNOWN_RECIPES,
                            &proto::UpdateKnownRecipes {
                                known: Some(self.book.known_recipes(&e.known)),
                            },
                        ) {
                            out.to.push((pid, p));
                        }
                        self.diagram_changed(e, pid, out, false);
                    }
                    self.set_block_state(g, ground, at, state, out);
                }
            }
            other => tracing::debug!("window action not handled: {other:?}"),
        }
    }

    /// One unit of a queued diagram craft takes its inputs from the
    /// window's slots, each its own (the first material from the first
    /// slot...).
    pub(super) fn diagram_take(
        &self,
        e: &mut Entry,
        pid: i32,
        out: &mut Outgoing,
        recipe: &str,
    ) -> Option<Vec<(String, i32)>> {
        let w = e.window.as_mut()?;
        // The unit's inputs are asked for: the extra resources are sent
        // again (even when nothing could be taken).
        w.extra_dirty = true;
        w.dirty = true;
        let d = w.diagram.as_mut()?;
        let taken = self.book.diagram_take(recipe, &mut d.input)?;
        self.diagram_changed(e, pid, out, false);
        Some(taken)
    }
}
