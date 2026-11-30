//! What an NPC senses of the players and NPCs around it (spec 41).
//!
//! Every NPC keeps a cache of who is near, refreshed every 0.2 s (the first
//! refresh at a random moment within that, so NPCs spread their work). The
//! cache holds each entity with its squared distance at refresh time, sorted
//! nearest first; sensors walk it in that order and take the first entity
//! their filters accept. Ranges are compared on whole squared distances, as
//! the official server does. Players that NPCs cannot detect (creative mode
//! without NPC detection, spectators) never enter the cache.

/// An entity as a sensor sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub id: u64,
    pub position: [f64; 3],
    pub player: bool,
    /// The NPC's role, `None` for players.
    pub role: Option<String>,
    pub dead: bool,
    pub crouching: bool,
    pub in_flock: bool,
    pub eye_height: f64,
}

/// How often the cache is refreshed (seconds).
pub const REFRESH: f32 = 0.2;

#[derive(Clone, Debug, Default)]
pub struct Cache {
    /// Seconds until the next refresh.
    pub next: f32,
    /// Search radii (whole blocks; 0 = not searched).
    pub player_radius: i64,
    pub npc_radius: i64,
    players: Vec<(f64, u64)>,
    npcs: Vec<(f64, u64)>,
}

impl Cache {
    /// A cache whose first refresh comes `phase` × 0.2 s from now.
    pub fn new(phase: f64) -> Cache {
        Cache {
            next: phase as f32 * REFRESH,
            ..Cache::default()
        }
    }

    /// Makes the cache search at least `range` blocks for players or NPCs.
    pub fn require(&mut self, players: bool, range: f64) {
        let r = range.ceil() as i64;
        let radius = if players {
            &mut self.player_radius
        } else {
            &mut self.npc_radius
        };
        *radius = (*radius).max(r);
    }

    /// One tick: refreshes the lists when due. `near(radius, players)` lists
    /// the entities within `radius` of `at` (not the NPC itself).
    pub fn tick(&mut self, dt: f32, at: [f64; 3], near: &dyn Fn(f64, bool) -> Vec<Seen>) {
        self.next -= dt;
        if self.next > 0.0 {
            return;
        }
        self.next = REFRESH;
        for players in [true, false] {
            let (radius, list) = if players {
                (self.player_radius, &mut self.players)
            } else {
                (self.npc_radius, &mut self.npcs)
            };
            if radius <= 0 {
                continue;
            }
            list.clear();
            for s in near(radius as f64, players) {
                let d2 = dist2(at, s.position);
                if (d2 as i64) < radius * radius {
                    list.push((d2, s.id));
                }
            }
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
    }

    /// The nearest cached entity in [min, max) (by whole squared distance)
    /// that `accept` takes.
    pub fn closest(
        &self,
        players: bool,
        min: f64,
        max: f64,
        mut accept: impl FnMut(u64) -> bool,
    ) -> Option<u64> {
        let list = if players { &self.players } else { &self.npcs };
        let min2 = (min * min) as i64 as f64;
        let max2 = (max * max) as i64 as f64;
        for &(d2, id) in list {
            if d2 < min2 {
                continue;
            }
            if d2 >= max2 {
                return None;
            }
            if accept(id) {
                return Some(id);
            }
        }
        None
    }
}

pub fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

/// An entity filter of a sensor.
#[derive(Clone, Debug)]
pub enum Filter {
    Not(Box<Filter>),
    And(Vec<Filter>),
    Or(Vec<Filter>),
    /// The target is in this movement state.
    MovementState(String),
    /// The target is (`true`) or is not in a flock.
    Flock(bool),
    /// A filter type not supported yet: never passes.
    Unsupported(String),
}

impl Filter {
    /// Builds a filter, noting unsupported types in `unsupported`.
    pub fn build(v: &serde_json::Value, unsupported: &mut Vec<String>) -> Filter {
        let ty = v.get("Type").and_then(|t| t.as_str()).unwrap_or("");
        let list = |k: &str, u: &mut Vec<String>| -> Vec<Filter> {
            v.get(k)
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
                .filter(|x| x.get("Enabled").and_then(|e| e.as_bool()) != Some(false))
                .map(|x| Filter::build(x, u))
                .collect()
        };
        match ty {
            "Not" => match v.get("Filter") {
                Some(f) => Filter::Not(Box::new(Filter::build(f, unsupported))),
                None => Filter::Unsupported("Not".into()),
            },
            "And" => Filter::And(list("Filters", unsupported)),
            "Or" => Filter::Or(list("Filters", unsupported)),
            "MovementState" => Filter::MovementState(
                v.get("State")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_owned(),
            ),
            "Flock" => match v.get("FlockStatus").and_then(|s| s.as_str()) {
                Some("Member") => Filter::Flock(true),
                Some("NotMember") => Filter::Flock(false),
                _ => {
                    unsupported.push("filter Flock".into());
                    Filter::Unsupported("Flock".into())
                }
            },
            other => {
                unsupported.push(format!("filter {other}"));
                Filter::Unsupported(other.to_owned())
            }
        }
    }

    pub fn passes(&self, s: &Seen) -> bool {
        match self {
            Filter::Not(f) => !f.passes(s),
            Filter::And(l) => l.iter().all(|f| f.passes(s)),
            Filter::Or(l) => l.iter().any(|f| f.passes(s)),
            Filter::MovementState(state) => match state.as_str() {
                "Crouching" => s.crouching,
                _ => false,
            },
            Filter::Flock(member) => s.in_flock == *member,
            Filter::Unsupported(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: u64, x: f64) -> Seen {
        Seen {
            id,
            position: [x, 0.0, 0.0],
            player: true,
            ..Seen::default()
        }
    }

    #[test]
    fn refreshes_every_fifth_of_a_second_nearest_first() {
        let mut c = Cache::new(0.5);
        c.require(true, 7.5);
        assert_eq!(c.player_radius, 8);
        let far = |_: f64, _: bool| vec![seen(1, 5.0), seen(2, 3.0), seen(3, 8.0)];
        c.tick(0.05, [0.0; 3], &far);
        assert_eq!(c.closest(true, 0.0, 10.0, |_| true), None);
        c.tick(0.05, [0.0; 3], &far);
        // Nearest first; 8 blocks is outside the 8-block search radius.
        assert_eq!(c.players, vec![(9.0, 2), (25.0, 1)]);
        assert_eq!(c.closest(true, 0.0, 10.0, |id| id != 2), Some(1));
        // Range 5 compares whole squared distances: 25 is not < 25.
        assert_eq!(c.closest(true, 0.0, 5.0, |id| id != 2), None);
        assert_eq!(c.closest(true, 4.0, 10.0, |_| true), Some(1));
        // The next refresh is 0.2 s later.
        let none = |_: f64, _: bool| Vec::new();
        c.tick(0.15, [0.0; 3], &none);
        assert_eq!(c.players.len(), 2);
        c.tick(0.06, [0.0; 3], &none);
        assert!(c.players.is_empty());
    }
}
