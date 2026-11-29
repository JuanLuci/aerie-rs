//! What other players are told about a player's movement (spec 31).
//!
//! The client reports its movement many times a second. The server does not
//! pass each report on: it keeps what the viewers were last told (the
//! transform and the movement states) and, once per tick, compares it with
//! where the player is now; only a difference is sent, so reports that
//! arrive within one tick, or that change nothing, cost nothing.

use aerie_protocol::proto;

/// What viewers were last told about one player.
#[derive(Clone, Debug)]
pub struct Sent {
    position: Option<proto::Position>,
    body: Option<proto::Direction>,
    look: Option<proto::Direction>,
    movement: proto::MovementStates,
}

/// Where a player is now, as the server knows it.
pub struct Now<'a> {
    pub position: Option<&'a proto::Position>,
    pub body: Option<&'a proto::Direction>,
    pub look: Option<&'a proto::Direction>,
    pub movement: &'a proto::MovementStates,
}

/// A reported value that is not what viewers have.
fn differs<T: PartialEq>(new: Option<&T>, old: &Option<T>) -> bool {
    new.is_some_and(|n| old.as_ref() != Some(n))
}

impl Sent {
    /// The state viewers got when the player's entity was shown to them.
    pub fn new(
        position: Option<proto::Position>,
        body: Option<proto::Direction>,
        look: Option<proto::Direction>,
        movement: proto::MovementStates,
    ) -> Self {
        Sent {
            position,
            body,
            look,
            movement,
        }
    }

    /// The component updates that bring viewers up to date, if any, and
    /// remembers that they were sent. A value that was never reported
    /// (`None`) is not a change. Values are compared exactly: a move of the
    /// smallest step counts.
    pub fn changes(&mut self, now: Now) -> Vec<proto::ComponentUpdate> {
        let mut parts = Vec::new();
        if differs(now.position, &self.position)
            || differs(now.body, &self.body)
            || differs(now.look, &self.look)
        {
            self.position = now.position.cloned().or(self.position.take());
            self.body = now.body.cloned().or(self.body.take());
            self.look = now.look.cloned().or(self.look.take());
            parts.push(proto::ComponentUpdate::TransformUpdate(Box::new(
                proto::TransformUpdate {
                    transform: proto::ModelTransform {
                        position: self.position.clone(),
                        body_orientation: self.body.clone(),
                        look_orientation: self.look.clone(),
                    },
                },
            )));
        }
        if *now.movement != self.movement {
            self.movement = now.movement.clone();
            parts.push(proto::ComponentUpdate::MovementStatesUpdate(Box::new(
                proto::MovementStatesUpdate {
                    movement_states: self.movement.clone(),
                },
            )));
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> proto::Position {
        proto::Position { x, y: 70.0, z: 0.0 }
    }

    fn look(yaw: f32) -> proto::Direction {
        proto::Direction {
            yaw,
            pitch: 0.0,
            roll: 0.0,
        }
    }

    fn now<'a>(
        p: &'a proto::Position,
        l: &'a proto::Direction,
        m: &'a proto::MovementStates,
    ) -> Now<'a> {
        Now {
            position: Some(p),
            body: Some(l),
            look: Some(l),
            movement: m,
        }
    }

    #[test]
    fn nothing_changed_sends_nothing() {
        let (p, l, m) = (at(1.0), look(0.5), proto::MovementStates::default());
        let mut s = Sent::new(Some(p.clone()), Some(l.clone()), Some(l.clone()), m.clone());
        assert!(s.changes(now(&p, &l, &m)).is_empty());
    }

    #[test]
    fn a_move_and_a_turn_are_one_transform() {
        let (p, l, m) = (at(1.0), look(0.5), proto::MovementStates::default());
        let mut s = Sent::new(Some(p), Some(l.clone()), Some(l), m.clone());
        let (p2, l2) = (at(1.5), look(0.7));
        let parts = s.changes(now(&p2, &l2, &m));
        assert_eq!(parts.len(), 1);
        let proto::ComponentUpdate::TransformUpdate(t) = &parts[0] else {
            panic!("not a transform");
        };
        assert_eq!(t.transform.position, Some(p2.clone()));
        assert_eq!(t.transform.look_orientation, Some(l2.clone()));
        // Told once: the same again is silent.
        assert!(s.changes(now(&p2, &l2, &m)).is_empty());
    }

    #[test]
    fn states_travel_after_the_transform_and_only_when_they_change() {
        let (p, l, m) = (at(1.0), look(0.5), proto::MovementStates::default());
        let mut s = Sent::new(Some(p.clone()), Some(l.clone()), Some(l.clone()), m);
        let m2 = proto::MovementStates {
            sprinting: true,
            ..Default::default()
        };
        let p2 = at(2.0);
        let parts = s.changes(now(&p2, &l, &m2));
        assert!(matches!(
            parts.as_slice(),
            [
                proto::ComponentUpdate::TransformUpdate(_),
                proto::ComponentUpdate::MovementStatesUpdate(_)
            ]
        ));
        let parts = s.changes(now(&p2, &l, &proto::MovementStates::default()));
        assert!(matches!(
            parts.as_slice(),
            [proto::ComponentUpdate::MovementStatesUpdate(_)]
        ));
    }

    #[test]
    fn an_unreported_value_is_not_a_change() {
        let (l, m) = (look(0.5), proto::MovementStates::default());
        let mut s = Sent::new(None, Some(l.clone()), Some(l), m.clone());
        let now = Now {
            position: None,
            body: None,
            look: None,
            movement: &m,
        };
        assert!(s.changes(now).is_empty());
    }
}
