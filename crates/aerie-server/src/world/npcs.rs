//! Creatures in the world (spec 37): `/npc spawn`, and what players are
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
            // The node the official command system gives the subcommand.
            Some((&"spawn", _)) if !self.can(id, "hytale.command.npc.spawn") => self.tell_msg(
                id,
                crate::messages::Msg::key("server.commands.parsing.error.noPermissionForCommand"),
            ),
            Some((&"spawn", rest)) => self.npc_spawn(id, rest),
            Some((&"clean", rest)) => {
                // Every creature of the world goes, without a word; the
                // command is refused without `--confirm`.
                if !rest.contains(&"--confirm") {
                    self.tell_msg(
                        id,
                        crate::messages::Msg::key("server.commands.parsing.error.attemptedUnsafe"),
                    );
                    return;
                }
                let mut g = self.inner.lock().unwrap();
                let ids: Vec<i32> = g.npcs.keys().copied().collect();
                for n in ids {
                    self.remove_npc(&mut g, n);
                }
            }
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
        let Some((min, max)) = self.npc_book.scale_range(&role) else {
            self.tell(id, "That creature has no model in the assets");
            return;
        };
        let mut rng = rand::thread_rng();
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
        let yaw = look.as_ref().map_or(0.0, |d| d.yaw);
        // `--count` creatures, each its own (scale, model, rotation).
        for _ in 0..spawn.count {
            // The scale: asked for (kept within the model's range unless
            // bypassed) or random within it.
            let scale = match spawn.scale {
                Some(s) if spawn.bypass_scale_limits => s,
                Some(s) => s.clamp(min, max),
                None => min + (max - min) * rng.r#gen::<f32>(),
            };
            let Some(model) = self.npc_model(&role, scale) else {
                self.tell(id, "That creature has no model in the assets");
                return;
            };
            let min_y = model.hitbox.as_ref().map_or(0.0, |h| h.min_y) as f64;
            // Where it stands: the given place, or the player's feet, a
            // little above the ground (its hit box starts at its feet).
            let mut at = match spawn.position {
                Some(p) => [p[0], p[1] - min_y, p[2]],
                None => [here.x, here.y + 0.01 - min_y, here.z],
            };
            if let Some(o) = spawn.pos_offset {
                at = [at[0] + o[0], at[1] + o[1], at[2] + o[2]];
            }
            if spawn.count > 1 {
                // Several: anywhere within `--radius` on x and z, dropped
                // from 5 to 7 blocks up unless `--spawnOnGround`.
                let r = spawn.radius;
                at[0] += rng.r#gen::<f64>() * 2.0 * r - r;
                at[2] += rng.r#gen::<f64>() * 2.0 * r - r;
                at[1] += if spawn.on_ground {
                    0.1
                } else {
                    rng.r#gen::<f64>() * 2.0 + 5.0
                };
            } else {
                at[1] += 0.1;
            }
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
                body.yaw = (2.0 * rng.r#gen::<f64>() * std::f64::consts::PI) as f32;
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
            let frozen = spawn.frozen || spawn.head_rotation.is_some();
            let key = role.key.clone();
            let nid = self.make_npc(&mut g, role.clone(), model, at, body, head, frozen);
            if let Some(c) = g.npcs.get(&nid) {
                tracing::info!(
                    "{key} created with id {} at position {:.2}/{:.2}/{:.2}",
                    c.uuid,
                    at[0],
                    at[1],
                    at[2]
                );
            }
        }
    }

    /// A role's model at a scale, with its random attachments picked.
    pub(super) fn npc_model(&self, role: &crate::npc::Role, scale: f32) -> Option<proto::Model> {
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
        self.npc_book.model(role, scale, &mut pick)
    }

    /// A creature of `role` with `model`, its feet at `at`, its body and
    /// head turned so, into the world; its network id.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn make_npc(
        &self,
        g: &mut Inner,
        role: crate::npc::Role,
        model: proto::Model,
        at: [f64; 3],
        body: proto::Direction,
        head: proto::Direction,
        frozen: bool,
    ) -> i32 {
        let stats = self.npc_stats(&role);
        let equipment = self.npc_equipment(&role);
        let held = equipment.1 != "Empty" || equipment.2 != "Empty";
        let hands = self.npc_hands(&role);
        g.next_item = g.next_item.max(super::FIRST_ITEM_ID) + 1;
        let nid = g.next_item;
        let ai = self.npc_book.brain(&role.key).map(|tree| {
            let hb = model
                .hitbox
                .as_ref()
                .map_or([-0.3, 0.0, -0.3, 0.3, 1.8, 0.3], |h| {
                    [
                        h.min_x as f64,
                        h.min_y as f64,
                        h.min_z as f64,
                        h.max_x as f64,
                        h.max_y as f64,
                        h.max_z as f64,
                    ]
                });
            let mut ai = Box::new(crate::npc_ai::Ai::new(
                &tree,
                hb,
                model.eye_height,
                at,
                body.yaw,
                rand::thread_rng().r#gen(),
            ));
            (ai.walk.mass, ai.walk.drag) = self.npc_book.physics(&role.model, model.scale);
            // A role with a combat balance asset remembers its targets.
            if let Some(d) = ai
                .brain
                .combat_config
                .as_deref()
                .and_then(|c| self.npc_book.memory_duration(c))
            {
                ai.brain.states.memory = Some(crate::brain::TargetMemory::new(d));
            }
            ai
        });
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
            frozen,
            ai,
            role,
            last_damage: None,
            since_damage: None,
            corpse: None,
            effects: Default::default(),
            hands,
        };
        tracing::debug!(
            "{} created with id {} at position {:.2}/{:.2}/{:.2}",
            npc.role.key,
            npc.uuid,
            at[0],
            at[1],
            at[2]
        );
        g.npcs.insert(nid, npc);
        nid
    }

    /// A new creature's stats: the type's own values, its health maximum
    /// moved to the role's, and full.
    pub(super) fn npc_stats(&self, role: &crate::npc::Role) -> crate::stats::StatMap {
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
        stats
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

    /// What a creature holds for its behaviour: its role's hotbar and
    /// off-hand items in slots (as many as its behaviour tree gives it), the
    /// first hotbar slot and the default off-hand slot active.
    fn npc_hands(&self, role: &crate::npc::Role) -> crate::npc::Hands {
        let tree = self.npc_book.brain(&role.key);
        let num = |k: &str, d: usize| {
            tree.as_ref()
                .and_then(|t| t.get(k))
                .and_then(serde_json::Value::as_f64)
                .map_or(d, |v| v as usize)
        };
        let items = |l: &[String]| -> Vec<Option<String>> {
            l.iter()
                .map(|n| {
                    (!n.starts_with("Droplist:"))
                        .then(|| self.item_key(n))
                        .flatten()
                })
                .collect()
        };
        crate::npc::Hands::new(
            num("HotbarSize", 3),
            num("OffHandSlots", 0),
            &items(&role.hotbar),
            &items(&role.offhand),
            role.offhand_slot,
        )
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

    /// One tick of the creatures: their "new" period runs down, what a
    /// creature holds is sent again once (the tick after it was made), and
    /// each creature with a behaviour senses, thinks and walks (spec 41).
    pub(super) fn npcs_step(
        &self,
        g: &mut Inner,
        ground: &super::Ground,
        dt: f32,
        updates: &mut Vec<proto::EntityUpdate>,
    ) {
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
        }
        // The clock as the behaviours read it this tick (their Time
        // sensors).
        let shared = Shared {
            clock: {
                let (s, n) = self.time.lock().unwrap().instant();
                crate::worldtime::WorldTime::at(s, n)
            },
            boxes: Default::default(),
        };
        // Kills since the last tick, for the killers' Kill sensors.
        for (killer, victim, at) in std::mem::take(&mut g.npc_kills) {
            if let Some(ai) = g.npcs.get_mut(&killer).and_then(|c| c.ai.as_mut()) {
                ai.brain.killed(victim as u64, at);
            }
        }
        let ids: Vec<i32> = g.npcs.keys().copied().collect();
        for id in ids {
            let Some(mut c) = g.npcs.remove(&id) else {
                continue;
            };
            // The spawn window runs down first: the official new-spawn
            // system runs before the behaviour, which starts in the tick
            // the window passes.
            if c.new_for > 0.0 {
                c.new_for -= dt;
            }
            if let Some(mut ai) = c.ai.take() {
                // A dead creature no longer thinks (spec 39), but its body
                // still falls and is pushed.
                ai.walk.dead = c.corpse.is_some();
                if !c.frozen {
                    self.npc_think(g, ground, &shared, id, &mut c, &mut ai, dt, updates);
                }
                // Damage is sensed once: the official damage data is
                // cleared after the steering of every tick.
                ai.brain.clear_damage();
                c.ai = Some(ai);
            }
            g.npcs.insert(id, c);
        }
    }

    /// A creature's SpawnParticles: on its model (its feet plus the offset
    /// turned by its yaw decide who sees them), or a world particle at
    /// `at` (Sensor), to the players within the action's range.
    fn npc_particles(
        &self,
        g: &mut Inner,
        id: i32,
        c: &Npc,
        p: &crate::brain::Particles,
        at: [f64; 3],
    ) {
        let from = if p.sensor {
            at
        } else {
            let o = crate::damage::turn_y(p.offset, c.body.yaw as f64);
            [
                c.position[0] + o[0],
                c.position[1] + o[1],
                c.position[2] + o[2],
            ]
        };
        let r2 = p.range * p.range;
        let who: Vec<i32> = g
            .players
            .iter()
            .filter(|(_, e)| e.in_world)
            .filter_map(|(&v, e)| {
                let q = e.position.as_ref()?;
                (super::dist2([q.x, q.y, q.z], from) <= r2).then_some(v)
            })
            .collect();
        let pk = if p.sensor {
            super::packet(
                super::id::SPAWN_PARTICLE_SYSTEM,
                &proto::SpawnParticleSystem {
                    particle_system_id: Some(p.system.clone()),
                    position: Some(proto::Position {
                        x: at[0],
                        y: at[1],
                        z: at[2],
                    }),
                    rotation: None,
                    scale: p.scale,
                    color: None,
                    max_duration: 0.0,
                },
            )
        } else {
            let mut m = serde_json::json!({
                "SystemId": p.system,
                "Scale": p.scale,
                "PositionOffset": {"X": p.offset[0], "Y": p.offset[1], "Z": p.offset[2]},
                "DetachedFromModel": p.detached,
            });
            if let Some(n) = &p.node {
                m["TargetNodeName"] = n.clone().into();
            }
            super::packet(
                super::hit::SPAWN_MODEL_PARTICLES,
                &proto::SpawnModelParticles {
                    entity_id: id,
                    model_particles: Some(vec![aerie_assets::registries::model_particles::one(&m)]),
                },
            )
        };
        if let Ok(pk) = pk {
            for v in who {
                g.npc_sends.push((v, pk.clone()));
            }
        }
    }

    /// A creature starts an attack: a chain of its own of the attack's
    /// root (else its weapon's root of that type), with its role's
    /// interaction variables. Without such a root nothing starts.
    fn npc_attack(
        &self,
        c: &Npc,
        ai: &mut crate::npc_ai::Ai,
        root: Option<&str>,
        ty: &str,
        _charge_for: f64,
        pause: f64,
        friendly: bool,
    ) {
        let it = interaction_type(ty);
        let held = (c.equipment.1 != "Empty").then(|| c.equipment.1.clone());
        let Some(r) = (match root {
            Some(n) => self.chains.root_named(n),
            None => self.chains.held_root(held.as_deref(), it),
        }) else {
            return;
        };
        let ctx = crate::chains::Ctx {
            section: crate::inventory::HOTBAR,
            slot: c.hands.active as i32,
            original: held.clone(),
            held,
            role: Some(c.role.key.clone()),
            friendly,
            ..Default::default()
        };
        let data = proto::InteractionChainData {
            entity_id: -1,
            target_slot: i32::MIN,
            ..Default::default()
        };
        ai.chains.start_local(it, ctx, r, data);
        ai.attacking = true;
        ai.attack_pause = pause;
    }

    /// One creature's tick: its senses refresh, its brain runs (once its
    /// spawn lock is over), its body and head steer (also while new), and
    /// what changed goes to those who see it.
    #[allow(clippy::too_many_arguments)]
    fn npc_think(
        &self,
        g: &mut Inner,
        ground: &super::Ground,
        shared: &Shared,
        id: i32,
        c: &mut Npc,
        ai: &mut crate::npc_ai::Ai,
        dt: f32,
        updates: &mut Vec<proto::EntityUpdate>,
    ) {
        let live = Live {
            view: super::View {
                g,
                ground,
                hub_rules: &self.rules,
            },
            rules: &self.rules,
            boxes: &shared.boxes,
        };
        let mut seer = Seer {
            g,
            live: &live,
            me: id,
            at: c.position,
            body: (c.body.pitch, c.body.yaw),
            head_yaw: c.look.yaw,
            head_pitch: c.look.pitch,
            eye: c.model.eye_height as f64,
            role: c.role.key.clone(),
            played: Vec::new(),
            eye_players: self.eye_height,
            book: &self.npc_book,
            chains: &self.chains,
            projectiles: &self.projectiles,
            held: (c.equipment.1 != "Empty").then(|| c.equipment.1.clone()),
            stat_types: &self.stat_types,
            own_stats: &c.stats,
            flock: ai.flock,
            leash: ai.leash,
            new_leash: None,
            joins: Vec::new(),
            beacons: Vec::new(),
            taken: Vec::new(),
            executing: ai.attacking || ai.attack_pause > 0.0,
            backing_away: ai.walk.backing_away,
            nav: (ai.walk.nav, ai.walk.nav_throttle, ai.walk.nav_delta2),
            eval_scope: (ai.walk.obstructed, {
                let h = self.stat_types.index("Health");
                h.and_then(|i| Some((c.stats.get(i)?, c.stats.min(i)?, c.stats.max(i)?)))
                    .map_or(
                        0.0,
                        |(v, lo, hi)| if lo == hi { 0.0 } else { (v - lo) / (hi - lo) },
                    )
            }),
            attack: None,
            stat_sets: Vec::new(),
            leave: false,
            particles: Vec::new(),
            inventory: Vec::new(),
            clock: &shared.clock,
        };
        let dead = ai.walk.dead;
        if !dead {
            ai.brain.sense(dt, &seer);
        }
        // While still new only the behaviour waits: the body still moves
        // (it falls), as the official steering runs regardless.
        let locked = c.new_for > 0.0;
        let before = (c.position, c.body.clone(), c.look.clone(), ai.states);
        let (mut body, mut head) = (
            crate::walk::Steering::default(),
            crate::walk::Steering::default(),
        );
        ai.walk.position = c.position;
        if !locked && !dead {
            let mut cx = crate::motions::Cx {
                walk: &mut ai.walk,
                env: &live,
                leash: ai.leash,
                speed_mult: 1.0,
                rng: &mut ai.dice,
                target: None,
            };
            let was = (ai.brain.states.main.clone(), ai.brain.states.sub.clone());
            ai.brain
                .tick(dt as f64, &mut seer, &mut cx, &mut body, &mut head);
            let st = &ai.brain.states;
            if (&st.main, &st.sub) != (&was.0, &was.1) {
                tracing::debug!(
                    "npc {id} age {}: state {}.{} → {}.{}",
                    c.age,
                    was.0,
                    was.1,
                    st.main,
                    st.sub
                );
            }
        }
        let from = ai.walk.position;
        ai.walk.steer(&live, &mut body, &mut head, dt as f64);
        let to = ai.walk.position;
        let vel = [
            (to[0] - from[0]) / dt as f64,
            (to[1] - from[1]) / dt as f64,
            (to[2] - from[2]) / dt as f64,
        ];
        // The fall, as the official living entity counts it when it moves:
        // down while it was not on the ground, not in a fluid, climbing or
        // flying.
        let was = ai.states;
        if was.in_fluid || was.climbing || was.flying || was.on_ground {
            ai.fall = 0.0;
        } else if from[1] > to[1] {
            ai.fall += from[1] - to[1];
        }
        ai.walk.update_states(&live, &mut ai.states, &body, vel);
        // A landing hurts from the speed of its last move (its velocity is
        // the tick's move over the tick).
        let mut landed = None;
        if ai.states.on_ground && ai.fall > 0.0 {
            if !ai.states.in_fluid {
                let max = self
                    .stat_types
                    .index("Health")
                    .and_then(|h| c.stats.max(h))
                    .unwrap_or(100.0);
                let d = crate::damage::fall_damage(vel[1].abs(), max, false);
                if d > 0 {
                    landed = Some(d);
                }
            }
            ai.fall = 0.0;
        }
        let played = std::mem::take(&mut seer.played);
        let joins = std::mem::take(&mut seer.joins);
        let leave = seer.leave;
        let stat_sets = std::mem::take(&mut seer.stat_sets);
        let particles = std::mem::take(&mut seer.particles);
        let beacons = std::mem::take(&mut seer.beacons);
        let taken = std::mem::take(&mut seer.taken);
        let inventory = std::mem::take(&mut seer.inventory);
        let attack = seer.attack.take();
        if let Some((at, rot)) = seer.new_leash.take() {
            ai.leash = at;
            ai.leash_rotation = rot;
        }
        for t in joins {
            join_flock(g, id, ai, t as i32);
        }
        if leave {
            leave_flock(g, id, ai);
        }
        for (name, value, add) in stat_sets {
            if let Some(i) = self.stat_types.index(&name) {
                let p = crate::stats::Predictable::None;
                if add {
                    c.stats.add(&self.stat_types, i, value, p);
                } else {
                    c.stats.set(&self.stat_types, i, value, p);
                }
            }
        }
        for it in taken {
            if g.items.remove(&it).is_some() {
                g.gone.push(it);
            }
        }
        for (to, m, target, age) in beacons {
            if to == id {
                ai.brain.receive(&m, target, age);
            } else if let Some(a) = g.npcs.get_mut(&to).and_then(|c| c.ai.as_mut()) {
                a.brain.receive(&m, target, age);
            }
        }
        if let Some(d) = landed {
            g.npc_falls.push((id, d));
        }
        // Inventory actions on itself or on another creature (a player's
        // inventory is not changed by creatures yet).
        let mut held_changed = false;
        for (target, a) in inventory {
            let key = a.item.as_deref().and_then(|i| self.item_key(i));
            let run = |n: &mut Npc| {
                n.hands
                    .run(a.op, key.as_deref(), a.item.is_some(), a.count, a.slot);
                n.hands_to_equipment()
            };
            match target {
                None => held_changed |= run(c),
                Some(t) if t as i32 == id => held_changed |= run(c),
                Some(t) => {
                    if let Some(n) = g.npcs.get_mut(&(t as i32))
                        && run(n)
                    {
                        updates.push(proto::EntityUpdate {
                            network_id: t as i32,
                            removed: None,
                            updates: Some(vec![n.equipment_update()]),
                        });
                    }
                }
            }
        }
        if let Some((root, ty, charge_for, pause, friendly)) = attack {
            self.npc_attack(c, ai, root.as_deref(), &ty, charge_for, pause, friendly);
        }
        // The combat support's tick, after the steering: the pause runs
        // down, a finished attack is forgotten.
        if ai.attack_pause > 0.0 {
            ai.attack_pause -= dt as f64;
        }
        if ai.attacking && !ai.chains.has_own_chains() {
            ai.attacking = false;
        }
        // Its animations and particles go out as its actions run, before
        // the tick's entity updates: animations to whoever already sees
        // it.
        for (slot, anim) in played {
            if ai.play(&slot, anim.as_deref())
                && let Ok(pk) = super::packet(
                    super::id::PLAY_ANIMATION,
                    &proto::PlayAnimation {
                        entity_id: id,
                        item_animations_id: None,
                        animation_id: anim,
                        slot: proto::AnimationSlot(slot_index(&slot)),
                    },
                )
            {
                for (&v, e) in &g.players {
                    if e.tracked.contains(&id) {
                        g.npc_sends.push((v, pk.clone()));
                    }
                }
            }
        }
        for (p, at) in particles {
            self.npc_particles(g, id, c, &p, at);
        }
        c.position = to;
        c.body = proto::Direction {
            yaw: ai.walk.yaw,
            pitch: ai.walk.pitch,
            roll: 0.0,
        };
        c.look = proto::Direction {
            pitch: ai.walk.head[0],
            yaw: ai.walk.head[1],
            roll: ai.walk.head[2],
        };
        let mut parts = Vec::new();
        if (c.position, &c.body, &c.look) != (before.0, &before.1, &before.2) {
            parts.push(proto::ComponentUpdate::TransformUpdate(Box::new(
                proto::TransformUpdate {
                    transform: proto::ModelTransform {
                        position: Some(proto::Position {
                            x: c.position[0],
                            y: c.position[1],
                            z: c.position[2],
                        }),
                        body_orientation: Some(c.body.clone()),
                        look_orientation: Some(c.look.clone()),
                    },
                },
            )));
        }
        if held_changed {
            parts.push(c.equipment_update());
        }
        if ai.states != before.3 {
            parts.push(proto::ComponentUpdate::MovementStatesUpdate(Box::new(
                proto::MovementStatesUpdate {
                    movement_states: movement_states(&ai.states),
                },
            )));
        }
        if !parts.is_empty() {
            updates.push(proto::EntityUpdate {
                network_id: id,
                removed: None,
                updates: Some(parts),
            });
        }
    }
}

