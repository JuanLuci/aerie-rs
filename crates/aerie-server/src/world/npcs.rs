//! Creatures in the world (spec 36): `/npc spawn`, and what players are
//! told about them. A child of `world` so it can reach the hub's state;
//! the creature itself is `crate::npc`.

use aerie_protocol::proto;
use rand::Rng;

use super::{Hub, Inner};
use crate::commands::Env;
use crate::npc::{Npc, Spawn};
use crate::visibility::Subject;

impl Hub {
    /// The `npc` table and packed models (aerie-assets `npc_roles`).
    pub fn with_npcs(mut self, table: &str, models: &[u8]) -> Self {
        self.npc_book = crate::npc::Book::parse(table, models);
        self
    }

    /// `/npc …`: only `spawn` is known.
    pub(super) fn npc_command(&self, id: i32, args: &[&str]) {
        match args.split_first() {
            Some((&"spawn", rest)) => self.npc_spawn(id, rest),
            _ => self.tell(id, "That form of the command is not available in Aerie yet"),
        }
    }

    /// `/npc spawn ROLE [options]`: one creature where the player stands.
    fn npc_spawn(&self, id: i32, words: &[&str]) {
        let spawn = match Spawn::parse(words) {
            Ok(s) => s,
            Err(text) => {
                self.tell(id, &text);
                return;
            }
        };
        if spawn.role.is_empty() {
            self.tell(id, "That form of the command is not available in Aerie yet");
            return;
        }
        let Some(role) = self.npc_book.role(&spawn.role).cloned() else {
            let names: Vec<String> = self.npc_book.role_keys();
            for m in crate::commands::not_found("NPC Role", &spawn.role, &names) {
                self.tell_msg(id, m);
            }
            return;
        };
        let mut rng = rand::thread_rng();
        let mut pick = |w: &[f64]| -> usize {
            let total: f64 = w.iter().sum();
            let mut x = rng.gen_range(0.0..total.max(f64::MIN_POSITIVE));
            for (i, v) in w.iter().enumerate() {
                if x < *v {
                    return i;
                }
                x -= v;
            }
            w.len().saturating_sub(1)
        };
        let Some((min, max)) = self.npc_book.scale_range(&role) else {
            self.tell(id, "That creature has no model in the assets");
            return;
        };
        // The scale: asked for (kept within the model's range unless
        // bypassed) or random within it.
        let scale = match spawn.scale {
            Some(s) if spawn.bypass_scale_limits => s,
            Some(s) => s.clamp(min, max),
            None => min + (max - min) * rand::thread_rng().r#gen::<f32>(),
        };
        let Some(model) = self.npc_book.model(&role, scale, &mut pick) else {
            self.tell(id, "That creature has no model in the assets");
            return;
        };
        let mut g = self.inner.lock().unwrap();
        let Some(me) = g.players.get(&id) else {
            return;
        };
        let (here, look) = (
            me.position.clone().unwrap_or(proto::Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }),
            me.look.clone(),
        );
        let min_y = model.hitbox.as_ref().map_or(0.0, |h| h.min_y) as f64;
        // Where it stands: the given place, or the player's feet, a little
        // above the ground (its hit box starts at its feet).
        let mut at = match spawn.position {
            Some(p) => [p[0], p[1] - min_y, p[2]],
            None => [here.x, here.y + 0.01 - min_y, here.z],
        };
        if let Some(o) = spawn.pos_offset {
            at = [at[0] + o[0], at[1] + o[1], at[2] + o[2]];
        }
        at[1] += 0.1;
        let yaw = look.as_ref().map_or(0.0, |d| d.yaw);
        let mut body = proto::Direction {
            yaw,
            pitch: 0.0,
            roll: 0.0,
        };
        if let Some(r) = spawn.body_rotation {
            body = proto::Direction {
                pitch: r[0],
                yaw: r[1],
                roll: r[2],
            };
        } else if spawn.random_rotation {
            body.yaw = (2.0 * rand::thread_rng().r#gen::<f64>() * std::f64::consts::PI) as f32;
        } else if spawn.facing_rotation {
            body.yaw -= std::f32::consts::PI;
        }
        let head = match spawn.head_rotation {
            Some(r) => proto::Direction {
                pitch: r[0],
                yaw: r[1],
                roll: r[2],
            },
            None => body.clone(),
        };
        // Its stats: the type's own values, its health maximum moved to
        // the role's, and full.
        let mut stats = crate::stats::StatMap::new(&self.stat_types);
        if let Some(h) = self.stat_types.index("Health") {
            let base = self.stat_types.types[h].max;
            stats.put_modifier(
                &self.stat_types,
                h,
                "NPC_Max",
                crate::stats::Modifier {
                    max: true,
                    multiplicative: false,
                    amount: (role.health as f32) - base,
                },
                crate::stats::Predictable::None,
            );
            let top = stats.max(h).unwrap_or(base);
            stats.set(&self.stat_types, h, top, crate::stats::Predictable::None);
        }
        let _ = stats.take_updates();
        let equipment = self.npc_equipment(&role);
        let held = equipment.1 != "Empty" || equipment.2 != "Empty";
        g.next_item = g.next_item.max(super::FIRST_ITEM_ID) + 1;
        let nid = g.next_item;
        let npc = Npc {
            use_root: self.npc_book.use_root(),
            death_root: role.death.as_deref().and_then(|d| {
                self.chains
                    .roots
                    .iter()
                    .position(|r| r.as_ref().is_some_and(|r| r.id == d))
                    .map(|i| i as i32)
            }),
            new_for: role.lock,
            uuid: uuid::Uuid::new_v4(),
            position: at,
            body,
            look: head,
            model,
            stats,
            equipment,
            resend_equipment: held,
            age: 0,
            frozen: spawn.frozen || spawn.head_rotation.is_some(),
            role,
        };
        tracing::info!(
            "{} created with id {} at position {:.2}/{:.2}/{:.2}",
            npc.role.key,
            npc.uuid,
            at[0],
            at[1],
            at[2]
        );
        g.npcs.insert(nid, npc);
    }

