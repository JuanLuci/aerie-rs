//! Weather (spec 36, "Weather"): each environment's weather is drawn once
//! per game hour from that hour's weighted forecast, and each player is
//! told (`UpdateWeather`) the weather of the environment it stands in when
//! that changes. Pure logic: `world/weather.rs` connects it to the hub.
//!
//! The draw is the official one, so a world with the same seed at the same
//! game instant draws the same weathers: a generator seeded from a mix of
//! the world seed, the Java string hash of the environment's seed key and
//! the Java hash of the game date and time (to the nanosecond, as it is at
//! the tick the hour changed), then one double from it against the
//! cumulated weights.

use std::collections::HashMap;

use crate::worldtime::Date;

/// The cache table's name (aerie-assets `weather_forecasts`).
pub const TABLE: &str = "weather_forecasts";

/// The transition of the first weather a player is sent in a world, and of
/// every later change, in seconds.
pub const JOIN_TRANSITION: f32 = 0.5;
pub const CHANGE_TRANSITION: f32 = 10.0;

/// Players are looked at once a second (of world time).
const PLAYER_PERIOD: f32 = 1.0;

/// No weather drawn for an environment (sent as 0).
pub const NONE: i32 = i32::MIN;

// --- Java hashes -----------------------------------------------------------

/// `String.hashCode`: 31 × h + c over the UTF-16 code units, wrapping.
pub fn string_hash(s: &str) -> i32 {
    s.encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)))
}

/// `LocalDateTime.hashCode` of a game date and time: the date's hash
/// (year, month and day packed) xor the time's (the nanosecond of the day,
/// folded to 32 bits).
pub fn date_time_hash(d: &Date) -> i32 {
    let year = d.year as i32;
    let date = (year & 0xFFFF_F800u32 as i32)
        ^ ((year << 11)
            .wrapping_add((d.month as i32) << 6)
            .wrapping_add(d.day as i32));
    let nanos_of_day = (i64::from(d.hour) * 3600 + i64::from(d.minute) * 60 + i64::from(d.second))
        * 1_000_000_000
        + i64::from(d.nanos);
    let time = (nanos_of_day ^ ((nanos_of_day as u64) >> 32) as i64) as i32;
    date ^ time
}

const M1: i64 = -4_658_895_280_553_007_687;
const M2: i64 = -7_723_592_293_110_705_685;

/// Unsigned right shift of a 64-bit value.
fn ushr(v: i64, n: u32) -> i64 {
    ((v as u64) >> n) as i64
}

/// The official one-value hash mix (shift, xor, multiply twice).
pub fn mix(v: i64) -> i64 {
    let v = (ushr(v, 30) ^ v).wrapping_mul(M1);
    let v = (ushr(v, 27) ^ v).wrapping_mul(M2);
    ushr(v, 31) ^ v
}

/// The official three-value hash: each value mixed and folded into the
/// first.
pub fn mix3(a: i64, b: i64, c: i64) -> i64 {
    let a = (ushr(mix(a), 30) ^ a).wrapping_mul(M1);
    let a = (ushr(mix(b), 27) ^ a).wrapping_mul(M2);
    ushr(mix(c), 31) ^ a
}

/// The official fast generator: `java.util.Random`'s 48-bit congruential
/// generator without the locking, so its doubles are `Random`'s.
pub struct JavaRandom {
    seed: i64,
}

const MULTIPLIER: i64 = 0x5_DEEC_E66D;
const ADDEND: i64 = 0xB;
const MASK: i64 = (1 << 48) - 1;

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ MULTIPLIER) & MASK,
        }
    }

    /// The next `bits` random bits.
    pub fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    /// An int in [0, bound), as `Random.nextInt(bound)` draws it.
    pub fn next_int(&mut self, bound: i32) -> i32 {
        let m = bound - 1;
        let mut r = self.next(31);
        if bound & m == 0 {
            return ((i64::from(bound) * i64::from(r)) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }

    /// A double in [0, 1): 26 bits then 27 bits, over 2^53.
    pub fn next_double(&mut self) -> f64 {
        let hi = i64::from(self.next(26)) << 27;
        let lo = i64::from(self.next(27));
        (hi + lo) as f64 * (1.0 / (1u64 << 53) as f64)
    }
}

// --- Forecasts -------------------------------------------------------------

/// One hour's forecast: weathers (registry index) with their weights, in
/// file order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Forecast {
    pub entries: Vec<(i32, f64)>,
}

