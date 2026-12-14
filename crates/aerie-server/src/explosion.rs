//! Explosions (spec 44): what an `ExplosionConfig` says, and the
//! geometry its run uses (the cells it reaches, how hard it hits at a
//! distance). The world side, which hurts entities and breaks blocks, is
//! in `world/explosions.rs`.

use aerie_assets::values::Get;
use aerie_protocol::proto;
use serde_json::Value;

use crate::damage::Knockback;
use crate::gather::Spec;

/// The key of the death message of an explosion nobody set off (an
/// explode step on anything but a projectile).
pub const DEATH_KEY: &str = "server.general.deathCause.explosion";

/// How far players see an explosion's particles.
pub const PARTICLE_RANGE: f64 = 75.0;

/// An explosion's settings, as the assets give them (every value
/// resolved, with its default).
#[derive(Clone, Debug, PartialEq)]
pub struct Explosion {
    pub damage_entities: bool,
    pub damage_blocks: bool,
    pub detonate: bool,
    pub block_radius: i32,
    pub block_falloff: f32,
    pub drop_chance: f32,
    pub entity_radius: f32,
    pub entity_damage: f32,
    pub cause: String,
    pub entity_falloff: f32,
    pub knockback: Option<Knockback>,
    /// The item tool's specs; `None`: the blocks' bare-hand specs.
    pub tool: Option<Vec<Spec>>,
    pub particles: Vec<proto::ModelParticle>,
    pub sound: i32,
}

impl Default for Explosion {
    fn default() -> Self {
        Self::parse(&Value::Null)
    }
}

impl Explosion {
    /// From the normalized config the assets write (aerie-assets,
    /// `projectile_server::explosion`); missing values take the official
    /// defaults.
    pub fn parse(v: &Value) -> Explosion {
        let tool = v.get("tool").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some(Spec {
                        gather: s.str_at("gather")?,
                        power: s.f32_or("power", 0.0),
                        quality: s.i32_or("quality", 0),
                        incorrect: false,
                        hit_sound: 0,
                    })
                })
                .collect()
        });
        Explosion {
            damage_entities: v.bool_or("damage_entities", true),
            damage_blocks: v.bool_or("damage_blocks", true),
            detonate: v.bool_or("detonate", true),
            block_radius: v.i32_or("block_radius", 3),
            block_falloff: v.f32_or("block_falloff", 1.0),
            drop_chance: v.f32_or("drop_chance", 1.0),
            entity_radius: v.f32_or("entity_radius", 5.0),
            entity_damage: v.f32_or("entity_damage", 50.0),
            cause: v
                .str_at("cause")
                .unwrap_or_else(|| "Environment".to_owned()),
            entity_falloff: v.f32_or("entity_falloff", 1.0),
            knockback: v.get("knockback").and_then(Knockback::parse),
            tool,
            particles: v
                .get("particles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(aerie_assets::registries::model_particles::one)
                .collect(),
            sound: v.i32_or("sound", 0),
        }
    }

    /// The radius of the cells its rays go to: the block radius, or the
    /// entity radius (cut to a whole number) when it hurts entities
    /// farther than it breaks blocks.
    pub fn ray_radius(&self) -> i32 {
        if self.damage_entities && self.entity_radius > self.block_radius as f32 {
            self.entity_radius as i32
        } else {
            self.block_radius
        }
    }

    /// The damage an entity `distance` from the centre takes (none at the
    /// entity radius and beyond).
    pub fn entity_damage_at(&self, distance: f64) -> f32 {
        let share = 1.0 - distance / self.entity_radius as f64;
        (self.entity_damage as f64 * share.powf(self.entity_falloff as f64)) as f32
    }
}

/// What a block `distance` from the centre takes of its hit: all at the
/// centre, none at `radius`.
pub fn block_damage_scale(distance: f32, radius: f32, falloff: f32) -> f32 {
    if distance >= radius {
        return 0.0;
    }
    1.0 - ((distance / radius) as f64).powf(falloff as f64) as f32
}

/// The cells of a ball of `radius` around the origin, in the official
/// order (x, then y, then z): those within the radius and a little more.
pub fn sphere(radius: i32) -> Vec<[i32; 3]> {
    let mut out = Vec::new();
    if radius <= 0 {
        return out;
    }
    let adjusted = radius as f32 + 0.41;
    let inv = 1.0 / (adjusted * adjusted);
    for x in -radius..=radius {
        let sx = x as f32;
        let qx = 1.0 - sx * sx * inv;
        if qx < 0.0 {
            continue;
        }
        let dy = (qx as f64).sqrt() * adjusted as f64;
        let lo_y = ((-dy).ceil() as i32).max(-radius);
        let hi_y = (dy as i32).min(radius);
        for y in lo_y..=hi_y {
            let sy = y as f32;
            let qxy = qx - sy * sy * inv;
            if qxy < 0.0 {
                continue;
            }
            let dz = (qxy as f64).sqrt() * adjusted as f64;
            let lo_z = ((-dz).ceil() as i32).max(-radius);
            let hi_z = (dz as i32).min(radius);
            for z in lo_z..=hi_z {
                out.push([x, y, z]);
            }
        }
    }
    out
}

/// Whether the segment from `start` to `end` touches the box `b` (min x,
/// y, z, max x, y, z), as the official box test has it.
pub fn line_touches(b: [f64; 6], start: [f64; 3], end: [f64; 3]) -> bool {
    let mut tmin: f64 = 0.0;
    let mut tmax: f64 = 1.0;
    for a in 0..3 {
        let d = end[a] - start[a];
        if d.abs() < 1.0e-10 {
            if start[a] < b[a] || start[a] > b[a + 3] {
                return false;
            }
            continue;
        }
        let mut t1 = (b[a] - start[a]) / d;
        let mut t2 = (b[a + 3] - start[a]) / d;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        tmin = tmin.max(t1);
        tmax = tmax.min(t2);
        if tmin > tmax {
            return false;
        }
    }
    true
}

