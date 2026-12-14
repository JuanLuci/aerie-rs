//! Sleeping in beds (spec 39): the parts that need no world. Where a
//! player lies on a block (its mount points, turned with the block), the
//! gameplay configuration's sleep settings (when sleeping is allowed, the
//! hour everyone wakes, the sounds), the player's sleep state, and the
//! world's slumber that skips the night. The hub (`world/sleep.rs`) runs
//! them.

use std::time::{Duration, Instant};

use aerie_protocol::proto;

use crate::messages::Msg;
use crate::worldtime::{Date, SECONDS_PER_DAY};

/// How long a player lies in bed before it counts as ready to sleep.
pub const NODDING_OFF: Duration = Duration::from_millis(3200);
/// How long a player lies in bed before its screen fades to gray.
pub const BEFORE_GRAY: Duration = Duration::from_millis(1200);
/// How long a block mount holds before moving gets the player off it.
pub const MOUNT_HOLD: Duration = Duration::from_millis(600);
/// How often the world looks whether everyone is ready to sleep.
pub const START_EVERY: f32 = 0.3;
/// How often each player is sent its sleep state (when it changed).
pub const PACKET_EVERY: f32 = 0.25;
/// The most awake players a sleeper is told the names of.
const MAX_SAMPLE: usize = 5;
/// The colour of the message that says when sleeping is allowed.
pub const HOURS_COLOR: &str = "#F2D729";

/// What a block's mount points are for: seats win over beds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Seat,
    Bed,
}

impl Kind {
    pub fn wire(self) -> proto::BlockMountType {
        match self {
            Kind::Seat => proto::BlockMountType::SEAT,
            Kind::Bed => proto::BlockMountType::BED,
        }
    }
}

/// One place on a block: its offset from the block's centre and the yaw
/// (degrees) the model sitting or lying there turns by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub offset: [f64; 3],
    pub yaw: f32,
}

/// A block's mount points (`Seats`, else `Beds`).
#[derive(Clone, Debug, PartialEq)]
pub struct Mounts {
    pub kind: Kind,
    pub points: Vec<Point>,
}

impl Mounts {
    /// A physics table line after `MP`: `key seat|bed x y z yaw ...`.
    pub fn parse(rest: &str) -> Option<(String, Mounts)> {
        let mut w = rest.split_whitespace();
        let key = w.next()?.to_owned();
        let kind = match w.next()? {
            "seat" => Kind::Seat,
            "bed" => Kind::Bed,
            _ => return None,
        };
        let nums: Vec<f64> = w.map(|n| n.parse().unwrap_or(0.0)).collect();
        let points = nums
            .chunks_exact(4)
            .map(|c| Point {
                offset: [c[0], c[1], c[2]],
                yaw: c[3] as f32,
            })
            .collect();
        Some((key, Mounts { kind, points }))
    }

    /// The points of a block placed with a rotation (index): their offsets
    /// turned with it; the yaw stays.
    pub fn rotated(&self, rot: i32) -> Vec<Point> {
        let (yaw, pitch, roll) = crate::support::rotation(rot);
        self.points
            .iter()
            .map(|p| Point {
                offset: rotate(p.offset, yaw, pitch, roll),
                yaw: p.yaw,
            })
            .collect()
    }
}

/// A vector turned by quarter turns: roll, then pitch, then yaw (as
/// `support::rotate_f`).
fn rotate(v: [f64; 3], yaw: i32, pitch: i32, roll: i32) -> [f64; 3] {
    let mut p = v;
    for _ in 0..roll.rem_euclid(4) {
        p = [-p[1], p[0], p[2]];
    }
    for _ in 0..pitch.rem_euclid(4) {
        p = [p[0], -p[2], p[1]];
    }
    for _ in 0..yaw.rem_euclid(4) {
        p = [p[2], p[1], -p[0]];
    }
    p
}