impl Forecast {
    /// The weather a draw picks: with one entry (or none) that entry
    /// without drawing; else a double, capped just under 1, scaled by the
    /// weights' sum, and the first entry at which the weights taken off
    /// bring it down to (almost) nothing.
    pub fn pick(&self, rng: &mut JavaRandom) -> Option<i32> {
        if self.entries.len() <= 1 {
            return self.entries.first().map(|e| e.0);
        }
        let sum: f64 = self.entries.iter().map(|e| e.1).sum();
        let mut left = rng.next_double().min(0.99999) * sum;
        for &(w, weight) in &self.entries {
            left -= weight;
            if left <= 9.99999999995449E-6 {
                return Some(w);
            }
        }
        None
    }
}

/// An environment's forecasts.
#[derive(Clone, Debug, Default)]
pub struct EnvForecast {
    /// The registry index of the environment.
    pub index: i32,
    /// The Java hash of its seed key.
    pub seed_hash: i32,
    /// By hour of the day (none: the `Unknown` weather).
    pub hours: HashMap<i32, Forecast>,
}

/// Every environment's forecasts (the `weather_forecasts` table).
#[derive(Clone, Debug, Default)]
pub struct Book {
    pub envs: Vec<EnvForecast>,
    /// The `Unknown` weather's index.
    pub unknown: i32,
    /// Every weather's key by index.
    pub names: Vec<(i32, String)>,
}

impl Book {
    pub fn parse(table: &str) -> Self {
        let mut b = Book::default();
        for line in table.lines() {
            if let Some(rest) = line.strip_prefix("U ") {
                b.unknown = rest.trim().parse().unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("W ") {
                let (i, key) = rest.split_once(' ').unwrap_or((rest, ""));
                if let Ok(i) = i.parse() {
                    b.names.push((i, key.to_owned()));
                }
            } else if let Some(rest) = line.strip_prefix("E ") {
                let (i, key) = rest.split_once(' ').unwrap_or((rest, ""));
                let Ok(index) = i.parse() else { continue };
                b.envs.push(EnvForecast {
                    index,
                    seed_hash: string_hash(key),
                    hours: HashMap::new(),
                });
            } else if let Some(rest) = line.strip_prefix("H ") {
                let mut words = rest.split(' ');
                let Some(Ok(hour)) = words.next().map(str::parse::<i32>) else {
                    continue;
                };
                let entries = words
                    .filter_map(|w| {
                        let (a, b) = w.split_once(':')?;
                        Some((a.parse().ok()?, b.parse().ok()?))
                    })
                    .collect();
                if let Some(e) = b.envs.last_mut() {
                    e.hours.insert(hour, Forecast { entries });
                }
            }
        }
        b
    }

    /// The index of the weather named `key` (any case).
    pub fn index_of(&self, key: &str) -> Option<i32> {
        self.names
            .iter()
            .find(|(_, k)| k.eq_ignore_ascii_case(key))
            .map(|(i, _)| *i)
    }

    /// The key of weather `index`.
    pub fn name_of(&self, index: i32) -> Option<&str> {
        self.names
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, k)| k.as_str())
    }

    /// Draws every environment's weather for an hour: environment index →
    /// weather index. An hour whose forecast is empty draws nothing.
    pub fn draw(&self, world_seed: i64, hour: i32, at: &Date) -> HashMap<i32, i32> {
        let time = i64::from(date_time_hash(at));
        let default = Forecast {
            entries: vec![(self.unknown, 1.0)],
        };
        let mut out = HashMap::new();
        for e in &self.envs {
            let f = e.hours.get(&hour).unwrap_or(&default);
            let mut rng = JavaRandom::new(mix3(world_seed, i64::from(e.seed_hash), time));
            if let Some(w) = f.pick(&mut rng) {
                out.insert(e.index, w);
            }
        }
        out
    }
}

// --- Section environments ----------------------------------------------------

fn varint(b: &[u8], p: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    for shift in (0..35).step_by(7) {
        let x = *b.get(*p)?;
        *p += 1;
        v |= u32::from(x & 127) << shift;
        if x & 128 == 0 {
            return Some(v);
        }
    }
    None
}

