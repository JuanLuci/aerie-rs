//! Sleeping in one's own bed (spec 39): the player lies down on the bed's
//! mount point, nods off, and once everyone in the world is ready the
//! night passes in a few real seconds and the clock jumps to the morning.
//! Getting up (moving, the dismount key, a teleport, death, the bed going)
//! wakes the player. A child of `world` so it can reach the hub's state;
//! the parts that need no world are `crate::sleep`.

use std::time::Instant;

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Outgoing, Packet, Pos, packet};
use crate::sleep::{self, Kind, Mount, NotMounted, Somnolence};

impl Hub {
    /// The sleep settings of the gameplay configuration in effect.
    fn sleep_rules(&self) -> sleep::Rules {
        self.gameplay.lock().unwrap().rules().sleep.clone()
    }

    /// Why nobody can sleep now, if nobody can.
    fn sleep_refusal(&self) -> Option<sleep::Refusal> {
        let rules = self.sleep_rules();
        let t = self.time.lock().unwrap();
        let (secs, nanos) = t.instant();
        rules.refusal(t.paused(), &crate::worldtime::Date::of(secs, nanos))
    }

    /// A player used its own bed: it gets on the bed's free mount point
    /// nearest the part it used and nods off (`hit`: the block it used,
    /// which may be another part of the bed than `at`).
    pub(super) fn sleep_in_bed(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        at: Pos,
        hit: Pos,
        to: &mut Vec<(i32, Packet)>,
    ) {
        let hit = [hit.0 as f64 + 0.5, hit.1 as f64 + 0.5, hit.2 as f64 + 0.5];
        match self.mount_block(g, ground, pid, at, hit) {
            Err(why) => {
                if let Ok(p) = why.msg().packet() {
                    to.push((pid, p));
                }
            }
            Ok(kind) => {
                if kind == Kind::Bed
                    && let Some(r) = self.sleep_refusal()
                {
                    // In bed all the same, but no sleep comes.
                    if let Ok(p) = r.msg().packet() {
                        to.push((pid, p));
                    }
                    if matches!(r, sleep::Refusal::NotNow { .. }) {
                        let fail = self.sleep_rules().fail;
                        if fail > 0
                            && let Ok(p) = super::sound_2d_packet(fail)
                        {
                            to.push((pid, p));
                        }
                    }
                }
                if let Some(e) = g.players.get_mut(&pid) {
                    e.somnolence = Somnolence::NoddingOff(Instant::now());
                }
            }
        }
    }

    /// Puts a player on a block's free mount point nearest `hit`: where it
    /// is and which way it faces change, and everyone who sees it is told.
    fn mount_block(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        at: Pos,
        hit: [f64; 3],
    ) -> Result<Kind, NotMounted> {
        if g.players.get(&pid).is_none_or(|e| e.mount.is_some()) {
            return Err(NotMounted::AlreadyMounted);
        }
        use crate::support::World;
        let (id, rot) = super::View {
            g,
            ground,
            hub_rules: &self.rules,
        }
        .block(at.0, at.1, at.2);
        let Some(mounts) = self.rules.block(id).and_then(|b| b.mounts.as_ref()) else {
            return Err(NotMounted::UnknownBlockMountType);
        };
        let block = [at.0, at.1, at.2];
        let points = mounts.rotated(rot);
        let taken: Vec<usize> = g
            .players
            .values()
            .filter_map(|e| e.mount.as_ref())
            .filter(|m| m.block == block)
            .map(|m| m.point)
            .collect();
        let Some(i) = sleep::pick(&points, block, hit, &taken) else {
            return Err(NotMounted::NoMountPointFound);
        };
        let position = sleep::world_position(&points[i], block);
        let facing = sleep::facing(&points[i], rot);
        let mount = Mount {
            block,
            block_id: id,
            kind: mounts.kind,
            point: i,
            position,
            facing,
            since: Instant::now(),
        };
        let update = mount.update();
        let Some(e) = g.players.get_mut(&pid) else {
            return Err(NotMounted::AlreadyMounted);
        };
        e.position = Some(proto::Position {
            x: position[0],
            y: position[1],
            z: position[2],
        });
        e.body = Some(proto::Direction {
            pitch: facing[0],
            yaw: facing[1],
            roll: facing[2],
        });
        e.mount = Some(mount);
        g.stat_updates.push((pid, super::Audience::All, update));
        Ok(mounts.kind)
    }

    /// A player gets off the block it is on (if any): everyone who sees it
    /// is told, its animation stops, and out of a bed it is awake.
    pub(super) fn dismount(&self, g: &mut Inner, pid: i32) {
        let Some(e) = g.players.get_mut(&pid) else {
            return;
        };
        let Some(m) = e.mount.take() else {
            return;
        };
        if m.kind == Kind::Bed {
            e.somnolence = Somnolence::Awake;
        }
        g.unmounted.push(pid);
        g.npc_anims.push(proto::PlayAnimation {
            entity_id: pid,
            item_animations_id: None,
            animation_id: None,
            slot: proto::AnimationSlot::MOVEMENT,
        });
    }