fn slot_index(slot: &str) -> i32 {
    match slot {
        "Movement" => 0,
        "Status" => 1,
        "Action" => 2,
        "Face" => 3,
        "Emote" => 4,
        _ => 1,
    }
}

pub(super) fn movement_states(s: &crate::walk::States) -> proto::MovementStates {
    proto::MovementStates {
        idle: s.idle,
        horizontal_idle: s.horizontal_idle,
        jumping: s.jumping,
        flying: s.flying,
        walking: s.walking,
        running: s.running,
        sprinting: s.sprinting,
        crouching: s.crouching,
        forced_crouching: s.forced_crouching,
        falling: s.falling,
        climbing: s.climbing,
        in_fluid: s.in_fluid,
        swimming: s.swimming,
        swim_jumping: s.swim_jumping,
        on_ground: s.on_ground,
        mantling: s.mantling,
        sliding: s.sliding,
        mounting: s.mounting,
        rolling: s.rolling,
        sitting: s.sitting,
        gliding: s.gliding,
        sleeping: s.sleeping,
        ..Default::default()
    }
}

/// The world's blocks as a creature's collisions and sight see them.
struct Live<'a> {
    view: super::View<'a>,
    rules: &'a crate::support::Rules,
    /// Collision boxes by block and rotation, made once per tick.
    boxes: &'a BoxCache,
}

