//! Explosions in the world (spec 44): an explode step's (the lobber's
//! bomb), an older projectile's when it dies. Rays from the centre's cell
//! to each cell of a ball find the first block in their way, which takes
//! damage falling off with distance (silently, breaking it may drop its
//! items); entities near those rays take damage falling off with their
//! distance and the explosion's knockback; then everyone near sees its
//! particles and hears its sound.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, View, dist2, id, packet, section_of};
use crate::damage::{Damage, Source};
use crate::explosion::{self, Explosion};

/// Who an explosion is from and what it leaves out.
pub(super) struct Blast {
    /// Where it goes off.
    pub at: [f64; 3],
    /// Its damage's source: the shooter of the projectile that set it
    /// off, else the environment.
    pub source: Source,
    /// The projectile that set it off: never one of its targets.
    pub ignore: Option<i32>,
    /// The shooter's attack hurts its friends too.
    pub friendly: bool,
}

/// An entity an explosion may reach.
struct Near {
    id: i32,
    at: [f64; 3],
    hitbox: [f64; 6],
}

impl Hub {
    /// An explode step's explosion: at the chain's hit location, else
    /// where the projectile it runs for stands (else its own entity).
    /// From a projectile, its damage is the shooter's and the projectile
    /// is left out; else it is the environment's.
    pub(super) fn explode_step(
        &self,
        g: &mut Inner,
        ground: &Ground,
        owner: i32,
        x: &Explosion,
        ctx: &crate::chains::Ctx,
        out: &mut Outgoing,
    ) {
        let standing = match ctx.proxy {
            Some(p) => self.shot_standing(g, p),
            None => self.standing(g, owner),
        };
        let Some(at) = ctx.hit_location.or(standing.map(|s| s.0)) else {
            return;
        };
        let blast = match ctx.proxy {
            Some(p) => Blast {
                at,
                source: Source::Entity(owner),
                ignore: Some(p),
                friendly: ctx.friendly,
            },
            None => Blast {
                at,
                source: Source::Environment(explosion::DEATH_KEY.to_owned()),
                ignore: None,
                friendly: false,
            },
        };
        self.explode(g, ground, &blast, x, out);
    }

    /// An explosion (the official order): blocks and the entities the
    /// rays pass, then each of those entities' damage and knockback, then
    /// its particles and sound. Nothing when it hurts neither.
    pub(super) fn explode(
        &self,
        g: &mut Inner,
        ground: &Ground,
        b: &Blast,
        x: &Explosion,
        out: &mut Outgoing,
    ) {
        if !x.damage_blocks && !x.damage_entities {
            return;
        }
        let center = b.at.map(|v| v.floor() + 0.5);
        let targets = self.explosion_rays(g, ground, b, x, center, out);
        if x.damage_entities {
            for t in targets {
                self.explosion_hit(g, b, x, &t, out);
            }
        }
        self.explosion_effects(g, b.at, x, out);
    }

    /// The entities within the entity radius of the centre, but the one
    /// left out (the living: dead players and corpses take nothing).
    fn explosion_near(
        &self,
        g: &Inner,
        center: [f64; 3],
        radius: f64,
        ignore: Option<i32>,
    ) -> Vec<Near> {
        let mut out = Vec::new();
        let r2 = radius * radius;
        let mut ids: Vec<i32> = g.players.keys().chain(g.npcs.keys()).copied().collect();
        ids.sort_unstable();
        for id in ids {
            if Some(id) == ignore {
                continue;
            }
            let body = match (g.players.get(&id), g.npcs.get(&id)) {
                (Some(e), _) if e.life.dead.is_none() => self.player_body(id, e),
                (None, Some(c)) if c.corpse.is_none() => Some(self.npc_body(id, c)),
                _ => None,
            };
            if let Some(body) = body
                && let Some(hitbox) = body.hitbox
                && dist2(body.at, center) <= r2
            {
                out.push(Near {
                    id,
                    at: body.at,
                    hitbox,
                });
            }
        }
        out
    }

