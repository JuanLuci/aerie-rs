//! Which terrain a player is sent, in what order, how fast, and what it is
//! told to forget (spec 43).
//!
//! The rules are kept apart from the network here: the play loop
//! (`join.rs`) ticks a `Tracker` 30 times a second with where the player
//! is, gets back what to send, and writes the packets.
//!
//! In short: the sections within the view radius of the player's own
//! section (a ball, not a square), nearest first, at most 40 a tick and a
//! few thousand a second; a column's `SetColumn` once the column is made;
//! sections that leave the ball and then columns that leave the circle are
//! unloaded in batches.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Sections in a column (the world is 320 blocks high).
pub const SECTIONS: i32 = crate::terrain::SECTIONS;
/// Terrain ticks per second.
pub const TICKS_PER_SECOND: u32 = 30;
/// Sections sent at most in one tick.
pub const PER_TICK: u32 = 40;
/// Sections per second for a client on the same machine, on the local
/// network, and anywhere else.
pub const RATE_LOCAL: u32 = 2560;
pub const RATE_LAN: u32 = 1280;
pub const RATE_REMOTE: u32 = 360;
/// Numbers in one `UnloadChunks` list at most: 4096 sections (x, y, z) or
/// 4096 columns (x, z).
pub const UNLOAD_SECTION_INTS: usize = 12288;
pub const UNLOAD_COLUMN_INTS: usize = 8192;
/// Columns a player waits on at once at most. Aerie's own bound (the
/// reference has none), so a large radius does not queue thousands of
/// columns in the generator, more than its cache keeps.
pub const MAX_WAITING: usize = 64;
/// The largest radius there is (`MaxViewRadius` is kept between 1 and 32).
pub const MAX_RADIUS: i32 = 32;

/// Sections per second for a client at this address: on this machine,
/// on a private or link-local network, or elsewhere.
pub fn rate_for(addr: std::net::IpAddr) -> u32 {
    use std::net::IpAddr;
    let addr = addr.to_canonical();
    if addr.is_loopback() || addr.is_unspecified() {
        return RATE_LOCAL;
    }
    let lan = match addr {
        IpAddr::V4(a) => a.is_private() || a.is_link_local() || a.is_multicast(),
        IpAddr::V6(a) => {
            // Link-local (fe80::/10) and the old site-local (fec0::/10).
            let top = a.segments()[0] & 0xffc0;
            top == 0xfe80 || top == 0xfec0 || a.is_multicast()
        }
    };
    if lan { RATE_LAN } else { RATE_REMOTE }
}

/// The section a position is in.
pub fn section_of(at: [f64; 3]) -> (i32, i32, i32) {
    let s = |v: f64| (v.floor() as i32) >> 5;
    (s(at[0]), s(at[1]), s(at[2]))
}

/// The offsets from a section within a radius, nearest first. Offsets at
/// the same distance keep a fixed order: by y, then x, then z, each from
/// the lowest. Each is packed in 32 bits: x, y and z plus 32 in 7 bits
/// each, the squared distance (at most 1024) in the top 11.
pub struct Sphere {
    max_r: i32,
    packed: Vec<u32>,
}

impl Sphere {
    pub fn new(max_r: i32) -> Self {
        let r = max_r.clamp(0, MAX_RADIUS);
        let mut packed = Vec::new();
        for dy in -r..=r {
            for dx in -r..=r {
                for dz in -r..=r {
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 <= r * r {
                        packed.push(
                            (dx + 32) as u32
                                | ((dy + 32) as u32) << 7
                                | ((dz + 32) as u32) << 14
                                | (d2 as u32) << 21,
                        );
                    }
                }
            }
        }
        // Stable: ties keep the order they were made in.
        packed.sort_by_key(|p| p >> 21);
        Self { max_r: r, packed }
    }

    /// One sphere for the whole server, of at least this radius (about
    /// 550 kB at 32).
    pub fn shared(max_r: i32) -> Arc<Sphere> {
        static SHARED: OnceLock<Mutex<Option<Arc<Sphere>>>> = OnceLock::new();
        let mut s = SHARED.get_or_init(Default::default).lock().unwrap();
        let r = max_r.clamp(0, MAX_RADIUS);
        match &*s {
            Some(x) if x.max_r >= r => x.clone(),
            _ => {
                let x = Arc::new(Sphere::new(r));
                *s = Some(x.clone());
                x
            }
        }
    }