type BoxCache = std::cell::RefCell<std::collections::HashMap<(i32, i32), crate::collision::Boxes>>;

/// What the creatures share in one tick: the clock their Time sensors
/// read, and the collision boxes of the blocks they test.
struct Shared {
    clock: crate::worldtime::WorldTime,
    boxes: BoxCache,
}

impl crate::collision::World for Live<'_> {
    fn cell(&self, x: i32, y: i32, z: i32) -> Option<crate::collision::Cell> {
        let (id, rot, filler) = cell_at(self.view.g, self.view.ground, (x, y, z));
        Some(crate::collision::Cell {
            id,
            rot,
            filler,
            ..Default::default()
        })
    }
    fn column_loaded(&self, _: i32, _: i32) -> bool {
        true
    }
    fn block(&self, id: i32) -> crate::collision::BlockFacts {
        match self.rules.block(id) {
            Some(b) => crate::collision::BlockFacts {
                solid: b.solid,
                empty: id == 0 || (!b.solid && b.hitbox == 0),
                unknown: b.unknown,
                see_through: b.opacity == 3,
                ..Default::default()
            },
            None => crate::collision::BlockFacts {
                empty: id == 0,
                unknown: id != 0,
                ..Default::default()
            },
        }
    }
    fn fluid(&self, _: i32) -> crate::collision::FluidFacts {
        crate::collision::FluidFacts {
            max_level: 8,
            ..Default::default()
        }
    }
    fn boxes(&self, id: i32, rot: i32) -> crate::collision::Boxes {
        if let Some(b) = self.boxes.borrow().get(&(id, rot)) {
            return b.clone();
        }
        let b = self.make_boxes(id, rot);
        self.boxes.borrow_mut().insert((id, rot), b.clone());
        b
    }
}

