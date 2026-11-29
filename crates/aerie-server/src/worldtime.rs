//! The world clock (spec 36): game time, how it advances, what is derived
//! from it (day progress, hour, moon phase, scaled day time) and how the
//! `/time` commands set it. Pure logic: `world/time.rs` connects it to the
//! hub, its players and the commands.
//!
//! Game time is an instant counted from 0001-01-01 00:00 UTC, kept as
//! seconds and nanoseconds. A game day is the 24 hours of a calendar day,
//! but it does not pass at a steady rate: the configured real-time lengths
//! of the day part and of the night part (seconds, by default 1728 and
//! 1152) decide how fast the clock runs in each part, so a game day lasts
//! their sum in real time.

/// Seconds in a game day.
pub const SECONDS_PER_DAY: i32 = 86_400;
const NANOS_PER_SECOND: i64 = 1_000_000_000;
const NANOS_PER_DAY: i64 = SECONDS_PER_DAY as i64 * NANOS_PER_SECOND;
/// Hours in a game day.
pub const HOURS_PER_DAY: i32 = 24;
/// Epoch seconds of 0001-01-01T00:00:00Z, where game time starts.
pub const ZERO_YEAR: i64 = -62_135_596_800;
/// The last game instant: epoch seconds, nanos (the clock wraps there).
const MAX_SECS: i64 = 31_553_789_759;
const MAX_NANOS: i64 = 99_999_999;
/// A fresh world starts at 05:30 of the first day.
pub const START_OF_WORLD: i64 = ZERO_YEAR + 5 * 3600 + 30 * 60;

/// The part of the day that is light: 0.6 of it, in single-precision
/// arithmetic (the night part is 0.39999998 of it, so the two seconds add
/// up to one second less than a day).
fn day_part() -> i32 {
    (SECONDS_PER_DAY as f32 * 0.6f32) as i32
}

fn night_part() -> i32 {
    (SECONDS_PER_DAY as f32 * 0.39999998f32) as i32
}

/// Seconds of the day at which the sun rises (half the night part).
fn sunrise() -> i32 {
    night_part() / 2
}

/// What clients are told about the clock besides the time itself
/// (`UpdateTimeSettings`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub day_seconds: i32,
    pub night_seconds: i32,
    pub moon_phases: i32,
    pub paused: bool,
}

/// One thing a tick of the clock asks the world to send everyone, in the
/// order they go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Send {
    /// New time settings.
    Settings(Settings),
    /// The game time (epoch seconds, nanos) as it was at that point of the
    /// tick.
    Time((i64, i64)),
}

/// The world clock.
#[derive(Debug)]
pub struct WorldTime {
    secs: i64,
    nanos: i64,
    /// The settings players were last sent (none before the first tick).
    sent: Option<Settings>,
    /// Time since the last periodic broadcast of the time.
    since_broadcast: f32,
    /// The factor the world's tick is scaled by (`/time dilation`).
    dilation: f32,
    /// The world's `timepaused` setting: the clock does not advance.
    paused: bool,
}

impl Default for WorldTime {
    fn default() -> Self {
        Self::at(START_OF_WORLD, 0)
    }
}

