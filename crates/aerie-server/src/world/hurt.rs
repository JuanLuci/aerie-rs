//! Damage, death and respawn in the world (spec 39): `/damage`, `/kill`,
//! `/player respawn`, falls, hits on creatures, and what clients are told.
//! A child of `world` so it can reach the hub's state; the rules that need
//! no world are `crate::damage`.

use aerie_protocol::proto;

use super::{Hub, Inner, Packet, packet};
use crate::damage::{self, Damage, Death, LossMode, Source};
use crate::messages::Msg;

const KILL_FEED_MESSAGE: u32 = 213;
pub(super) const CAMERA_SHAKE_EFFECT: u32 = 281;

/// How a damage step ended (the branch its chain takes): the target could
/// not be hit, it was hit, the hit was blocked.
pub(super) const MISSED: usize = 0;
pub(super) const LANDED: usize = 1;
pub(super) const BLOCKED: usize = 2;

/// Packets made while the world is locked, sent once it is not.
type Sends = Vec<(i32, Packet)>;

/// The effect that breaks a guard once stamina ran out (the gameplay
/// configuration's default).
const STAMINA_BROKEN: &str = "Stamina_Broken";

impl Hub {
    fn send_all(&self, sends: Sends) {
        for (to, p) in sends {
            self.send(to, p);
        }
    }

    /// The player called `name` (any case).
    fn player_named(&self, g: &Inner, name: &str) -> Option<i32> {
        g.players
            .iter()
            .find(|(_, e)| e.name.eq_ignore_ascii_case(name))
            .map(|(i, _)| *i)
    }

    /// `/damage [PLAYER] [--amount=N] [--silent]`: a hit by command.
    pub(super) fn damage_command(&self, id: i32, args: &[&str]) {
        let mut amount = 1.0f64;
        let mut silent = false;
        let mut who = None;
        for a in args {
            if let Some(v) = a.strip_prefix("--amount=") {
                amount = v.parse().unwrap_or(1.0);
            } else if *a == "--silent" || a.starts_with("--silent=") {
                silent = !a.ends_with("=false");
            } else if !a.starts_with("--") {
                who = Some(*a);
            }
        }
        let mut sends = Sends::new();
        let (sender, target) = {
            let mut g = self.inner.lock().unwrap();
            let sender = g
                .players
                .get(&id)
                .map(|e| e.name.clone())
                .unwrap_or_default();
            let target = match who {
                None => Some(id),
                Some(n) => self.player_named(&g, n),
            };
            let Some(t) = target else {
                drop(g);
                self.tell_msg(id, Msg::key("server.commands.errors.playerNotInWorld"));
                return;
            };
            let d = Damage::new(
                Source::Command {
                    sender: sender.clone(),
                    command: "damage".into(),
                },
                "Command",
                amount as f32,
            );
            self.hurt(&mut g, t, d, &mut sends);
            let name = g
                .players
                .get(&t)
                .map(|e| e.name.clone())
                .unwrap_or_default();
            (sender, (t, name))
        };
        let _ = sender;
        self.send_all(sends);
        self.death_drops();
        if !silent {
            let m = if who.is_none() {
                Msg::key("server.commands.damage.dealt.self")
                    .text("damage", &damage::one_decimal(amount))
            } else {
                Msg::key("server.commands.damage.dealt")
                    .text("damage", &damage::one_decimal(amount))
                    .text("victim", &target.1)
            };
            self.tell_msg(id, m);
        }
    }

    /// `/kill [PLAYER]`: a death by command, without a hit.
    pub(super) fn kill_command(&self, id: i32, args: &[&str]) {
        let who = args.iter().find(|a| !a.starts_with("--")).copied();
        let mut sends = Sends::new();
        let target_name = {
            let mut g = self.inner.lock().unwrap();
            let sender = g
                .players
                .get(&id)
                .map(|e| e.name.clone())
                .unwrap_or_default();
            let target = match who {
                None => Some(id),
                Some(n) => self.player_named(&g, n),
            };
            let Some(t) = target else {
                drop(g);
                self.tell_msg(id, Msg::key("server.commands.errors.playerNotInWorld"));
                return;
            };
            let d = Damage::new(
                Source::Command {
                    sender,
                    command: "kill".into(),
                },
                "Command",
                damage::KILL,
            );
            if g.players.get(&t).is_some_and(|e| e.life.dead.is_none()) {
                self.player_dies(&mut g, t, d, &mut sends);
            }
            g.players
                .get(&t)
                .map(|e| e.name.clone())
                .unwrap_or_default()
        };
        self.send_all(sends);
        self.death_drops();
        let m = if who.is_none() {
            Msg::key("server.commands.kill.success.self")
        } else {
            Msg::key("server.commands.kill.success.other").text("username", &target_name)
        };
        self.tell_msg(id, m);
    }

    /// `/player respawn [PLAYER]`: a dead player comes back (a living one
    /// is left as it is; the command succeeds either way).
    pub(super) fn respawn_command(&self, id: i32, args: &[&str]) {
        let who = args.iter().find(|a| !a.starts_with("--")).copied();
        let target = {
            let g = self.inner.lock().unwrap();
            match who {
                None => Some(id),
                Some(n) => self.player_named(&g, n),
            }
        };
        let Some(t) = target else {
            self.tell_msg(id, Msg::key("server.commands.errors.playerNotInWorld"));
            return;
        };
        let name = self
            .inner
            .lock()
            .unwrap()
            .players
            .get(&t)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let m = if who.is_none() {
            Msg::key("server.commands.player.respawn.success.self")
        } else {
            Msg::key("server.commands.player.respawn.success.other").text("username", &name)
        };
        self.tell_msg(id, m);
        self.respawn(t);
    }

    /// The death screen's button.
    pub(super) fn respawn_page_event(&self, id: i32, data: &str) {
        if !damage::is_confirm(data) {
            return;
        }
        let dead = self
            .inner
            .lock()
            .unwrap()
            .players
            .get(&id)
            .is_some_and(|e| e.life.dead.is_some());
        if !dead {
            return;
        }
        let mut p = crate::pages::Page::default();
        p.show("#RespawnButton.Disabled", true);
        self.update_page(id, &p.finish(damage::RESPAWN_PAGE, false));
        self.respawn(id);
    }