impl Live<'_> {
    fn make_boxes(&self, id: i32, rot: i32) -> crate::collision::Boxes {
        let list = self
            .rules
            .hit_boxes(id, rot)
            .unwrap_or_else(|| vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
        let mut overall = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
        for b in &list {
            for i in 0..3 {
                overall[i] = overall[i].min(b[i]);
                overall[i + 3] = overall[i + 3].max(b[i + 3]);
            }
        }
        crate::collision::Boxes {
            overall,
            details: if list.len() > 1 { list } else { Vec::new() },
        }
    }
}

impl crate::walk::Env for Live<'_> {}

/// A cell's block, rotation and filler in one go: what `View::block` and
/// `Inner::filler_at` give, with the placed block looked up once and the
/// generated cell read once (the creatures' collision tests read many
/// cells every tick).
fn cell_at(g: &Inner, ground: &super::Ground, p: super::Pos) -> (i32, i32, i32) {
    let (x, y, z) = p;
    let in_world = (0..crate::support::WORLD_HEIGHT).contains(&y);
    if let Some(&b) = g.placed.get(&p) {
        let (id, rot) = if in_world {
            (b, g.rotations.get(&p).copied().unwrap_or(0))
        } else {
            (0, 0)
        };
        return (id, rot, g.fillers.get(&p).copied().unwrap_or(0));
    }
    let rot = g.rotations.get(&p).copied();
    let filler = g.fillers.get(&p).copied();
    match ground {
        Some((_, Some(made))) => {
            if !in_world {
                return (0, 0, filler.unwrap_or(0));
            }
            let c = made.cell(x, y, z);
            (c.0, rot.unwrap_or(c.1), filler.unwrap_or(c.2))
        }
        _ => {
            if !in_world {
                return (0, 0, filler.unwrap_or(0));
            }
            let id = super::ground_block(ground, x, y, z);
            (id, rot.unwrap_or(0), filler.unwrap_or(0))
        }
    }
}