    /// The rays from the centre (a cell's centre) to each cell of the
    /// ball: the first block in the way takes the hit, and the entities
    /// whose boxes the ray's part up to it touches are reached (in the
    /// order first reached).
    fn explosion_rays(
        &self,
        g: &mut Inner,
        ground: &Ground,
        b: &Blast,
        x: &Explosion,
        center: [f64; 3],
        out: &mut Outgoing,
    ) -> Vec<Near> {
        let mut near = if x.damage_entities {
            self.explosion_near(g, center, x.entity_radius as f64, b.ignore)
        } else {
            Vec::new()
        };
        let mut reached = Vec::new();
        if !(x.damage_blocks || !near.is_empty() || x.detonate) {
            return reached;
        }
        let radius = x.ray_radius();
        let breaking = self.gameplay.lock().unwrap().rules().breaking;
        let origin = center.map(|v| v.floor() as i32);
        let mut avoid = std::collections::HashSet::new();
        let reach = |near: &mut Vec<Near>, reached: &mut Vec<Near>, from: [f64; 3]| {
            let mut i = 0;
            while i < near.len() {
                let n = &near[i];
                let bx = [
                    n.hitbox[0] + n.at[0],
                    n.hitbox[1] + n.at[1],
                    n.hitbox[2] + n.at[2],
                    n.hitbox[3] + n.at[0],
                    n.hitbox[4] + n.at[1],
                    n.hitbox[5] + n.at[2],
                ];
                if explosion::line_touches(bx, from, center) {
                    reached.push(near.remove(i));
                } else {
                    i += 1;
                }
            }
        };
        for off in explosion::sphere(radius) {
            let cell = [origin[0] + off[0], origin[1] + off[1], origin[2] + off[2]];
            let quiet_drop = rand::random::<f32>() > x.drop_chance;
            let target = cell.map(|v| v as f64 + 0.5);
            let dir = [0, 1, 2].map(|a| target[a] - center[a]);
            let distance = dist2(target, center).sqrt();
            if distance <= 0.0 || distance.is_nan() {
                continue;
            }
            match self.explosion_ray(g, ground, center, dir, distance, x.damage_blocks) {
                None => {
                    if x.damage_entities {
                        reach(&mut near, &mut reached, target);
                    }
                }
                Some(hit) if !avoid.contains(&hit) => {
                    let hit_center = hit.map(|v| v as f64 + 0.5);
                    if x.damage_entities {
                        reach(&mut near, &mut reached, hit_center);
                    }
                    if !(0..crate::support::WORLD_HEIGHT).contains(&hit[1]) {
                        continue;
                    }
                    if x.damage_blocks && !breaking {
                        avoid.insert(hit);
                        continue;
                    }
                    let scale = explosion::block_damage_scale(
                        dist2(hit_center, center).sqrt() as f32,
                        radius as f32,
                        x.block_falloff,
                    );
                    let can_damage = distance <= x.block_radius as f64;
                    let pos = (hit[0], hit[1], hit[2]);
                    if !x.damage_blocks
                        || (can_damage
                            && !self.explosion_block(g, ground, pos, x, scale, !quiet_drop, out))
                    {
                        avoid.insert(hit);
                    }
                }
                Some(_) => {}
            }
        }
        reached
    }

    /// The first cell on the ray from `start` along `dir` (up to
    /// `distance`) whose block stops it; outside the world's height the
    /// ray stops too.
    fn explosion_ray(
        &self,
        g: &Inner,
        ground: &Ground,
        start: [f64; 3],
        dir: [f64; 3],
        distance: f64,
        damage_blocks: bool,
    ) -> Option<[i32; 3]> {
        use crate::support::World;
        let view = View {
            g,
            ground,
            hub_rules: &self.rules,
        };
        let mut hit = None;
        crate::collision::ray_walk(start, dir, distance, &mut |c, _| {
            let c = c.map(|v| v as i32);
            if !(0..crate::support::WORLD_HEIGHT).contains(&c[1]) {
                hit = Some(c);
                return false;
            }
            let (id, _) = view.block(c[0], c[1], c[2]);
            let gathering = self
                .keys_by_id
                .get(&id)
                .and_then(|k| self.gather.block(k))
                .map(|b| b.soft);
            if explosion::stops_ray(id, damage_blocks, gathering, false) {
                hit = Some(c);
                return false;
            }
            true
        });
        hit
    }

    /// An explosion's hit on a block (the official block damage without
    /// an entity): false when it takes nothing. No hit or break sounds and
    /// no particles; breaking drops its items when `drops`.
    #[allow(clippy::too_many_arguments)]
    fn explosion_block(
        &self,
        g: &mut Inner,
        ground: &Ground,
        (x, y, z): super::Pos,
        e: &Explosion,
        scale: f32,
        drops: bool,
        out: &mut Outgoing,
    ) -> bool {
        use crate::support::World;
        // A part of a multi-block block: the hit goes to its main cell.
        let f = crate::collision::unpack_filler(g.filler_at((x, y, z)));
        let (x, y, z) = (x - f[0], y - f[1], z - f[2]);
        let (block, _) = View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(x, y, z);
        if block == 0 {
            return false;
        }
        let Some(key) = self.keys_by_id.get(&block).cloned() else {
            return false;
        };
        let deco = g.support.get(&(x, y, z)) == Some(&crate::support::DECO);
        let crate::gather::Hit::Damage {
            damage,
            item,
            list,
            quantity,
            ..
        } = self
            .gather
            .explosion_hit(&key, e.tool.as_deref(), scale, deco)
        else {
            return false;
        };
        let (sec, index) = section_of(x, y, z);
        let h = g.health.get(&(x, y, z)).map_or(1.0, |h| h.0) - damage;
        let destroyed = h < 0.0 || h.abs() < 1.0e-5;
        if h > 0.0 && h < 1.0 && !destroyed {
            g.health.insert((x, y, z), (h, std::time::Instant::now()));
            g.damage_deltas.entry(sec).or_default().add(index, -damage);
        } else {
            g.health.remove(&(x, y, z));
            if let Some(d) = g.damage_deltas.get_mut(&sec) {
                d.remove(index);
            }
        }
        if destroyed {
            let drops = drops.then_some((item, list, quantity));
            self.break_quietly(g, ground, (x, y, z), drops, false, true, true, out);
        }
        true
    }