    /// A dead player comes back at its nearest free bed, else at the
    /// world's spawn: its death screen closes, its stats are reset, its
    /// effects cleared, and it is safe from harm for a moment.
    fn respawn(&self, id: i32) {
        let dead = self
            .inner
            .lock()
            .unwrap()
            .players
            .get(&id)
            .is_some_and(|e| e.life.dead.is_some());
        if !dead {
            return;
        }
        let to = self.respawn_move(id);
        crate::teleport::Host::move_to(self, id, &to);
        self.close_page(id);
        let broken = {
            let mut g = self.inner.lock().unwrap();
            let Some(e) = g.players.get_mut(&id) else {
                return;
            };
            if let Some(d) = e.life.dead.take() {
                tracing::info!("{} respawns after a death by {}", e.name, d.cause);
            }
            e.life.protected_for = damage::SPAWN_PROTECTION;
            if let Some(p) = &e.position {
                e.life.fall.placed(p.y);
            }
            for i in 0..self.stat_types.types.len() {
                e.stats.reset(&self.stat_types, i);
            }
            if e.effects.clear(&self.effects) {
                e.mods_dirty = true;
            }
            let mut broken = false;
            for sec in [
                crate::inventory::ARMOR,
                crate::inventory::HOTBAR,
                crate::inventory::UTILITY,
                crate::inventory::STORAGE,
                crate::inventory::BACKPACK,
            ] {
                for slot in 0..e.inv.capacity(sec) as i32 {
                    broken |= e.inv.get(sec, slot).is_some_and(|s| s.broken());
                }
            }
            broken
        };
        self.send(id, voice_config());
        if broken {
            self.tell_msg(
                id,
                Msg::key("server.general.repair.itemBrokenOnRespawn").color("#ff5555"),
            );
        }
    }

    /// A hit on a player or a creature; the health it took, `None` when
    /// something stopped it.
    pub(super) fn hurt(
        &self,
        g: &mut Inner,
        target: i32,
        d: Damage,
        sends: &mut Sends,
    ) -> Option<f32> {
        if g.players.contains_key(&target) {
            self.hurt_player(g, target, d, sends)
        } else if g.npcs.contains_key(&target) {
            self.hurt_npc(g, target, d, sends)
        } else {
            None
        }
    }

    fn hurt_player(&self, g: &mut Inner, pid: i32, d: Damage, sends: &mut Sends) -> Option<f32> {
        let attacker_is_player =
            matches!(d.source, Source::Entity(a) if g.players.contains_key(&a));
        let h = self.stat_types.index("Health")?;
        let book = &self.stat_types.damage;
        let filtered = self.filtered(g, pid, &d);
        let e = g.players.get_mut(&pid)?;
        // What keeps a player from harm: being dead, creative (or an
        // effect) making it invulnerable, a fresh spawn; another player's
        // hit while players may not fight each other.
        if e.life.dead.is_some()
            || e.creative
            || e.effects.invulnerable
            || e.life.protected_for > 0.0
            || attacker_is_player
        {
            return None;
        }
        let amount = damage::rounded(filtered * d.later);
        let after = e.stats.add(
            &self.stat_types,
            h,
            -amount,
            crate::stats::Predictable::None,
        );
        e.life.since_damage = Some(0.0);
        let min = e.stats.min(h).unwrap_or(0.0);
        let cause = book.cause(&d.cause);
        let states = e.movement.clone();
        // In the official order: what everyone sees and hears of it, the
        // hurt animation, the wear of its armor, what the players involved
        // are told, the camera shake; then the death.
        self.hit_show(g, pid, &d, sends);
        if amount > 0.0 {
            let ids = damage::animation_ids(&cause.animation, "Hurt", &states);
            self.animate(g, pid, &ids, sends);
        }
        if cause.durability_loss {
            self.hit_wears_armor(g, pid, sends);
        }
        self.hit_reports(g, pid, &d, amount, after <= min, sends);
        self.hit_shake(g, pid, &d, amount, sends);
        if after <= min {
            self.player_dies(g, pid, d, sends);
        }
        Some(amount)
    }

    /// Plays the first of `ids` the entity's model has, in its status slot,
    /// for everyone who sees it (itself included).
    fn animate(&self, g: &Inner, entity: i32, ids: &[String], sends: &mut Sends) {
        let model = if let Some(e) = g.players.get(&entity) {
            e.view.as_ref().and_then(|v| {
                v.updates.iter().flatten().find_map(|c| match c {
                    proto::ComponentUpdate::ModelUpdate(m) => m.model.clone(),
                    _ => None,
                })
            })
        } else {
            g.npcs.get(&entity).map(|c| c.model.clone())
        };
        let Some(anim) = damage::first_bound(model.as_ref(), ids) else {
            return;
        };
        let a = proto::PlayAnimation {
            entity_id: entity,
            item_animations_id: None,
            animation_id: Some(anim),
            slot: proto::AnimationSlot(1),
        };
        if let Ok(p) = packet(super::id::PLAY_ANIMATION, &a) {
            for (&v, e) in &g.players {
                if e.tracked.contains(&entity) || v == entity {
                    sends.push((v, p.clone()));
                }
            }
        }
    }

    /// A player dies: its health goes to nothing, its effects end, what it
    /// carries is worn and partly dropped, everyone sees it fall and reads
    /// it in the kill feed, and it gets the death screen.
    pub(super) fn player_dies(&self, g: &mut Inner, pid: i32, d: Damage, sends: &mut Sends) {
        let book = &self.stat_types.damage;
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        if e.life.dead.is_some() {
            return;
        }
        if let Some(h) = self.stat_types.index("Health") {
            e.stats
                .set(&self.stat_types, h, 0.0, crate::stats::Predictable::None);
        }
        // Its effects end once the tick's chains ran (an effect the
        // killing hit put on is listed, then taken away), at once outside
        // a tick.
        if g.in_tick {
            g.dead_players.push(pid);
        } else if e.effects.clear(&self.effects) {
            e.mods_dirty = true;
        }
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let show_data = !e.creative;
        let lost = if show_data {
            self.death_losses(e)
        } else {
            Vec::new()
        };
        let at = e.position.as_ref().map(|p| [p.x, p.y + 1.0, p.z]);
        if let Source::Entity(a) = d.source
            && let Some(p) = e.position.as_ref()
        {
            g.npc_kills.push((a, pid, [p.x, p.y, p.z]));
        }
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let states = e.movement.clone();
        let name = e.name.clone();
        let cause = book.cause(&d.cause);
        let message = d.death_message(book, |id| self.display_name(g, id));
        if let Some(e) = g.players.get_mut(&pid) {
            e.life.dead = Some(Death {
                cause: d.cause.clone(),
            });
        }
        // A player's kill of a player is told to the killer.
        if matches!(d.cause.as_str(), "Physical" | "Projectile")
            && let Source::Entity(a) = d.source
            && g.players.contains_key(&a)
            && let Ok(p) = Msg::key("server.general.killedEntity")
                .text("entityName", &name)
                .packet()
        {
            sends.push((a, p));
        }
        let ids = damage::animation_ids(&cause.death_animation, "Death", &states);
        self.animate(g, pid, &ids, sends);
        // The kill feed: the killer (a player or a creature) and the dead.
        let killer = match d.source {
            Source::Entity(a) => self.display_name(g, a),
            _ => None,
        };
        if let Ok(p) = packet(
            KILL_FEED_MESSAGE,
            &proto::KillFeedMessage {
                killer: killer.map(Msg::into_inner),
                decedent: Some(Msg::raw(&name).into_inner()),
                icon: None,
            },
        ) {
            for (&v, e) in &g.players {
                if e.in_world {
                    sends.push((v, p.clone()));
                }
            }
        }
        let rules = &book.death;
        let screen: Vec<(String, i32, i32)> = lost
            .iter()
            .map(|s| (s.item.clone(), s.n, self.book.max_stack(&s.item)))
            .collect();
        let page = damage::respawn_page(
            message,
            show_data,
            rules,
            &damage::merged_for_screen(&screen),
        );
        if let Some(e) = g.players.get_mut(&pid) {
            e.pages.open(crate::pages::Active::Respawn);
        }
        if let Ok(p) = packet(super::id::CUSTOM_PAGE, &page) {
            sends.push((pid, p));
        }
        sends.push((pid, voice_config()));
        if let Some(at) = at
            && !lost.is_empty()
        {
            g.death_drops.push((lost, at));
        }
    }