/// What a creature's brain sees of the world.
struct Seer<'a, 'b> {
    g: &'a Inner,
    live: &'b Live<'a>,
    me: i32,
    at: [f64; 3],
    body: (f32, f32),
    head_yaw: f32,
    head_pitch: f32,
    eye: f64,
    role: String,
    played: Vec<(String, Option<String>)>,
    eye_players: f64,
    book: &'a crate::npc::Book,
    /// The interaction book, to read running attacks.
    chains: &'a crate::chains::Book,
    /// The projectiles, for the arc of a ranged attack.
    projectiles: &'a crate::projectile::Book,
    /// What it holds in its main hand.
    held: Option<String>,
    /// Stat types, to read entities' stats by name.
    stat_types: &'a crate::stats::Types,
    /// Its own stats (it is out of the creature map while it thinks).
    own_stats: &'b crate::stats::StatMap,
    flock: Option<u32>,
    leash: [f64; 3],
    new_leash: Option<([f64; 3], (f32, f32))>,
    joins: Vec<u64>,
    /// Beacon messages to deliver: (to, message, target, age).
    beacons: Vec<(i32, String, Option<u64>, f64)>,
    /// Dropped items taken this tick.
    taken: Vec<i32>,
    /// Whether its attack still runs or pauses.
    executing: bool,
    /// Whether it is backing away (its walk's flag).
    backing_away: bool,
    /// Its path finder's state (from its walk).
    nav: (u8, f64, f64),
    /// Its walk's obstruction and its health fraction.
    eval_scope: (bool, f32),
    /// An attack the brain started: (root, type, charge time, pause,
    /// friendly damage).
    attack: Option<(Option<String>, String, f64, f64, bool)>,
    /// Stats its behaviour set: (name, value, add).
    stat_sets: Vec<(String, f32, bool)>,
    /// Its behaviour left its flock.
    leave: bool,
    /// Particles its behaviour spawned, and where (Sensor particles).
    particles: Vec<(crate::brain::Particles, [f64; 3])>,
    /// Inventory actions its behaviour ran: (target, action), no target
    /// for its own.
    inventory: Vec<(Option<u64>, crate::brain::Inventory)>,
    /// The world clock.
    clock: &'a crate::worldtime::WorldTime,
}