    /// One entity an explosion reached: damage falling off with its
    /// distance from where it went off, then the knockback (whether or
    /// not the damage landed).
    fn explosion_hit(&self, g: &mut Inner, b: &Blast, x: &Explosion, t: &Near, out: &mut Outgoing) {
        let diff = [0, 1, 2].map(|a| t.at[a] - b.at[a]);
        let distance = dist2(t.at, b.at).sqrt();
        let amount = x.entity_damage_at(distance);
        if amount > 0.0 {
            let spared = match b.source {
                Source::Entity(a) => self.spares(g, t.id, a, b.friendly),
                _ => false,
            };
            if !spared {
                let mut sends = Vec::new();
                let d = Damage::new(b.source.clone(), &x.cause, amount);
                self.hurt(g, t.id, d, &mut sends);
                out.to.extend(sends);
            }
        }
        if let Some(k) = &x.knockback {
            let len2 = diff.iter().map(|v| v * v).sum::<f64>();
            let dir_y = if len2 > 1.0e-8 {
                diff[1] / len2.sqrt()
            } else {
                1.0
            };
            // The official call passes the direction's height where the
            // knockback takes a yaw.
            let velocity = k.vector(b.at, dir_y as f32, t.at);
            self.push(
                g,
                t.id,
                crate::damage::Pushed {
                    velocity,
                    set: k.set,
                    config: k.config.clone(),
                    duration: k.duration,
                    timer: 0.0,
                },
            );
        }
    }