// The day and moon queries are for what reads the clock (creature
// spawning, M4); nothing calls them yet.
#[allow(dead_code)]
impl WorldTime {
    /// A clock at an instant (epoch seconds and nanoseconds).
    pub fn at(secs: i64, nanos: i64) -> Self {
        Self {
            secs,
            nanos,
            sent: None,
            since_broadcast: 0.0,
            dilation: 1.0,
            paused: false,
        }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// The settings clients are told, for the configured lengths.
    pub fn settings(&self, day_seconds: i32, night_seconds: i32, moon_phases: i32) -> Settings {
        Settings {
            day_seconds,
            night_seconds,
            moon_phases,
            paused: self.paused,
        }
    }

    /// The game time: epoch seconds and nanoseconds.
    pub fn instant(&self) -> (i64, i64) {
        (self.secs, self.nanos)
    }

    pub fn dilation(&self) -> f32 {
        self.dilation
    }

    pub fn set_dilation(&mut self, d: f32) {
        self.dilation = d;
    }

    fn second_of_day(&self) -> i32 {
        self.secs.rem_euclid(SECONDS_PER_DAY as i64) as i32
    }

    /// One tick of the clock. `dt` is the tick's duration, already scaled
    /// by the dilation. Settings that changed since they were last sent
    /// are sent first (and, when the pause changed, the time with them);
    /// then, unless paused, the clock advances; then every full second
    /// (of scaled time) the time is sent when not paused.
    pub fn tick(&mut self, dt: f32, lengths: (i32, i32, i32)) -> Vec<Send> {
        let now = self.settings(lengths.0, lengths.1, lengths.2);
        let mut sends = Vec::new();
        match self.sent {
            None => self.sent = Some(now),
            Some(old) if old != now => {
                self.sent = Some(now);
                sends.push(Send::Settings(now));
                if old.paused != now.paused {
                    sends.push(Send::Time(self.instant()));
                }
            }
            _ => {}
        }
        if !now.paused {
            self.advance(dt, now.day_seconds, now.night_seconds);
        }
        self.since_broadcast += dt;
        if self.since_broadcast >= 1.0 {
            self.since_broadcast = 0.0;
            if !now.paused {
                sends.push(Send::Time(self.instant()));
            }
        }
        sends
    }

    /// Moves the clock by `dt` seconds of real time: the day part runs
    /// `day_part / day_seconds` game seconds per real second, the night
    /// part `night_part / night_seconds`.
    fn advance(&mut self, dt: f32, day_seconds: i32, night_seconds: i32) {
        let sod = self.second_of_day();
        let total = (day_seconds + night_seconds) as f64;
        let day_rate = day_part() as f64 / day_seconds as f64;
        let night_rate = night_part() as f64 / night_seconds as f64;
        let day_start = sunrise();
        // Where in the real-time cycle (day part first) the clock is.
        let x0 = if sod >= day_start && sod < day_start + day_part() {
            (sod - day_start) as f64 / day_rate
        } else {
            day_seconds as f64
                + floor_mod(
                    (sod - day_start - day_part()) as f64,
                    SECONDS_PER_DAY as f64,
                ) / night_rate
        };
        let x1 = x0 + dt as f64;
        let whole = (x1 / total).floor() as i64 - (x0 / total).floor() as i64;
        let m0 = floor_mod(x0, total);
        let m1 = floor_mod(x1, total);
        let at = |m: f64| {
            if m <= day_seconds as f64 {
                day_rate * m
            } else {
                day_part() as f64 + night_rate * (m - day_seconds as f64)
            }
        };
        let advance = (whole * SECONDS_PER_DAY as i64) as f64 + (at(m1) - at(m0));
        self.plus_nanos((advance * 1.0e9) as i64);
        self.wrap();
    }

    fn plus_nanos(&mut self, n: i64) {
        let total = self.nanos + n;
        self.secs += total.div_euclid(NANOS_PER_SECOND);
        self.nanos = total.rem_euclid(NANOS_PER_SECOND);
    }

    /// The clock wraps from the last instant back to the first and the
    /// other way round.
    fn wrap(&mut self) {
        if self.secs < ZERO_YEAR {
            let back = ZERO_YEAR - self.secs;
            self.secs = MAX_SECS - back;
            self.nanos = MAX_NANOS;
        } else if (self.secs, self.nanos) > (MAX_SECS, MAX_NANOS) {
            self.secs = ZERO_YEAR + (self.secs - MAX_SECS);
            self.nanos = (self.nanos - MAX_NANOS).rem_euclid(NANOS_PER_SECOND);
        }
    }

    /// Sets the time of day to a fraction of the day (0 to 1): the same
    /// day if that is not in the past, else the next one. The fraction is
    /// scaled to nanoseconds in floating point and truncated.
    pub fn set_day_time(&mut self, fraction: f64) {
        let day_start = self.secs.div_euclid(SECONDS_PER_DAY as i64) * SECONDS_PER_DAY as i64;
        let into = (fraction * NANOS_PER_DAY as f64) as i64;
        let (mut secs, mut nanos) = (day_start, 0);
        secs += into.div_euclid(NANOS_PER_SECOND);
        nanos += into.rem_euclid(NANOS_PER_SECOND);
        if (secs, nanos) < (self.secs, self.nanos) {
            secs += SECONDS_PER_DAY as i64;
        }
        self.secs = secs;
        self.nanos = nanos;
    }

    /// The hour of the day (0 to 23).
    pub fn hour(&self) -> i32 {
        self.second_of_day() / 3600
    }

    /// How far into the day the clock is, from 0 to 1 (whole seconds).
    pub fn day_progress(&self) -> f32 {
        self.second_of_day() as f32 / SECONDS_PER_DAY as f32
    }

    /// Whether the time of day is within a range of day progress; a range
    /// whose start is after its end wraps over midnight.
    pub fn day_time_within(&self, min: f64, max: f64) -> bool {
        let p = self.day_progress() as f64;
        if min > max {
            (p >= min && p <= 1.0) || (p >= 0.0 && p <= max)
        } else {
            p >= min && p <= max
        }
    }

    /// The day progress with the day part and the night part given their
    /// real shares: 0 to 0.25 over the first half of the night, 0.25 to
    /// 0.75 over the day, 0.75 to 1 over the second half of the night.
    pub fn scaled_time(&self) -> f64 {
        let mut p = self.second_of_day() as f32;
        let day = 0.6f32 * SECONDS_PER_DAY as f32;
        let half_night = (SECONDS_PER_DAY as f32 - day) * 0.5;
        let lerp = |a: f32, b: f32, t: f32| a + t.clamp(0.0, 1.0) * (b - a);
        if p <= half_night {
            lerp(0.0, 0.25, p / half_night) as f64
        } else {
            p -= half_night;
            if p <= day {
                lerp(0.25, 0.75, p / day) as f64
            } else {
                p -= day;
                lerp(0.75, 1.0, p / half_night) as f64
            }
        }
    }

    /// Whether the scaled day time is within a range (see `day_time_within`).
    pub fn scaled_time_within(&self, min: f64, max: f64) -> bool {
        let s = self.scaled_time();
        if min > max {
            (s >= min && s <= 1.0) || (s >= 0.0 && s <= max)
        } else {
            s >= min && s <= max
        }
    }

    /// How much of the sky's light reaches the ground now, from 0 to 1:
    /// a sine of the time since the sun rose, raised by 0.2 and clamped
    /// (spawn rules scale the sky light by it).
    pub fn sunlight_factor(&self) -> f64 {
        let day = 0.6f32 * SECONDS_PER_DAY as f32;
        let half_night = (SECONDS_PER_DAY as f32 - day) * 0.5;
        let since_dawn = (self.second_of_day() as f32 - half_night) / SECONDS_PER_DAY as f32;
        let s = crate::trig::sin(std::f32::consts::TAU * since_dawn) as f64;
        (s + 0.2).clamp(0.0, 1.0)
    }

    /// The direction the sunlight travels, a unit vector: the sun circles
    /// at a speed that depends on the part of the day (half a turn over
    /// the day part, half over the night part), by day it shines down and
    /// across, and it is bent 35 % of the way towards straight down.
    pub fn sun_direction(&self) -> [f64; 3] {
        let hours = HOURS_PER_DAY as f32;
        let time = self.day_progress() * hours;
        let day = 0.6f32 * hours;
        let night = hours - day;
        let half_night = night * 0.5;
        let turn = std::f32::consts::TAU;
        let angle = if time < half_night {
            let inv = 1.0 / (night * 2.0);
            wrap_angle((time * inv - half_night * inv) * turn)
        } else if time > hours - half_night {
            let inv = 1.0 / (night * 2.0);
            wrap_angle((time * inv - (hours + half_night) * inv) * turn)
        } else {
            let half_day = day * 0.5;
            let inv = 1.0 / (day * 2.0);
            wrap_angle((time * inv - (hours * 0.5 - half_day) * inv) * turn)
        };
        let (c, s) = (
            crate::trig::cos(angle) as f64,
            crate::trig::sin(angle) as f64,
        );
        let (mut x, mut y, mut z) = (c, (s as f32 * 2.0) as f64, s);
        let len2 = x.mul_add(x, y.mul_add(y, z * z));
        let k = 1.0 / len2.sqrt();
        (x, y, z) = (x * k, y * k, z * k);
        if y + 0.2f32 as f64 > 0.0 {
            (x, y, z) = (-x, -y, -z);
        }
        let t = 0.35f32 as f64;
        [x + t * (0.0 - x), y + t * (-1.0 - y), z + t * (0.0 - z)]
    }

    /// The moon phase (0 up to `phases - 1`): one phase per day of the year,
    /// counted in a cycle; the morning half of a day still shows the
    /// previous day's phase.
    pub fn moon_phase(&self, phases: i32) -> i32 {
        let phases = phases.max(1);
        let week_day = (self.date().day_of_year - 1) % phases;
        if (self.hour() as f64 / HOURS_PER_DAY as f64) < 0.5 {
            if week_day == 0 {
                phases - 1
            } else {
                week_day - 1
            }
        } else {
            week_day
        }
    }

    /// The calendar date and time of day of the game time.
    pub fn date(&self) -> Date {
        Date::of(self.secs, self.nanos)
    }
}

fn floor_mod(x: f64, y: f64) -> f64 {
    x - (x / y).floor() * y
}

/// A game time as the calendar shows it (proleptic Gregorian, UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub day_of_year: i32,
    /// Monday is 1, Sunday 7.
    pub day_of_week: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub nanos: u32,
}

