//! Creatures' own interaction chains (an attack): each creature runs its
//! chains on the server alone, with no client to confirm them, and those
//! who see it are told when each step starts and ends.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, View, id, packet, unpack_filler};
use crate::chains::{Ctx, Move, Pos};
use crate::hitzone::{Aabb, Body, Cell, Pose, Scene};

/// What a creature's chain steps reach of the world.
struct NpcHost<'a> {
    hub: &'a Hub,
    g: &'a mut Inner,
    ground: &'a Ground,
    out: &'a mut Outgoing,
    nid: i32,
}

impl NpcHost<'_> {
    fn npc(&self) -> Option<&crate::npc::Npc> {
        self.g.npcs.get(&self.nid)
    }

    fn view(&self) -> View<'_> {
        View {
            g: self.g,
            ground: self.ground,
            hub_rules: &self.hub.rules,
        }
    }
}

impl Hub {
    /// A player as hit volumes see it: its model's box, grown or shrunk
    /// by the offset of its stance.
    pub(super) fn player_body(&self, id: i32, e: &super::Entry) -> Option<Body> {
        if !e.in_world {
            return None;
        }
        let p = e.position.as_ref()?;
        let model = e.view.as_ref().and_then(|v| {
            v.updates.iter().flatten().find_map(|c| match c {
                proto::ComponentUpdate::ModelUpdate(m) => m.model.as_ref(),
                _ => None,
            })
        });
        let hitbox = model.and_then(|m| {
            let scale = if m.scale > 0.0 { m.scale } else { 1.0 };
            let mut b = m
                .asset_id
                .as_deref()
                .and_then(|a| self.npc_book.hitbox(a, scale))
                .or_else(|| {
                    m.hitbox.as_ref().map(|h| {
                        [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z].map(|v| v as f64)
                    })
                })?;
            let s = &e.movement;
            if s.crouching || s.forced_crouching || s.sliding {
                b[4] += m.crouch_offset as f64;
            } else if s.sitting {
                b[4] += m.sitting_offset as f64;
            } else if s.sleeping {
                b[4] += m.sleeping_offset as f64;
            }
            Some(b)
        });
        Some(Body {
            id,
            at: [p.x, p.y, p.z],
            hitbox,
            player: true,
            invulnerable: e.creative,
            dead: e.life.dead.is_some(),
            attackable: true,
            rotation: e
                .body
                .as_ref()
                .map_or([0.0; 3], |d| [d.yaw, d.pitch, d.roll]),
        })
    }

    pub(super) fn npc_body(&self, id: i32, c: &crate::npc::Npc) -> Body {
        let m = &c.model;
        let scale = if m.scale > 0.0 { m.scale } else { 1.0 };
        let hitbox = self.npc_book.hitbox(&c.role.model, scale).or_else(|| {
            m.hitbox
                .as_ref()
                .map(|h| [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z].map(|v| v as f64))
        });
        Body {
            id,
            at: c.position,
            hitbox,
            player: false,
            invulnerable: c.role.invulnerable,
            dead: c.corpse.is_some(),
            attackable: true,
            rotation: [c.body.yaw, c.body.pitch, c.body.roll],
        }
    }

    /// An entity as hit volumes and hits see it, by network id.
    pub(super) fn body_of(&self, g: &Inner, id: i32) -> Option<Body> {
        if let Some(e) = g.players.get(&id) {
            return self.player_body(id, e);
        }
        g.npcs.get(&id).map(|c| self.npc_body(id, c))
    }
}