    pub fn max_r(&self) -> i32 {
        self.max_r
    }

    pub fn len(&self) -> usize {
        self.packed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packed.is_empty()
    }

    /// Offset `i` and its squared distance.
    pub fn get(&self, i: usize) -> ((i32, i32, i32), i32) {
        let p = self.packed[i];
        let c = |s: u32| ((p >> s) & 0x7f) as i32 - 32;
        ((c(0), c(7), c(14)), (p >> 21) as i32)
    }

    fn dist(&self, i: usize) -> i32 {
        (self.packed[i] >> 21) as i32
    }

    /// The first offset at least `d2` away.
    fn lower(&self, d2: i32) -> usize {
        self.packed.partition_point(|p| ((p >> 21) as i32) < d2)
    }

    /// The first offset more than `d2` away.
    fn upper(&self, d2: i32) -> usize {
        self.packed.partition_point(|p| ((p >> 21) as i32) <= d2)
    }
}

/// A walk over the offsets from one squared distance to another, both
/// included.
pub struct Walk<'a> {
    sphere: &'a Sphere,
    cursor: usize,
    start: usize,
    end: usize,
    from: i32,
    to: i32,
}

impl<'a> Walk<'a> {
    pub fn new(sphere: &'a Sphere, from: i32, to: i32) -> Self {
        let to = to.min(sphere.max_r * sphere.max_r);
        let start = sphere.lower(from);
        Self {
            sphere,
            cursor: start,
            start,
            end: sphere.upper(to).max(start),
            from,
            to,
        }
    }

    /// The squared distance up to which every offset was walked: all of
    /// it at the end, one less than the start before the first, else the
    /// distance of the last one walked when the next is farther, one less
    /// when the next is as far.
    pub fn completed(&self) -> i32 {
        if self.cursor >= self.end {
            return self.to;
        }
        if self.cursor == self.start {
            return self.from - 1;
        }
        let (prev, next) = (
            self.sphere.dist(self.cursor - 1),
            self.sphere.dist(self.cursor),
        );
        if next > prev { prev } else { prev - 1 }
    }
}

impl Iterator for Walk<'_> {
    type Item = (i32, i32, i32);
    fn next(&mut self) -> Option<Self::Item> {
        if self.cursor >= self.end {
            return None;
        }
        let (o, _) = self.sphere.get(self.cursor);
        self.cursor += 1;
        Some(o)
    }
}

/// How many sections may go this tick: the time since the last full
/// stop at so many a second, at most so many a tick.
#[derive(Clone, Debug)]
pub struct Rate {
    per_second: u32,
    per_tick: u32,
    seconds: f32,
}

impl Rate {
    pub fn new(per_second: u32, per_tick: u32) -> Self {
        Self {
            per_second: per_second.max(1),
            per_tick,
            seconds: 0.0,
        }
    }

    /// A tick of `dt` seconds starts: the sections it may send.
    pub fn allow(&mut self, dt: f32) -> i32 {
        self.seconds += dt;
        ((self.per_second as f32 * self.seconds) as i32).min(self.per_tick as i32)
    }

    /// One section went: its share of a second is spent.
    pub fn spend(&mut self) {
        self.seconds -= 1.0 / self.per_second as f32;
    }

    /// Everything in view is sent: the time saved up is dropped.
    pub fn idle(&mut self) {
        self.seconds = 0.0;
    }
}

/// Where the terrain comes from: columns are made elsewhere, never waited
/// on.
pub trait Ground {
    /// Asks for a column, without waiting.
    fn request(&mut self, cx: i32, cz: i32);
    /// Whether the column is made and in memory.
    fn ready(&mut self, cx: i32, cz: i32) -> bool;
}

/// What to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A column's `SetColumn`.
    Column(i32, i32),
    /// A section's packets (`SetChunk` and the rest).
    Section(i32, i32, i32),
    /// One `UnloadChunks`: sections as x, y, z or columns as x, z.
    Unload {
        sections: Option<Vec<i32>>,
        columns: Option<Vec<i32>>,
    },
}

