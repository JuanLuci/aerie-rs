//! The cracks drawn on a block while it is being broken: the damage the
//! server sends (`UpdateBlockDamage`, `UpdateBlockDamages`: the health
//! left, 1 whole) and the breaking decal each block type names, whose
//! stage textures go from a scratch to almost broken (spec 12).

use std::collections::HashMap;

use aerie_protocol::proto;

/// The most damaged blocks drawn at once.
pub const MAX_SHOWN: usize = 32;

/// How long a block wobbles after a hit, seconds (spec client-02).
pub const HIT_TIME: f32 = 0.25;
/// How much bigger a hit block grows at the middle of its wobble.
const WOBBLE: f32 = 0.06;

#[derive(Default)]
pub struct Cracks {
    /// Decal id to its stage textures, first stage first.
    decals: HashMap<String, Vec<String>>,
    /// The decal of each block type.
    block_decal: HashMap<u16, String>,
    /// Block types drawn like a fluid (an ice, water, lava or slime
    /// shader effect): no cracks on them.
    fluidish: std::collections::HashSet<u16>,
    /// Damaged blocks: the health left (0..1).
    pub health: HashMap<[i32; 3], f32>,
    /// Blocks hit lately: the time their wobble has left.
    pub hit: HashMap<[i32; 3], f32>,
}

impl Cracks {
    pub fn update_decals(&mut self, m: &proto::UpdateBlockBreakingDecals) {
        if m.r#type == proto::UpdateType::INIT {
            self.decals.clear();
        }
        for (id, d) in &m.block_breaking_decals {
            self.decals.insert(id.clone(), d.stage_textures.clone());
        }
    }

    /// Whether a block type gets no cracks.
    pub fn uncracked(&self, block: u16) -> bool {
        self.fluidish.contains(&block)
    }

    pub fn set_fluidish(&mut self, block: u16, yes: bool) {
        if yes {
            self.fluidish.insert(block);
        } else {
            self.fluidish.remove(&block);
        }
    }

    pub fn set_block_decal(&mut self, block: u16, decal: Option<&str>) {
        match decal {
            Some(d) => {
                self.block_decal.insert(block, d.to_owned());
            }
            None => {
                self.block_decal.remove(&block);
            }
        }
    }

    fn set(&mut self, at: [i32; 3], health: f32) {
        if health >= 1.0 || health <= 0.0 {
            self.health.remove(&at);
        } else {
            self.health.insert(at, health);
        }
    }

    /// A blow landed on `at` (the server's damage, or the player's own hit
    /// at once): it wobbles for [`HIT_TIME`].
    pub fn hit(&mut self, at: [i32; 3]) {
        self.hit.insert(at, HIT_TIME);
    }

    /// Time passes for the wobbles.
    pub fn tick(&mut self, dt: f32) {
        self.hit.retain(|_, t| {
            *t -= dt;
            *t > 0.0
        });
    }

    /// How a hit block at `at` is drawn now, about its cell's centre: none
    /// when it is not wobbling.
    pub fn wobble(&self, at: [i32; 3]) -> Option<glam::Mat4> {
        let left = *self.hit.get(&at)?;
        Some(wobble_at(at, 1.0 - left / HIT_TIME))
    }

    pub fn damage(&mut self, m: &proto::UpdateBlockDamage) {
        if let Some(p) = &m.block_position {
            self.set([p.x, p.y, p.z], m.damage);
        }
    }

    pub fn damages(&mut self, m: &proto::UpdateBlockDamages) {
        for c in &m.cmds {
            let i = c.index as u16 as i32;
            let (x, z, y) = (i & 31, (i >> 5) & 31, i >> 10);
            self.set([m.x * 32 + x, m.y * 32 + y, m.z * 32 + z], c.damage);
        }
    }

    /// The stage texture for a block of type `id` with `health` left
    /// (`Generic` when the type names no decal).
    pub fn stage(&self, id: u16, health: f32) -> Option<&str> {
        let decal = self.block_decal.get(&id).map(String::as_str);
        let stages = decal
            .and_then(|d| self.decals.get(d))
            .or_else(|| self.decals.get("Unknown"))
            .or_else(|| self.decals.values().next())?;
        Some(&stages[stage(stages.len(), health)?])
    }
}

/// The wobble `p` of the way through (0..1): the block swells a little
/// and settles, about its cell's centre. Grown, never shrunk, so the copy
/// drawn over the block in the world hides it. The spec leaves the shape
/// open: this one is ours.
pub fn wobble_at(at: [i32; 3], p: f32) -> glam::Mat4 {
    let s = 1.0 + WOBBLE * (std::f32::consts::PI * p.clamp(0.0, 1.0)).sin();
    let c = glam::Vec3::new(at[0] as f32 + 0.5, at[1] as f32 + 0.5, at[2] as f32 + 0.5);
    glam::Mat4::from_translation(c)
        * glam::Mat4::from_scale(glam::Vec3::splat(s))
        * glam::Mat4::from_translation(-c)
}

