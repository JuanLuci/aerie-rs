//! Entity interpolation and the server tick clock (spec client-16).
//!
//! [`TickClock`] estimates the server's tick as a fractional number and
//! gives the render tick (clock minus a small, ping-aware delay).
//! [`Snapshots`] keeps the last 10 states of one entity and samples them
//! at the render tick.

/// Client ticks per second (client-08).
const CLIENT_TICK: f64 = 1.0 / 60.0;
/// Base interpolation delay, in server ticks.
pub const BASE_DELAY: f64 = 1.1;
/// Largest interpolation delay, in server ticks.
pub const MAX_DELAY: f64 = 8.0;
/// Snapshots kept per entity.
pub const SNAPSHOTS: usize = 10;
/// A gap (in ticks) after which the previous state is repeated first.
pub const GAP: f64 = 5.0;

/// The client's estimate of the server tick.
#[derive(Clone, Debug)]
pub struct TickClock {
    /// Estimated server ticks per second.
    pub rate: f64,
    /// The estimated current server tick.
    pub clock: f64,
    /// Smoothed extra delay from the ping, in ticks.
    extra: f64,
    /// Last render tick handed out (never goes back).
    render: f64,
    /// Recent (told − clock) differences.
    offsets: Vec<f64>,
    /// Recent intervals between tick updates, in ms.
    intervals: Vec<f64>,
    started: bool,
}

impl TickClock {
    /// `rate` is the session's tick rate (30 until the server says otherwise).
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            clock: 0.0,
            extra: 0.0,
            render: f64::MIN,
            offsets: Vec::new(),
            intervals: Vec::new(),
            started: false,
        }
    }

    /// The server told us its current tick; `interval_ms` is the time since
    /// the previous such update.
    pub fn told(&mut self, tick: f64, interval_ms: Option<f64>) {
        if !self.started {
            self.clock = tick;
            self.started = true;
            return;
        }
        push_capped(&mut self.offsets, tick - self.clock, 10);
        if let Some(ms) = interval_ms.filter(|m| *m > 0.0) {
            push_capped(&mut self.intervals, ms, 20);
        }
    }

    /// One client tick (1/60 s). `ping_s` is the measured ping in seconds,
    /// `time_scale` the session's time scale.
    pub fn tick(&mut self, ping_s: f64, time_scale: f64) {
        if !self.intervals.is_empty() {
            let avg = self.intervals.iter().sum::<f64>() / self.intervals.len() as f64;
            self.rate = self.rate * 0.99 + (1000.0 / avg) * 0.01;
        }
        self.clock += self.rate * CLIENT_TICK / time_scale.max(1e-6);
        if !self.offsets.is_empty() {
            let avg = self.offsets.iter().sum::<f64>() / self.offsets.len() as f64;
            if avg.abs() > 0.1 {
                let fix = (avg - 0.1 * avg.signum()) * 0.05;
                self.clock += fix;
                self.offsets.iter_mut().for_each(|o| *o -= fix);
            }
        }
        let target = ping_s * self.rate * 1.5;
        let k = if target > self.extra { 0.1 } else { 0.01 };
        self.extra += (target - self.extra) * k;
    }

    /// The tick entities are drawn at this client tick.
    pub fn render_tick(&mut self) -> f64 {
        let delay = (BASE_DELAY + self.extra).clamp(0.0, MAX_DELAY);
        let t = self.clock - delay;
        if t > self.render {
            self.render = t;
        }
        self.render
    }
}

fn push_capped(v: &mut Vec<f64>, x: f64, cap: usize) {
    v.push(x);
    if v.len() > cap {
        v.remove(0);
    }
}

/// One server state of an entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub position: [f64; 3],
    /// Body rotation as yaw, pitch, roll (radians).
    pub body: [f32; 3],
    /// Head rotation as yaw, pitch, roll (radians).
    pub look: [f32; 3],
}

/// The last snapshots of one entity.
#[derive(Clone, Debug, Default)]
pub struct Snapshots {
    list: Vec<(f64, State)>,
}

impl Snapshots {
    /// Adds a state from server tick `tick`. Older-than-newest states are
    /// ignored; after a gap of more than 5 ticks the previous state is
    /// repeated one tick before the new one.
    pub fn push(&mut self, tick: f64, state: State) {
        if let Some(&(last, prev)) = self.list.last() {
            if tick < last {
                return;
            }
            if tick - last > GAP {
                self.insert((tick - 1.0, prev));
            }
        }
        self.insert((tick, state));
    }