/// Where a point of a block is in the world: the block's centre plus the
/// offset.
pub fn world_position(p: &Point, block: [i32; 3]) -> [f64; 3] {
    [
        block[0] as f64 + 0.5 + p.offset[0],
        block[1] as f64 + 0.5 + p.offset[1],
        block[2] as f64 + 0.5 + p.offset[2],
    ]
}

/// Which way a player on a point faces (pitch, yaw, roll in radians): the
/// block's rotation, turned half round, plus the point's yaw.
pub fn facing(p: &Point, rot: i32) -> [f32; 3] {
    let (yaw, pitch, roll) = crate::support::rotation(rot);
    let rad = |q: i32| (f64::from(q * 90)).to_radians() as f32;
    let mut y = rad(yaw);
    y += std::f32::consts::PI;
    y += (p.yaw as f64).to_radians() as f32;
    [rad(pitch), y, rad(roll)]
}

/// The free point nearest to where the block was used (its index), or
/// none when every point is taken.
pub fn pick(points: &[Point], block: [i32; 3], hit: [f64; 3], taken: &[usize]) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, p) in points.iter().enumerate() {
        if taken.contains(&i) {
            continue;
        }
        let at = world_position(p, block);
        let d = (0..3).map(|k| (hit[k] - at[k]).powi(2)).sum::<f64>();
        if best.is_none_or(|(_, b)| d < b) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// Why a player could not get on a block (the official names, which the
/// message shows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotMounted {
    AlreadyMounted,
    UnknownBlockMountType,
    NoMountPointFound,
}

impl NotMounted {
    pub fn name(self) -> &'static str {
        match self {
            NotMounted::AlreadyMounted => "ALREADY_MOUNTED",
            NotMounted::UnknownBlockMountType => "UNKNOWN_BLOCKMOUNT_TYPE",
            NotMounted::NoMountPointFound => "NO_MOUNT_POINT_FOUND",
        }
    }

    /// The message the player gets.
    pub fn msg(self) -> Msg {
        Msg::key("server.interactions.didNotMount").text("state", self.name())
    }
}

/// A player on a block.
#[derive(Clone, Debug, PartialEq)]
pub struct Mount {
    pub block: [i32; 3],
    /// The block's id and rotation when the player got on.
    pub block_id: i32,
    pub kind: Kind,
    /// Which of the block's points it took.
    pub point: usize,
    pub position: [f64; 3],
    /// Pitch, yaw, roll.
    pub facing: [f32; 3],
    pub since: Instant,
}

impl Mount {
    /// What viewers are told of it.
    pub fn update(&self) -> proto::ComponentUpdate {
        proto::ComponentUpdate::MountedUpdate(Box::new(proto::MountedUpdate {
            mounted_to_entity: 0,
            attachment_offset: [0.0; 3],
            controller: proto::MountController::BLOCK_MOUNT,
            block: Some(proto::BlockMount {
                r#type: self.kind.wire(),
                position: self.position.map(|v| v as f32),
                orientation: self.facing,
                block_type_id: self.block_id,
            }),
        }))
    }
}

/// A player's sleep state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Somnolence {
    #[default]
    Awake,
    /// In bed since then (real time).
    NoddingOff(Instant),
    /// Asleep since that game time.
    Slumber((i64, i64)),
}

impl Somnolence {
    /// Ready for the world to sleep: in bed long enough, or asleep.
    pub fn ready(&self, now: Instant) -> bool {
        match self {
            Somnolence::Awake => false,
            Somnolence::NoddingOff(since) => now > *since + NODDING_OFF,
            Somnolence::Slumber(_) => true,
        }
    }
}

/// A gameplay configuration's sleep settings (`World.Sleep`).
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub wake_up_hour: f32,
    /// The hours (from, to) sleeping is allowed in; any when none.
    pub hours: Option<(f64, f64)>,
    pub success: i32,
    pub fail: i32,
    pub notification: i32,
    pub notification_loop: i32,
    pub notification_cooldown: i32,
    pub notification_loop_enabled: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            wake_up_hour: 5.5,
            hours: None,
            success: 0,
            fail: 0,
            notification: 0,
            notification_loop: 0,
            notification_cooldown: 30,
            notification_loop_enabled: true,
        }
    }
}