impl Seer<'_, '_> {
    fn seen_player(&self, id: i32) -> Option<crate::sense::Seen> {
        let e = self.g.players.get(&id)?;
        // Creative players are not detected by creatures.
        if e.creative || !e.in_world {
            return None;
        }
        let p = e.position.as_ref()?;
        let item = |section: i32, slot: i32| e.inv.get(section, slot).map(|s| s.item);
        Some(crate::sense::Seen {
            id: id as u64,
            position: [p.x, p.y, p.z],
            player: true,
            eye_height: self.eye_players,
            main_hand: item(crate::inventory::HOTBAR, e.hotbar_slot),
            off_hand: item(crate::inventory::UTILITY, e.utility_slot),
            combat: e.chains.combat_view(self.chains, &self.book.combat_tags),
            box_y: self.book.player_box_y,
            head: e.look.as_ref().map_or((0.0, 0.0), |l| (l.pitch, l.yaw)),
            hit_box: e.view.as_ref().and_then(hitbox_of).unwrap_or([
                -0.3,
                self.book.player_box_y[0],
                -0.3,
                0.3,
                self.book.player_box_y[1],
                0.3,
            ]),
            // A dead player stays until it respawns, but is no target.
            dead: e.life.dead.is_some(),
            ..Default::default()
        })
    }

    fn seen_npc(&self, id: i32) -> Option<crate::sense::Seen> {
        if id == self.me {
            return None;
        }
        let c = self.g.npcs.get(&id)?;
        Some(crate::sense::Seen {
            id: id as u64,
            position: c.position,
            player: false,
            role: Some(c.role.key.clone()),
            eye_height: c.model.eye_height as f64,
            rotation: (c.body.pitch, c.body.yaw),
            flock: c
                .ai
                .as_ref()
                .and_then(|a| a.flock)
                .and_then(|f| self.g.npc_flocks.get(&f))
                .map_or(0, |f| if f.leader == Some(id) { 2 } else { 1 }),
            main_hand: (c.equipment.1 != "Empty").then(|| c.equipment.1.clone()),
            off_hand: (c.equipment.2 != "Empty").then(|| c.equipment.2.clone()),
            box_y: c
                .model
                .hitbox
                .as_ref()
                .map_or([0.0, 0.0], |h| [h.min_y as f64, h.max_y as f64]),
            head: (c.look.pitch, c.look.yaw),
            hit_box: c.model.hitbox.as_ref().map_or([0.0; 6], |h| {
                [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z].map(|v| v as f64)
            }),
            same_flock: self.flock.is_some() && c.ai.as_ref().and_then(|a| a.flock) == self.flock,
            ..Default::default()
        })
    }
}

/// The interaction type an Attack action names.
fn interaction_type(ty: &str) -> proto::InteractionType {
    use proto::InteractionType as IT;
    match ty {
        "Secondary" => IT::SECONDARY,
        "Ability1" => IT::ABILITY1,
        "Ability2" => IT::ABILITY2,
        "Ability3" => IT::ABILITY3,
        _ => IT::PRIMARY,
    }
}

/// A player's hit box, from the model its entity was sent with.
fn hitbox_of(view: &proto::EntityUpdate) -> Option<[f64; 6]> {
    view.updates.iter().flatten().find_map(|c| match c {
        proto::ComponentUpdate::ModelUpdate(m) => {
            let h = m.model.as_ref()?.hitbox.as_ref()?;
            Some([h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z].map(|v| v as f64))
        }
        _ => None,
    })
}