    /// What a death takes from a player's inventory (the gameplay
    /// configuration's rules): durability from every piece that has it,
    /// then, in the `Configured` mode, part of each stack that drops on
    /// death (`All` drops everything). Returns the stacks dropped.
    fn death_losses(&self, e: &mut super::Entry) -> Vec<crate::inventory::Stack> {
        use crate::inventory::{ARMOR, BACKPACK, HOTBAR, STORAGE, UTILITY};
        let rules = &self.stat_types.damage.death;
        let mut dropped = Vec::new();
        let sections = [ARMOR, HOTBAR, UTILITY, STORAGE, BACKPACK];
        if rules.durability_percent > 0.0 {
            let ratio = rules.durability_percent / 100.0;
            for sec in sections {
                for slot in 0..e.inv.capacity(sec) as i32 {
                    let Some(s) = e.inv.get(sec, slot) else {
                        continue;
                    };
                    if s.max <= 0.0
                        || s.broken()
                        || self.lifetimes.keeps_durability.contains(&s.item)
                    {
                        continue;
                    }
                    let worn = s.worn(-(s.max * ratio));
                    if worn != s {
                        e.inv.set(sec, slot, Some(worn));
                        e.inv_dirty.insert(sec);
                        if sec == ARMOR {
                            e.mods_dirty = true;
                        }
                    }
                }
            }
        }
        match rules.mode {
            LossMode::None => {}
            LossMode::All => {
                for sec in sections {
                    for slot in 0..e.inv.capacity(sec) as i32 {
                        if let Some(s) = e.inv.get(sec, slot) {
                            e.inv.set(sec, slot, None);
                            e.inv_dirty.insert(sec);
                            dropped.push(s);
                        }
                    }
                }
            }
            LossMode::Configured if rules.amount_percent > 0.0 => {
                for sec in sections {
                    for slot in 0..e.inv.capacity(sec) as i32 {
                        let Some(s) = e.inv.get(sec, slot) else {
                            continue;
                        };
                        if !self.lifetimes.drops_on_death.contains(&s.item) {
                            continue;
                        }
                        let n = damage::lose_part(s.n, rules.amount_percent);
                        dropped.push(s.with_n(n));
                        let left = s.n - n;
                        e.inv.set(sec, slot, (left > 0).then(|| s.with_n(left)));
                        e.inv_dirty.insert(sec);
                    }
                }
            }
            LossMode::Configured => {}
        }
        dropped
    }

    /// The name an entity shows: a player's own name, a creature's role.
    fn display_name(&self, g: &Inner, id: i32) -> Option<Msg> {
        if let Some(e) = g.players.get(&id) {
            return Some(Msg::raw(&e.name));
        }
        // A creature by its role's name key, else its role.
        g.npcs.get(&id).map(|c| {
            self.npc_book
                .brain(&c.role.key)
                .and_then(|t| {
                    t.get("NameTranslationKey")
                        .and_then(serde_json::Value::as_str)
                        .filter(|k| !k.is_empty())
                        .map(Msg::key)
                })
                .unwrap_or_else(|| Msg::raw(&c.role.key))
        })
    }

    /// A hit on a creature: its health, the hurt animation, what its
    /// behaviour can sense, and its death when nothing is left.
    fn hurt_npc(&self, g: &mut Inner, nid: i32, d: Damage, sends: &mut Sends) -> Option<f32> {
        let h = self.stat_types.index("Health")?;
        let book = &self.stat_types.damage;
        let tick = g.tick;
        // The attacker as the creature's behaviour knows it: only when
        // creatures can detect it (not a creative player).
        let seen_attacker = match d.source {
            Source::Entity(a) => match g.players.get(&a) {
                Some(e) => (!e.creative).then_some(a as u64),
                None => Some(a as u64),
            },
            _ => None,
        };
        let filtered = self.filtered(g, nid, &d);
        let c = g.npcs.get_mut(&nid)?;
        if c.corpse.is_some() || c.role.invulnerable || c.effects.invulnerable {
            return None;
        }
        let amount = damage::rounded(filtered * d.later);
        let after = c.stats.add(
            &self.stat_types,
            h,
            -amount,
            crate::stats::Predictable::None,
        );
        c.last_damage = Some(damage::Hurt {
            attacker: match d.source {
                Source::Entity(a) => Some(a),
                _ => None,
            },
            cause: d.cause.clone(),
            amount,
            tick,
        });
        c.since_damage = Some(0.0);
        if let Some(ai) = c.ai.as_mut() {
            ai.brain
                .suffer(&d.cause, seen_attacker, amount as f64, false);
        }
        let min = c.stats.min(h).unwrap_or(0.0);
        let cause = book.cause(&d.cause);
        let states = proto::MovementStates::default();
        let dies = after <= min;
        self.hit_show(g, nid, &d, sends);
        // The animations go out at once, as a player's do.
        if amount > 0.0 {
            let ids = damage::animation_ids(&cause.animation, "Hurt", &states);
            self.animate(g, nid, &ids, sends);
        }
        self.hit_reports(g, nid, &d, amount, dies, sends);
        if dies {
            if let Some(c) = g.npcs.get_mut(&nid) {
                c.stats
                    .set(&self.stat_types, h, 0.0, crate::stats::Predictable::None);
                c.corpse = Some(c.role.corpse);
                let at = c.position;
                if let Source::Entity(a) = d.source {
                    g.npc_kills.push((a, nid, at));
                }
            }
            // Played once the tick's chains ran.
            let ids = damage::animation_ids(&cause.death_animation, "Death", &states);
            g.npc_deaths.push((nid, ids));
        }
        Some(amount)
    }