impl Date {
    pub fn of(secs: i64, nanos: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        // Civil date from the day count (days since 1970-01-01).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = yoe + era * 400 + i64::from(month <= 2);
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let before = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let day_of_year = before[month as usize - 1] + day as i32 + i32::from(leap && month > 2);
        // 1970-01-01 was a Thursday.
        let day_of_week = ((days + 3).rem_euclid(7) + 1) as u32;
        Self {
            year,
            month,
            day,
            day_of_year,
            day_of_week,
            hour: (sod / 3600) as u32,
            minute: (sod % 3600 / 60) as u32,
            second: (sod % 60) as u32,
            nanos: nanos as u32,
        }
    }

    /// The week of the month (weeks of seven days from the 1st).
    pub fn week_of_month(&self) -> i32 {
        (self.day as i32 - 1) / 7 + 1
    }

    /// The week of the year (weeks of seven days from January 1st).
    pub fn week_of_year(&self) -> i32 {
        (self.day_of_year - 1) / 7 + 1
    }

    /// The ISO-8601 text of the instant: seconds always shown, the
    /// fraction in groups of three digits only when there is one.
    pub fn iso(&self) -> String {
        let mut s = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        );
        if self.nanos > 0 {
            if self.nanos % 1_000_000 == 0 {
                s += &format!(".{:03}", self.nanos / 1_000_000);
            } else if self.nanos % 1000 == 0 {
                s += &format!(".{:06}", self.nanos / 1000);
            } else {
                s += &format!(".{:09}", self.nanos);
            }
        }
        s.push('Z');
        s
    }
}