/// One column as a player has it. The sections are bits by y.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    /// The `SetColumn` went.
    ready: bool,
    /// Wanted while the column was still being made.
    pending: u16,
    /// Sent.
    loaded: u16,
}

/// The terrain one player has (about 20 bytes a column it has or waits
/// on), and how fast more may go.
pub struct Tracker {
    columns: HashMap<(i32, i32), Column>,
    /// Columns asked for, in that order, until their `SetColumn` goes.
    waiting: Vec<(i32, i32)>,
    /// Squared distance within which every section was sent, plus one.
    sent_sq: i32,
    /// The squared radius of the last tick.
    max_sq: i32,
    last: (i32, i32, i32),
    rate: Rate,
}

impl Tracker {
    pub fn new(per_second: u32) -> Self {
        Self {
            columns: HashMap::new(),
            waiting: Vec::new(),
            sent_sq: 0,
            max_sq: 0,
            last: (0, 0, 0),
            rate: Rate::new(per_second, PER_TICK),
        }
    }

    /// Columns the client has or waits on.
    pub fn columns(&self) -> usize {
        self.columns.len()
    }

    /// Sections the client has.
    pub fn sections(&self) -> usize {
        self.columns
            .values()
            .map(|c| c.loaded.count_ones() as usize)
            .sum()
    }

    /// Whether everything in view was sent.
    pub fn done(&self) -> bool {
        self.sent_sq > self.max_sq && self.waiting.is_empty()
    }

    /// Whether the client has this column's `SetColumn`.
    pub fn has_column(&self, cx: i32, cz: i32) -> bool {
        self.columns.get(&(cx, cz)).is_some_and(|c| c.ready)
    }