    /// What a creature holds and wears at the start: the first hotbar item,
    /// the chosen off-hand item and the armor by slot. A list that is a
    /// drop list (`Droplist:NAME`) is not rolled yet.
    fn npc_equipment(&self, role: &crate::npc::Role) -> (Vec<String>, String, String) {
        let item = |n: &String| -> Option<String> {
            (!n.starts_with("Droplist:"))
                .then(|| self.item_key(n))
                .flatten()
        };
        let right = role
            .hotbar
            .first()
            .and_then(item)
            .unwrap_or_else(|| "Empty".into());
        let left = usize::try_from(role.offhand_slot)
            .ok()
            .and_then(|i| role.offhand.get(i))
            .and_then(item)
            .unwrap_or_else(|| "Empty".into());
        let mut armor = vec![String::new(); 4];
        for n in &role.armor {
            if let Some(k) = item(n)
                && let Some(s) = self.book.armor_slot(&k)
                && let Some(a) = armor.get_mut(s as usize)
            {
                *a = k;
            }
        }
        (armor, right, left)
    }

    /// The creatures as the entity tracker looks at them (spec 34).
    pub(super) fn npc_subjects(&self, g: &Inner, v: &mut Vec<Subject>) {
        for (n, c) in &g.npcs {
            v.push(Subject {
                id: *n,
                at: c.position,
                thickness: c.thickness(),
            });
        }
    }

    /// A creature as a player is sent it when it comes into view.
    pub(super) fn npc_full(&self, g: &Inner, id: i32) -> Option<proto::EntityUpdate> {
        g.npcs.get(&id).map(|c| c.full(id, &self.stat_types))
    }

    /// One tick of the creatures: their "new" period runs down, and what a
    /// creature holds is sent again once, the tick after it was made.
    pub(super) fn npcs_step(&self, g: &mut Inner, dt: f32, updates: &mut Vec<proto::EntityUpdate>) {
        for (n, c) in g.npcs.iter_mut() {
            c.age += 1;
            if c.resend_equipment && c.age >= 2 {
                c.resend_equipment = false;
                updates.push(proto::EntityUpdate {
                    network_id: *n,
                    removed: None,
                    updates: Some(vec![c.equipment_update()]),
                });
            }
            if c.new_for > 0.0 {
                c.new_for -= dt;
            }
        }
    }
}