/// A number with its ordinal suffix ("1st", "12th", "23rd").
pub fn ordinal(i: i32) -> String {
    let suffix = match i % 100 {
        11..=13 => "th",
        _ => ["th", "st", "nd", "rd", "th", "th", "th", "th", "th", "th"][(i % 10) as usize],
    };
    format!("{i}{suffix}")
}

/// A period of the day for `/time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Dawn,
    Midday,
    Dusk,
    Midnight,
}

impl Period {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "dawn" => Some(Self::Dawn),
            "midday" => Some(Self::Midday),
            "dusk" => Some(Self::Dusk),
            "midnight" => Some(Self::Midnight),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dawn => "dawn",
            Self::Midday => "midday",
            Self::Dusk => "dusk",
            Self::Midnight => "midnight",
        }
    }

    /// The hour of the day the period starts at (single precision, as the
    /// official clock computes it): dawn and dusk are half the night away
    /// from midday on either side.
    pub fn hour(self) -> f32 {
        let day = HOURS_PER_DAY as f32 * 0.6f32;
        let h = match self {
            Self::Dawn => (HOURS_PER_DAY as f32 - day) / 2.0,
            Self::Midday => HOURS_PER_DAY as f32 / 2.0,
            Self::Dusk => (HOURS_PER_DAY as f32 - day) / 2.0 + day,
            Self::Midnight => 0.0,
        };
        h.max(0.0)
    }
}