    /// One tick of `dt` seconds with the player at `at` and a view of
    /// `radius` sections: what to send, in order.
    pub fn tick(
        &mut self,
        at: [f64; 3],
        radius: i32,
        dt: f32,
        sphere: &Sphere,
        ground: &mut dyn Ground,
    ) -> Vec<Event> {
        let mut out = Vec::new();
        // Columns made since the last tick: their `SetColumn`, in the
        // order they were asked for. A column that went from memory before
        // it was sent is asked for again.
        let columns = &mut self.columns;
        self.waiting.retain(|&(x, z)| {
            let Some(c) = columns.get_mut(&(x, z)) else {
                return false;
            };
            if ground.ready(x, z) {
                c.ready = true;
                out.push(Event::Column(x, z));
                false
            } else {
                ground.request(x, z);
                true
            }
        });

        let r = radius.clamp(0, sphere.max_r);
        let max_sq = r * r;
        self.max_sq = max_sq;
        let (cx, cy, cz) = section_of(at);
        let (dx, dy, dz) = (self.last.0 - cx, self.last.1 - cy, self.last.2 - cz);
        let moved = ((dx * dx + dy * dy + dz * dz) as f64).sqrt().ceil() as i32;
        if moved > 0 {
            // What was sent around the old place is that much less
            // complete around the new one.
            let sent = isqrt(self.sent_sq).min(r);
            let left = (sent - moved).max(0);
            self.sent_sq = left * left;
        }
        self.last = (cx, cy, cz);
        let shrunk = self.sent_sq > max_sq + 1;
        if shrunk {
            self.sent_sq = max_sq + 1;
        }
        if !shrunk && self.sent_sq > max_sq {
            return out;
        }

        // Out of view: sections outside the ball, then columns outside the
        // circle with nothing left.
        let mut gone_sections = Vec::new();
        let mut gone_columns = Vec::new();
        let inside =
            |x: i32, y: i32, z: i32| (x - cx).pow(2) + (y - cy).pow(2) + (z - cz).pow(2) <= max_sq;
        let mut keys: Vec<(i32, i32)> = self.columns.keys().copied().collect();
        keys.sort_unstable();
        for (x, z) in keys {
            let c = self.columns.get_mut(&(x, z)).unwrap();
            for y in 0..SECTIONS {
                let bit = 1u16 << y;
                if !inside(x, y, z) {
                    c.pending &= !bit;
                    if c.loaded & bit != 0 {
                        c.loaded &= !bit;
                        gone_sections.extend([x, y, z]);
                    }
                }
            }
            if (x - cx).pow(2) + (z - cz).pow(2) <= max_sq || c.pending != 0 || c.loaded != 0 {
                continue;
            }
            if c.ready {
                gone_columns.extend([x, z]);
            }
            self.columns.remove(&(x, z));
        }
        if !gone_columns.is_empty() || self.waiting.len() != self.columns.len() {
            let columns = &self.columns;
            self.waiting.retain(|k| columns.contains_key(k));
        }
        out.extend(unload_batches(&gone_sections, &gone_columns));

        // In view: nearest first, as many as the rate allows.
        let mut budget = self.rate.allow(dt);
        if self.sent_sq <= max_sq {
            let mut all = true;
            let mut walk = Walk::new(sphere, self.sent_sq, max_sq);
            while budget > 0 {
                let Some((ox, oy, oz)) = walk.next() else {
                    break;
                };
                let (x, y, z) = (cx + ox, cy + oy, cz + oz);
                if !(0..SECTIONS).contains(&y) {
                    continue;
                }
                let bit = 1u16 << y;
                match self.columns.get_mut(&(x, z)) {
                    None => {
                        all = false;
                        if self.waiting.len() >= MAX_WAITING {
                            continue;
                        }
                        ground.request(x, z);
                        self.columns.insert(
                            (x, z),
                            Column {
                                ready: false,
                                pending: bit,
                                loaded: 0,
                            },
                        );
                        self.waiting.push((x, z));
                        budget -= 1;
                    }
                    Some(c) if !c.ready => {
                        all = false;
                        if c.pending & bit == 0 {
                            c.pending |= bit;
                            budget -= 1;
                        }
                    }
                    Some(c) => {
                        if c.loaded & bit != 0 {
                            continue;
                        }
                        all = false;
                        if !ground.ready(x, z) {
                            ground.request(x, z);
                            continue;
                        }
                        c.pending &= !bit;
                        c.loaded |= bit;
                        budget -= 1;
                        self.rate.spend();
                        out.push(Event::Section(x, y, z));
                    }
                }
            }
            if all {
                self.sent_sq = walk.completed() + 1;
            }
        }
        if self.sent_sq > max_sq {
            self.rate.idle();
        }
        out
    }
}

fn isqrt(n: i32) -> i32 {
    (n.max(0) as f64).sqrt() as i32
}