    fn insert(&mut self, s: (f64, State)) {
        self.list.push(s);
        if self.list.len() > SNAPSHOTS {
            self.list.remove(0);
        }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The state at `tick`: interpolated between the two snapshots around
    /// it, the newest when past it, the oldest when before it.
    pub fn sample(&self, tick: f64) -> Option<State> {
        let first = self.list.first()?;
        if tick <= first.0 {
            return Some(first.1);
        }
        for w in self.list.windows(2) {
            let ((t0, a), (t1, b)) = (w[0], w[1]);
            if tick <= t1 {
                let f = if t1 > t0 {
                    ((tick - t0) / (t1 - t0)) as f32
                } else {
                    1.0
                };
                return Some(lerp_state(&a, &b, f));
            }
        }
        self.list.last().map(|s| s.1)
    }
}

/// Position linear, rotations by the shortest angle.
pub fn lerp_state(a: &State, b: &State, f: f32) -> State {
    let mut out = *a;
    for i in 0..3 {
        out.position[i] = a.position[i] + (b.position[i] - a.position[i]) * f as f64;
        out.body[i] = lerp_angle(a.body[i], b.body[i], f);
        out.look[i] = lerp_angle(a.look[i], b.look[i], f);
    }
    out
}

fn lerp_angle(a: f32, b: f32, f: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let mut d = (b - a) % TAU;
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    a + d * f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(x: f64) -> State {
        State {
            position: [x, 0.0, 0.0],
            body: [0.0; 3],
            look: [0.0; 3],
        }
    }

    #[test]
    fn render_tick_lags_by_the_base_delay() {
        let mut c = TickClock::new(30.0);
        c.told(100.0, None);
        let r = c.render_tick();
        assert!((r - (100.0 - BASE_DELAY)).abs() < 1e-9);
    }

    #[test]
    fn the_clock_advances_at_the_tick_rate() {
        let mut c = TickClock::new(30.0);
        c.told(0.0, None);
        for _ in 0..60 {
            c.tick(0.0, 1.0);
        }
        assert!((c.clock - 30.0).abs() < 1e-6, "{}", c.clock);
    }

    #[test]
    fn ping_adds_delay_up_to_the_cap() {
        let mut c = TickClock::new(30.0);
        c.told(1000.0, None);
        for _ in 0..2000 {
            c.tick(1.0, 1.0);
        }
        let r = c.render_tick();
        assert!((c.clock - r - MAX_DELAY).abs() < 1e-6);
    }

    #[test]
    fn render_tick_never_goes_back() {
        let mut c = TickClock::new(30.0);
        c.told(100.0, None);
        let a = c.render_tick();
        c.tick(10.0, 1.0); // a big ping raises the delay
        let b = c.render_tick();
        assert!(b >= a);
    }

    #[test]
    fn drift_is_corrected_slowly() {
        let mut c = TickClock::new(30.0);
        c.told(0.0, None);
        c.told(10.0, None); // the server is 10 ticks ahead
        let before = c.clock;
        c.tick(0.0, 1.0);
        let moved = c.clock - before - 0.5;
        assert!(moved > 0.0 && moved < 1.0, "{moved}");
    }

    #[test]
    fn samples_between_snapshots() {
        let mut s = Snapshots::default();
        s.push(10.0, st(0.0));
        s.push(11.0, st(2.0));
        assert_eq!(s.sample(10.5).unwrap().position[0], 1.0);
        assert_eq!(s.sample(5.0).unwrap().position[0], 0.0);
        assert_eq!(s.sample(20.0).unwrap().position[0], 2.0);
    }

    #[test]
    fn keeps_ten_and_ignores_old() {
        let mut s = Snapshots::default();
        for t in 0..15 {
            s.push(t as f64, st(t as f64));
        }
        assert_eq!(s.len(), SNAPSHOTS);
        s.push(3.0, st(99.0));
        assert_eq!(s.len(), SNAPSHOTS);
        assert_eq!(s.sample(100.0).unwrap().position[0], 14.0);
    }

    #[test]
    fn a_gap_holds_the_old_state() {
        let mut s = Snapshots::default();
        s.push(0.0, st(0.0));
        s.push(20.0, st(10.0));
        // Held still until one tick before the new update.
        assert_eq!(s.sample(10.0).unwrap().position[0], 0.0);
        assert_eq!(s.sample(19.5).unwrap().position[0], 5.0);
    }

    #[test]
    fn angles_take_the_short_way() {
        let a = 3.0;
        let b = -3.0;
        let m = lerp_angle(a, b, 0.5);
        assert!(m.abs() > 3.0, "{m}");
    }
}
