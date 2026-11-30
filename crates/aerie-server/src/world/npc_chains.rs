//! Creatures' own interaction chains (an attack): each creature runs its
//! chains on the server alone, with no client to confirm them, and those
//! who see it are told when each step starts and ends.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, View, id, packet, unpack_filler};
use crate::chains::{Ctx, Move, Pos};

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
}

impl crate::chains::Host for NpcHost<'_> {
    fn creative(&self) -> bool {
        false
    }

    /// A creature holds its weapon in the first hotbar slot.
    fn active_slot(&self, section: i32) -> i32 {
        if section == crate::inventory::HOTBAR {
            0
        } else {
            -1
        }
    }

    fn item_at(&self, section: i32, slot: i32) -> Option<String> {
        let c = self.npc()?;
        (section == crate::inventory::HOTBAR && slot == 0 && c.equipment.1 != "Empty")
            .then(|| c.equipment.1.clone())
    }

    fn movement(&self) -> proto::MovementStates {
        proto::MovementStates::default()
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
        let f = unpack_filler(self.g.fillers.get(&(x, y, z)).copied().unwrap_or(0));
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

    fn apply_effect(&mut self, _effect: i32, _duration: Option<f32>) {}

    fn has_effect(&self, _effect: i32) -> bool {
        false
    }

    fn clear_effect(&mut self, _effect: i32) {}

    fn stat(&self, index: i32) -> Option<(f32, f32, f32)> {
        let c = self.npc()?;
        let i = usize::try_from(index).ok()?;
        Some((c.stats.get(i)?, c.stats.min(i)?, c.stats.max(i)?))
    }

    fn move_item(&mut self, _m: &Move) {}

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