/// The hour of the day with its minutes and seconds, in single precision
/// (as the official server reckons it).
fn fractional_hour(d: &Date) -> f32 {
    d.hour as f32 + d.minute as f32 / 60.0 + d.second as f32 / 3600.0
}

impl Rules {
    /// The words of a gathering table `SL` line after the name.
    pub fn parse(w: &[&str]) -> Option<Self> {
        let [
            wake,
            from,
            to,
            success,
            fail,
            note,
            note_loop,
            cooldown,
            loop_on,
        ] = w[..]
        else {
            return None;
        };
        let hours = match (from.parse::<f64>(), to.parse::<f64>()) {
            (Ok(a), Ok(b)) => Some((a, b)),
            _ => None,
        };
        Some(Self {
            wake_up_hour: wake.parse().unwrap_or(5.5),
            hours,
            success: success.parse().unwrap_or(0),
            fail: fail.parse().unwrap_or(0),
            notification: note.parse().unwrap_or(0),
            notification_loop: note_loop.parse().unwrap_or(0),
            notification_cooldown: cooldown.parse().unwrap_or(30),
            notification_loop_enabled: loop_on == "1",
        })
    }

    /// Whether the time of day lets players sleep.
    pub fn within(&self, d: &Date) -> bool {
        let Some((min, max)) = self.hours else {
            return true;
        };
        let hour = fractional_hour(d) as f64;
        (hour - min + 24.0) % 24.0 <= (max - min + 24.0) % 24.0
    }

    /// The first hour sleeping is allowed, as the clock shows it (`HH:mm`).
    pub fn start_time(&self) -> Option<String> {
        let (from, _) = self.hours?;
        let hour = from as i32;
        let minute = ((from - hour as f64) * 60.0) as i32;
        Some(format!("{hour:02}:{minute:02}"))
    }

    /// Seconds of game time until sleeping is allowed.
    pub fn until_sleep(&self, d: &Date) -> i64 {
        let Some((from, _)) = self.hours else {
            return 0;
        };
        let hours = (from - fractional_hour(d) as f64 + 24.0) % 24.0;
        (hours * 3600.0) as i64
    }

    /// The game time everyone wakes at, sleeping from `now`: the wake-up
    /// hour (and its whole minutes) of the same day, else of the next.
    pub fn wake_instant(&self, now: (i64, i64)) -> (i64, i64) {
        let hours = self.wake_up_hour as i64;
        let minutes = ((self.wake_up_hour - hours as f32) * 60.0) as i64;
        let day = now.0.div_euclid(SECONDS_PER_DAY as i64) * SECONDS_PER_DAY as i64;
        let mut wake = day + hours * 3600 + minutes * 60;
        if now >= (wake, 0) {
            wake += SECONDS_PER_DAY as i64;
        }
        (wake, 0)
    }

    /// Why sleeping is not allowed now, if it is not.
    pub fn refusal(&self, paused: bool, d: &Date) -> Option<Refusal> {
        if paused {
            Some(Refusal::Paused)
        } else if !self.within(d) {
            Some(Refusal::NotNow {
                start: self.start_time().unwrap_or_default(),
                until: self.until_sleep(d),
            })
        } else {
            None
        }
    }
}

/// Why nobody can sleep now.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The world's clock does not run.
    Paused,
    /// Outside the allowed hours: when they start, and how many game
    /// seconds away that is.
    NotNow { start: String, until: i64 },
}

impl Refusal {
    /// What a player getting into bed is told.
    pub fn msg(&self) -> Msg {
        match self {
            Refusal::Paused => Msg::key("server.interactions.sleep.gameTimePaused"),
            Refusal::NotNow { start, until } => {
                Msg::key("server.interactions.sleep.sleepAtTheseHours")
                    .text("timeValue", start)
                    .msg("until", duration_msg(*until))
                    .color(HOURS_COLOR)
            }
        }
    }
}