/// The environment of a cell (x, y, z within its section, 0 to 31) from
/// the section's environment data (`SetChunkEnvironments.environments`,
/// `chunk::environments_data`).
pub fn env_in_section(data: &[u8], x: usize, y: usize, z: usize) -> Option<i32> {
    let mut p = 1;
    if *data.first()? == 0 {
        return varint(data, &mut p).map(|v| v as i32);
    }
    let want = z * 32 + x;
    for col in 0..1024 {
        let n = *data.get(p)? as usize + 1;
        let tops = data.get(p + 1..p + n)?;
        p += n;
        let run = tops.iter().take_while(|&&t| (t as usize) < y).count();
        for i in 0..n {
            let id = varint(data, &mut p)?;
            if col == want && i == run {
                return Some(id as i32);
            }
        }
    }
    None
}

// --- State -------------------------------------------------------------------

/// What one player was last sent and where it was last looked at.
#[derive(Clone, Debug)]
pub struct Tracker {
    /// The weather last sent (0 before any).
    pub sent: i32,
    /// No weather sent yet in this world (or since a teleport).
    pub first: bool,
    /// The environment it was last found in (0 until found).
    pub env: i32,
    /// The block it was last looked at in.
    pub block: (i32, i32, i32),
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            sent: 0,
            first: true,
            env: 0,
            block: (0, 0, 0),
        }
    }
}

impl Tracker {
    /// Forgets what was sent (a teleport, or leaving the world): the next
    /// look sends the weather again, quickly.
    pub fn clear(&mut self) {
        self.sent = 0;
        self.first = true;
    }

    /// A look at the player: where it stands now (`env_at` reads a cell's
    /// environment, `None` when its section is not there) and what to send
    /// it, if anything (weather, transition in seconds).
    pub fn look(
        &mut self,
        weather: &HashMap<i32, i32>,
        forced: i32,
        pos: [f64; 3],
        env_at: impl Fn(i32, i32, i32) -> Option<i32>,
    ) -> Option<(i32, f32)> {
        let transition = if std::mem::take(&mut self.first) {
            JOIN_TRANSITION
        } else {
            CHANGE_TRANSITION
        };
        let b = (
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        );
        if b != self.block {
            // Its section must be there to read; until then the old
            // environment holds, and the block is looked at again.
            match env_at(b.0, b.1, b.2) {
                Some(env) => {
                    self.env = env;
                    self.block = b;
                }
                None => {}
            }
        }
        // A forced weather goes to everyone, wherever they are.
        let mut w = if forced != 0 {
            forced
        } else {
            weather.get(&self.env).copied().unwrap_or(NONE)
        };
        if w == NONE {
            w = 0;
        }
        if w == self.sent {
            return None;
        }
        self.sent = w;
        Some((w, transition))
    }
}

/// The world's weather: the drawn weathers, the hour they were drawn for
/// and the players' trackers.
#[derive(Debug)]
pub struct State {
    /// The hour last drawn for (-1: none yet).
    hour: i32,
    /// Environment index → weather index.
    pub weather: HashMap<i32, i32>,
    /// Time left until players are looked at.
    delay: f32,
    pub trackers: HashMap<i32, Tracker>,
    /// The weather `/weather set` forced on the world (0: none).
    pub forced: i32,
    /// The forced weather changed: players are looked at now.
    forced_changed: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hour: -1,
            weather: HashMap::new(),
            delay: 0.0,
            trackers: HashMap::new(),
            forced: 0,
            forced_changed: false,
        }
    }
}

impl State {
    /// One tick: draws the weathers when the hour is not the one last
    /// drawn for, then says whether the players are looked at this tick.
    pub fn tick(&mut self, book: &Book, world_seed: i64, at: &Date, dt: f32) -> bool {
        if std::mem::take(&mut self.forced_changed) {
            self.delay = PLAYER_PERIOD;
            return true;
        }
        let hour = at.hour as i32;
        if self.forced == 0 && hour != self.hour {
            self.hour = hour;
            self.weather.extend(book.draw(world_seed, hour, at));
        }
        self.delay -= dt;
        if self.delay <= 0.0 {
            self.delay = PLAYER_PERIOD;
            return true;
        }
        false
    }

    /// Forces a weather on the world (0: back to the forecasts); players
    /// are looked at on the next tick.
    pub fn force(&mut self, weather: i32) {
        if weather != self.forced {
            self.forced = weather;
            self.forced_changed = true;
        }
    }

