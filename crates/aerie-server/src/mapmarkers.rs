//! World map markers (spec 39): what the map shows a player and the
//! updates that keep its client in step. Only the player's respawn points
//! are marked yet; the hub's side is `world::beds`.

use std::collections::BTreeMap;

use aerie_protocol::proto;

use crate::messages::Msg;
use crate::respawn::Point;

/// The picture a respawn point's marker shows.
pub const HOME_IMAGE: &str = "Home.png";
/// Seconds between the checks that also send small moves of a marker.
pub const SMALL_MOVES_EVERY: f32 = 10.0;

/// The markers of a player's respawn points, in its points' order: each
/// named after its point, its id the name followed by its place in the
/// list, at the bed's block.
pub fn respawn_markers(points: &[Point]) -> Vec<proto::MapMarker> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| proto::MapMarker {
            id: format!("{}{i}", p.name),
            name: Some(Msg::raw(&p.name).into_inner()),
            marker_image: HOME_IMAGE.to_owned(),
            transform: proto::Transform {
                position: Some(proto::Position {
                    x: p.block[0] as f64,
                    y: p.block[1] as f64,
                    z: p.block[2] as f64,
                }),
                orientation: Some(proto::Direction::default()),
            },
            context_menu_items: None,
            components: None,
            icon_size: proto::MapMarkerIconSize::DEFAULT,
            compass_image: None,
        })
        .collect()
}

/// What one player's map was sent: the markers by id, and the countdown
/// to the next check that sends small moves too.
#[derive(Debug, Default)]
pub struct Tracker {
    sent: BTreeMap<String, proto::MapMarker>,
    small_moves_in: f32,
}

impl Tracker {
    /// One check, `dt` seconds after the last, with the markers the map
    /// should show now: the update to send, if anything changed. A marker
    /// goes out when it is new or looks different; one that only moved
    /// goes out when it moved more than 5 blocks, or a little at all on a
    /// check that sends small moves (every `SMALL_MOVES_EVERY` seconds).
    /// Markers sent before and not shown now are removed.
    pub fn update(&mut self, dt: f32, now: Vec<proto::MapMarker>) -> Option<proto::UpdateWorldMap> {
        self.small_moves_in -= dt;
        let small = self.small_moves_in <= 0.0;
        let mut added = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for m in now {
            seen.insert(m.id.clone());
            if self
                .sent
                .get(&m.id)
                .is_none_or(|old| changed(old, &m, small))
            {
                self.sent.insert(m.id.clone(), m.clone());
                added.push(m);
            }
        }
        if small {
            self.small_moves_in = SMALL_MOVES_EVERY;
        }
        let removed: Vec<String> = self
            .sent
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in &removed {
            self.sent.remove(id);
        }
        if added.is_empty() && removed.is_empty() {
            return None;
        }
        Some(proto::UpdateWorldMap {
            chunks: None,
            added_markers: (!added.is_empty()).then_some(added),
            removed_markers: (!removed.is_empty()).then_some(removed),
        })
    }
}

/// Whether a marker must be sent again.
fn changed(old: &proto::MapMarker, new: &proto::MapMarker, small: bool) -> bool {
    if old.name != new.name
        || old.marker_image != new.marker_image
        || old.icon_size != new.icon_size
        || old.compass_image != new.compass_image
        || old.components != new.components
    {
        return true;
    }
    let yaw = |m: &proto::MapMarker| m.transform.orientation.as_ref().map_or(0.0, |d| d.yaw);
    let turned = (yaw(old) - yaw(new)).abs() as f64;
    if turned > 0.05 || (small && turned > 0.001) {
        return true;
    }
    let at = |m: &proto::MapMarker| {
        m.transform
            .position
            .as_ref()
            .map_or([0.0; 3], |p| [p.x, p.y, p.z])
    };
    let (a, b) = (at(old), at(new));
    let d2: f64 = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum();
    d2 > 25.0 || (small && d2 > 0.01)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(name: &str, x: i32) -> Point {
        Point::on([x, 64, -3], crate::collision::UNIT, name)
    }

    #[test]
    fn a_point_is_marked_at_its_bed() {
        let m = respawn_markers(&[point("Home", 10), point("Home", -700)]);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "Home0");
        assert_eq!(m[1].id, "Home1");
        assert_eq!(m[1].marker_image, "Home.png");
        assert_eq!(
            m[1].name.as_ref().unwrap().raw_text.as_deref(),
            Some("Home")
        );
        let p = m[1].transform.position.as_ref().unwrap();
        assert_eq!([p.x, p.y, p.z], [-700.0, 64.0, -3.0]);
        assert_eq!(
            m[1].transform.orientation,
            Some(proto::Direction::default())
        );
        assert_eq!(m[1].icon_size, proto::MapMarkerIconSize::DEFAULT);
        assert!(m[1].components.is_none() && m[1].compass_image.is_none());
    }

    #[test]
    fn markers_go_out_once_and_go_away() {
        let mut t = Tracker::default();
        let first = t.update(0.05, respawn_markers(&[point("A", 0)])).unwrap();
        assert_eq!(first.added_markers.unwrap().len(), 1);
        assert!(first.removed_markers.is_none());
        assert!(t.update(0.05, respawn_markers(&[point("A", 0)])).is_none());
        // A second point: only the new one goes out.
        let two = respawn_markers(&[point("A", 0), point("B", 900)]);
        let u = t.update(0.05, two).unwrap();
        let ids: Vec<String> = u.added_markers.unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["B1"]);
        // The first point goes: the second's id changes with its place.
        let u = t.update(0.05, respawn_markers(&[point("B", 900)])).unwrap();
        let ids: Vec<String> = u.added_markers.unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["B0"]);
        assert_eq!(u.removed_markers.unwrap(), ["A0", "B1"]);
        let u = t.update(0.05, Vec::new()).unwrap();
        assert!(u.added_markers.is_none());
        assert_eq!(u.removed_markers.unwrap(), ["B0"]);
        assert!(t.update(0.05, Vec::new()).is_none());
    }

    #[test]
    fn small_moves_wait_for_their_check() {
        let mut t = Tracker::default();
        t.update(0.05, respawn_markers(&[point("A", 0)]));
        // Two blocks away: not sent until the small-moves check.
        let moved = respawn_markers(&[point("A", 2)]);
        assert!(t.update(1.0, moved.clone()).is_none());
        assert!(t.update(8.0, moved.clone()).is_none());
        assert!(t.update(1.0, moved.clone()).is_some());
        // Ten blocks away: at once.
        assert!(t.update(0.05, respawn_markers(&[point("A", 12)])).is_some());
    }
}