    /// One tick of damage (in the tick's damage stage): players' falls,
    /// their spawn protection running out, how long ago they were hurt;
    /// creatures' stat changes go to those who see them, and corpses are
    /// removed once their time is up.
    pub(super) fn hurt_step(&self, g: &mut Inner, dt: f32, out: &mut super::Outgoing) {
        let mut sends = Sends::new();
        // Creatures' landings of this tick.
        for (nid, d) in std::mem::take(&mut g.npc_falls) {
            self.hurt_npc(
                g,
                nid,
                Damage::new(Source::None, "Fall", d as f32),
                &mut sends,
            );
        }
        // Knockbacks of the tick's hits.
        self.pushes_step(g, dt, &mut sends);
        // Players that died this tick: their effects end.
        for pid in std::mem::take(&mut g.dead_players) {
            if let Some(e) = g.players.get_mut(&pid)
                && e.effects.clear(&self.effects)
            {
                e.mods_dirty = true;
            }
        }
        // Creatures that died this tick: their effects end (each its own
        // way), their death animation plays.
        for (nid, ids) in std::mem::take(&mut g.npc_deaths) {
            if let Some(c) = g.npcs.get_mut(&nid) {
                c.effects.clear(&self.effects);
            }
            if g.npcs.get(&nid).is_some_and(|c| c.role.drop_now) {
                self.npc_drops(g, nid);
            }
            self.animate(g, nid, &ids, &mut sends);
        }
        let h = self.stat_types.index("Health");
        let ids: Vec<i32> = g.players.keys().copied().collect();
        for pid in ids {
            let Some(e) = g.players.get_mut(&pid) else {
                continue;
            };
            e.life.protected_for = (e.life.protected_for - dt).max(0.0);
            if let Some(s) = e.life.since_damage.as_mut() {
                *s += dt;
            }
            let max = h.and_then(|h| e.stats.max(h)).unwrap_or(100.0);
            let falls = e.life.fall.tick(max, true);
            for amount in falls {
                let d = Damage::new(Source::None, "Fall", amount as f32);
                self.hurt(g, pid, d, &mut sends);
            }
        }
        // Corpses: their time runs out, their drops come (unless they
        // came at the death), they go.
        let mut gone = Vec::new();
        for (nid, c) in g.npcs.iter_mut() {
            if let Some(t) = c.corpse.as_mut() {
                *t -= dt;
                if *t <= 0.0 {
                    gone.push((*nid, c.position, c.role.particles.clone(), !c.role.drop_now));
                }
            }
        }
        for &(nid, _, _, drops) in &gone {
            if drops {
                self.npc_drops(g, nid);
            }
        }
        for (nid, at, particles, _) in gone {
            // Out of the world: whoever saw it is told at the tick's
            // entity updates.
            if let Some(mut c) = g.npcs.remove(&nid)
                && let Some(ai) = c.ai.as_mut()
            {
                super::npcs::leave_flock(g, nid, ai);
            }
            let Some(particles) = particles else {
                continue;
            };
            if let Ok(p) = packet(
                super::id::SPAWN_PARTICLE_SYSTEM,
                &proto::SpawnParticleSystem {
                    particle_system_id: Some(particles),
                    position: Some(proto::Position {
                        x: at[0],
                        y: at[1],
                        z: at[2],
                    }),
                    rotation: None,
                    scale: 1.0,
                    color: None,
                    max_duration: 0.0,
                },
            ) {
                for (&v, e) in &g.players {
                    if let Some(q) = &e.position
                        && super::dist2([q.x, q.y, q.z], at) <= 75.0 * 75.0
                    {
                        sends.push((v, p.clone()));
                    }
                }
            }
        }
        out.to.extend(sends);
    }

    /// What a dead creature leaves (spec 39): a roll of its drop list,
    /// thrown from a block above where it lies, as any drop of several
    /// stacks is.
    fn npc_drops(&self, g: &mut Inner, nid: i32) {
        let Some(c) = g.npcs.get(&nid) else {
            return;
        };
        let Some(list) = c.role.drops.clone() else {
            return;
        };
        let at = [c.position[0], c.position[1] + 1.0, c.position[2]];
        let stacks: Vec<crate::inventory::Stack> = self
            .rules
            .roll(&crate::support::Drop {
                item: None,
                list: Some(list),
                quantity: 1,
            })
            .into_iter()
            .map(|(item, n)| self.book.stack(&item, n))
            .collect();
        if !stacks.is_empty() {
            g.death_drops.push((stacks, at));
        }
    }

    /// Drops what deaths took from players (after the world is unlocked).
    pub(super) fn death_drops(&self) {
        let drops = std::mem::take(&mut self.inner.lock().unwrap().death_drops);
        for (stacks, at) in drops {
            self.drop_items(stacks, at);
        }
    }

    /// Whether a creature refuses an entity's hit: a member of its own
    /// flock, or one of the groups its role takes no damage from (unless
    /// the attacker is a creature whose attack hurts friends too).
    pub(super) fn spares(&self, g: &Inner, target: i32, attacker: i32, friendly: bool) -> bool {
        let Some(c) = g.npcs.get(&target) else {
            return false;
        };
        let Some(ai) = c.ai.as_ref() else {
            return false;
        };
        let other = g.npcs.get(&attacker);
        let their_flock = other.and_then(|o| o.ai.as_ref()).and_then(|a| a.flock);
        if ai.flock.is_some() && ai.flock == their_flock {
            return true;
        }
        if other.is_some() && friendly {
            return false;
        }
        let role = match other {
            Some(o) => Some(o.role.key.as_str()),
            None if g.players.contains_key(&attacker) => None,
            None => return false,
        };
        ai.brain
            .states
            .disable_damage_groups
            .iter()
            .any(|group| self.npc_book.in_group(group, role, &c.role.key))
    }