    /// An explosion's particles (for players within 75 blocks, turned by
    /// each one's rotation offset) and its sound.
    fn explosion_effects(&self, g: &Inner, at: [f64; 3], x: &Explosion, out: &mut Outgoing) {
        for p in &x.particles {
            let Some(system) = &p.system_id else {
                continue;
            };
            let r = p.rotation_offset.clone().unwrap_or_default();
            let Ok(pk) = packet(
                id::SPAWN_PARTICLE_SYSTEM,
                &proto::SpawnParticleSystem {
                    particle_system_id: Some(system.clone()),
                    position: Some(proto::Position {
                        x: at[0],
                        y: at[1],
                        z: at[2],
                    }),
                    rotation: Some(proto::Direction {
                        yaw: r.yaw.to_radians(),
                        pitch: r.pitch.to_radians(),
                        roll: r.roll.to_radians(),
                    }),
                    scale: p.scale,
                    color: p.color.clone(),
                    max_duration: 0.0,
                },
            ) else {
                continue;
            };
            for (&pid, e) in &g.players {
                if let Some(q) = &e.position
                    && dist2([q.x, q.y, q.z], at)
                        <= explosion::PARTICLE_RANGE * explosion::PARTICLE_RANGE
                {
                    out.to.push((pid, pk.clone()));
                }
            }
        }
        if x.sound > 0 {
            self.sound_near(g, x.sound, at, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::hurt::tests::{TABLE, creature};
    use super::*;
    use std::collections::HashMap;

    fn standing(hub: &Hub, id: i32, at: [f64; 3]) {
        let mut c = creature(at);
        c.model.hitbox = Some(proto::Hitbox {
            min_x: -0.5,
            min_y: 0.0,
            min_z: -0.5,
            max_x: 0.5,
            max_y: 1.8,
            max_z: 0.5,
        });
        hub.inner.lock().unwrap().npcs.insert(id, c);
    }

    fn health(hub: &Hub, id: i32) -> f32 {
        hub.inner.lock().unwrap().npcs[&id].stats.get(1).unwrap()
    }

    #[test]
    fn entities_in_reach_are_hurt_and_pushed() {
        let hub = Hub::default().with_stats(crate::stats::Types::parse(TABLE));
        standing(&hub, 5000, [2.5, 70.0, 0.5]);
        standing(&hub, 5001, [9.5, 70.0, 0.5]);
        standing(&hub, 5002, [-1.5, 70.0, 0.5]);
        let x = Explosion {
            damage_blocks: false,
            cause: "Physical".into(),
            knockback: crate::damage::Knockback::parse(&serde_json::json!({"Force": 2.0})),
            ..Explosion::default()
        };
        let blast = Blast {
            at: [0.5, 70.5, 0.5],
            source: Source::Environment(explosion::DEATH_KEY.into()),
            ignore: Some(5002),
            friendly: false,
        };
        hub.world_step(|hub, g, ground, out| hub.explode(g, ground, &blast, &x, out));
        // 50 at its centre, falling off to nothing 5 blocks away: 29.4
        // here, rounded as any hit's.
        assert_eq!(health(&hub, 5000), 71.0);
        let g = hub.inner.lock().unwrap();
        // Pushed towards where it went off (a directional knockback).
        let v = g.pushes[&5000].velocity;
        assert!(v[0] < 0.0, "{v:?}");
        // Too far, and left out.
        assert!(!g.pushes.contains_key(&5001) && !g.pushes.contains_key(&5002));
        drop(g);
        assert_eq!(health(&hub, 5001), 100.0);
        assert_eq!(health(&hub, 5002), 100.0);
    }

    #[test]
    fn a_wall_shields_an_entity() {
        let hub = Hub::new(HashMap::from([("Rock_Stone".to_owned(), 5)]))
            .with_stats(crate::stats::Types::parse(TABLE));
        standing(&hub, 5000, [3.5, 70.0, 0.5]);
        for y in 68..74 {
            for z in -3..4 {
                hub.set_block(2, y, z, 5).unwrap();
            }
        }
        let x = Explosion {
            damage_blocks: false,
            cause: "Physical".into(),
            ..Explosion::default()
        };
        let blast = Blast {
            at: [0.5, 70.5, 0.5],
            source: Source::Environment(explosion::DEATH_KEY.into()),
            ignore: None,
            friendly: false,
        };
        hub.world_step(|hub, g, ground, out| hub.explode(g, ground, &blast, &x, out));
        assert_eq!(health(&hub, 5000), 100.0);
        // Without the wall it is hurt.
        for y in 68..74 {
            for z in -3..4 {
                hub.set_block(2, y, z, 0).unwrap();
            }
        }
        hub.world_step(|hub, g, ground, out| hub.explode(g, ground, &blast, &x, out));
        assert!(health(&hub, 5000) < 100.0);
    }

    fn rock() -> Hub {
        let hub = Hub::new(HashMap::from([("Rock_Stone".to_owned(), 5)])).with_gather(
            crate::gather::Table::parse(
                "B Rock_Stone Rocks 0 Rock_Stone_Cobble - 1 0 - - 1 0 - - 0\nU Rocks 1.0 0 0\n",
            ),
        );
        hub.set_ground(vec![5; 64], None);
        hub
    }

    fn rocks(drop_chance: f32, damage_blocks: bool) -> Explosion {
        Explosion {
            damage_entities: false,
            damage_blocks,
            block_radius: 2,
            drop_chance,
            tool: Some(vec![crate::gather::Spec {
                gather: "Rocks".into(),
                power: 3.0,
                quality: 0,
                ..crate::gather::Spec::default()
            }]),
            ..Explosion::default()
        }
    }

    fn blow(hub: &Hub, x: &Explosion) -> usize {
        let blast = Blast {
            at: [0.5, 64.2, 0.5],
            source: Source::Environment(explosion::DEATH_KEY.into()),
            ignore: None,
            friendly: false,
        };
        hub.world_step(|hub, g, ground, out| {
            hub.explode(g, ground, &blast, x, out);
            out.drops.len()
        })
    }

    #[test]
    fn blocks_break_with_the_explosions_tool() {
        let hub = rock();
        let drops = blow(&hub, &rocks(1.0, true));
        // Right below: half the tool's power is enough.
        assert_eq!(hub.block_in_world(0, 63, 0), 0);
        assert!(drops > 0);
        // Out of the ball: untouched.
        assert_eq!(hub.block_in_world(4, 63, 0), 5);
        assert_eq!(hub.block_in_world(0, 60, 0), 5);
        // Not everything in reach broke: some only took damage.
        let g = hub.inner.lock().unwrap();
        assert!(!g.health.is_empty());
    }

    #[test]
    fn no_drops_past_the_drop_chance_and_no_blocks_without_block_damage() {
        let hub = rock();
        assert_eq!(blow(&hub, &rocks(0.0, true)), 0);
        assert_eq!(hub.block_in_world(0, 63, 0), 0);
        let hub = rock();
        blow(&hub, &rocks(1.0, false));
        assert_eq!(hub.block_in_world(0, 63, 0), 5);
    }
}