    /// `DismountNPC` from the client: off the block it is on.
    pub fn dismount_request(&self, id: i32) {
        let mut g = self.inner.lock().unwrap();
        self.dismount(&mut g, id);
    }

    /// Whether a player moving gets off its block: not in the first moments
    /// on it (the move is ignored then), after that it does. `None`: it is
    /// on no block.
    pub(super) fn mounted_move(&self, g: &mut Inner, pid: i32) -> Option<bool> {
        let since = g.players.get(&pid)?.mount.as_ref()?.since;
        if since.elapsed() < sleep::MOUNT_HOLD {
            return Some(false);
        }
        self.dismount(g, pid);
        Some(true)
    }

    /// A block changed: whoever was on it gets off.
    pub(super) fn mount_block_gone(&self, g: &mut Inner, at: Pos) {
        let block = [at.0, at.1, at.2];
        let on: Vec<i32> = g
            .players
            .iter()
            .filter(|(_, e)| e.mount.as_ref().is_some_and(|m| m.block == block))
            .map(|(i, _)| *i)
            .collect();
        for pid in on {
            self.dismount(g, pid);
        }
    }

    /// One tick of sleep: the world falls asleep once everyone is ready,
    /// a sleeping world's night passes and it wakes, and each player is
    /// sent its sleep state when that changed.
    pub(super) fn sleep_step(&self, g: &mut Inner, dt: f32, out: &mut Outgoing) {
        let rules = self.sleep_rules();
        self.slumber_step(g, dt, &rules, out);
        g.sleep_timers.0 += dt;
        if g.sleep_timers.0 >= sleep::START_EVERY {
            g.sleep_timers.0 = 0.0;
            self.fall_asleep(g, &rules, out);
        }
        g.sleep_timers.1 += dt;
        if g.sleep_timers.1 >= sleep::PACKET_EVERY {
            g.sleep_timers.1 = 0.0;
            self.send_sleep_states(g, out);
        }
    }

    /// Players in the world.
    fn sleep_players(g: &Inner) -> Vec<i32> {
        g.players
            .iter()
            .filter(|(_, e)| e.in_world)
            .map(|(i, _)| *i)
            .collect()
    }

    /// Everyone ready: the world sleeps until the wake-up hour, every
    /// player is asleep and hears the success sound.
    fn fall_asleep(&self, g: &mut Inner, rules: &sleep::Rules, out: &mut Outgoing) {
        let players = Self::sleep_players(g);
        if players.is_empty() || g.slumber.is_some() || self.sleep_refusal().is_some() {
            return;
        }
        let now = Instant::now();
        if !players
            .iter()
            .all(|p| g.players.get(p).is_some_and(|e| e.somnolence.ready(now)))
        {
            return;
        }
        let game_now = self.time.lock().unwrap().instant();
        let target = rules.wake_instant(game_now);
        g.slumber = Some(sleep::Slumber::new(game_now, target));
        for e in g.players.values_mut() {
            e.somnolence = Somnolence::Slumber(game_now);
        }
        if rules.success > 0
            && let Ok(p) = super::sound_2d_packet(rules.success)
        {
            for pid in players {
                out.to.push((pid, p.clone()));
            }
        }
    }

    /// The night passing: over once its real seconds ran out or someone
    /// woke; the clock jumps to where the night got to, the sleepers wake
    /// and get out of bed.
    fn slumber_step(&self, g: &mut Inner, dt: f32, _rules: &sleep::Rules, out: &mut Outgoing) {
        let Some(s) = g.slumber.as_mut() else {
            return;
        };
        s.progress = (s.progress + dt).min(s.irl);
        let morning = s.progress >= s.irl;
        let someone_awake = Self::sleep_players(g).iter().any(|p| {
            g.players
                .get(p)
                .is_some_and(|e| e.somnolence == Somnolence::Awake)
        });
        if !morning && !someone_awake {
            return;
        }
        let Some(s) = g.slumber.take() else {
            return;
        };
        self.time_jump(g, out, s.reached());
        let sleepers: Vec<i32> = g
            .players
            .iter()
            .filter(|(_, e)| matches!(e.somnolence, Somnolence::Slumber(_)))
            .map(|(i, _)| *i)
            .collect();
        for pid in sleepers {
            if let Some(e) = g.players.get_mut(&pid) {
                e.somnolence = Somnolence::Awake;
            }
            self.dismount(g, pid);
        }
    }