/// The world as a creature's hit volumes see it.
impl Scene for NpcHost<'_> {
    fn pose(&self) -> Pose {
        let Some(c) = self.npc() else {
            return Pose {
                id: self.nid,
                ..Default::default()
            };
        };
        let crouching = c.ai.as_ref().is_some_and(|a| a.states.crouching);
        Pose {
            id: self.nid,
            at: c.position,
            eye: c.model.eye_height
                + if crouching {
                    c.model.crouch_offset
                } else {
                    0.0
                },
            yaw: c.look.yaw,
            pitch: c.look.pitch,
        }
    }

    fn bodies_near(&self, center: [f64; 3], range: f64) -> Vec<Body> {
        let near = |at: [f64; 3]| {
            let d = [at[0] - center[0], at[1] - center[1], at[2] - center[2]];
            d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < range * range
        };
        let mut out: Vec<Body> = self
            .g
            .players
            .iter()
            .filter_map(|(id, e)| self.hub.player_body(*id, e))
            .filter(|b| near(b.at))
            .collect();
        out.extend(
            self.g
                .npcs
                .iter()
                .filter(|(_, c)| near(c.position))
                .map(|(id, c)| self.hub.npc_body(*id, c)),
        );
        out
    }

    fn bodies_in(&self, min: [f64; 3], max: [f64; 3]) -> Vec<Body> {
        let inside = |at: [f64; 3]| (0..3).all(|i| at[i] >= min[i] && at[i] <= max[i]);
        let mut out: Vec<Body> = self
            .g
            .npcs
            .iter()
            .filter(|(_, c)| inside(c.position))
            .map(|(id, c)| self.hub.npc_body(*id, c))
            .collect();
        out.extend(
            self.g
                .players
                .iter()
                .filter_map(|(id, e)| self.hub.player_body(*id, e))
                .filter(|b| inside(b.at)),
        );
        out
    }

    fn cell(&self, x: i32, y: i32, z: i32) -> Option<Cell> {
        use crate::support::World;
        if !(0..crate::support::WORLD_HEIGHT).contains(&y) {
            return None;
        }
        let (id, rot) = self.view().block(x, y, z);
        let f = unpack_filler(self.g.filler_at((x, y, z)));
        Some(Cell {
            id,
            rot,
            filler: f,
            fluid: 0,
        })
    }

    fn solid(&self, id: i32) -> Option<bool> {
        self.hub
            .rules
            .block(id)
            .filter(|b| !b.unknown)
            .map(|b| b.solid)
    }

    fn hit_boxes(&self, id: i32, rot: i32) -> Option<Vec<Aabb>> {
        self.solid(id)?;
        self.hub.rules.hit_boxes(id, rot)
    }
}