    /// A damage entity step hits its chain's target entity (spec 39): one
    /// hit per cause of the step's calculator (its base damage, times the
    /// run time for a per-second one, give or take its random part), from
    /// the entity running the chain (a player or a creature). The first
    /// hit carries the step's effects (particles, sound, camera effect);
    /// the target takes the step's knockback unless the hit was refused
    /// outright; each hit that lands with a cause that wears things wears
    /// a player's held weapon; a player's guard reduces it (and its
    /// knockback) and may block it. The branch the step takes: `MISSED`
    /// when the target cannot be hit at all (none, the attacker itself,
    /// gone, dead, invulnerable), `BLOCKED`, else `LANDED`.
    pub(super) fn melee(
        &self,
        g: &mut Inner,
        pid: i32,
        v: &serde_json::Value,
        ctx: &crate::chains::Ctx,
        out: &mut super::Outgoing,
    ) -> usize {
        let Some(target) = ctx.target_entity.filter(|t| *t != pid) else {
            return MISSED;
        };
        let untouchable = match (g.players.get(&target), g.npcs.get(&target)) {
            (Some(e), _) => e.life.dead.is_some() || e.creative,
            (None, Some(c)) => c.corpse.is_some() || c.role.invulnerable,
            (None, None) => true,
        };
        if untouchable {
            return MISSED;
        }
        if self.spares(g, target, pid, ctx.friendly) {
            return LANDED;
        }
        let calc = &v["Calculator"];
        let Some(base) = calc
            .get("BaseDamage")
            .and_then(serde_json::Value::as_object)
        else {
            return LANDED;
        };
        let per_second = calc.get("Type").and_then(serde_json::Value::as_str) == Some("Dps");
        let run_time = v["RunTime"].as_f64().unwrap_or(0.0) as f32;
        let r = calc
            .get("RandomPercentageModifier")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0) as f32;
        let random = if r != 0.0 {
            -r + rand::random::<f32>() * 2.0 * r
        } else {
            0.0
        };
        // What the attacker's armor adds to the step's damage and
        // knockback.
        let causes: Vec<&str> = base.keys().map(String::as_str).collect();
        let class = calc
            .get("Class")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Unknown");
        // A projectile's hit (its chain runs for it): it is where the hit
        // comes from, and wears no armor.
        let attacker_armor = if ctx.proxy.is_some() {
            Vec::new()
        } else {
            self.worn(g, pid)
        };
        let from = match ctx.proxy {
            Some(p) => self.shot_standing(g, p),
            None => self.standing(g, pid),
        };
        let enhanced: Vec<&proto::ItemArmor> = attacker_armor
            .iter()
            .filter_map(|(i, _)| self.book.item_stats(i)?.armor_damage.as_deref())
            .collect();
        let (add, factor) = damage::enhancement(&enhanced, &causes, class);
        let push_more = 1.0
            + attacker_armor
                .iter()
                .filter_map(|(i, _)| self.gather.armor_knockback(i))
                .flat_map(|k| causes.iter().filter_map(|c| k.enhance.get(*c)))
                .sum::<f64>();
        // A broken weapon in a player's hand deals less physical damage.
        let broken_weapon = ctx.proxy.is_none()
            && g.players.get(&pid).is_some_and(|e| {
                !e.creative
                    && e.inv
                        .get(crate::inventory::HOTBAR, e.hotbar_slot)
                        .is_some_and(|st| st.broken())
            });
        let fx = v
            .get("Effects")
            .filter(|x| x.is_object())
            .map(|x| std::sync::Arc::new(damage::HitEffects::parse(x)));
        let hit = from.map(|(from, yaw)| damage::Hit {
            from,
            yaw,
            at: ctx.hit_location,
            effects: fx.clone(),
        });
        // The knockback is worked out before the hits, from where both
        // stand, times what the target's effects make of it.
        let knockback = fx.as_ref().and_then(|f| f.knockback.as_ref());
        let mut push = match (knockback, &hit, self.standing(g, target)) {
            (Some(k), Some(hit), Some((target_at, _))) => {
                let m = match (g.players.get(&target), g.npcs.get(&target)) {
                    (Some(e), _) => e.effects.knockback(&self.effects),
                    (None, Some(c)) => c.effects.knockback(&self.effects),
                    _ => 1.0,
                };
                // A client's hit: from where its client saw both.
                let (from, target_at) = match ctx.seen {
                    Some((a, t)) => (a, t),
                    None => (hit.from, target_at),
                };
                let seen = damage::Hit {
                    from,
                    ..hit.clone()
                };
                Some(super::hit::pushed(k, &seen, target_at, m * push_more))
            }
            _ => None,
        };
        let target_armor = self.worn(g, target);
        // A player holding a guard (a wielding step) against an entity
        // that stands somewhere.
        let broken = self.effects.index_of(STAMINA_BROKEN);
        let guard = g
            .players
            .get(&target)
            .filter(|e| broken.is_none_or(|b| !e.effects.has(b)))
            .and_then(|e| e.chains.wielding(&self.chains))
            .cloned()
            .zip(from)
            .zip(g.players.get(&target).and_then(|e| {
                let p = e.position.as_ref()?;
                Some(([p.x, p.y, p.z], e.body.as_ref().map_or(0.0, |b| b.yaw)))
            }));
        let blocked_fx = guard.as_ref().and_then(|((g, _), _)| {
            g.get("BlockedEffects")
                .filter(|b| b.is_object())
                .map(damage::HitEffects::parse)
        });
        let mut blocked_any = false;
        let mut landed_any = false;
        let mut sends = Sends::new();
        let mut wears = 0;
        let mut first = true;
        for (cause, amount) in base {
            let Some(mut a) = amount.as_f64().map(|x| x as f32) else {
                continue;
            };
            if per_second {
                a *= run_time;
            }
            a += a * random;
            if broken_weapon && cause == "Physical" {
                a *= (1.0 - self.gather.broken_weapon_penalty) as f32;
            }
            let initial = a;
            a = (a + add) * factor.max(0.0);
            let mut d = Damage::new(Source::Entity(pid), cause, a);
            let is_first = std::mem::take(&mut first);
            if let Some(mut h) = hit.clone() {
                if !is_first {
                    h.effects = None;
                }
                d.hit = Some(Box::new(h));
            }
            let guarded = guard
                .as_ref()
                .map(|((g, (from, _)), (at, yaw))| damage::guard(g, cause, *from, *at, *yaw));
            let blocked = guarded.as_ref().is_some_and(|b| b.blocked);
            if let Some(b) = &guarded {
                d.guarded = b.damage;
            }
            // A blocked hit shows the guard's effects where it sets them.
            if blocked
                && let Some(bfx) = &blocked_fx
                && let Some(h) = d.hit.as_mut()
            {
                let fx = damage::HitEffects::blocked(h.effects.as_deref(), bfx);
                h.effects = Some(std::sync::Arc::new(fx));
            }
            let drain = d
                .hit
                .as_ref()
                .and_then(|h| h.effects.as_ref())
                .and_then(|f| f.stamina_drain)
                .unwrap_or(1.0);
            // The step's first hit counts among the select step's hits:
            // after the first entity, each deals less.
            use std::sync::atomic::Ordering::SeqCst;
            let counts = is_first && self.filtered(g, target, &d) > 0.0;
            let before = ctx.hits.as_ref().map_or(0, |h| h.load(SeqCst));
            if counts && before > 0 {
                let f = |k: &str| {
                    calc.get(k)
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(0.0) as f32
                };
                d.later = (1.0 - f("SequentialModifierStep") * before as f32)
                    .max(f("SequentialModifierMinimum"));
            }
            if self.hurt(g, target, d, &mut sends).is_none() {
                continue;
            }
            landed_any = true;
            if blocked {
                blocked_any = true;
                // Blocking costs stamina.
                if let Some(((gd, _), _)) = &guard {
                    self.guard_stamina(g, target, gd, initial, drain);
                }
            }
            if let Some(b) = &guarded
                && b.knockback != 1.0
                && let Some(p) = push.as_mut()
            {
                p.velocity = p.velocity.map(|x| x * b.knockback);
            }
            if counts {
                if let Some(h) = &ctx.hits {
                    h.fetch_add(1, SeqCst);
                }
                self.stats_on_hit(g, pid, v, before + 1);
            }
            if self.stat_types.damage.cause(cause).durability_loss {
                wears += 1;
            }
            // The target's armor takes some of the knockback.
            let resist: f64 = target_armor
                .iter()
                .filter_map(|(i, _)| self.gather.armor_knockback(i))
                .filter_map(|k| k.resist.get(cause))
                .sum();
            if let Some(p) = push.as_mut()
                && resist != 0.0
            {
                let keep = (1.0 - resist).max(0.0);
                p.velocity = p.velocity.map(|x| x * keep);
            }
        }
        if let Some(p) = push
            && !self.refuses_knockback(g, target, pid)
        {
            self.push(g, target, p);
        }
        // The weapon that dealt it wears, once per hit that wears things.
        if wears > 0
            && let Some(e) = g.players.get_mut(&pid)
            && !e.creative
            && let Some(st) = e.inv.get(crate::inventory::HOTBAR, e.hotbar_slot)
            && !st.unbreakable()
            && !st.broken()
            && let Some(loss) = self.gather.weapon_wear(&st.item)
        {
            let worn = st.worn(-loss * wears as f64);
            let slot = e.hotbar_slot;
            e.inv
                .set(crate::inventory::HOTBAR, slot, Some(worn.clone()));
            e.weapon_worn = true;
            if worn.broken() {
                self.tell_broken(pid, &st, out);
            }
        }
        out.to.extend(sends);
        if blocked_any {
            BLOCKED
        } else if landed_any {
            LANDED
        } else {
            // Every hit refused outright (protection, players may not
            // fight): the step still goes on.
            LANDED
        }
    }

    /// The stamina a blocked hit takes from the player guarding.
    fn guard_stamina(
        &self,
        g: &mut Inner,
        pid: i32,
        guard: &serde_json::Value,
        initial: f32,
        drain: f32,
    ) {
        let (Some(h), Some(st)) = (
            self.stat_types.index("Health"),
            self.stat_types.index("Stamina"),
        ) else {
            return;
        };
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let max = e.stats.max(h).unwrap_or(100.0);
        if let Some(cost) = damage::guard_stamina(guard, initial, max) {
            e.stats.add(
                &self.stat_types,
                st,
                -(cost * drain),
                crate::stats::Predictable::None,
            );
        }
    }

    /// What the step's hit gives its attacker (`StatsOnHit`): each stat's
    /// amount times the multiplier of the number of entities the select
    /// step hit so far (the last one past the list), predicted by the
    /// attacker's own client.
    fn stats_on_hit(&self, g: &mut Inner, attacker: i32, v: &serde_json::Value, hits: u32) {
        use crate::stats::Predictable;
        for s in v["StatsOnHit"].as_array().into_iter().flatten() {
            let (Some(stat), Some(amount)) = (s[0].as_i64(), s[1].as_f64()) else {
                continue;
            };
            let list = s[2].as_array();
            let m = list
                .and_then(|l| l.get(hits as usize - 1))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_else(|| s[3].as_f64().unwrap_or(0.0));
            let (Ok(i), add) = (usize::try_from(stat), (m * amount) as f32) else {
                continue;
            };
            if let Some(e) = g.players.get_mut(&attacker) {
                e.stats.add(&self.stat_types, i, add, Predictable::Own);
            } else if let Some(c) = g.npcs.get_mut(&attacker) {
                c.stats.add(&self.stat_types, i, add, Predictable::None);
            }
        }
    }

    /// Whether a hit's knockback is cancelled with its damage: a player
    /// still protected after spawning, or one hit by another player while
    /// players may not fight each other.
    fn refuses_knockback(&self, g: &Inner, target: i32, attacker: i32) -> bool {
        g.players
            .get(&target)
            .is_some_and(|e| e.life.protected_for > 0.0 || g.players.contains_key(&attacker))
    }

    /// The stat and effect changes of creatures, for those who see them
    /// (shared stats only), in one update each.
    pub(super) fn npc_stat_updates(&self, g: &mut Inner, updates: &mut Vec<proto::EntityUpdate>) {
        for (nid, c) in g.npcs.iter_mut() {
            let mut parts = Vec::new();
            let (_, others) = c.stats.take_updates();
            if let Some(u) = others {
                parts.push(proto::ComponentUpdate::EntityStatsUpdate(Box::new(u)));
            }
            if let Some(u) = c.effects.take_changes() {
                parts.push(proto::ComponentUpdate::EntityEffectsUpdate(Box::new(u)));
            }
            if !parts.is_empty() {
                updates.push(proto::EntityUpdate {
                    network_id: *nid,
                    removed: None,
                    updates: Some(parts),
                });
            }
        }
    }
}