/// Whether a ray from an explosion stops at a block: never at air or the
/// unknown block; at any other when the explosion breaks blocks; else at
/// one that reacts to explosions, has no gathering or is not soft.
pub fn stops_ray(id: i32, damage_blocks: bool, gathering: Option<bool>, reacts: bool) -> bool {
    if id == 0 || id == 1 {
        return false;
    }
    if damage_blocks || reacts {
        return true;
    }
    // `gathering`: whether the block's gathering is soft, if it has one.
    gathering.is_none_or(|soft| !soft)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_official_ones() {
        let e = Explosion::default();
        assert!(e.damage_entities && e.damage_blocks && e.detonate);
        assert_eq!(e.block_radius, 3);
        assert_eq!(e.entity_radius, 5.0);
        assert_eq!(e.entity_damage, 50.0);
        assert_eq!(e.cause, "Environment");
        assert_eq!(
            (e.block_falloff, e.entity_falloff, e.drop_chance),
            (1.0, 1.0, 1.0)
        );
        assert!(e.knockback.is_none() && e.tool.is_none() && e.particles.is_empty());
    }

    #[test]
    fn parses_the_normalized_config() {
        let e = Explosion::parse(&serde_json::json!({
            "damage_blocks": false,
            "block_radius": 2,
            "entity_radius": 4.5,
            "entity_damage": 30.0,
            "cause": "Physical",
            "knockback": {"Type": "Point", "Force": 2.0},
            "tool": [{"gather": "Rocks", "power": 0.5, "quality": 1}],
            "particles": [{"SystemId": "Boom", "Scale": 2.0}],
            "sound": 7,
        }));
        assert!(!e.damage_blocks);
        assert_eq!(e.block_radius, 2);
        assert_eq!(e.ray_radius(), 4);
        assert_eq!(e.cause, "Physical");
        assert!(e.knockback.is_some());
        let t = e.tool.unwrap();
        assert_eq!(
            (t[0].gather.as_str(), t[0].power, t[0].quality),
            ("Rocks", 0.5, 1)
        );
        assert_eq!(e.particles[0].system_id.as_deref(), Some("Boom"));
        assert_eq!(e.sound, 7);
    }

    #[test]
    fn rays_reach_the_entity_radius_only_when_entities_are_hurt() {
        let mut e = Explosion {
            block_radius: 2,
            entity_radius: 5.9,
            ..Explosion::default()
        };
        assert_eq!(e.ray_radius(), 5);
        e.damage_entities = false;
        assert_eq!(e.ray_radius(), 2);
    }

    #[test]
    fn entity_damage_falls_off_with_distance() {
        let e = Explosion::default();
        assert_eq!(e.entity_damage_at(0.0), 50.0);
        assert_eq!(e.entity_damage_at(2.5), 25.0);
        assert!(e.entity_damage_at(5.0) <= 0.0);
        // Beyond the radius the falloff of a whole power stays negative.
        assert!(e.entity_damage_at(6.0) < 0.0);
        let steep = Explosion {
            entity_falloff: 2.0,
            ..Explosion::default()
        };
        assert_eq!(steep.entity_damage_at(2.5), 12.5);
    }

    #[test]
    fn block_damage_scale_falls_off_to_the_radius() {
        assert_eq!(block_damage_scale(0.0, 3.0, 1.0), 1.0);
        assert_eq!(block_damage_scale(1.5, 3.0, 1.0), 0.5);
        assert_eq!(block_damage_scale(3.0, 3.0, 1.0), 0.0);
        assert_eq!(block_damage_scale(1.5, 3.0, 2.0), 0.75);
    }

    #[test]
    fn the_sphere_is_the_official_ball() {
        // Radius 1: the centre and its six neighbours (1.41 does not
        // reach the edge cells).
        let s = sphere(1);
        assert_eq!(s.len(), 7);
        assert!(!s.contains(&[1, 1, 0]));
        assert_eq!(s.first(), Some(&[-1, 0, 0]));
        let s3 = sphere(3);
        assert!(s3.contains(&[3, 0, 0]) && s3.contains(&[3, 1, 1]) && s3.contains(&[2, 2, 1]));
        assert!(!s3.contains(&[3, 2, 0]) && !s3.contains(&[2, 2, 2]));
        assert!(sphere(0).is_empty());
    }

    #[test]
    fn a_line_touches_a_box_it_crosses() {
        let b = [-0.3, 0.0, -0.3, 0.3, 1.8, 0.3];
        assert!(line_touches(b, [-2.0, 1.0, 0.0], [2.0, 1.0, 0.0]));
        assert!(!line_touches(b, [-2.0, 2.0, 0.0], [2.0, 2.0, 0.0]));
        // The segment ends before the box.
        assert!(!line_touches(b, [-2.0, 1.0, 0.0], [-1.0, 1.0, 0.0]));
        // Parallel to an axis, inside its slab.
        assert!(line_touches(b, [0.0, 5.0, 0.0], [0.0, 1.0, 0.0]));
    }

    #[test]
    fn rays_stop_at_blocks_by_the_official_rule() {
        assert!(!stops_ray(0, true, None, false));
        assert!(!stops_ray(1, true, None, false));
        assert!(stops_ray(5, true, Some(true), false));
        assert!(!stops_ray(5, false, Some(true), false));
        assert!(stops_ray(5, false, Some(false), false));
        assert!(stops_ray(5, false, None, false));
        assert!(stops_ray(5, false, Some(true), true));
    }
}
