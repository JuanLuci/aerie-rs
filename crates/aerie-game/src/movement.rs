//! Sending the local player's movement (spec client-17).
//!
//! The network module's tick (60 per second, spec client-08) sends at most
//! one movement packet, and only when something changed since the last one
//! sent. Only the changed parts are filled; the velocity and the mount are
//! always there, the wished movement only when it is not zero. The
//! position always goes as an absolute position.
//!
//! The movement states are the client's own type (`S`), so this stays free
//! of the protocol.

/// What the tick reads of the local player (or of its mount, when riding).
#[derive(Debug, Clone, PartialEq)]
pub struct MovementSnapshot<S> {
    /// The feet.
    pub position: [f64; 3],
    /// Body orientation: yaw, pitch, roll.
    pub body: [f32; 3],
    /// Look (head) orientation: yaw, pitch, roll.
    pub look: [f32; 3],
    pub states: S,
    /// The entity ridden, or 0.
    pub mounted_to: i32,
    /// While mounted: the rider's own states.
    pub rider_states: Option<S>,
}

/// One movement packet: `None` fields are left out (null on the wire).
#[derive(Debug, Clone, PartialEq)]
pub struct MovementPacket<S> {
    pub absolute_position: Option<[f64; 3]>,
    pub body_orientation: Option<[f32; 3]>,
    pub look_orientation: Option<[f32; 3]>,
    pub movement_states: Option<S>,
    pub rider_movement_states: Option<S>,
    /// Always set: the entity ridden, or 0.
    pub mounted_to: i32,
    /// Only when the input asks to move.
    pub wish_movement: Option<[f64; 3]>,
    /// Always set.
    pub velocity: [f64; 3],
}

/// What was sent last, for the next comparison.
#[derive(Debug, Clone, PartialEq)]
struct Sent<S> {
    /// Kept as 32-bit floats, as the official client keeps it.
    position: [f32; 3],
    body: [f32; 3],
    look: [f32; 3],
    states: S,
    mounted: bool,
    rider_states: Option<S>,
}

/// The movement sender of the network module.
#[derive(Debug, Clone)]
pub struct MovementSender<S> {
    last: Option<Sent<S>>,
}

impl<S> Default for MovementSender<S> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<S: Clone + PartialEq> MovementSender<S> {
    /// Forgets what was sent: the next tick sends everything (a new
    /// session, or after a teleport the server placed the player with).
    pub fn reset(&mut self) {
        self.last = None;
    }

    /// One tick: the packet to send, if anything changed.
    pub fn tick(
        &mut self,
        now: &MovementSnapshot<S>,
        velocity: [f64; 3],
        wish: [f64; 3],
    ) -> Option<MovementPacket<S>> {
        let position = now.position.map(|v| v as f32);
        let mounted = now.mounted_to != 0;
        let last = self.last.as_ref();
        let position_changed = last.is_none_or(|l| l.position != position);
        let body_changed = last.is_none_or(|l| l.body != now.body);
        let look_changed = last.is_none_or(|l| l.look != now.look);
        let unmounted = last.is_some_and(|l| l.mounted && !mounted);
        let states_changed = last.is_none_or(|l| l.states != now.states) || unmounted;
        let just_mounted = mounted && last.is_none_or(|l| !l.mounted);
        let rider_changed =
            mounted && (just_mounted || last.is_none_or(|l| l.rider_states != now.rider_states));
        if !(position_changed || body_changed || look_changed || states_changed || rider_changed) {
            return None;
        }
        let moving = wish.iter().map(|v| v * v).sum::<f64>() > 0.0;
        let packet = MovementPacket {
            absolute_position: position_changed.then_some(now.position),
            body_orientation: body_changed.then_some(now.body),
            look_orientation: look_changed.then_some(now.look),
            movement_states: states_changed.then(|| now.states.clone()),
            rider_movement_states: rider_changed.then(|| now.rider_states.clone()).flatten(),
            mounted_to: now.mounted_to,
            wish_movement: moving.then_some(wish),
            velocity,
        };
        self.last = Some(Sent {
            position,
            body: now.body,
            look: now.look,
            states: now.states.clone(),
            mounted,
            rider_states: now.rider_states.clone(),
        });
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, yaw: f32, walking: bool) -> MovementSnapshot<bool> {
        MovementSnapshot {
            position: [x, 64.0, 0.0],
            body: [yaw, 0.0, 0.0],
            look: [yaw, 0.1, 0.0],
            states: walking,
            mounted_to: 0,
            rider_states: None,
        }
    }

    #[test]
    fn the_first_tick_sends_everything() {
        let mut s = MovementSender::default();
        let p = s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(p.absolute_position, Some([1.0, 64.0, 0.0]));
        assert!(p.body_orientation.is_some() && p.look_orientation.is_some());
        assert_eq!(p.movement_states, Some(false));
        assert_eq!(p.wish_movement, None);
        assert_eq!(p.mounted_to, 0);
    }

    #[test]
    fn nothing_changed_sends_nothing() {
        let mut s = MovementSender::default();
        s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]);
        assert_eq!(s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]), None);
        // A change below what a 32-bit float holds is no change.
        assert_eq!(
            s.tick(&at(1.0 + 1e-12, 0.0, false), [0.0; 3], [0.0; 3]),
            None
        );
    }

    #[test]
    fn only_the_changed_parts_are_filled() {
        let mut s = MovementSender::default();
        s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]);
        let p = s
            .tick(&at(1.5, 0.0, true), [5.0, 0.0, 0.0], [1.0, 0.0, 0.0])
            .unwrap();
        assert_eq!(p.absolute_position, Some([1.5, 64.0, 0.0]));
        assert_eq!(p.body_orientation, None);
        assert_eq!(p.look_orientation, None);
        assert_eq!(p.movement_states, Some(true));
        assert_eq!(p.velocity, [5.0, 0.0, 0.0]);
        assert_eq!(p.wish_movement, Some([1.0, 0.0, 0.0]));
        // Turning only: the look and body, nothing else.
        let p = s.tick(&at(1.5, 0.5, true), [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(p.absolute_position, None);
        assert_eq!(p.movement_states, None);
        assert_eq!(p.body_orientation, Some([0.5, 0.0, 0.0]));
        assert_eq!(p.look_orientation, Some([0.5, 0.1, 0.0]));
    }

    #[test]
    fn mounting_sends_the_rider_states_and_unmounting_the_states() {
        let mut s = MovementSender::default();
        s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]);
        let mut m = at(1.0, 0.0, false);
        m.mounted_to = 9;
        m.rider_states = Some(true);
        let p = s.tick(&m, [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(p.rider_movement_states, Some(true));
        assert_eq!(p.movement_states, None);
        assert_eq!(p.mounted_to, 9);
        let p = s.tick(&at(1.0, 0.0, false), [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(p.movement_states, Some(false));
        assert_eq!(p.rider_movement_states, None);
    }
}