/// The fraction of the day an hour of the day (single precision) is.
pub fn hour_fraction(hour: f32) -> f64 {
    (hour / HOURS_PER_DAY as f32) as f64
}

/// The angle brought into -pi (excluded) to pi, in float arithmetic.
fn wrap_angle(angle: f32) -> f32 {
    let turn = std::f32::consts::TAU;
    let mut a = angle % turn;
    if a <= -std::f32::consts::PI {
        a += turn;
    } else if a > std::f32::consts::PI {
        a -= turn;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: (i32, i32, i32) = (1728, 1152, 5);

    #[test]
    fn a_fresh_world_starts_at_half_past_five() {
        let t = WorldTime::default();
        assert_eq!(t.date().iso(), "0001-01-01T05:30:00Z");
        assert_eq!(t.date().day_of_week, 1);
        assert_eq!(t.date().day_of_year, 1);
    }

    #[test]
    fn the_clock_runs_thirty_times_faster_in_the_day() {
        let mut t = WorldTime::at(ZERO_YEAR + 12 * 3600, 0);
        for _ in 0..30 {
            t.tick(1.0 / 30.0, S);
        }
        let (s, n) = t.instant();
        let gained = (s - (ZERO_YEAR + 12 * 3600)) as f64 + n as f64 / 1e9;
        assert!((gained - 30.0).abs() < 1e-4, "{gained}");
    }

    #[test]
    fn a_whole_cycle_of_real_time_is_one_game_day() {
        let mut t = WorldTime::at(ZERO_YEAR + 3600, 0);
        let mut sum = 0.0f64;
        let start = t.instant();
        // 2880 s of real time, in steps of a tenth of a second.
        for _ in 0..28_800 {
            t.tick(0.1, S);
            sum += 0.1;
        }
        let (s, n) = t.instant();
        let days = (s - start.0) as f64 + (n - start.1) as f64 / 1e9;
        assert!((sum - 2880.0).abs() < 1e-6);
        assert!((days - 86_400.0).abs() < 1.0, "{days}");
    }

    #[test]
    fn a_paused_clock_stays_and_stops_the_broadcast() {
        let mut t = WorldTime::at(ZERO_YEAR + 100, 7);
        t.tick(0.1, S);
        t.set_paused(true);
        let at = t.instant();
        let first = t.tick(0.1, S);
        let s = t.settings(S.0, S.1, S.2);
        // Pausing sends the settings, then the time as it stood.
        assert_eq!(first, vec![Send::Settings(s), Send::Time(at)]);
        assert_eq!(t.instant(), at);
        for _ in 0..40 {
            assert!(t.tick(0.1, S).is_empty());
        }
        t.set_paused(false);
        let resumed = t.tick(0.1, S);
        let s = t.settings(S.0, S.1, S.2);
        // The time sent when resuming is the one before the tick moved it.
        assert_eq!(resumed[..2], [Send::Settings(s), Send::Time(at)]);
        assert_ne!(t.instant(), at);
    }

    #[test]
    fn the_time_goes_out_every_full_second_of_ticks() {
        let mut t = WorldTime::default();
        let sent: Vec<bool> = (0..70).map(|_| !t.tick(1.0 / 30.0, S).is_empty()).collect();
        let n = sent.iter().filter(|b| **b).count();
        assert_eq!(n, 2);
        // Not at the very first tick.
        assert!(!sent[0]);
    }

    #[test]
    fn day_time_moves_to_the_next_day_when_it_is_in_the_past() {
        let mut t = WorldTime::at(ZERO_YEAR + 5 * 3600 + 30 * 60, 0);
        t.set_day_time(0.5);
        assert_eq!(t.date().iso(), "0001-01-01T12:00:00Z");
        t.set_day_time(0.25);
        assert_eq!(t.date().iso(), "0001-01-02T06:00:00Z");
        // Hours are single precision: 5 of 24 falls just short of 5:00.
        t.set_day_time(hour_fraction(5.0));
        assert_eq!(t.date().iso(), "0001-01-03T04:59:59.999570846Z");
    }

    #[test]
    fn periods_and_their_float_rounding() {
        let mut t = WorldTime::at(ZERO_YEAR + 12 * 3600, 0);
        t.set_day_time(hour_fraction(Period::Dawn.hour()));
        assert_eq!(t.date().iso(), "0001-01-02T04:47:59.998970031Z");
        t.set_day_time(hour_fraction(Period::Dusk.hour()));
        assert_eq!(t.date().iso(), "0001-01-02T19:12:00.001029968Z");
        t.set_day_time(hour_fraction(Period::Midday.hour()));
        assert_eq!(t.date().iso(), "0001-01-03T12:00:00Z");
    }

    #[test]
    fn calendar_and_ordinals() {
        let d = Date::of(ZERO_YEAR + 5 * 86_400 + 11 * 3600, 5);
        assert_eq!((d.day_of_week, d.day_of_year, d.week_of_year()), (6, 6, 1));
        assert_eq!(d.week_of_month(), 1);
        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(2), "2nd");
        assert_eq!(ordinal(3), "3rd");
        assert_eq!(ordinal(11), "11th");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(13), "13th");
        assert_eq!(ordinal(21), "21st");
        assert_eq!(ordinal(112), "112th");
        // Year 4 is a leap year: March 1st is its 61st day.
        let d = Date::of(ZERO_YEAR + 1155 * 86_400, 0);
        assert_eq!((d.year, d.month, d.day, d.day_of_year), (4, 3, 1, 61));
    }

    #[test]
    fn iso_text_groups_the_fraction_by_three() {
        assert_eq!(
            Date::of(ZERO_YEAR, 500_000_000).iso(),
            "0001-01-01T00:00:00.500Z"
        );
        assert_eq!(
            Date::of(ZERO_YEAR, 1_000).iso(),
            "0001-01-01T00:00:00.000001Z"
        );
        assert_eq!(
            Date::of(ZERO_YEAR, 1).iso(),
            "0001-01-01T00:00:00.000000001Z"
        );
    }

    #[test]
    fn the_moon_phase_follows_the_day_of_the_year() {
        // Day 6, morning: the phase of the day before (day 5 -> index 4).
        let t = WorldTime::at(ZERO_YEAR + 5 * 86_400 + 11 * 3600, 0);
        assert_eq!(t.moon_phase(5), 4);
        let t = WorldTime::at(ZERO_YEAR + 5 * 86_400 + 13 * 3600, 0);
        assert_eq!(t.moon_phase(5), 0);
        // Day 12 starting at midnight: index 1, morning shows 0.
        let t = WorldTime::at(ZERO_YEAR + 11 * 86_400 + 10, 0);
        assert_eq!(t.moon_phase(5), 0);
    }

    #[test]
    fn sunlight_follows_the_sun() {
        let at = |h: i64| WorldTime::at(ZERO_YEAR + h * 3600, 0).sunlight_factor();
        // Dark in the middle of the night, full at midday, and the dawn
        // hour (04:48) is where the sine starts to rise from 0.2.
        assert_eq!(at(0), 0.0);
        assert!((at(12) - 1.0).abs() < 1e-9);
        let dawn = WorldTime::at(ZERO_YEAR + 4 * 3600 + 48 * 60, 0).sunlight_factor();
        assert!((dawn - 0.2).abs() < 0.01, "{dawn}");
    }

    #[test]
    fn sun_direction_is_a_unit_vector_pointing_down_by_day() {
        for h in 0..24 {
            let d = WorldTime::at(ZERO_YEAR + h * 3600, 0).sun_direction();
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            // Bent towards straight down, so a little shorter than one.
            assert!(len > 0.6 && len <= 1.0 + 1e-9, "{h}: {len}");
        }
        let noon = WorldTime::at(ZERO_YEAR + 12 * 3600, 0).sun_direction();
        assert!(noon[1] < -0.9, "{noon:?}");
    }

    #[test]
    fn scaled_time_runs_in_three_stretches() {
        let at = |h: i64, m: i64| WorldTime::at(ZERO_YEAR + h * 3600 + m * 60, 0).scaled_time();
        assert_eq!(at(0, 0), 0.0);
        assert!((at(12, 0) - 0.5).abs() < 1e-6);
        assert!((at(4, 48) - 0.25).abs() < 1e-5);
        assert!(at(23, 59) > 0.99);
    }
}