    /// Each player's sleep state, to it, when it changed since it was last
    /// sent.
    fn send_sleep_states(&self, g: &mut Inner, out: &mut Outgoing) {
        let players = Self::sleep_players(g);
        let now = Instant::now();
        let can_sleep = self.sleep_refusal().is_none();
        let everyone: Vec<(uuid::Uuid, bool)> = players
            .iter()
            .filter_map(|p| g.players.get(p))
            .map(|e| (e.uuid, e.somnolence.ready(now)))
            .collect();
        for pid in players {
            let Some(e) = g.players.get(&pid) else {
                continue;
            };
            let state = sleep::state(e.somnolence, now, can_sleep, g.slumber.as_ref(), || {
                sleep::multiplayer(&everyone)
            });
            let Some(e) = g.players.get_mut(&pid) else {
                continue;
            };
            if state == e.sleep_sent {
                continue;
            }
            if let Ok(p) = packet(super::id::UPDATE_SLEEP_STATE, &state) {
                out.to.push((pid, p));
            }
            e.sleep_sent = state;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{Block, Rules};

    const BED: i32 = 2;

    /// A hub with a bed block (two lying places along z) and a player who
    /// owns the bed at (10, 64, 10).
    fn hub() -> (Hub, i32, tokio::sync::mpsc::UnboundedReceiver<Packet>) {
        let mut bed = Block::default();
        bed.key = "Bed".into();
        bed.mounts = Some(
            sleep::Mounts::parse("Bed bed 0 0.1 -0.25 0 0 0.1 0.25 0")
                .unwrap()
                .1,
        );
        let mut list = vec![None; 3];
        list[BED as usize] = Some(bed);
        let hub = Hub::new(std::collections::HashMap::new()).with_rules(Rules::of_blocks(list));
        hub.set_ground(vec![0, 0, 0], None);
        hub.set_block(10, 64, 10, BED).unwrap();
        let (a, rx) = hub.join("Ana", uuid::Uuid::from_u128(1));
        let view = proto::EntityUpdate {
            network_id: a,
            removed: None,
            updates: Some(Vec::new()),
        };
        hub.enter_world(a, view).unwrap();
        {
            let mut g = hub.inner.lock().unwrap();
            g.beds.insert((10, 64, 10), uuid::Uuid::from_u128(1));
        }
        // Night.
        hub.time.lock().unwrap().set_day_time(22.0 / 24.0);
        (hub, a, rx)
    }

    fn use_bed(hub: &Hub, pid: i32, hit: Pos) -> Vec<(i32, Packet)> {
        let mut to = Vec::new();
        let ground = hub.ground.lock().unwrap();
        let mut g = hub.inner.lock().unwrap();
        hub.use_bed(&mut g, &ground, pid, (10, 64, 10), hit, &mut to);
        to
    }

    fn step(hub: &Hub, dt: f32) -> Outgoing {
        let mut out = Outgoing::default();
        let mut g = hub.inner.lock().unwrap();
        hub.sleep_step(&mut g, dt, &mut out);
        out
    }

    /// Lets the player's nodding off have started long enough ago.
    fn nodded_off(hub: &Hub, pid: i32) {
        let mut g = hub.inner.lock().unwrap();
        let e = g.players.get_mut(&pid).unwrap();
        let long = Instant::now() - std::time::Duration::from_secs(4);
        e.somnolence = Somnolence::NoddingOff(long);
        if let Some(m) = e.mount.as_mut() {
            m.since = long;
        }
    }

    fn sleep_states(out: &Outgoing) -> Vec<proto::UpdateSleepState> {
        use aerie_protocol::wire::Wire;
        out.to
            .iter()
            .filter(|(_, p)| p.0 == super::super::id::UPDATE_SLEEP_STATE)
            .map(|(_, p)| proto::UpdateSleepState::decode(&p.1, 0).unwrap().0)
            .collect()
    }

    #[test]
    fn the_owner_lies_down_on_its_bed() {
        let (hub, a, _rx) = hub();
        let to = use_bed(&hub, a, (10, 64, 11));
        assert!(to.is_empty(), "no message: {to:?}");
        let g = hub.inner.lock().unwrap();
        let e = g.players.get(&a).unwrap();
        let m = e.mount.as_ref().expect("on the bed");
        // The point towards the part it used.
        assert_eq!(m.point, 1);
        assert_eq!(m.position, [10.5, 64.6, 10.75]);
        assert_eq!(m.kind, Kind::Bed);
        assert!(matches!(e.somnolence, Somnolence::NoddingOff(_)));
        let p = e.position.as_ref().unwrap();
        assert_eq!([p.x, p.y, p.z], m.position);
        // Everyone who sees it, itself included, is told.
        assert!(g.stat_updates.iter().any(|(pid, _, c)| *pid == a
            && matches!(c, proto::ComponentUpdate::MountedUpdate(u)
                if u.block.as_ref().is_some_and(|b| b.r#type == proto::BlockMountType::BED
                    && b.block_type_id == BED))));
    }

    #[test]
    fn a_second_use_says_it_is_on_already() {
        let (hub, a, _rx) = hub();
        use_bed(&hub, a, (10, 64, 10));
        let to = use_bed(&hub, a, (10, 64, 10));
        // The `didNotMount` message, and nothing else.
        assert_eq!(to.len(), 1, "{to:?}");
        let want = NotMounted::AlreadyMounted.msg().packet().unwrap();
        assert_eq!(to[0].1, want);
    }

    #[test]
    fn everyone_asleep_skips_the_night() {
        let (hub, a, _rx) = hub();
        use_bed(&hub, a, (10, 64, 10));
        // Just in bed: not ready yet, nothing happens to the world.
        step(&hub, 0.3);
        assert!(hub.inner.lock().unwrap().slumber.is_none());
        nodded_off(&hub, a);
        let out = step(&hub, 0.3);
        let night = hub.inner.lock().unwrap().slumber.clone().expect("asleep");
        assert_eq!(night.irl, 3.0);
        assert!(matches!(
            hub.inner
                .lock()
                .unwrap()
                .players
                .get(&a)
                .unwrap()
                .somnolence,
            Somnolence::Slumber(_)
        ));
        // The sleeper's screen: black, with the clock.
        let states = sleep_states(&out);
        let last = states.last().expect("a sleep state");
        assert!(last.gray_fade && last.sleep_ui && last.clock.is_some());
        // Three real seconds later it is morning, and the sleeper is up.
        let mut out = Outgoing::default();
        for _ in 0..100 {
            out = step(&hub, 1.0 / 30.0);
            if hub.inner.lock().unwrap().slumber.is_none() {
                break;
            }
        }
        assert!(hub.inner.lock().unwrap().slumber.is_none());
        // 5:30, give or take the single precision the night is worked
        // out in.
        let (secs, nanos) = hub.time.lock().unwrap().instant();
        let into_day = secs.rem_euclid(86_400) as f64 + nanos as f64 / 1e9;
        assert!((into_day - 5.5 * 3600.0).abs() < 0.01, "{into_day}");
        let g = hub.inner.lock().unwrap();
        let e = g.players.get(&a).unwrap();
        assert_eq!(e.somnolence, Somnolence::Awake);
        assert!(e.mount.is_none());
        assert_eq!(g.unmounted, vec![a]);
        // The new time went out.
        assert!(
            out.to
                .iter()
                .any(|(_, p)| p.0 == crate::join::settings_id::UPDATE_TIME)
        );
    }

    #[test]
    fn moving_gets_the_sleeper_up() {
        let (hub, a, _rx) = hub();
        use_bed(&hub, a, (10, 64, 10));
        {
            let mut g = hub.inner.lock().unwrap();
            // At once: the move is ignored.
            assert_eq!(hub.mounted_move(&mut g, a), Some(false));
        }
        nodded_off(&hub, a);
        let mut g = hub.inner.lock().unwrap();
        assert_eq!(hub.mounted_move(&mut g, a), Some(true));
        let e = g.players.get(&a).unwrap();
        assert!(e.mount.is_none());
        assert_eq!(e.somnolence, Somnolence::Awake);
        assert_eq!(hub.mounted_move(&mut g, a), None);
        assert!(
            g.npc_anims
                .iter()
                .any(|x| x.entity_id == a && x.animation_id.is_none())
        );
    }

    #[test]
    fn no_sleep_by_day_when_the_hours_say_so() {
        let (hub, a, _rx) = hub();
        let t = crate::gather::Table::parse("SL * 5.5 19.5 5.5 0 7 0 0 30 1\n");
        hub.gameplay.lock().unwrap().set("Default", &t);
        hub.time.lock().unwrap().set_day_time(0.5);
        let to = use_bed(&hub, a, (10, 64, 10));
        // The message with the hours, and the fail sound.
        assert_eq!(to.len(), 2, "{to:?}");
        assert_eq!(to[1].1.0, super::super::id::PLAY_SOUND_2D);
        // In bed, but the screen shows no sleep and the world stays awake.
        nodded_off(&hub, a);
        let out = step(&hub, 0.3);
        assert!(hub.inner.lock().unwrap().slumber.is_none());
        assert!(sleep_states(&out).is_empty(), "nothing new to send");
    }

    #[test]
    fn a_broken_bed_gets_the_sleeper_up() {
        let (hub, a, _rx) = hub();
        use_bed(&hub, a, (10, 64, 10));
        hub.set_block(10, 64, 10, 0).unwrap();
        let g = hub.inner.lock().unwrap();
        assert!(g.players.get(&a).unwrap().mount.is_none());
    }
}