impl crate::brain::World for Seer<'_, '_> {
    fn play_animation(&mut self, slot: &str, animation: Option<&str>) {
        self.played
            .push((slot.to_owned(), animation.map(str::to_owned)));
    }
    fn position(&self) -> [f64; 3] {
        self.at
    }
    fn rotation(&self) -> (f32, f32) {
        self.body
    }
    fn leash(&self) -> [f64; 3] {
        self.new_leash.map_or(self.leash, |l| l.0)
    }
    fn set_leash(&mut self, at: [f64; 3], pitch: f32, yaw: f32) {
        self.new_leash = Some((at, (pitch, yaw)));
    }
    fn flock(&self) -> Option<bool> {
        let f = self.g.npc_flocks.get(&self.flock?)?;
        Some(f.leader == Some(self.me))
    }
    fn flock_leader(&self) -> Option<crate::sense::Seen> {
        let leader = self.g.npc_flocks.get(&self.flock?)?.leader?;
        if leader == self.me {
            // The NPC itself (its sensors never see it otherwise).
            return Some(crate::sense::Seen {
                id: leader as u64,
                position: self.at,
                rotation: self.body,
                flock: 2,
                ..Default::default()
            });
        }
        self.seen_player(leader).or_else(|| self.seen_npc(leader))
    }
    fn near_items(&self, radius: f64) -> Vec<crate::sense::Seen> {
        let r2 = radius * radius;
        self.g
            .items
            .keys()
            .filter_map(|&i| self.item(i as u64))
            .filter(|s| crate::sense::dist2(s.position, self.at) <= r2)
            .collect()
    }
    fn item(&self, id: u64) -> Option<crate::sense::Seen> {
        let id = id as i32;
        if self.taken.contains(&id) {
            return None;
        }
        let it = self.g.items.get(&id)?;
        Some(crate::sense::Seen {
            id: id as u64,
            position: it.pos,
            main_hand: Some(it.item.clone()),
            ..Default::default()
        })
    }
    fn take_item(&mut self, id: u64) {
        self.taken.push(id as i32);
    }
    fn join_flock(&mut self, target: u64) {
        self.joins.push(target);
    }
    fn flock_beacon(
        &mut self,
        message: &str,
        target: Option<u64>,
        age: f64,
        to_self: bool,
        leader_only: bool,
    ) {
        let Some(f) = self.flock.and_then(|f| self.g.npc_flocks.get(&f)) else {
            return;
        };
        let target = target.unwrap_or(self.me as u64);
        let to: Vec<i32> = if leader_only {
            match f.leader {
                Some(l) if to_self || l as u64 != target => vec![l],
                _ => Vec::new(),
            }
        } else {
            f.members
                .iter()
                .copied()
                .filter(|&m| to_self || m != self.me)
                .collect()
        };
        for m in to {
            self.beacons
                .push((m, message.to_owned(), Some(target), age));
        }
    }
    fn beacon(&mut self, to: u64, message: &str, target: u64, age: f64) {
        self.beacons
            .push((to as i32, message.to_owned(), Some(target), age));
    }
    fn near(&self, radius: f64, players: bool) -> Vec<crate::sense::Seen> {
        let r2 = radius * radius;
        let ids: Vec<i32> = if players {
            self.g.players.keys().copied().collect()
        } else {
            self.g.npcs.keys().copied().collect()
        };
        ids.into_iter()
            .filter_map(|i| {
                if players {
                    self.seen_player(i)
                } else {
                    self.seen_npc(i)
                }
            })
            .filter(|s| crate::sense::dist2(s.position, self.at) <= r2)
            .collect()
    }
    fn executing_attack(&self) -> bool {
        self.executing
    }
    fn backing_away(&self) -> bool {
        self.backing_away
    }
    fn nav(&self) -> (u8, f64, f64) {
        self.nav
    }
    fn ballistic(&self, attack: Option<&str>, ty: &str) -> Option<crate::aim::Ballistic> {
        let tag = self.book.combat_tags.aiming?;
        let root = match attack {
            Some(n) => self.chains.root_named(n),
            None => self
                .chains
                .held_root(self.held.as_deref(), interaction_type(ty)),
        }?;
        let l = self.chains.tagged_launch(root, tag)?;
        let kind = match (&l.config, &l.projectile) {
            (Some(c), _) => self.projectiles.config(c),
            (None, Some(a)) => self.projectiles.asset(a),
            _ => None,
        }?;
        Some(if kind.newer {
            crate::aim::Ballistic {
                muzzle: kind.force,
                gravity: kind.physics.gravity,
                vertical: kind.offset[1] as f64,
                horizontal: kind.offset[0] as f64,
                depth: kind.offset[2] as f64,
                pitch_adjust: kind.offset_by_pitch,
            }
        } else {
            crate::aim::Ballistic {
                muzzle: kind.force,
                gravity: kind.physics.gravity,
                vertical: kind.older.vertical,
                horizontal: kind.older.horizontal,
                depth: kind.older.depth,
                pitch_adjust: kind.older.pitch_adjust,
            }
        })
    }
    fn attack(
        &mut self,
        attack: Option<&str>,
        ty: &str,
        charge_for: f64,
        pause: f64,
        friendly: bool,
    ) {
        self.attack = Some((
            attack.map(str::to_owned),
            ty.to_owned(),
            charge_for,
            pause,
            friendly,
        ));
        self.executing = true;
    }
    fn entity(&self, id: u64) -> Option<crate::sense::Seen> {
        let id = id as i32;
        self.seen_player(id).or_else(|| self.seen_npc(id))
    }
    fn role(&self) -> String {
        self.role.clone()
    }
    fn eye_height(&self) -> f64 {
        self.eye
    }
    fn line_of_sight(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        crate::sense::line_of_sight(self.live, from, to)
    }
    fn in_group(&self, group: &str, target: &crate::sense::Seen) -> bool {
        self.book
            .in_group(group, target.role.as_deref(), &self.role)
    }
    fn head_yaw(&self) -> f32 {
        self.head_yaw
    }
    fn head_pitch(&self) -> f32 {
        self.head_pitch
    }
    fn eval_scope(&self) -> (bool, f32) {
        self.eval_scope
    }
    fn id(&self) -> u64 {
        self.me as u64
    }
    fn has_stat(&self, name: &str) -> bool {
        self.stat(self.me as u64, name).is_some()
    }
    fn set_stat(&mut self, name: &str, value: f32, add: bool) {
        self.stat_sets.push((name.to_owned(), value, add));
    }
    fn leave_flock(&mut self) {
        self.leave = true;
    }
    fn spawn_particles(&mut self, p: &crate::brain::Particles, at: [f64; 3]) {
        self.particles.push((p.clone(), at));
    }
    fn game_time(&self) -> (i64, i64) {
        self.clock.instant()
    }
    fn day_time_within(&self, min: f64, max: f64, scaled: bool) -> bool {
        if scaled {
            self.clock.scaled_time_within(min, max)
        } else {
            self.clock.day_time_within(min, max)
        }
    }
    fn inventory(&mut self, target: Option<u64>, action: &crate::brain::Inventory) {
        self.inventory.push((target, action.clone()));
    }
    fn stat(&self, id: u64, name: &str) -> Option<(f32, f32, f32)> {
        let i = self.stat_types.index(name)?;
        let id = id as i32;
        let s = match self.g.players.get(&id) {
            Some(e) => &e.stats,
            None if id == self.me => self.own_stats,
            None => &self.g.npcs.get(&id)?.stats,
        };
        Some((s.get(i)?, s.min(i)?, s.max(i)?))
    }
    fn attitude(
        &self,
        group: Option<&str>,
        target: &crate::sense::Seen,
    ) -> Option<crate::sense::Attitude> {
        self.book
            .attitude(group?, target.role.as_deref(), &self.role)
    }
}

