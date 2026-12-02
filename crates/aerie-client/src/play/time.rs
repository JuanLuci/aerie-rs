//! The time of day as the server keeps it (spec 36) and what it does to
//! the light (spec client-07): the server sends the game time once a
//! second and the day and night lengths; between packets the clock runs
//! on here at the same rates.

use aerie_protocol::proto;

/// Seconds in a game day.
const DAY: f64 = 86400.0;
/// The day part runs from 04:48 to 19:12 (0.6 of the day).
const SUNRISE: f64 = 4.8 * 3600.0;
const SUNSET: f64 = 19.2 * 3600.0;

#[derive(Clone, Debug)]
pub struct Clock {
    /// Seconds into the game day.
    pub secs: f64,
    /// Real seconds the day part and the night part last.
    pub day_len: f64,
    pub night_len: f64,
    pub paused: bool,
    /// The server has said what time it is.
    pub known: bool,
    /// Whole game days since the game's epoch.
    pub day: i64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            secs: 12.0 * 3600.0,
            day_len: 1728.0,
            night_len: 1152.0,
            paused: false,
            known: false,
            day: 0,
        }
    }
}

impl Clock {
    pub fn settings(&mut self, m: &proto::UpdateTimeSettings) {
        if m.daytime_duration_seconds > 0 {
            self.day_len = m.daytime_duration_seconds as f64;
        }
        if m.nighttime_duration_seconds > 0 {
            self.night_len = m.nighttime_duration_seconds as f64;
        }
        self.paused = m.time_paused;
    }

    pub fn time(&mut self, m: &proto::UpdateTime) {
        if let Some(t) = &m.game_time {
            self.secs = (t.seconds as f64 + t.nanos as f64 * 1e-9).rem_euclid(DAY);
            self.day = t.seconds.div_euclid(DAY as i64);
            self.known = true;
        }
    }

    pub fn is_day(&self) -> bool {
        (SUNRISE..SUNSET).contains(&self.secs)
    }

    /// Real time passes.
    pub fn tick(&mut self, dt: f64) {
        if self.paused {
            return;
        }
        let rate = if self.is_day() {
            (SUNSET - SUNRISE) / self.day_len.max(1.0)
        } else {
            (DAY - (SUNSET - SUNRISE)) / self.night_len.max(1.0)
        };
        self.secs = (self.secs + dt * rate).rem_euclid(DAY);
    }

    #[cfg(test)]
    pub fn hour(&self) -> f64 {
        self.secs / 3600.0
    }

    /// The sun's height: 1 at midday, 0 at sunrise and sunset, -1 at
    /// midnight (the day part and the night part each half a turn).
    pub fn sun_y(&self) -> f32 {
        let a = if self.is_day() {
            (self.secs - SUNRISE) / (SUNSET - SUNRISE) * std::f64::consts::PI
        } else {
            let after = (self.secs - SUNSET).rem_euclid(DAY);
            std::f64::consts::PI + after / (DAY - (SUNSET - SUNRISE)) * std::f64::consts::PI
        };
        a.sin() as f32
    }
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// The sun's light on the world (colour times intensity, linear) for a
/// sun at height `y`: white at day, warm low in the sky, a dim blue
/// moonlight at night.
pub fn sunlight(y: f32) -> [f32; 3] {
    let day = smooth(-0.15, 0.25, y);
    let warm = smooth(0.0, 0.45, y);
    let sun = mix([1.0, 0.78, 0.6], [1.0, 1.0, 1.0], warm);
    let night = [0.2, 0.23, 0.32];
    mix(night, sun, day)
}

/// The sky's colour (sRGB 0..1) for a sun at height `y`.
pub fn sky(y: f32) -> [f32; 3] {
    let day = [0.45, 0.65, 0.95];
    let dusk = [0.85, 0.55, 0.4];
    let night = [0.02, 0.03, 0.08];
    let lit = smooth(-0.2, 0.2, y);
    let low = 1.0 - smooth(0.0, 0.35, y.abs());
    mix(
        mix(night, day, lit),
        dusk,
        low * 0.6 * smooth(-0.25, 0.0, y),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: f64) -> Clock {
        Clock {
            secs: h * 3600.0,
            ..Default::default()
        }
    }

    #[test]
    fn the_sun_is_up_from_sunrise_to_sunset() {
        assert!((at(12.0).sun_y() - 1.0).abs() < 1e-3);
        assert!(at(4.8).sun_y().abs() < 1e-3);
        assert!(at(19.2).sun_y().abs() < 1e-3);
        assert!((at(0.0).sun_y() + 1.0).abs() < 1e-3);
        assert!(at(3.0).sun_y() < 0.0 && at(6.0).sun_y() > 0.0);
    }

    #[test]
    fn the_clock_runs_thirty_game_seconds_a_second() {
        let mut c = at(12.0);
        c.tick(1.0);
        assert!((c.secs - 12.0 * 3600.0 - 30.0).abs() < 0.1, "{}", c.secs);
        let mut c = at(1.0);
        c.tick(1.0);
        assert!((c.secs - 3600.0 - 30.0).abs() < 0.1, "{}", c.secs);
    }

    #[test]
    fn nights_are_dark_and_days_bright() {
        assert_eq!(sunlight(1.0), [1.0, 1.0, 1.0]);
        assert!(sunlight(-1.0)[0] < 0.3);
        assert!(sky(-1.0)[2] < 0.1 && sky(1.0)[2] > 0.9);
    }
}