/// A span of game time in hours and minutes.
pub fn duration_msg(seconds: i64) -> Msg {
    let total = seconds / 60;
    let (hours, minutes) = (total / 60, total % 60);
    if hours > 0 {
        Msg::key("server.interactions.sleep.durationHours")
            .long("hours", hours)
            .text("mins", &format!("{minutes:02}"))
    } else {
        Msg::key("server.interactions.sleep.durationMins")
            .long("hours", hours)
            .text("mins", &minutes.to_string())
    }
}

/// The world asleep: the night passes on the sleepers' clocks in a few
/// real seconds, then the game time jumps to where it got to.
#[derive(Clone, Debug, PartialEq)]
pub struct Slumber {
    pub start: (i64, i64),
    pub target: (i64, i64),
    /// Real seconds the night takes.
    pub irl: f32,
    pub progress: f32,
}

fn nanos_between(a: (i64, i64), b: (i64, i64)) -> i64 {
    (b.0 - a.0) * 1_000_000_000 + (b.1 - a.1)
}

impl Slumber {
    pub fn new(now: (i64, i64), target: (i64, i64)) -> Self {
        let hours = nanos_between(now, target) / 1_000_000 / 3_600_000;
        let irl = (3.0f64).max(hours as f64 / 6.0).ceil() as f32;
        Self {
            start: now,
            target,
            irl,
            progress: 0.0,
        }
    }

    /// The game time it got to.
    pub fn reached(&self) -> (i64, i64) {
        let progress = self.progress / self.irl;
        let total = nanos_between(self.start, self.target);
        let n = (total as f32 * progress) as i64 + self.start.1;
        (
            self.start.0 + n.div_euclid(1_000_000_000),
            n.rem_euclid(1_000_000_000),
        )
    }

    /// The clock the sleepers see.
    pub fn clock(&self) -> proto::SleepClock {
        let at = |t: (i64, i64)| proto::InstantData {
            seconds: t.0,
            nanos: t.1 as i32,
        };
        proto::SleepClock {
            start_gametime: Some(at(self.start)),
            target_gametime: Some(at(self.target)),
            progress: self.progress / self.irl,
            duration_seconds: self.irl,
        }
    }
}

/// The sleep state with no sleep on screen.
pub fn no_sleep_ui() -> proto::UpdateSleepState {
    proto::UpdateSleepState::default()
}

/// How many are ready to sleep and who is awake, for a world of more than
/// one player (`players`: each one's uuid and whether it is ready).
pub fn multiplayer(players: &[(uuid::Uuid, bool)]) -> Option<proto::SleepMultiplayer> {
    if players.len() <= 1 {
        return None;
    }
    let sleepers = players.iter().filter(|p| p.1).count();
    let awake: Vec<uuid::Uuid> = players.iter().filter(|p| !p.1).map(|p| p.0).collect();
    let count = awake.len();
    Some(proto::SleepMultiplayer {
        sleepers_count: sleepers as i32,
        awake_count: count as i32,
        awake_sample: Some(if count > MAX_SAMPLE {
            Vec::new()
        } else {
            awake
        }),
    })
}