/// The voice settings a player is sent again when it dies or comes back.
fn voice_config() -> Packet {
    packet(
        crate::join::settings_id::VOICE_CONFIG,
        &proto::VoiceConfig {
            voice_enabled: true,
            codec: proto::VoiceCodec::OPUS,
            sample_rate: 48000,
            channels: 1,
            max_hearing_distance: 32.0,
            reference_distance: 4.0,
            supports_voice_stream: true,
            max_packets_per_second: 60,
        },
    )
    .expect("voice config encodes")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::world::id;
    use aerie_protocol::wire::Wire;

    pub(in crate::world) const TABLE: &str = concat!(
        "S 0 Unknown 0 0 0 0 0 0\n",
        "S 1 Health 100 0 100 1 1 0\n",
        "C Command {\"BypassResistances\":true,\"DeathMessageKey\":\"server.general.deathCause.command\"}\n",
        "C Fall {\"Inherits\":\"Environment\",\"DeathMessageKey\":\"server.general.deathCause.fall\"}\n",
        "C Physical {\"DurabilityLoss\":true,\"StaminaLoss\":true}\n",
        "L Configured 50 10\n",
    );

    pub(in crate::world) fn hub() -> (Hub, i32, tokio::sync::mpsc::UnboundedReceiver<Packet>) {
        let hub = Hub::default().with_stats(crate::stats::Types::parse(TABLE));
        let (a, rx) = hub.join("Ana", uuid::Uuid::from_u128(1));
        hub.set_creative(a, false);
        let view = proto::EntityUpdate {
            network_id: a,
            removed: None,
            updates: Some(Vec::new()),
        };
        hub.enter_world(a, view).unwrap();
        hub.inner
            .lock()
            .unwrap()
            .players
            .get_mut(&a)
            .unwrap()
            .life
            .protected_for = 0.0;
        (hub, a, rx)
    }

    fn health(hub: &Hub, id: i32) -> f32 {
        let g = hub.inner.lock().unwrap();
        g.players.get(&id).unwrap().stats.get(1).unwrap()
    }

    fn ids(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Packet>) -> Vec<u32> {
        let mut v = Vec::new();
        while let Ok((i, _)) = rx.try_recv() {
            v.push(i);
        }
        v
    }

    #[test]
    fn a_command_hit_a_kill_and_a_respawn() {
        let (hub, a, mut rx) = hub();
        ids(&mut rx);
        hub.damage_command(a, &["--amount=7.4"]);
        assert_eq!(health(&hub, a), 93.0);
        hub.kill_command(a, &[]);
        assert_eq!(health(&hub, a), 0.0);
        let got = ids(&mut rx);
        for want in [KILL_FEED_MESSAGE, id::CUSTOM_PAGE, id::SERVER_MESSAGE] {
            assert!(got.contains(&want), "{want} in {got:?}");
        }
        // The dead take no more hits.
        hub.damage_command(a, &["--amount=3"]);
        assert_eq!(health(&hub, a), 0.0);
        hub.respawn_command(a, &[]);
        assert_eq!(health(&hub, a), 100.0);
        assert!(ids(&mut rx).contains(&id::SET_PAGE));
        // Freshly respawned: protected for a moment.
        hub.damage_command(a, &["--amount=3"]);
        assert_eq!(health(&hub, a), 100.0);
    }

    #[test]
    fn creative_players_take_no_damage() {
        let (hub, a, _rx) = hub();
        hub.set_creative(a, true);
        hub.damage_command(a, &["--amount=50"]);
        assert_eq!(health(&hub, a), 100.0);
    }

    /// A creature that does nothing by itself, standing `at`.
    pub(in crate::world) fn creature(at: [f64; 3]) -> crate::npc::Npc {
        let types = crate::stats::Types::parse(TABLE);
        let sets = ["Hurt", "Death"]
            .iter()
            .map(|k| (k.to_string(), proto::AnimationSet::default()))
            .collect();
        crate::npc::Npc {
            role: crate::npc::Role {
                key: "Pig".into(),
                corpse: damage::CORPSE_TIME,
                ..Default::default()
            },
            uuid: uuid::Uuid::from_u128(9),
            position: at,
            body: proto::Direction::default(),
            look: proto::Direction::default(),
            model: proto::Model {
                animation_sets: Some(sets),
                ..Default::default()
            },
            stats: crate::stats::StatMap::new(&types),
            equipment: (Vec::new(), "Empty".into(), "Empty".into()),
            use_root: None,
            death_root: None,
            new_for: 0.0,
            resend_equipment: false,
            age: 0,
            frozen: true,
            ai: None,
            last_damage: None,
            since_damage: None,
            corpse: None,
            effects: Default::default(),
            hands: Default::default(),
        }
    }

    #[test]
    fn a_creature_in_view_at_join_is_sent_by_the_next_tick() {
        let hub = Hub::default().with_stats(crate::stats::Types::parse(TABLE));
        let pig = 5000;
        hub.inner
            .lock()
            .unwrap()
            .npcs
            .insert(pig, creature([0.0, 70.0, 0.0]));
        let (a, mut rx) = hub.join("Ana", uuid::Uuid::from_u128(1));
        let view = proto::EntityUpdate {
            network_id: a,
            removed: None,
            updates: Some(Vec::new()),
        };
        hub.enter_world(a, view).unwrap();
        // Not sent with the join: not known yet.
        let known = |hub: &Hub| hub.inner.lock().unwrap().players[&a].tracked.contains(&pig);
        assert!(!known(&hub));
        ids(&mut rx);
        hub.tick();
        assert!(known(&hub));
        assert!(ids(&mut rx).contains(&id::ENTITY_UPDATES));
    }

    #[test]
    fn a_hit_on_a_creature_is_recorded_and_kills_it() {
        let (hub, a, _rx) = hub();
        let npc = creature([0.0, 70.0, 0.0]);
        let pig = 5000;
        let mut g = hub.inner.lock().unwrap();
        g.npcs.insert(pig, npc);
        g.players.get_mut(&a).unwrap().tracked.insert(pig);
        let mut sends = Sends::new();
        let d = Damage::new(Source::Entity(a), "Physical", 30.0);
        assert_eq!(hub.hurt(&mut g, pig, d, &mut sends), Some(30.0));
        let c = g.npcs.get(&pig).unwrap();
        assert_eq!(c.stats.get(1), Some(70.0));
        let h = c.last_damage.clone().unwrap();
        assert_eq!(
            (h.attacker, h.cause.as_str(), h.amount),
            (Some(a), "Physical", 30.0)
        );
        let anim = |sends: &Sends| {
            let (_, (i, b)) = sends.last().unwrap();
            assert_eq!(*i, id::PLAY_ANIMATION);
            proto::PlayAnimation::decode(b, 0).unwrap().0.animation_id
        };
        assert_eq!(anim(&sends).as_deref(), Some("Hurt"));
        let d = Damage::new(Source::Entity(a), "Physical", 80.0);
        hub.hurt(&mut g, pig, d, &mut sends);
        assert_eq!(g.npcs.get(&pig).unwrap().corpse, Some(damage::CORPSE_TIME));
        assert!(g.death_drops.is_empty());
        assert_eq!(g.npc_deaths.last().map(|d| d.0), Some(pig));
        // A corpse takes no more hits and goes once its time is up.
        let d = Damage::new(Source::Entity(a), "Physical", 1.0);
        assert_eq!(hub.hurt(&mut g, pig, d, &mut sends), None);
        let mut out = super::super::Outgoing::default();
        hub.hurt_step(&mut g, 2.0, &mut out);
        assert!(!g.npcs.contains_key(&pig));
    }

    #[test]
    fn a_creature_s_hit_shows_reports_and_knocks_back() {
        let (hub, a, _rx) = hub();
        let mut g = hub.inner.lock().unwrap();
        g.players.get_mut(&a).unwrap().position = Some(proto::Position {
            x: 0.0,
            y: 70.0,
            z: 2.0,
        });
        let wolf = 5000;
        g.npcs.insert(wolf, creature([0.0, 70.0, 0.0]));
        let ctx = crate::chains::Ctx {
            target_entity: Some(a),
            hit_location: Some([0.0, 71.0, 1.7]),
            ..Default::default()
        };
        let step = serde_json::json!({
            "Calculator": {"BaseDamage": {"Physical": 10}},
            "RunTime": 0.0,
            "Effects": {"Knockback": {"Force": 1}, "WorldParticles": [{"SystemId": "Spark"}]},
        });
        let mut out = super::super::Outgoing::default();
        assert_eq!(hub.melee(&mut g, wolf, &step, &ctx, &mut out), LANDED);
        assert_eq!(g.players.get(&a).unwrap().stats.get(1), Some(90.0));
        // Its particles, then where the hit came from.
        let got: Vec<u32> = out
            .to
            .iter()
            .filter(|(p, _)| *p == a)
            .map(|(_, (i, _))| *i)
            .collect();
        assert_eq!(got, vec![id::SPAWN_PARTICLE_SYSTEM, 112]);
        let (_, (_, info)) = &out.to[1];
        let (info, _) = proto::DamageInfo::decode(info, 0).unwrap();
        assert_eq!(info.damage_amount, 10.0);
        assert_eq!(info.damage_source_position.map(|p| p.z), Some(0.0));
        // The knockback goes out at the damage stage: towards the wolf,
        // scaled for the client, once.
        let mut out = super::super::Outgoing::default();
        hub.hurt_step(&mut g, 1.0 / 30.0, &mut out);
        let (_, (i, v)) = out.to.iter().find(|(p, _)| *p == a).unwrap();
        assert_eq!(*i, 163);
        let (v, _) = proto::ChangeVelocity::decode(v, 0).unwrap();
        assert_eq!((v.x, v.y, v.z), (0.0, 0.0, -damage::KNOCKBACK_SCALE as f32));
        assert!(g.pushes.is_empty());
        // A player still protected takes neither.
        g.players.get_mut(&a).unwrap().life.protected_for = 1.0;
        let mut out = super::super::Outgoing::default();
        hub.melee(&mut g, wolf, &step, &ctx, &mut out);
        assert!(out.to.is_empty() && g.pushes.is_empty());
    }

    /// A creature's drop list is rolled when its corpse goes (or at its
    /// death, when its role says so) and thrown from a block above it.
    #[test]
    fn a_dead_creature_drops_its_list() {
        let table = "L Drop_Test {\"Type\":\"Multiple\",\"Containers\":[{\"Type\":\"Single\",\"Item\":{\"ItemId\":\"Bone\",\"QuantityMin\":2,\"QuantityMax\":2}}]}\n";
        for now in [false, true] {
            let (hub, a, _rx) = hub();
            let hub = hub.with_rules(crate::support::Rules::new(&[], table));
            let mut npc = creature([3.0, 70.0, 4.0]);
            npc.role.drops = Some("Drop_Test".into());
            npc.role.corpse = 0.5;
            npc.role.drop_now = now;
            let mut g = hub.inner.lock().unwrap();
            g.npcs.insert(5000, npc);
            let mut sends = Sends::new();
            hub.hurt(
                &mut g,
                5000,
                Damage::new(Source::Entity(a), "Physical", 500.0),
                &mut sends,
            );
            let mut out = super::super::Outgoing::default();
            hub.hurt_step(&mut g, 0.1, &mut out);
            assert_eq!(g.death_drops.len(), now as usize);
            hub.hurt_step(&mut g, 0.5, &mut out);
            assert!(!g.npcs.contains_key(&5000));
            assert_eq!(g.death_drops.len(), 1);
            let (stacks, at) = &g.death_drops[0];
            assert_eq!((stacks[0].item.as_str(), stacks[0].n), ("Bone", 2));
            assert_eq!(*at, [3.0, 71.0, 4.0]);
        }
    }

    #[test]
    fn a_fall_hurts_on_landing() {
        let (hub, a, _rx) = hub();
        let send = |m: proto::ClientMovement| {
            hub.movement(a, &packet(id::CLIENT_MOVEMENT, &m).unwrap().1)
                .unwrap();
        };
        let at = |y| proto::Position { x: 0.0, y, z: 0.0 };
        send(proto::ClientMovement {
            absolute_position: Some(at(100.0)),
            ..Default::default()
        });
        send(proto::ClientMovement {
            movement_states: Some(proto::MovementStates::default()),
            velocity: Some(proto::Vector3d {
                x: 0.0,
                y: -25.0,
                z: 0.0,
            }),
            absolute_position: Some(at(90.0)),
            ..Default::default()
        });
        hub.tick();
        assert_eq!(health(&hub, a), 100.0);
        send(proto::ClientMovement {
            movement_states: Some(proto::MovementStates {
                on_ground: true,
                ..Default::default()
            }),
            ..Default::default()
        });
        hub.tick();
        assert_eq!(health(&hub, a), 85.0);
    }

    #[test]
    fn the_void_hurts_then_kills() {
        let (hub, a, mut rx) = hub();
        let go = |y| {
            let m = proto::ClientMovement {
                absolute_position: Some(proto::Position { x: 0.0, y, z: 0.0 }),
                ..Default::default()
            };
            hub.movement(a, &packet(id::CLIENT_MOVEMENT, &m).unwrap().1)
                .unwrap();
        };
        let second =
            || hub.world_step(|hub, g, ground, out| hub.environment_step(g, ground, 1.0, out));
        go(-10.0);
        second();
        assert_eq!(health(&hub, a), 50.0);
        ids(&mut rx);
        go(-40.0);
        second();
        assert_eq!(health(&hub, a), 0.0);
        assert!(ids(&mut rx).contains(&KILL_FEED_MESSAGE));
        // Back at the spawn, out of the void.
        hub.respawn_command(a, &[]);
        second();
        assert_eq!(health(&hub, a), 100.0);
    }
}