/// A creature (`me`, with behaviour `ai`, out of the creature map while it
/// thinks) leaves its flock. A flock left with fewer than two members is
/// dissolved (its members leave it); one whose leader left is led by its
/// first member that can lead, and dissolved when none can.
pub(super) fn leave_flock(g: &mut Inner, me: i32, ai: &mut crate::npc_ai::Ai) {
    let Some(id) = ai.flock.take() else {
        return;
    };
    let Some(f) = g.npc_flocks.get_mut(&id) else {
        return;
    };
    f.members.retain(|&m| m != me);
    let (members, leader) = (f.members.clone(), f.leader);
    let dissolve = if members.len() < 2 {
        true
    } else if leader == Some(me) {
        let next = members.iter().copied().find(|m| {
            g.players.contains_key(m)
                || g.npcs
                    .get(m)
                    .and_then(|c| c.ai.as_ref())
                    .is_some_and(|a| a.can_lead)
        });
        if let Some(f) = g.npc_flocks.get_mut(&id) {
            f.leader = next;
        }
        next.is_none()
    } else {
        false
    };
    tracing::debug!("flock {id}: {me} left (dissolved {dissolve})");
    if dissolve && let Some(f) = g.npc_flocks.remove(&id) {
        for m in f.members {
            if let Some(a) = g.npcs.get_mut(&m).and_then(|c| c.ai.as_mut()) {
                a.flock = None;
            }
        }
    }
}

/// A creature (`me`, with behaviour `ai`, out of the creature map while it
/// thinks) asks to flock with `target`: it joins the target's flock, the
/// target joins its, or both make a new flock (allowing its role's flock
/// roles). The first to join a flock leads it; a creature that cannot lead
/// lets the target join first.
fn join_flock(g: &mut Inner, me: i32, ai: &mut crate::npc_ai::Ai, target: i32) {
    let theirs = g
        .npcs
        .get(&target)
        .and_then(|c| c.ai.as_ref())
        .and_then(|a| a.flock);
    let mine = ai.flock;
    let mut join = |g: &mut Inner, ai: &mut crate::npc_ai::Ai, who: i32, flock: u32| {
        let Some(f) = g.npc_flocks.get_mut(&flock) else {
            return;
        };
        if f.members.contains(&who) {
            return;
        }
        f.members.push(who);
        if f.leader.is_none() {
            f.leader = Some(who);
        }
        tracing::debug!(
            "flock {flock}: {who} joined (leader {:?}, size {})",
            f.leader,
            f.members.len()
        );
        if who == me {
            ai.flock = Some(flock);
        } else if let Some(a) = g.npcs.get_mut(&who).and_then(|c| c.ai.as_mut()) {
            a.flock = Some(flock);
        }
    };
    match (mine, theirs) {
        (Some(_), Some(_)) => {}
        (Some(f), None) => join(g, ai, target, f),
        (None, Some(f)) => join(g, ai, me, f),
        (None, None) => {
            g.next_flock += 1;
            let id = g.next_flock;
            g.npc_flocks.insert(
                id,
                crate::npc_ai::Flock {
                    members: Vec::new(),
                    leader: None,
                    allowed: ai.flock_roles.clone(),
                    max: usize::MAX,
                },
            );
            if ai.can_lead {
                join(g, ai, me, id);
                join(g, ai, target, id);
            } else {
                join(g, ai, target, id);
                join(g, ai, me, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One look at a cell gives what the block, rotation and filler
    /// lookups give one by one: placed blocks, changed rotations and
    /// fillers, the generated terrain, and above and below the world.
    #[test]
    fn a_cell_in_one_look() {
        use crate::support::World;
        let palette = crate::terrain::Palette {
            bedrock: 1,
            stone: 2,
            dirt: 3,
            grass: 4,
            trunk: 5,
            leaves: 6,
        };
        let made = crate::terrain::Generator { seed: 7, palette };
        let mut g = Inner::default();
        g.placed.insert((3, 70, 3), 9);
        g.placed.insert((4, 400, 4), 9);
        g.rotations.insert((3, 70, 3), 2);
        g.rotations.insert((5, 60, 5), 1);
        g.fillers.insert((3, 70, 3), 33);
        g.fillers.insert((6, 66, 6), 12);
        g.fillers.insert((7, -3, 7), 5);
        g.ground_gen = Some(made.clone());
        let rules = crate::support::Rules::default();
        for ground in [
            Some((vec![1, 2, 2, 3, 4], Some(made.clone()))),
            Some((vec![1, 2, 2, 3, 4], None)),
            None,
        ] {
            if ground.as_ref().is_none_or(|g| g.1.is_none()) {
                g.ground_gen = None;
            }
            let view = super::super::View {
                g: &g,
                ground: &ground,
                hub_rules: &rules,
            };
            for x in 0..8 {
                for z in 0..8 {
                    for y in [-3, 0, 2, 4, 60, 64, 66, 70, 75, 319, 320, 400] {
                        let (id, rot) = view.block(x, y, z);
                        let filler = g.filler_at((x, y, z));
                        assert_eq!(
                            cell_at(&g, &ground, (x, y, z)),
                            (id, rot, filler),
                            "{x} {y} {z}"
                        );
                    }
                }
            }
        }
    }
}