    /// A player's tracker starts afresh (a teleport).
    pub fn clear(&mut self, player: i32) {
        if let Some(t) = self.trackers.get_mut(&player) {
            t.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_hashes() {
        assert_eq!(string_hash(""), 0);
        // 'a' is 97; "ab" is 97 × 31 + 98.
        assert_eq!(string_hash("a"), 97);
        assert_eq!(string_hash("ab"), 3105);
        // "Env": 69, 110, 118 → (69 × 31 + 110) × 31 + 118 = 69837.
        assert_eq!(string_hash("Env"), 69_837);
        // Long keys wrap around 32 bits.
        assert_eq!(string_hash("Env_Zone1_Plains"), -741_623_339);
        // Outside the basic plane a character is two code units.
        assert_eq!(string_hash("\u{1F600}"), 0xD83D * 31 + 0xDE00);
    }

    fn date(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, n: u32) -> Date {
        Date {
            year: y,
            month: mo,
            day: d,
            day_of_year: 0,
            day_of_week: 0,
            hour: h,
            minute: mi,
            second: s,
            nanos: n,
        }
    }

    #[test]
    fn date_time_hashes() {
        // 0001-01-01T00:00: date (1 & ~2047) ^ (2048 + 64 + 1) = 2113,
        // time 0.
        assert_eq!(date_time_hash(&date(1, 1, 1, 0, 0, 0, 0)), 2113);
        // 05:30 is 19 800 000 000 000 ns = 0x1202 × 2^32 + 0x0BF7_7000:
        // 0x0BF7_7000 ^ 0x1202 = 0x0BF7_6202, and with the date's 2113.
        assert_eq!(
            date_time_hash(&date(1, 1, 1, 5, 30, 0, 0)),
            2113 ^ 0x0BF7_6202
        );
        assert_eq!(date_time_hash(&date(1, 1, 1, 5, 30, 0, 0)), 200_763_971);
        // 2024-12-31T23:59:59.999999999: date
        // (2024 & ~2047) ^ (2024 × 2048 + 12 × 64 + 31) = 4 145 951;
        // nanos of day 86 399 999 999 999 = 20 116 × 2^32 + 2 437 873 663.
        assert_eq!(
            date_time_hash(&date(2024, 12, 31, 23, 59, 59, 999_999_999)),
            4_145_951 ^ (2_437_873_663u32 as i32 ^ 20_116)
        );
        assert_eq!(
            date_time_hash(&date(2024, 12, 31, 23, 59, 59, 999_999_999)),
            -1_854_803_340
        );
        assert_eq!(
            date_time_hash(&date(3, 7, 14, 13, 0, 0, 123_456_789)),
            -2_135_171_509
        );
        // From the clock's own date.
        let d = Date::of(crate::worldtime::START_OF_WORLD, 0);
        assert_eq!(date_time_hash(&d), 200_763_971);
    }

    #[test]
    fn mixes() {
        // Zero stays zero through every step.
        assert_eq!(mix(0), 0);
        assert_eq!(mix3(0, 0, 0), 0);
        // mix(1): 1 × M1 = M1; (M1 >>> 27 ^ M1) × M2; then >>> 31 ^.
        let a = M1;
        let b = (ushr(a, 27) ^ a).wrapping_mul(M2);
        assert_eq!(mix(1), ushr(b, 31) ^ b);
        assert_eq!(mix(1), 6_238_072_747_940_578_789);
        assert_eq!(mix(-1), -5_417_735_806_833_148_549);
        // Only the last value: (0 >>> 27 ^ 0) × M2 = 0, so mix(c) >>> 31.
        assert_eq!(mix3(0, 0, 1), ushr(mix(1), 31));
        assert_eq!(
            mix3(0xae1e, -1_018_478_946, 2113),
            mix3_by_hand(0xae1e, -1_018_478_946, 2113)
        );
        assert_eq!(
            mix3(0xae1e, -1_018_478_946, 2113),
            3_726_414_539_468_657_222
        );
        assert_eq!(
            mix3(-5, 123_456_789, -987_654_321),
            3_514_637_672_435_725_053
        );
    }

    fn mix3_by_hand(a: i64, b: i64, c: i64) -> i64 {
        let s1 = (ushr(mix(a), 30) ^ a).wrapping_mul(M1);
        let s2 = (ushr(mix(b), 27) ^ s1).wrapping_mul(M2);
        ushr(mix(c), 31) ^ s2
    }

    #[test]
    fn random_doubles() {
        // Seed 0 scrambles to the multiplier; one step is
        // (0x5DEECE66D² + 11) mod 2^48 = 0xBB20B4600A69 → 26 bits: 0x2EC82D1.
        let mut r = JavaRandom::new(0);
        assert_eq!(r.next(26), 0x2EC_82D1);
        // java.util.Random(0).nextDouble() is 0.730967787376657.
        let mut r = JavaRandom::new(0);
        assert_eq!(r.next_double(), 0.730_967_787_376_657);
        // java.util.Random(42): 0.7275636800328681, then 0.6832234717598454.
        let mut r = JavaRandom::new(42);
        assert_eq!(r.next_double(), 0.727_563_680_032_868_1);
        assert_eq!(r.next_double(), 0.683_223_471_759_845_4);
        let mut r = JavaRandom::new(3_514_637_672_435_725_053);
        assert_eq!(r.next_double(), 0.601_217_494_822_886_2);
    }

    #[test]
    fn weighted_picks() {
        let f = Forecast {
            entries: vec![(3, 10.0), (4, 20.0), (5, 2.0)],
        };
        // 0.730967787376657 × 32 = 23.39 → 13.39 after the first, 6.6
        // below zero after the second.
        assert_eq!(f.pick(&mut JavaRandom::new(0)), Some(4));
        // A tiny draw stops at the first.
        let pick_at = |v: f64| {
            let sum: f64 = f.entries.iter().map(|e| e.1).sum();
            let mut left = v.min(0.99999) * sum;
            f.entries.iter().find_map(|&(w, x)| {
                left -= x;
                (left <= 9.99999999995449E-6).then_some(w)
            })
        };
        assert_eq!(pick_at(0.0), Some(3));
        assert_eq!(pick_at(10.0 / 32.0), Some(3));
        assert_eq!(pick_at(0.3126), Some(4));
        assert_eq!(pick_at(0.95), Some(5));
        // The draw is capped below 1, so the last entry is reached.
        assert_eq!(pick_at(1.0), Some(5));
        // One entry: no draw at all; none: nothing.
        let one = Forecast {
            entries: vec![(7, 0.0)],
        };
        assert_eq!(one.pick(&mut JavaRandom::new(1)), Some(7));
        assert_eq!(Forecast::default().pick(&mut JavaRandom::new(1)), None);
        // All weights zero: the first.
        let zero = Forecast {
            entries: vec![(1, 0.0), (2, 0.0)],
        };
        assert_eq!(zero.pick(&mut JavaRandom::new(0)), Some(1));
    }

    #[test]
    fn draws_an_hour() {
        let table =
            "U 0\nE 0 Unknown\nE 5 Env_Zone1_Plains\nH 6 3:10 4:20 5:2\nE 6 Env_Bare\nH 6\n";
        let b = Book::parse(table);
        assert_eq!(b.envs.len(), 3);
        assert_eq!(b.envs[1].seed_hash, string_hash("Env_Zone1_Plains"));
        let at = date(1, 1, 1, 6, 0, 0, 0);
        let w = b.draw(0xae1e, 6, &at);
        // No forecast: the Unknown weather; an empty one: nothing.
        assert_eq!(w.get(&0), Some(&0));
        assert_eq!(w.get(&6), None);
        let seed = mix3(
            0xae1e,
            i64::from(string_hash("Env_Zone1_Plains")),
            i64::from(date_time_hash(&at)),
        );
        let want = b.envs[1].hours[&6].pick(&mut JavaRandom::new(seed));
        assert_eq!(w.get(&5).copied(), want);
        // Another hour has no forecast for it: Unknown.
        assert_eq!(b.draw(0xae1e, 7, &at).get(&5), Some(&0));
    }

    /// Forty draws of an hour of `Env_Zone1` (weights 0, 0, 1, 52, 10, 1, 2)
    /// at assorted instants, as the official runtime makes them.
    #[test]
    fn draws_like_the_official_runtime() {
        let b = Book::parse("U 0\nE 25 Env_Zone1\nH 0 58:0 50:0 52:1 51:52 59:10 54:1 53:2\n");
        let want = [
            59, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 53, 51, 51, 51, 51, 51, 51,
            59, 51, 59, 51, 51, 51, 51, 51, 59, 51, 51, 51, 51, 51, 59, 51, 51, 51,
        ];
        for (k, w) in want.into_iter().enumerate() {
            let k = k as u32;
            let at = date(
                1,
                1,
                1 + k % 28,
                k % 24,
                k * 7 % 60,
                k * 13 % 60,
                k * 12_345_677,
            );
            assert_eq!(b.draw(0xae1e, 0, &at)[&25], w, "draw {k}");
        }
    }

    #[test]
    fn section_environments() {
        let one = crate::chunk::environments_data(&[9; 32 * 32 * 32]);
        assert_eq!(env_in_section(&one, 3, 4, 5), Some(9));
        let mut env = vec![1; 32 * 32 * 32];
        // Column (x 2, z 1): 7 from y 10 to 19, 8 above.
        for y in 10..32 {
            env[crate::chunk::index(2, y, 1)] = if y < 20 { 7 } else { 8 };
        }
        let data = crate::chunk::environments_data(&env);
        assert_eq!(env_in_section(&data, 2, 9, 1), Some(1));
        assert_eq!(env_in_section(&data, 2, 10, 1), Some(7));
        assert_eq!(env_in_section(&data, 2, 19, 1), Some(7));
        assert_eq!(env_in_section(&data, 2, 20, 1), Some(8));
        assert_eq!(env_in_section(&data, 2, 31, 1), Some(8));
        assert_eq!(env_in_section(&data, 3, 15, 1), Some(1));
        assert_eq!(env_in_section(&data, 31, 31, 31), Some(1));
        assert_eq!(env_in_section(&[1, 0], 0, 0, 0), None);
    }

    #[test]
    fn trackers() {
        let mut weather = HashMap::new();
        weather.insert(4, 12);
        let mut t = Tracker::default();
        // Its section is not there yet: environment 0, no weather, and the
        // first look is spent.
        assert_eq!(t.look(&weather, 0, [10.5, 70.0, 3.2], |_, _, _| None), None);
        assert!(!t.first);
        // Found: the change goes out slowly.
        assert_eq!(
            t.look(&weather, 0, [10.5, 70.0, 3.2], |_, _, _| Some(4)),
            Some((12, CHANGE_TRANSITION))
        );
        // Nothing new: nothing sent.
        assert_eq!(
            t.look(&weather, 0, [10.5, 70.0, 3.2], |_, _, _| Some(4)),
            None
        );
        // A teleport: sent again, quickly.
        t.clear();
        assert_eq!(
            t.look(&weather, 0, [10.5, 70.0, 3.2], |_, _, _| Some(4)),
            Some((12, JOIN_TRANSITION))
        );
        // Into an environment without weather: 0.
        assert_eq!(
            t.look(&weather, 0, [11.5, 70.0, 3.2], |_, _, _| Some(9)),
            Some((0, CHANGE_TRANSITION))
        );
    }

    #[test]
    fn a_forced_weather_goes_to_everyone_at_once() {
        let b = Book::parse("U 0\nW 0 Unknown\nW 7 Zone1_Rain\nE 0 Unknown\n");
        assert_eq!(b.index_of("zone1_rain"), Some(7));
        assert_eq!(b.name_of(7), Some("Zone1_Rain"));
        let mut s = State::default();
        let at = date(1, 1, 1, 6, 0, 0, 0);
        assert!(s.tick(&b, 1, &at, 1.0 / 30.0));
        assert!(!s.tick(&b, 1, &at, 1.0 / 30.0));
        // Forced: the players are looked at on the next tick.
        s.force(7);
        assert!(s.tick(&b, 1, &at, 1.0 / 30.0));
        let mut t = Tracker::default();
        assert_eq!(
            t.look(&s.weather, s.forced, [0.5, 70.0, 0.5], |_, _, _| Some(4)),
            Some((7, JOIN_TRANSITION))
        );
        // Reset: back to the environment's (none here).
        s.force(0);
        assert!(s.tick(&b, 1, &at, 1.0 / 30.0));
        assert_eq!(
            t.look(&s.weather, s.forced, [0.5, 70.0, 0.5], |_, _, _| Some(4)),
            Some((0, CHANGE_TRANSITION))
        );
    }

    #[test]
    fn players_are_looked_at_once_a_second() {
        let b = Book::parse("U 0\nE 0 Unknown\n");
        let mut s = State::default();
        let at = date(1, 1, 1, 6, 0, 0, 0);
        assert!(s.tick(&b, 1, &at, 1.0 / 30.0));
        let mut n = 0;
        for _ in 0..60 {
            n += usize::from(s.tick(&b, 1, &at, 1.0 / 30.0));
        }
        assert_eq!(n, 2);
    }
}
