//! Spawn markers (spec 48): points placed by prefabs that keep a creature
//! (or a flock) of a role they name around them, and bring it back some
//! time after it dies. This is the asset side and the search for the spot
//! a marker places its creature on; the world's side is
//! `world::markers`.

use std::collections::HashMap;

use rand::Rng;
use serde_json::Value;

use crate::spawning::{self as sp, Body, Cells, FlockSize, Mode};

/// Seconds a marker with creatures out waits without word of them before
/// it takes them as lost and places new ones.
pub const LOST_TIMEOUT: f64 = 35.0;
/// Failed attempts after which a marker is taken out of the world.
pub const MAX_FAILS: u32 = 5;
/// How far below a marker the ground is looked for when it is checked.
pub const BELOW_SEARCH: i32 = 192;

/// One weighted choice of a marker.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The role to place; `None` places nothing (a weighted pause).
    pub role: Option<String>,
    pub weight: f64,
    /// Seconds after its creatures are gone (real time markers).
    pub realtime: f64,
    /// Game seconds after its creatures are gone (game time markers).
    pub game_time: Option<f64>,
    pub flock: Option<FlockSize>,
}

/// A spawn marker asset.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub key: String,
    pub choices: Vec<Choice>,
    /// No creature is placed while a player is this close.
    pub exclusion: f64,
    pub max_drop: f64,
    /// The vertical reach of the search (`None`: the drop height).
    pub max_vertical: Option<f64>,
    pub realtime: bool,
    pub manual: bool,
    /// With no player this close for `deactivation_time` seconds, the
    /// creatures are put away (0: never).
    pub deactivation_distance: f64,
    pub deactivation_time: f64,
    pub validate_position: bool,
    pub validate_below: bool,
    pub fit_at_marker: bool,
    pub max_horizontal: f64,
    /// The range search instead of the line search.
    pub range_search: bool,
    pub overlap_compensation: f64,
}

impl Marker {
    pub fn parse(key: &str, v: &Value, flocks: &HashMap<String, FlockSize>) -> Marker {
        let f = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let choices = v
            .get("NPCs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|c| Choice {
                role: c
                    .get("Name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                weight: c.get("Weight").and_then(Value::as_f64).unwrap_or(0.0),
                realtime: c
                    .get("RealtimeRespawnTime")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                game_time: c
                    .get("SpawnAfterGameTime")
                    .and_then(Value::as_str)
                    .and_then(duration),
                flock: match c.get("Flock") {
                    Some(Value::String(name)) => flocks.get(&name.to_lowercase()).cloned(),
                    Some(o @ Value::Object(_)) => FlockSize::parse(o),
                    _ => None,
                },
            })
            .collect();
        Marker {
            key: key.to_owned(),
            choices,
            exclusion: f("ExclusionRadius", 0.0),
            max_drop: f("MaxDropHeight", 2.0),
            max_vertical: v.get("MaxVerticalSpawnOffset").and_then(Value::as_f64),
            realtime: b("RealtimeRespawn", false),
            manual: b("ManualTrigger", false),
            deactivation_distance: f("DeactivationDistance", 40.0),
            deactivation_time: f("DeactivationTime", 5.0),
            validate_position: b("ValidatePosition", true),
            validate_below: b("ValidateBelowPosition", true),
            fit_at_marker: b("RequireFitAtMarkerHeight", false),
            max_horizontal: f("MaxHorizontalSpawnOffset", 0.0),
            range_search: v
                .get("SpawnPositionSearch")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("range")),
            overlap_compensation: f("BlockOverlapHeightCompensation", 1.0),
        }
    }

    /// How far up and down the search reaches.
    pub fn vertical_reach(&self) -> f64 {
        match self.max_vertical {
            None => self.max_drop,
            Some(v) => self.max_drop.max(v),
        }
    }

    /// A choice by weight (`None` when there is none to make).
    pub fn pick(&self, rng: &mut impl Rng) -> Option<&Choice> {
        if self.choices.is_empty() {
            return None;
        }
        let w: Vec<f64> = self.choices.iter().map(|c| c.weight).collect();
        self.choices.get(sp::pick_weighted(&w, rng))
    }
}

/// A spawn suppression asset.
#[derive(Clone, Debug, PartialEq)]
pub struct Suppression {
    pub radius: f64,
    /// The NPC groups it keeps away (none: every creature).
    pub groups: Vec<String>,
    pub markers: bool,
}

