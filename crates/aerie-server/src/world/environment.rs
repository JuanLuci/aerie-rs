//! Harm from the world itself (spec 39): breathing (a player's oxygen
//! runs down while its eyes are in a fluid or inside a block, and it is
//! hurt once the oxygen is gone) and the void below the world. A child of
//! `world` so it can read the blocks and fluids around a player.

use super::{Ground, Hub, Inner, View};
use crate::damage::{self, Damage, Source};

/// The world as breathing reads it: blocks as they are now, fillers, and
/// the fluids of the generated terrain.
struct Air<'a> {
    view: View<'a>,
    ground: &'a Ground,
    levels: &'a std::collections::HashMap<i32, u8>,
}

impl crate::collision::World for Air<'_> {
    fn cell(&self, x: i32, y: i32, z: i32) -> Option<crate::collision::Cell> {
        use crate::support::World;
        let (id, rot) = self.view.block(x, y, z);
        let (fluid, level) = fluid_cell(self.ground, x, y, z);
        Some(crate::collision::Cell {
            id,
            rot,
            filler: self.view.g.filler_at((x, y, z)),
            fluid,
            level,
        })
    }
    fn column_loaded(&self, _: i32, _: i32) -> bool {
        true
    }
    fn block(&self, id: i32) -> crate::collision::BlockFacts {
        match self.view.hub_rules.block(id) {
            Some(b) => crate::collision::BlockFacts {
                solid: b.solid,
                empty: id == 0 || (!b.solid && b.hitbox == 0),
                unknown: b.unknown,
                ..Default::default()
            },
            None => crate::collision::BlockFacts {
                empty: id == 0,
                unknown: id != 0,
                ..Default::default()
            },
        }
    }
    fn fluid(&self, id: i32) -> crate::collision::FluidFacts {
        crate::collision::FluidFacts {
            max_level: self.levels.get(&id).copied().unwrap_or(8),
            ..Default::default()
        }
    }
    fn boxes(&self, id: i32, rot: i32) -> crate::collision::Boxes {
        let list = self
            .view
            .hub_rules
            .hit_boxes(id, rot)
            .unwrap_or_else(|| vec![crate::collision::UNIT]);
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

/// A cell's fluid and level, as the generated terrain has it (none in a
/// column not made yet). The one place breathing reads fluids: when
/// fluids change in the world, this is what reads them.
pub(super) fn fluid_cell(ground: &Ground, x: i32, y: i32, z: i32) -> (i32, u8) {
    let Some((_, Some(gen_))) = ground else {
        return (0, 0);
    };
    if !(0..crate::terrain::SECTIONS * 32).contains(&y) {
        return (0, 0);
    }
    let Some(ex) = crate::terrain::extras(gen_.seed, x >> 5, z >> 5) else {
        return (0, 0);
    };
    let Some((ids, levels)) = ex
        .fluids
        .get((y >> 5) as usize)
        .and_then(|d| crate::chunk::fluid_cells(d))
    else {
        return (0, 0);
    };
    let i = crate::chunk::index((x & 31) as usize, (y & 31) as usize, (z & 31) as usize);
    (ids[i], levels[i])
}

/// The world as collision reads it, fluids included.
pub(super) fn air<'a>(
    hub: &'a Hub,
    g: &'a Inner,
    ground: &'a Ground,
) -> impl crate::collision::World + 'a {
    Air {
        view: View {
            g,
            ground,
            hub_rules: &hub.rules,
        },
        ground,
        levels: &hub.fluid_levels,
    }
}

impl Hub {
    /// What is at a point: inside a solid block's box, and the fluid.
    pub(super) fn material_at(&self, g: &Inner, ground: &Ground, p: [f64; 3]) -> (bool, i32) {
        crate::collision::material_at(&air(self, g, ground), p[0], p[1], p[2])
    }

    /// One tick of the world's own harm. Once a second: what each player
    /// breathes, the hit of those out of air, and the void's hits; a
    /// game mode change looks at breathing at once.
    pub(super) fn environment_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        dt: f32,
        out: &mut super::Outgoing,
    ) {
        let due = {
            g.environment_clock += dt;
            g.environment_clock >= damage::ENVIRONMENT_INTERVAL
        };
        if due {
            g.environment_clock = 0.0;
        }
        let ids: Vec<i32> = g.players.keys().copied().collect();
        // What is at each player's eyes.
        for &pid in &ids {
            let Some(e) = g.players.get(&pid) else {
                continue;
            };
            if e.view.is_none() || !(due || e.life.breath.recheck) {
                continue;
            }
            let Some(p) = e.position.as_ref() else {
                continue;
            };
            let eyes = [p.x, p.y + self.eye_height, p.z];
            let (solid, fluid) = self.material_at(g, ground, eyes);
            if let Some(e) = g.players.get_mut(&pid) {
                let creative = e.creative;
                let was = e.life.breath.suffocating;
                e.life.breath.check(solid, fluid, creative);
                if was != e.life.breath.suffocating {
                    tracing::debug!(
                        "{} at {eyes:?}: solid {solid}, fluid {fluid}, out of air {}",
                        e.name,
                        e.life.breath.suffocating
                    );
                }
            }
        }
        if !due {
            return;
        }
        // Out of air: hurt.
        let oxygen = self.stat_types.index("Oxygen");
        for &pid in &ids {
            let Some(e) = g.players.get(&pid) else {
                continue;
            };
            if e.view.is_none() {
                continue;
            }
            let Some(o) = oxygen else { break };
            let gone = e
                .stats
                .get(o)
                .zip(e.stats.min(o))
                .is_some_and(|(v, min)| v <= min);
            if let Some((cause, amount)) = e.life.breath.hit().filter(|_| gone) {
                self.hurt(
                    g,
                    pid,
                    Damage::new(Source::None, cause, amount),
                    &mut out.to,
                );
            }
        }
        // The void: a hit below the world's floor, death far below it.
        for &pid in &ids {
            let Some(e) = g.players.get(&pid) else {
                continue;
            };
            let Some(y) = e.position.as_ref().map(|p| p.y) else {
                continue;
            };
            if e.view.is_none() {
                continue;
            }
            match damage::void_at(y) {
                damage::Void::Safe => {}
                damage::Void::Hurt(n) => {
                    self.hurt(
                        g,
                        pid,
                        Damage::new(Source::None, "OutOfWorld", n),
                        &mut out.to,
                    );
                }
                damage::Void::Kill => {
                    if g.players.get(&pid).is_some_and(|e| e.life.dead.is_none()) {
                        let d = Damage::new(Source::None, "OutOfWorld", damage::KILL);
                        self.player_dies(g, pid, d, &mut out.to);
                    }
                }
            }
        }
        // Creatures fall into the void too.
        let low: Vec<(i32, f64)> = g
            .npcs
            .iter()
            .filter(|(_, c)| c.corpse.is_none() && c.position[1] < 0.0)
            .map(|(&n, c)| (n, c.position[1]))
            .collect();
        for (nid, y) in low {
            let amount = match damage::void_at(y) {
                damage::Void::Safe => continue,
                damage::Void::Hurt(n) => n,
                damage::Void::Kill => damage::KILL,
            };
            self.hurt(
                g,
                nid,
                Damage::new(Source::None, "OutOfWorld", amount),
                &mut out.to,
            );
        }
    }
}