/// Which of `n` stages shows for `health` left (spec client-02): none
/// while whole, else `n - 1 - floor(n * health)`, within the stages.
pub fn stage(n: usize, health: f32) -> Option<usize> {
    if n == 0 || health >= 1.0 {
        return None;
    }
    let k = (n as f32 * health).floor() as i64;
    Some((n as i64 - 1 - k).clamp(0, n as i64 - 1) as usize)
}

/// The faces of `bx` (world min x, y, z, max x, y, z) pushed out a hair,
/// textured with the atlas tile at `spot`: four corners each, in tiles.
pub fn faces(bx: [f32; 6], spot: [u16; 2]) -> Vec<([f32; 3], [f32; 2])> {
    const E: f32 = 0.004;
    let (a, b) = (
        [bx[0] - E, bx[1] - E, bx[2] - E],
        [bx[3] + E, bx[4] + E, bx[5] + E],
    );
    let inset = 0.5 / 32.0;
    let uv = |u: f32, v: f32| {
        [
            spot[0] as f32 + inset + u * (1.0 - 2.0 * inset),
            spot[1] as f32 + inset + v * (1.0 - 2.0 * inset),
        ]
    };
    let quads: [[[f32; 3]; 4]; 6] = [
        [
            [b[0], a[1], b[2]],
            [b[0], a[1], a[2]],
            [b[0], b[1], a[2]],
            [b[0], b[1], b[2]],
        ],
        [
            [a[0], a[1], a[2]],
            [a[0], a[1], b[2]],
            [a[0], b[1], b[2]],
            [a[0], b[1], a[2]],
        ],
        [
            [a[0], b[1], b[2]],
            [b[0], b[1], b[2]],
            [b[0], b[1], a[2]],
            [a[0], b[1], a[2]],
        ],
        [
            [a[0], a[1], a[2]],
            [b[0], a[1], a[2]],
            [b[0], a[1], b[2]],
            [a[0], a[1], b[2]],
        ],
        [
            [a[0], a[1], b[2]],
            [b[0], a[1], b[2]],
            [b[0], b[1], b[2]],
            [a[0], b[1], b[2]],
        ],
        [
            [b[0], a[1], a[2]],
            [a[0], a[1], a[2]],
            [a[0], b[1], a[2]],
            [b[0], b[1], a[2]],
        ],
    ];
    let corners = [uv(0.0, 1.0), uv(1.0, 1.0), uv(1.0, 0.0), uv(0.0, 0.0)];
    quads
        .iter()
        .flat_map(|q| (0..4).map(move |k| (q[k], corners[k])))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hit_block_swells_and_settles_for_a_quarter_second() {
        let mut c = Cracks::default();
        let at = [3, 4, 5];
        assert!(c.wobble(at).is_none());
        c.hit(at);
        // At the start it is the block as it is; halfway, the biggest.
        let corner = glam::Vec3::new(3.0, 4.0, 5.0);
        let first = c.wobble(at).unwrap().transform_point3(corner);
        assert!(first.distance(corner) < 1e-5);
        c.tick(HIT_TIME / 2.0);
        let mid = c.wobble(at).unwrap();
        let centre = glam::Vec3::new(3.5, 4.5, 5.5);
        assert!(mid.transform_point3(centre).distance(centre) < 1e-5);
        let grown = mid.transform_point3(corner).distance(centre) / corner.distance(centre);
        assert!((grown - (1.0 + WOBBLE)).abs() < 1e-4, "{grown}");
        // Never smaller than the block.
        for k in 0..=10 {
            let m = wobble_at(at, k as f32 / 10.0);
            assert!(m.transform_point3(corner).distance(centre) >= corner.distance(centre) - 1e-5);
        }
        c.tick(HIT_TIME);
        assert!(c.wobble(at).is_none());
    }

    #[test]
    fn stages_follow_the_health_left() {
        let mut c = Cracks::default();
        c.update_decals(&proto::UpdateBlockBreakingDecals {
            r#type: proto::UpdateType::INIT,
            block_breaking_decals: vec![(
                "Stone".into(),
                proto::BlockBreakingDecal {
                    stage_textures: (1..=4).map(|i| format!("s{i}")).collect(),
                },
            )],
        });
        c.set_block_decal(5, Some("Stone"));
        assert_eq!(c.stage(5, 0.95), Some("s1"));
        assert_eq!(c.stage(5, 0.3), Some("s3"));
        assert_eq!(c.stage(5, 0.01), Some("s4"));
        c.damage(&proto::UpdateBlockDamage {
            block_position: Some(proto::BlockPosition { x: 1, y: 2, z: 3 }),
            damage: 0.5,
            delta: -0.5,
        });
        assert_eq!(c.health.get(&[1, 2, 3]), Some(&0.5));
        c.damage(&proto::UpdateBlockDamage {
            block_position: Some(proto::BlockPosition { x: 1, y: 2, z: 3 }),
            damage: 1.0,
            delta: 0.5,
        });
        assert!(c.health.is_empty());
        assert_eq!(faces([0.0, 0.0, 0.0, 1.0, 1.0, 1.0], [2, 3]).len(), 24);
    }
}