impl crate::chains::Host for NpcHost<'_> {
    fn creative(&self) -> bool {
        false
    }

    /// A creature holds its weapon in its active hotbar slot (the first
    /// unless its behaviour changed it).
    fn active_slot(&self, section: i32) -> i32 {
        if section == crate::inventory::HOTBAR {
            self.npc().map_or(0, |c| c.hands.active as i32)
        } else {
            -1
        }
    }

    fn item_at(&self, section: i32, slot: i32) -> Option<String> {
        let c = self.npc()?;
        (section == crate::inventory::HOTBAR
            && slot == c.hands.active as i32
            && c.equipment.1 != "Empty")
            .then(|| c.equipment.1.clone())
    }

    /// The movement states its body has now (on the ground, in a fluid,
    /// climbing…).
    fn movement(&self) -> proto::MovementStates {
        self.npc()
            .and_then(|c| c.ai.as_ref())
            .map(|a| super::npcs::movement_states(&a.states))
            .unwrap_or_default()
    }

    fn block(&self, (x, y, z): Pos) -> Option<i32> {
        use crate::support::World;
        if !(0..crate::support::WORLD_HEIGHT).contains(&y) {
            return None;
        }
        Some(
            View {
                g: self.g,
                ground: self.ground,
                hub_rules: &self.hub.rules,
            }
            .block(x, y, z)
            .0,
        )
    }

    fn cell(&self, (x, y, z): Pos) -> Option<(i32, proto::BlockRotation)> {
        use crate::support::World;
        if !(0..crate::support::WORLD_HEIGHT).contains(&y) {
            return None;
        }
        let (b, rot) = View {
            g: self.g,
            ground: self.ground,
            hub_rules: &self.hub.rules,
        }
        .block(x, y, z);
        Some((
            b,
            proto::BlockRotation {
                rotation_yaw: proto::Rotation((rot % 4) as _),
                rotation_pitch: proto::Rotation((rot / 4 % 4) as _),
                rotation_roll: proto::Rotation((rot / 16 % 4) as _),
            },
        ))
    }

    fn base_of(&self, (x, y, z): Pos) -> Pos {
        let f = unpack_filler(self.g.filler_at((x, y, z)));
        (x - f[0], y - f[1], z - f[2])
    }

    fn in_reach(&self, _held: Option<&str>, _pos: Pos) -> bool {
        false
    }

    fn place(&mut self, _r: &crate::chains::PlaceRequest) -> Option<bool> {
        None
    }

    fn break_block(
        &mut self,
        _pos: Pos,
        _ctx: &Ctx,
        _harvest: bool,
        _soft_only: bool,
        _tool: Option<&str>,
        _match_tool: bool,
    ) -> bool {
        false
    }

    fn door(&mut self, _pos: Pos, _horizontal: bool) -> bool {
        false
    }

    /// A creature's damage step hits its chain's target, the creature
    /// being the attacker.
    fn damage_entity(&mut self, damage: &serde_json::Value, ctx: &Ctx) -> usize {
        self.hub.melee(self.g, self.nid, damage, ctx, self.out)
    }

    /// No client to tell.
    fn cancel(&mut self, _chain: i32, _fork: Option<proto::ForkedChainId>) {}

    fn set_active_slot(&mut self, _section: i32, _slot: i32) {}

    fn change_hotbar_slot(&mut self, _slot: i32) {}

    fn modify_inventory(&mut self, _m: &proto::ModifyInventoryInteraction, _ctx: &mut Ctx) -> bool {
        false
    }

    fn change_stats(
        &mut self,
        _stats: &[(i32, f32)],
        _percent: bool,
        _b: proto::ChangeStatBehaviour,
    ) {
    }

    fn apply_effect(&mut self, on: Option<i32>, effect: i32, duration: Option<f32>) {
        self.hub
            .effect_on(self.g, on.unwrap_or(self.nid), effect, duration);
    }

    fn has_effect(&self, on: Option<i32>, effect: i32) -> bool {
        self.hub
            .has_effect_on(self.g, on.unwrap_or(self.nid), effect)
    }

    fn clear_effect(&mut self, on: Option<i32>, effect: i32) {
        self.hub
            .clear_effect_on(self.g, on.unwrap_or(self.nid), effect);
    }

    fn stat(&self, index: i32) -> Option<(f32, f32, f32)> {
        let c = self.npc()?;
        let i = usize::try_from(index).ok()?;
        Some((c.stats.get(i)?, c.stats.min(i)?, c.stats.max(i)?))
    }

    fn move_item(&mut self, _m: &Move) {}

    fn scene(&self) -> Option<&dyn Scene> {
        Some(self)
    }

    /// The players within the step's view distance of the creature.
    fn play(&mut self, p: proto::PlayInteractionFor, view_distance: f64, _owner_too: bool) {
        let Some(at) = self.npc().map(|c| c.position) else {
            return;
        };
        let Ok(pk) = packet(id::PLAY_INTERACTION_FOR, &p) else {
            return;
        };
        for (pid, e) in &self.g.players {
            let near = e.position.as_ref().is_some_and(|o| {
                let d = [o.x - at[0], o.y - at[1], o.z - at[2]];
                d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= view_distance * view_distance
            });
            if near {
                self.out.to.push((*pid, pk.clone()));
            }
        }
    }

    fn network_id(&self) -> i32 {
        self.nid
    }

    fn launch(
        &mut self,
        l: &crate::chains::Launch,
        _ctx: &Ctx,
        client: Option<&proto::InteractionSyncData>,
    ) {
        self.hub
            .launch(self.g, self.ground, self.nid, l, client, self.out);
    }

    fn remove_entity(&mut self, id: i32) -> bool {
        self.hub.remove_shot(self.g, id)
    }
    fn head(&self) -> (f32, f32) {
        self.npc()
            .map_or((0.0, 0.0), |c| (c.look.pitch, c.look.yaw))
    }

    /// The push goes to its body's applied velocities, as a knockback's
    /// does (scaled by its role's knockback scale).
    fn push(&mut self, velocity: [f64; 3], set: bool, config: Option<&proto::VelocityConfig>) {
        let Some(ai) = self.g.npcs.get_mut(&self.nid).and_then(|c| c.ai.as_mut()) else {
            return;
        };
        let r = config.map(crate::walk::Resistance::of);
        if set {
            ai.walk.set_velocity(velocity, r);
        } else {
            ai.walk.add_velocity(velocity, r);
        }
    }

    /// Every entity clients can be sent (players, creatures, items,
    /// falling blocks, projectiles) within `radius` of its position.
    fn others_near(&self, radius: f64) -> usize {
        let Some(at) = self.npc().map(|c| c.position) else {
            return 0;
        };
        self.hub
            .subjects(self.g)
            .iter()
            .filter(|s| s.id != self.nid)
            .filter(|s| {
                let d = [s.at[0] - at[0], s.at[1] - at[1], s.at[2] - at[2]];
                d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < radius * radius
            })
            .count()
    }
}

impl Hub {
    /// One tick of every creature's chains (in the chains stage).
    pub(super) fn npc_chains_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        dt: f32,
        out: &mut Outgoing,
    ) {
        let mut ids: Vec<i32> = g
            .npcs
            .iter()
            .filter(|(_, c)| c.ai.as_ref().is_some_and(|a| !a.chains.is_idle()))
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        for nid in ids {
            let Some(mut manager) = g
                .npcs
                .get_mut(&nid)
                .and_then(|c| c.ai.as_mut())
                .map(|a| std::mem::take(&mut a.chains))
            else {
                continue;
            };
            manager.tick(
                &self.chains,
                &mut NpcHost {
                    hub: self,
                    g,
                    ground,
                    out,
                    nid,
                },
                dt,
            );
            if let Some(a) = g.npcs.get_mut(&nid).and_then(|c| c.ai.as_mut()) {
                a.chains = manager;
            }
        }
    }
}