/// What a player's screen shows of sleep.
pub fn state(
    s: Somnolence,
    now: Instant,
    can_sleep: bool,
    slumber: Option<&Slumber>,
    others: impl FnOnce() -> Option<proto::SleepMultiplayer>,
) -> proto::UpdateSleepState {
    let clock = slumber.map(Slumber::clock);
    match s {
        Somnolence::Awake => no_sleep_ui(),
        Somnolence::NoddingOff(since) => {
            if !can_sleep {
                return no_sleep_ui();
            }
            proto::UpdateSleepState {
                gray_fade: now.saturating_duration_since(since) > BEFORE_GRAY,
                sleep_ui: false,
                clock,
                multiplayer: if s.ready(now) { others() } else { None },
            }
        }
        Somnolence::Slumber(_) => proto::UpdateSleepState {
            gray_fade: true,
            sleep_ui: true,
            clock,
            multiplayer: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed() -> Mounts {
        Mounts::parse("Bed bed 0 0.1 -0.5 0 0 0.1 0.5 0").unwrap().1
    }

    #[test]
    fn mount_lines_parse() {
        let (key, m) = Mounts::parse("Furniture_Bed bed 0.25 0.5 -0.5 90").unwrap();
        assert_eq!(key, "Furniture_Bed");
        assert_eq!(m.kind, Kind::Bed);
        assert_eq!(
            m.points,
            vec![Point {
                offset: [0.25, 0.5, -0.5],
                yaw: 90.0
            }]
        );
        let (_, seat) = Mounts::parse("Chair seat").unwrap();
        assert_eq!(seat.kind, Kind::Seat);
        assert!(seat.points.is_empty());
        assert!(Mounts::parse("Chair sofa 0 0 0 0").is_none());
    }

    #[test]
    fn points_turn_with_the_block() {
        let m = bed();
        assert_eq!(m.rotated(0), m.points);
        // A quarter turn of yaw: (x, y, z) → (z, y, -x).
        let r = m.rotated(1);
        assert_eq!(r[0].offset, [-0.5, 0.1, -0.0]);
        assert_eq!(r[1].offset, [0.5, 0.1, -0.0]);
        assert_eq!(r[0].yaw, 0.0);
    }

    #[test]
    fn the_nearest_free_point_is_taken() {
        let pts = bed().points;
        let block = [10, 64, 10];
        // Hit at the part of the bed towards +z.
        assert_eq!(pick(&pts, block, [10.5, 64.5, 11.5], &[]), Some(1));
        assert_eq!(pick(&pts, block, [10.5, 64.5, 9.5], &[]), Some(0));
        assert_eq!(pick(&pts, block, [10.5, 64.5, 9.5], &[0]), Some(1));
        assert_eq!(pick(&pts, block, [10.5, 64.5, 9.5], &[0, 1]), None);
        assert_eq!(world_position(&pts[0], block), [10.5, 64.6, 10.0]);
    }

    #[test]
    fn a_sleeper_faces_away_from_the_block() {
        let p = Point {
            offset: [0.0; 3],
            yaw: 90.0,
        };
        let f = facing(&p, 0);
        assert_eq!(f[0], 0.0);
        assert!((f[1] - (std::f32::consts::PI + std::f32::consts::FRAC_PI_2)).abs() < 1e-6);
        let f = facing(&p, 1);
        assert!((f[1] - 2.0 * std::f32::consts::PI).abs() < 1e-5);
    }

    fn at(hour: i64, minute: i64) -> (i64, i64) {
        (crate::worldtime::ZERO_YEAR + hour * 3600 + minute * 60, 0)
    }

    #[test]
    fn the_night_ends_at_the_wake_up_hour() {
        let r = Rules::default();
        // From late evening: the next morning at 5:30.
        let now = at(22, 0);
        assert_eq!(r.wake_instant(now), (now.0 + 7 * 3600 + 30 * 60, 0));
        // From early morning: the same morning.
        assert_eq!(r.wake_instant(at(2, 0)), at(5, 30));
        // At or after the hour: the next day.
        assert_eq!(r.wake_instant(at(5, 30)), (at(5, 30).0 + 86_400, 0));
        let r = Rules {
            wake_up_hour: 6.75,
            ..Rules::default()
        };
        assert_eq!(r.wake_instant(at(1, 0)), at(6, 45));
    }

    #[test]
    fn a_night_takes_a_few_real_seconds() {
        // Under eighteen hours: three seconds.
        assert_eq!(Slumber::new(at(22, 0), at(29, 30)).irl, 3.0);
        // Twenty hours: ceil(20 / 6) = 4.
        assert_eq!(Slumber::new(at(6, 0), at(26, 0)).irl, 4.0);
        let mut s = Slumber::new(at(0, 0), at(6, 0));
        // In single precision, as the official server works it out.
        let near = |a: (i64, i64), b: (i64, i64)| nanos_between(a, b).abs() < 10_000_000;
        s.progress = 1.5;
        assert!(near(s.reached(), at(3, 0)), "{:?}", s.reached());
        s.progress = 3.0;
        assert!(near(s.reached(), at(6, 0)), "{:?}", s.reached());
        let c = s.clock();
        assert_eq!(c.progress, 1.0);
        assert_eq!(c.duration_seconds, 3.0);
        assert_eq!(c.start_gametime.unwrap().seconds, at(0, 0).0);
    }

    #[test]
    fn sleeping_hours_wrap_round_midnight() {
        let r = Rules {
            hours: Some((19.5, 5.5)),
            ..Rules::default()
        };
        let date = |h: i64, m: i64| {
            let t = at(h, m);
            Date::of(t.0, t.1)
        };
        assert!(r.within(&date(22, 0)));
        assert!(r.within(&date(3, 0)));
        assert!(r.within(&date(19, 30)));
        assert!(!r.within(&date(12, 0)));
        assert_eq!(r.start_time().as_deref(), Some("19:30"));
        assert_eq!(r.until_sleep(&date(12, 0)), 7 * 3600 + 30 * 60);
        assert!(Rules::default().within(&date(12, 0)));
        assert_eq!(Rules::default().refusal(false, &date(12, 0)), None);
        assert_eq!(
            Rules::default().refusal(true, &date(22, 0)),
            Some(Refusal::Paused)
        );
        assert_eq!(
            r.refusal(false, &date(19, 0)),
            Some(Refusal::NotNow {
                start: "19:30".into(),
                until: 1800
            })
        );
    }

    #[test]
    fn durations_read_as_hours_and_minutes() {
        let m = duration_msg(7 * 3600 + 5 * 60).into_inner();
        assert_eq!(
            m.message_id.as_deref(),
            Some("server.interactions.sleep.durationHours")
        );
        let m = duration_msg(25 * 60).into_inner();
        assert_eq!(
            m.message_id.as_deref(),
            Some("server.interactions.sleep.durationMins")
        );
    }

    #[test]
    fn sleep_lines_parse() {
        let r = Rules::parse(&["6", "19.5", "5.5", "3", "4", "5", "6", "20", "0"]).unwrap();
        assert_eq!(r.wake_up_hour, 6.0);
        assert_eq!(r.hours, Some((19.5, 5.5)));
        assert_eq!((r.success, r.fail), (3, 4));
        assert_eq!(r.notification_cooldown, 20);
        assert!(!r.notification_loop_enabled);
        let r = Rules::parse(&["5.5", "-", "-", "0", "0", "0", "0", "30", "1"]).unwrap();
        assert_eq!(r, Rules::default());
    }

    #[test]
    fn what_the_screen_shows() {
        let now = Instant::now();
        let none = || None;
        assert_eq!(
            state(Somnolence::Awake, now, true, None, none),
            no_sleep_ui()
        );
        let just = Somnolence::NoddingOff(now);
        let s = state(just, now, true, None, none);
        assert!(!s.gray_fade && !s.sleep_ui);
        let long = Somnolence::NoddingOff(now - Duration::from_secs(2));
        assert!(state(long, now, true, None, none).gray_fade);
        assert_eq!(state(long, now, false, None, none), no_sleep_ui());
        // Ready: the others' counts.
        let ready = Somnolence::NoddingOff(now - Duration::from_secs(4));
        let a = uuid::Uuid::from_u128(1);
        let b = uuid::Uuid::from_u128(2);
        let s = state(ready, now, true, None, || {
            multiplayer(&[(a, true), (b, false)])
        });
        let m = s.multiplayer.unwrap();
        assert_eq!((m.sleepers_count, m.awake_count), (1, 1));
        assert_eq!(m.awake_sample, Some(vec![b]));
        let slumber = Slumber::new(at(22, 0), at(29, 30));
        let s = state(
            Somnolence::Slumber(at(22, 0)),
            now,
            true,
            Some(&slumber),
            none,
        );
        assert!(s.gray_fade && s.sleep_ui);
        assert!(s.clock.is_some());
        assert_eq!(multiplayer(&[(a, true)]), None);
    }
}
