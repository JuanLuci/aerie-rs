//! What a player keeps between visits besides its inventory, stats and
//! recipes (spec 35): game mode, which way it faces and the effects that
//! are active, in a small text file of its own (`<world>/../player/UUID.txt`).
//! The official server keeps the same things in the player's save file.

use crate::effects::Saved as SavedEffect;

/// A direction as the save keeps it: yaw, pitch, roll.
pub type Facing = [f32; 3];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerData {
    /// The last game mode (`true`: creative); none when never saved, so the
    /// world's default applies.
    pub creative: Option<bool>,
    /// The body's and the head's rotation when the player left.
    pub body: Option<Facing>,
    pub look: Option<Facing>,
    /// Where it was (feet), kept with the periodic save so that a server
    /// stopped without warning (an app closed on a phone) loses a few
    /// seconds at most.
    pub position: Option<[f64; 3]>,
    pub effects: Vec<SavedEffect>,
    /// The beds it claimed (spec 39).
    pub respawn_points: Vec<crate::respawn::Point>,
}

fn facing(w: &[&str]) -> Option<Facing> {
    match w {
        [a, b, c] => Some([a.parse().ok()?, b.parse().ok()?, c.parse().ok()?]),
        _ => None,
    }
}

impl PlayerData {
    pub fn text(&self) -> String {
        let mut t = String::new();
        if let Some(c) = self.creative {
            t.push_str(if c {
                "mode creative\n"
            } else {
                "mode adventure\n"
            });
        }
        for (key, f) in [("body", self.body), ("look", self.look)] {
            if let Some([y, p, r]) = f {
                t.push_str(&format!("{key} {y} {p} {r}\n"));
            }
        }
        if let Some([x, y, z]) = self.position {
            t.push_str(&format!("position {x} {y} {z}\n"));
        }
        for e in &self.effects {
            // Names and icons hold no spaces; the icon is last and optional.
            t.push_str(&format!(
                "effect {} {} {} {} {} {} {} {} {}\n",
                e.name,
                e.initial,
                e.remaining,
                e.since_cycle,
                e.cycled as u8,
                e.infinite as u8,
                e.debuff as u8,
                e.invulnerable as u8,
                e.icon
                    .as_deref()
                    .map_or("-", |i| if i.is_empty() { "." } else { i }),
            ));
        }
        for p in &self.respawn_points {
            t.push_str(&p.line());
            t.push('\n');
        }
        t
    }

    pub fn parse(text: &str) -> PlayerData {
        let mut d = PlayerData::default();
        for l in text.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            match w.as_slice() {
                ["mode", m] => d.creative = Some(*m == "creative"),
                ["body", rest @ ..] => d.body = facing(rest),
                ["look", rest @ ..] => d.look = facing(rest),
                ["position", x, y, z] => {
                    if let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) {
                        d.position = Some([x, y, z]);
                    }
                }
                [
                    "effect",
                    name,
                    init,
                    rem,
                    since,
                    cycled,
                    inf,
                    debuff,
                    inv,
                    icon,
                ] => {
                    let f = |s: &str| s.parse::<f32>().ok();
                    let (Some(initial), Some(remaining), Some(since_cycle)) =
                        (f(init), f(rem), f(since))
                    else {
                        continue;
                    };
                    d.effects.push(SavedEffect {
                        name: (*name).to_owned(),
                        initial,
                        remaining,
                        since_cycle,
                        cycled: *cycled == "1",
                        infinite: *inf == "1",
                        debuff: *debuff == "1",
                        icon: match *icon {
                            "-" => None,
                            "." => Some(String::new()),
                            i => Some(i.to_owned()),
                        },
                        invulnerable: *inv == "1",
                    });
                }
                ["respawn", ..] => d.respawn_points.extend(crate::respawn::Point::parse(l)),
                _ => {}
            }
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let d = PlayerData {
            creative: Some(true),
            body: Some([1.0, 0.0, 0.0]),
            look: Some([1.0, 0.3, 0.0]),
            position: Some([949.5, 122.25, -238.125]),
            effects: vec![
                SavedEffect {
                    name: "HealthRegen_Buff_Raw".into(),
                    initial: 60.0,
                    remaining: 54.966072,
                    since_cycle: 1.0340096,
                    cycled: false,
                    infinite: false,
                    debuff: false,
                    icon: Some("UI/StatusEffects/HealthRegen.png".into()),
                    invulnerable: false,
                },
                SavedEffect {
                    name: "Other".into(),
                    initial: 1.0,
                    remaining: 1.0,
                    since_cycle: 0.0,
                    cycled: true,
                    infinite: true,
                    debuff: true,
                    icon: Some(String::new()),
                    invulnerable: true,
                },
            ],
            respawn_points: vec![crate::respawn::Point {
                block: [-8000, 121, 8000],
                at: [-7999.5, 121.15000000596046, 8000.975000023842],
                name: "Bed by the sea".into(),
                yaw: 0.0,
            }],
        };
        assert_eq!(PlayerData::parse(&d.text()), d);
    }

    #[test]
    fn missing_and_broken_lines() {
        let d = PlayerData::parse("mode adventure\nbody 1 2\nnonsense\neffect X a b c 0 0 0 0 -\n");
        assert_eq!(d.creative, Some(false));
        assert_eq!((d.body, d.look), (None, None));
        assert!(d.effects.is_empty());
        assert_eq!(PlayerData::parse(""), PlayerData::default());
    }
}