/// The `UnloadChunks` for these sections (x, y, z each) and columns (x, z
/// each): the sections first, then the columns, each list cut into packets
/// of at most 4096.
pub fn unload_batches(sections: &[i32], columns: &[i32]) -> Vec<Event> {
    let mut out = Vec::new();
    for s in sections.chunks(UNLOAD_SECTION_INTS) {
        out.push(Event::Unload {
            sections: Some(s.to_vec()),
            columns: None,
        });
    }
    for c in columns.chunks(UNLOAD_COLUMN_INTS) {
        out.push(Event::Unload {
            sections: None,
            columns: Some(c.to_vec()),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every column made at once (or never, with `made` false).
    struct Made {
        made: bool,
        asked: Vec<(i32, i32)>,
    }

    impl Ground for Made {
        fn request(&mut self, cx: i32, cz: i32) {
            self.asked.push((cx, cz));
        }
        fn ready(&mut self, _: i32, _: i32) -> bool {
            self.made
        }
    }

    const DT: f32 = 1.0 / TICKS_PER_SECOND as f32;

    #[test]
    fn the_sphere_goes_nearest_first_then_y_x_z() {
        let s = Sphere::new(2);
        let first: Vec<_> = (0..7).map(|i| s.get(i).0).collect();
        assert_eq!(
            first,
            [
                (0, 0, 0),
                (0, -1, 0),
                (-1, 0, 0),
                (0, 0, -1),
                (0, 0, 1),
                (1, 0, 0),
                (0, 1, 0),
            ]
        );
        // Ball sizes: 1, 7, 33 offsets within radius 0, 1, 2.
        assert_eq!(Sphere::new(0).len(), 1);
        assert_eq!(Sphere::new(1).len(), 7);
        assert_eq!(s.len(), 33);
        assert!((1..s.len()).all(|i| s.get(i - 1).1 <= s.get(i).1));
        let big = Sphere::new(32);
        assert_eq!(big.get(big.len() - 1).1, 1024);
        assert_eq!(big.get(big.len() - 1).0, (0, 32, 0));
    }

    #[test]
    fn a_walk_says_how_far_it_got() {
        let s = Sphere::new(3);
        let mut w = Walk::new(&s, 0, 4);
        assert_eq!(w.completed(), -1);
        w.next();
        // (0, 0, 0) done, the next is farther.
        assert_eq!(w.completed(), 0);
        w.next();
        // One of the six at distance 1: distance 1 is not done.
        assert_eq!(w.completed(), 0);
        for _ in 0..5 {
            w.next();
        }
        assert_eq!(w.completed(), 1);
        assert_eq!(w.by_ref().count(), 33 - 7);
        assert_eq!(w.completed(), 4);
        // From a squared distance: what lies before is skipped.
        let w = Walk::new(&s, 2, 2);
        assert_eq!(w.count(), 12);
    }

    #[test]
    fn the_rate_allows_40_a_tick_and_so_many_a_second() {
        let mut r = Rate::new(RATE_LOCAL, PER_TICK);
        assert_eq!(r.allow(DT), 40);
        let mut r = Rate::new(RATE_REMOTE, PER_TICK);
        assert_eq!(r.allow(DT), 12);
        for _ in 0..12 {
            r.spend();
        }
        // A tick later the same again: 360 a second.
        assert!((11..=12).contains(&r.allow(DT)));
        let mut r = Rate::new(RATE_REMOTE, PER_TICK);
        let mut sent = 0;
        for _ in 0..TICKS_PER_SECOND * 10 {
            let n = r.allow(DT);
            for _ in 0..n {
                r.spend();
            }
            sent += n;
        }
        assert!((3590..=3600).contains(&sent), "{sent}");
        let mut r = Rate::new(RATE_LAN, PER_TICK);
        assert_eq!(r.allow(DT), 40);
        r.idle();
        assert_eq!(r.allow(0.0), 0);
    }

    #[test]
    fn rates_by_address() {
        assert_eq!(rate_for("127.0.0.1".parse().unwrap()), RATE_LOCAL);
        assert_eq!(rate_for("::ffff:127.0.0.1".parse().unwrap()), RATE_LOCAL);
        assert_eq!(rate_for("::1".parse().unwrap()), RATE_LOCAL);
        assert_eq!(rate_for("192.168.1.20".parse().unwrap()), RATE_LAN);
        assert_eq!(rate_for("10.0.0.2".parse().unwrap()), RATE_LAN);
        assert_eq!(rate_for("fe80::1".parse().unwrap()), RATE_LAN);
        assert_eq!(rate_for("8.8.8.8".parse().unwrap()), RATE_REMOTE);
    }

    fn run(t: &mut Tracker, at: [f64; 3], r: i32, g: &mut Made, ticks: usize) -> Vec<Event> {
        let s = Sphere::new(8);
        (0..ticks).flat_map(|_| t.tick(at, r, DT, &s, g)).collect()
    }

    #[test]
    fn columns_then_their_sections_nearest_first() {
        let mut t = Tracker::new(RATE_LOCAL);
        let mut g = Made {
            made: true,
            asked: Vec::new(),
        };
        let at = [16.0, 100.0, 16.0];
        // First tick: columns asked for, nothing sent.
        let first = run(&mut t, at, 2, &mut g, 1);
        assert!(first.is_empty());
        assert_eq!(g.asked[0], (0, 0));
        let next = run(&mut t, at, 2, &mut g, 1);
        assert_eq!(next[0], Event::Column(0, 0));
        let sections: Vec<_> = next
            .iter()
            .filter_map(|e| match e {
                Event::Section(x, y, z) => Some((*x, *y, *z)),
                _ => None,
            })
            .collect();
        // The player's own section first, then the one below.
        assert_eq!(sections[..2], [(0, 3, 0), (0, 2, 0)]);
        assert!(sections.len() <= PER_TICK as usize);
        // Every column's `SetColumn` comes before its sections.
        let mut seen = std::collections::HashSet::new();
        for e in &next {
            match e {
                Event::Column(x, z) => {
                    seen.insert((*x, *z));
                }
                Event::Section(x, _, z) => assert!(seen.contains(&(*x, *z))),
                _ => {}
            }
        }
        // All 33 of the ball (all inside 0..10 at y 3), then nothing more.
        run(&mut t, at, 2, &mut g, 5);
        assert_eq!(t.sections(), 33);
        assert!(run(&mut t, at, 2, &mut g, 3).is_empty());
    }

    #[test]
    fn nothing_is_waited_on() {
        let mut t = Tracker::new(RATE_LOCAL);
        let mut g = Made {
            made: false,
            asked: Vec::new(),
        };
        let at = [16.0, 100.0, 16.0];
        assert!(run(&mut t, at, 8, &mut g, 30).is_empty());
        assert_eq!(t.columns(), MAX_WAITING);
        g.made = true;
        let e = run(&mut t, at, 8, &mut g, 1);
        assert_eq!(
            e.iter().filter(|e| matches!(e, Event::Column(..))).count(),
            MAX_WAITING
        );
    }

    #[test]
    fn walking_away_unloads_sections_then_columns() {
        let mut t = Tracker::new(RATE_LOCAL);
        let mut g = Made {
            made: true,
            asked: Vec::new(),
        };
        run(&mut t, [16.0, 100.0, 16.0], 2, &mut g, 10);
        assert_eq!(t.sections(), 33);
        // One section east: the west face of the ball goes.
        let e = run(&mut t, [48.0, 100.0, 16.0], 2, &mut g, 1);
        let Event::Unload {
            sections: Some(s),
            columns: Some(c),
        } = merge(&e)
        else {
            panic!("{e:?}")
        };
        assert_eq!(c, [-2, 0, -1, -1, -1, 1, 0, -2, 0, 2]);
        // Sections of x -2 and the edge of x -1 and 0 go.
        assert!(s.chunks(3).any(|p| p == [-2, 3, 0]));
        assert!(
            s.chunks(3)
                .all(|p| (p[0] - 1).pow(2) + (p[1] - 3).pow(2) + p[2].pow(2) > 4)
        );
        // The sections go before the columns.
        let first_columns = e
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Unload {
                        columns: Some(_),
                        ..
                    }
                )
            })
            .unwrap();
        assert!(e[..first_columns].iter().any(|e| matches!(
            e,
            Event::Unload {
                sections: Some(_),
                ..
            }
        )));
        // A smaller radius unloads at once too.
        run(&mut t, [48.0, 100.0, 16.0], 2, &mut g, 10);
        let e = run(&mut t, [48.0, 100.0, 16.0], 1, &mut g, 1);
        assert!(matches!(
            merge(&e),
            Event::Unload {
                sections: Some(_),
                ..
            }
        ));
        assert_eq!(t.sections(), 7);
    }

    /// The unloads of a tick as one.
    fn merge(e: &[Event]) -> Event {
        let (mut s, mut c) = (Vec::new(), Vec::new());
        for e in e {
            if let Event::Unload { sections, columns } = e {
                s.extend(sections.iter().flatten());
                c.extend(columns.iter().flatten());
            }
        }
        Event::Unload {
            sections: (!s.is_empty()).then_some(s),
            columns: (!c.is_empty()).then_some(c),
        }
    }

    #[test]
    fn unloads_come_in_batches_of_4096() {
        let sections: Vec<i32> = (0..5000 * 3).collect();
        let columns: Vec<i32> = (0..4097 * 2).collect();
        let b = unload_batches(&sections, &columns);
        let sizes: Vec<(usize, usize)> = b
            .iter()
            .map(|e| match e {
                Event::Unload { sections, columns } => (
                    sections.as_ref().map_or(0, Vec::len),
                    columns.as_ref().map_or(0, Vec::len),
                ),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(sizes, [(12288, 0), (2712, 0), (0, 8192), (0, 2)]);
        assert!(unload_batches(&[], &[]).is_empty());
    }
}