impl Suppression {
    pub fn parse(v: &Value) -> Suppression {
        Suppression {
            radius: v
                .get("SuppressionRadius")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            groups: v
                .get("SuppressedGroups")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_str().map(str::to_owned))
                .collect(),
            markers: v
                .get("SuppressSpawnMarkers")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

/// The markers and suppressions of the assets, by lower-case key.
#[derive(Clone, Debug, Default)]
pub struct Book {
    pub markers: HashMap<String, Marker>,
    pub suppressions: HashMap<String, Suppression>,
}

impl Book {
    pub fn marker(&self, key: &str) -> Option<&Marker> {
        self.markers.get(&key.to_lowercase())
    }

    pub fn suppression(&self, key: &str) -> Option<&Suppression> {
        self.suppressions.get(&key.to_lowercase())
    }
}

/// An ISO-8601 duration as the assets write them (`P1D`, `PT15M`,
/// `P2DT3H4M`, `PT1.5S`), in seconds.
pub fn duration(s: &str) -> Option<f64> {
    let s = s.trim();
    let rest = s.strip_prefix('P').or_else(|| s.strip_prefix('p'))?;
    let (date, time) = match rest.find(['T', 't']) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let mut total = 0.0;
    let mut any = false;
    let mut eat = |part: &str, units: &[(char, f64)]| -> Option<()> {
        let mut num = String::new();
        for ch in part.chars() {
            if ch.is_ascii_digit() || ch == '.' || ch == '-' {
                num.push(ch);
                continue;
            }
            let unit = units.iter().find(|(u, _)| u.eq_ignore_ascii_case(&ch))?.1;
            total += num.parse::<f64>().ok()? * unit;
            num.clear();
            any = true;
        }
        num.is_empty().then_some(())
    };
    eat(date, &[('D', 86400.0), ('W', 7.0 * 86400.0)])?;
    if let Some(t) = time {
        eat(t, &[('H', 3600.0), ('M', 60.0), ('S', 1.0)])?;
    }
    any.then_some(total)
}

/// The ground under and in a marker's cell, for its check: how far into a
/// block's top the marker sits (the surface found going up from its cell
/// at most `max_up` cells, less its height; `None` when no open cell is
/// within reach).
pub fn sunk<C: Cells>(c: &C, at: [f64; 3], max_up: i32) -> Option<f64> {
    let (x, y0, z) = (
        at[0].floor() as i32,
        at[1].floor() as i32,
        at[2].floor() as i32,
    );
    let height = |id: i32, rot: i32| {
        if id == 0 || !c.solid(id) {
            0.0
        } else {
            c.bounds(id, rot)[4]
        }
    };
    let mut prev = (0, 0);
    for y in y0..=y0 + max_up {
        let (id, rot) = c.block(x, y, z);
        if id == 0 || !c.solid(id) {
            let surface = if y == y0 {
                let (b, r) = c.block(x, y - 1, z);
                (y - 1) as f64 + height(b, r)
            } else {
                (y - 1) as f64 + height(prev.0, prev.1)
            };
            return Some(surface - at[1]);
        }
        prev = (id, rot);
    }
    None
}

/// Whether anything (a block that is not open, or a fluid) is in the
/// `BELOW_SEARCH` cells under a marker.
pub fn ground_below<C: Cells>(c: &C, at: [f64; 3]) -> bool {
    let (x, y0, z) = (
        at[0].floor() as i32,
        at[1].floor() as i32,
        at[2].floor() as i32,
    );
    let lo = (y0 - BELOW_SEARCH).max(0);
    (lo..y0).rev().any(|y| {
        let (id, _) = c.block(x, y, z);
        (id != 0 && c.solid(id)) || c.fluid(x, y, z) != 0
    })
}

/// The way a marker's creature is placed: the first of walking, wading,
/// walking under water, diving and flying that its controllers support
/// by default and it can breathe in.
pub fn mode(facts: &sp::Facts) -> Option<Mode> {
    let mut defaults = Vec::new();
    for c in &facts.controllers {
        match c {
            sp::Controller::Walk => {
                if facts.breathes_air {
                    defaults.push(Mode::Walk);
                } else if facts.breathes_water {
                    defaults.push(Mode::UnderwaterWalk);
                }
            }
            sp::Controller::Fly if facts.breathes_air => defaults.push(Mode::Fly),
            sp::Controller::Dive if facts.breathes_water => defaults.push(Mode::Dive),
            _ => {}
        }
    }
    Mode::ALL.into_iter().find(|m| defaults.contains(m))
}

/// Why a marker could not place its creature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    /// No gap of the column near the marker is tall enough.
    NoSpan,
    /// The creature cannot be placed in the gap.
    NoRoom,
    /// The role cannot move in a way it can breathe in.
    NoMode,
    /// The ground is further below than the marker allows.
    TooHigh,
}

/// Where a marker at `at` places a creature with this body (its feet), in
/// the column of the marker: the gap holding the marker's height or, unless
/// the marker requires that, the nearest one; on its ground for a walker.
pub fn find_spot<C: Cells>(
    c: &C,
    m: &Marker,
    at: [f64; 3],
    body: &Body,
    facts: &sp::Facts,
    rng: &mut impl Rng,
) -> Result<[f64; 3], Fail> {
    let (x, z) = (at[0].floor() as i32, at[2].floor() as i32);
    let reach = m.vertical_reach();
    let lo = (at[1] - reach).floor() as i32;
    let hi = (at[1] + reach + body.min_span()).ceil() as i32;
    let mut gaps = Vec::new();
    let mut seen = 0;
    sp::sample_gaps(c, x, z, lo, hi, body.threshold(), rng, &mut seen, &mut gaps);
    sp::bound_gaps(c, x, z, body.min_span(), &mut gaps);
    let y = at[1];
    let mut pick = None;
    let mut nearest = f64::INFINITY;
    for (i, g) in gaps.iter().enumerate() {
        if y >= g.min_y && y < g.max_y {
            pick = Some(i);
            break;
        }
        if !m.fit_at_marker {
            let d = if g.max_y <= y {
                y - g.max_y
            } else {
                g.min_y - y
            };
            if d < nearest {
                nearest = d;
                pick = Some(i);
            }
        }
    }
    let gap = gaps.get(pick.ok_or(Fail::NoSpan)?).ok_or(Fail::NoSpan)?;
    let mode = mode(facts).ok_or(Fail::NoMode)?;
    let spot = sp::spot(c, x, z, gap);
    let feet = sp::place(c, x, z, &spot, body, facts, mode, true).ok_or(Fail::NoRoom)?;
    if mode == Mode::Walk || mode == Mode::Wade || mode == Mode::UnderwaterWalk {
        let d = feet - y;
        if d * d > m.max_drop * m.max_drop {
            return Err(Fail::TooHigh);
        }
    }
    Ok([x as f64 + 0.5, feet, z as f64 + 0.5])
}

/// A marker asset's lines in the start-up table (`M key json`) and the
/// suppressions' (`P key json`) read into a book.
pub fn parse_book(table: &str, flocks: &HashMap<String, FlockSize>) -> Book {
    let mut b = Book::default();
    for line in table.lines() {
        let mut it = line.splitn(3, ' ');
        match (it.next(), it.next(), it.next()) {
            (Some("M"), Some(k), Some(j)) => {
                if let Ok(v) = serde_json::from_str::<Value>(j) {
                    b.markers
                        .insert(k.to_lowercase(), Marker::parse(k, &v, flocks));
                }
            }
            (Some("P"), Some(k), Some(j)) => {
                if let Ok(v) = serde_json::from_str::<Value>(j) {
                    b.suppressions
                        .insert(k.to_lowercase(), Suppression::parse(&v));
                }
            }
            _ => {}
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration("P1D"), Some(86400.0));
        assert_eq!(duration("PT15M"), Some(900.0));
        assert_eq!(duration("PT1S"), Some(1.0));
        assert_eq!(
            duration("P2DT3H4M"),
            Some(2.0 * 86400.0 + 3.0 * 3600.0 + 240.0)
        );
        assert_eq!(duration("P10D"), Some(864000.0));
        assert_eq!(duration("1D"), None);
        assert_eq!(duration("P"), None);
    }

    #[test]
    fn marker_fields_and_defaults() {
        let mut flocks = HashMap::new();
        flocks.insert("group_tiny".to_owned(), FlockSize::Range(2, 3));
        let v: Value = serde_json::from_str(
            r#"{"NPCs":[{"Name":"Bear_Grizzly","Weight":100,"RealtimeRespawnTime":420,"Flock":"Group_Tiny"},
                {"Weight":50,"SpawnAfterGameTime":"P1D"}],
               "ExclusionRadius":20,"RealtimeRespawn":true,"MaxDropHeight":4,"DeactivationDistance":150}"#,
        )
        .unwrap();
        let m = Marker::parse("Bear", &v, &flocks);
        assert_eq!(m.exclusion, 20.0);
        assert!(m.realtime && !m.manual);
        assert_eq!(m.deactivation_time, 5.0);
        assert_eq!(m.vertical_reach(), 4.0);
        assert_eq!(m.choices[0].role.as_deref(), Some("Bear_Grizzly"));
        assert_eq!(m.choices[0].flock, Some(FlockSize::Range(2, 3)));
        assert_eq!(m.choices[1].role, None);
        assert_eq!(m.choices[1].game_time, Some(86400.0));
        let d = Marker::parse("D", &serde_json::json!({}), &flocks);
        assert_eq!((d.max_drop, d.deactivation_distance), (2.0, 40.0));
        assert!(d.validate_position && d.validate_below && !d.fit_at_marker);
    }
}
