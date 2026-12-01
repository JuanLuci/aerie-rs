//! Respawn points (spec 39): the beds a player claimed, each with a name,
//! where it respawns and which way it then faces. A dead player comes back
//! at the nearest one that is free, else at the world's spawn.

use crate::collision::Aabb;
use crate::messages::Msg;

/// The gameplay configuration's defaults: how far apart (across) a
/// player's points must be, and how many it may have.
pub const RADIUS: i32 = 500;
pub const MAX_POINTS: usize = 3;
/// The longest name a point may have.
pub const NAME_MAX: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    /// The bed.
    pub block: [i32; 3],
    /// Where the player comes back: on top of the bed's box, in its middle.
    pub at: [f64; 3],
    pub name: String,
    /// Degrees.
    pub yaw: f32,
}

impl Point {
    /// A point on a bed whose box (block-local, as turned) is `hitbox`.
    pub fn on(block: [i32; 3], hitbox: Aabb, name: &str) -> Point {
        let mid = |lo: f64, hi: f64| lo + (hi - lo) / 2.0;
        Point {
            block,
            at: [
                block[0] as f64 + mid(hitbox[0], hitbox[3]),
                block[1] as f64 + (hitbox[4] - hitbox[1]),
                block[2] as f64 + mid(hitbox[2], hitbox[5]),
            ],
            name: name.to_owned(),
            yaw: 0.0,
        }
    }

    /// How far across (x and z) a block is from this point's bed.
    pub fn across(&self, from: [i32; 3]) -> f64 {
        let (dx, dz) = (
            (self.block[0] - from[0]) as f64,
            (self.block[2] - from[2]) as f64,
        );
        (dx * dx + dz * dz).sqrt()
    }

    /// One line of the player's save: `respawn BX BY BZ X Y Z YAW NAME`.
    pub fn line(&self) -> String {
        let [bx, by, bz] = self.block;
        let [x, y, z] = self.at;
        format!(
            "respawn {bx} {by} {bz} {x} {y} {z} {} {}",
            self.yaw, self.name
        )
    }

    pub fn parse(line: &str) -> Option<Point> {
        let w: Vec<&str> = line.splitn(9, ' ').collect();
        let ["respawn", bx, by, bz, x, y, z, yaw, name] = w[..] else {
            return None;
        };
        Some(Point {
            block: [bx.parse().ok()?, by.parse().ok()?, bz.parse().ok()?],
            at: [x.parse().ok()?, y.parse().ok()?, z.parse().ok()?],
            name: name.to_owned(),
            yaw: yaw.parse().ok()?,
        })
    }
}

/// The points closer than `radius` across to a bed.
pub fn nearby(points: &[Point], bed: [i32; 3], radius: i32) -> Vec<Point> {
    points
        .iter()
        .filter(|p| p.across(bed) < radius as f64)
        .cloned()
        .collect()
}

/// The points in the order a respawn tries them: nearest across first
/// (from where the player died), ties in their saved order.
pub fn by_distance(points: &[Point], from: [f64; 3]) -> Vec<Point> {
    let d = |p: &Point| (p.at[0] - from[0]).powi(2) + (p.at[2] - from[2]).powi(2);
    let mut v = points.to_vec();
    v.sort_by(|a, b| d(a).total_cmp(&d(b)));
    v
}

/// A name as typed, or why it cannot be used.
pub fn checked_name(typed: &str) -> Result<String, Msg> {
    let name = typed.trim();
    if name.is_empty() {
        Err(Msg::key("server.customUI.needToSetName"))
    } else if name.chars().count() > NAME_MAX {
        Err(Msg::key("server.customUI.respawnNameTooLong").int("maxLength", NAME_MAX as i32))
    } else {
        Ok(name.to_owned())
    }
}

/// The places a respawn tries when the point itself is blocked: around
/// the bed's block, one then two blocks out, ring by ring.
pub fn around(block: [i32; 3]) -> Vec<[f64; 3]> {
    let c = [
        block[0] as f64 + 0.5,
        block[1] as f64,
        block[2] as f64 + 0.5,
    ];
    let mut v = Vec::new();
    for d in 1..=2 {
        let d = d as f64;
        for o in -(d as i32)..=d as i32 {
            let o = o as f64;
            v.push([c[0] + o, c[1], c[2] - d]);
            v.push([c[0] + o, c[1], c[2] + d]);
        }
        for o in -(d as i32) + 1..d as i32 {
            let o = o as f64;
            v.push([c[0] - d, c[1], c[2] + o]);
            v.push([c[0] + d, c[1], c[2] + o]);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_sits_on_its_bed() {
        // A bedroll's box: thin and two blocks long.
        let b = [
            0.10000002384185791,
            0.0,
            0.0,
            0.8999999761581421,
            0.15000000596046448,
            1.9500000476837158,
        ];
        let p = Point::on([-8000, 121, 8000], b, "Home");
        assert_eq!(p.at, [-7999.5, 121.15000000596046, 8000.975000023842]);
        assert_eq!(p.yaw, 0.0);
    }

    #[test]
    fn a_point_is_saved_as_a_line() {
        let p = Point {
            block: [1, 2, 3],
            at: [1.5, 2.25, 3.5],
            name: "My bed  by the sea".into(),
            yaw: 0.0,
        };
        assert_eq!(Point::parse(&p.line()), Some(p));
        assert_eq!(Point::parse("respawn 1 2"), None);
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(checked_name("  Home ").ok(), Some("Home".into()));
        assert!(checked_name("   ").is_err());
        assert!(checked_name(&"x".repeat(33)).is_err());
        assert!(checked_name(&"x".repeat(32)).is_ok());
    }

    #[test]
    fn nearby_counts_across_only() {
        let p = |x: i32, y: i32| Point::on([x, y, 0], crate::collision::UNIT, "p");
        let points = [p(0, 0), p(499, 300), p(500, 0)];
        let near = nearby(&points, [0, 100, 0], RADIUS);
        assert_eq!(near.len(), 2);
    }

    #[test]
    fn the_nearest_point_comes_first() {
        let p = |x: i32| Point::on([x, 0, 0], crate::collision::UNIT, &x.to_string());
        let order = by_distance(&[p(100), p(-10), p(50)], [0.0, 500.0, 0.0]);
        let names: Vec<&str> = order.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["-10", "50", "100"]);
    }

    #[test]
    fn the_places_around_a_bed() {
        let v = around([0, 5, 0]);
        assert_eq!(v.len(), 8 + 16);
        assert_eq!(v[0], [-0.5, 5.0, -0.5]);
        assert_eq!(v[1], [-0.5, 5.0, 1.5]);
    }
}
