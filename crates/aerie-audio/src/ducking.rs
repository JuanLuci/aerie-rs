//! Ducking (spec client-22): audio categories turned down while other
//! sounds play.
//!
//! Each category holds entries, one per source that ducks it (a sound
//! event, an audio category, a damage effect, a stinger). An entry slides
//! its gain down over its attack while the source plays, holds, and slides
//! back over its release to whatever other entry still holds the category
//! down. A category's duck gain is the lowest gain among its entries of the
//! highest priority, never under its `maxDuckingDb`; its effective gain is
//! that times its parent's, up the chain.

use std::collections::HashMap;

use aerie_protocol::proto::{AudioCategory, AudioCategoryDuckingRule, FadeCurve};

/// What started a duck (spec client-22, "Ducker entries").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    SoundEvent(u32),
    Category(u32),
    Damage(u32),
    Stinger(u32),
}

impl Source {
    /// The packed key: the kind in bits 48-55, the id below.
    pub fn key(self) -> u64 {
        let (kind, id) = match self {
            Source::SoundEvent(i) => (0u64, i),
            Source::Category(i) => (1, i),
            Source::Damage(i) => (2, i),
            Source::Stinger(i) => (3, i),
        };
        (kind << 48) | id as u64
    }
}

/// A gain for decibels: 0 at -100 dB or less; not finite → 1; never
/// negative.
pub fn db_gain(db: f32) -> f32 {
    if db <= -100.0 {
        return 0.0;
    }
    let g = 10f32.powf(db / 20.0);
    if !g.is_finite() { 1.0 } else { g.max(0.0) }
}

/// A time in milliseconds: negative or not finite → 0.
fn ms(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

/// The curve's value `t` of the way through a fade whose gain goes `down`.
pub fn curve(c: FadeCurve, t: f32, down: bool) -> f32 {
    let t = if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        t
    };
    use std::f32::consts::FRAC_PI_2;
    match c {
        FadeCurve::LOGARITHMIC => (9.0 * t + 1.0).log10(),
        FadeCurve::EXPONENTIAL => (10f32.powf(t) - 1.0) / 9.0,
        FadeCurve::S_CURVE => t * t * (3.0 - 2.0 * t),
        FadeCurve::EQUAL_POWER_SINE if down => 1.0 - (t * FRAC_PI_2).cos(),
        FadeCurve::EQUAL_POWER_SINE => (t * FRAC_PI_2).sin(),
        _ => t,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Attacking,
    Holding,
    Releasing,
    Settled,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub priority: i16,
    pub target: f32,
    pub current: f32,
    start: f32,
    release_target: f32,
    attack: f32,
    hold: f32,
    release: f32,
    timer: f32,
    curve: FadeCurve,
    release_curve: FadeCurve,
    pub sustained: bool,
    pub phase: Phase,
}

impl Entry {
    fn new() -> Self {
        Self {
            priority: 0,
            target: 1.0,
            current: 1.0,
            start: 1.0,
            release_target: 1.0,
            attack: 0.0,
            hold: 0.0,
            release: 0.0,
            timer: 0.0,
            curve: FadeCurve::LINEAR,
            release_curve: FadeCurve::LINEAR,
            sustained: false,
            phase: Phase::Settled,
        }
    }

    /// Whether it holds its category down (sustained, or below 1).
    fn holds(&self) -> bool {
        self.sustained || self.current < 1.0
    }

    /// Takes a rule's parameters, cutting a running timer to the new
    /// length of its phase.
    fn take(&mut self, rule: &AudioCategoryDuckingRule) {
        let target = db_gain(rule.ducking_volume_db);
        let (attack, hold, release) = (ms(rule.attack_ms), ms(rule.hold_ms), ms(rule.release_ms));
        let retarget = self.phase == Phase::Attacking && target != self.target;
        self.priority = rule.priority;
        self.target = target;
        self.attack = attack;
        self.hold = hold;
        self.release = release;
        self.curve = rule.curve;
        self.release_curve = rule.release_curve;
        if retarget {
            self.start = self.current;
            self.timer = attack;
        } else {
            let limit = match self.phase {
                Phase::Attacking => attack,
                Phase::Holding => hold,
                Phase::Releasing => release,
                Phase::Settled => return,
            };
            self.timer = self.timer.min(limit);
        }
    }

    /// The source plays: down toward the target over the attack.
    fn sustain(&mut self) {
        self.sustained = true;
        self.start = self.current;
        self.phase = Phase::Attacking;
        self.timer = self.attack;
        if self.attack <= 0.0 {
            self.current = self.target;
            self.phase = Phase::Settled;
        }
    }

    /// One step of a fade from `start` to `end` over `length` ms.
    fn fade(&mut self, dt_ms: f32, length: f32, end: f32, c: FadeCurve) -> bool {
        self.timer -= dt_ms;
        if self.timer > 0.0 && length > 0.0 {
            let t = (length - self.timer) / length;
            self.current = self.start + curve(c, t, end < self.start) * (end - self.start);
            false
        } else {
            self.current = end;
            true
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Category {
    parent: Option<usize>,
    floor: f32,
    rules: Vec<AudioCategoryDuckingRule>,
    entries: HashMap<u64, Entry>,
    /// Its own duck gain, as of the last update.
    gain: f32,
}

impl Category {
    /// The gain the entries hold the category at: of those that hold it
    /// down (`skip` left out, and with `releasing` false those releasing),
    /// the highest priority's lowest gain; none → 1.
    fn held_at(&self, skip: Option<u64>, releasing: bool) -> Option<f32> {
        let held = self
            .entries
            .iter()
            .filter(|(k, e)| Some(**k) != skip && e.holds())
            .filter(|(_, e)| releasing || e.phase != Phase::Releasing)
            .map(|(_, e)| e);
        let top = held.clone().map(|e| e.priority).max()?;
        held.filter(|e| e.priority == top)
            .map(|e| e.current)
            .reduce(f32::min)
    }

    fn release(&mut self, key: u64) {
        let target = self.held_at(Some(key), false).unwrap_or(1.0);
        let Some(e) = self.entries.get_mut(&key) else {
            return;
        };
        e.start = e.current;
        e.timer = e.release;
        e.release_target = target;
        e.phase = Phase::Releasing;
        if e.release <= 0.0 {
            e.current = target;
        }
    }
}

/// Every category's ducking.
#[derive(Clone, Debug, Default)]
pub struct Ducking {
    categories: Vec<Category>,
}

impl Ducking {
    /// The categories (index = the server's), with their parents, floors
    /// and the rules a category's own sounds duck others by. Entries of
    /// categories that stay are kept.
    pub fn set_categories(&mut self, list: &[(usize, AudioCategory)]) {
        for (i, c) in list {
            if self.categories.len() <= *i {
                self.categories.resize_with(i + 1, || Category {
                    gain: 1.0,
                    floor: 0.0,
                    ..Default::default()
                });
            }
            let k = &mut self.categories[*i];
            k.parent = usize::try_from(c.parent_audio_category_index)
                .ok()
                .filter(|p| p != i);
            k.floor = db_gain(c.max_ducking_db);
            k.rules = c.ducking_rules.clone().unwrap_or_default();
        }
    }

    /// The rules a category's own sounds bring.
    pub fn category_rules(&self, category: usize) -> &[AudioCategoryDuckingRule] {
        self.categories.get(category).map_or(&[], |c| &c.rules)
    }

    /// A source with `rules` started playing.
    pub fn start(&mut self, source: Source, rules: &[AudioCategoryDuckingRule]) {
        let key = source.key();
        for r in rules {
            let Some(c) = usize::try_from(r.target_audio_category_index)
                .ok()
                .and_then(|i| self.categories.get_mut(i))
            else {
                continue;
            };
            let e = c.entries.entry(key).or_insert_with(Entry::new);
            e.take(r);
            e.sustain();
        }
    }

    /// The source stopped: hold, then release.
    pub fn stop(&mut self, source: Source) {
        let key = source.key();
        for c in &mut self.categories {
            let Some(e) = c.entries.get_mut(&key) else {
                continue;
            };
            if !e.sustained {
                continue;
            }
            e.sustained = false;
            if e.hold > 0.0 {
                e.phase = Phase::Holding;
                e.timer = e.hold;
            } else {
                c.release(key);
            }
        }
    }

    /// A direct duck (a damage effect, a stinger): `category` at `gain`
    /// at once, sustained.
    pub fn set_direct(&mut self, source: Source, category: usize, gain: f32, priority: i16) {
        let Some(c) = self.categories.get_mut(category) else {
            return;
        };
        let e = c.entries.entry(source.key()).or_insert_with(Entry::new);
        e.priority = priority;
        e.target = gain;
        e.current = gain;
        e.sustained = true;
        e.phase = Phase::Settled;
    }

    /// A direct duck let go: back over `release_ms` along `curve`.
    pub fn release_direct(&mut self, source: Source, release_ms: f32, curve: FadeCurve) {
        let key = source.key();
        for c in &mut self.categories {
            if let Some(e) = c.entries.get_mut(&key) {
                e.sustained = false;
                e.release = ms(release_ms);
                e.release_curve = curve;
                c.release(key);
            }
        }
    }

    /// Time passes (`dt` seconds).
    pub fn update(&mut self, dt: f32) {
        let dt_ms = dt * 1000.0;
        for c in &mut self.categories {
            let mut release = Vec::new();
            for (k, e) in &mut c.entries {
                match e.phase {
                    Phase::Attacking => {
                        if e.fade(dt_ms, e.attack, e.target, e.curve) {
                            e.phase = Phase::Settled;
                        }
                    }
                    Phase::Holding => {
                        e.timer -= dt_ms;
                        if e.timer <= 0.0 {
                            release.push(*k);
                        }
                    }
                    Phase::Releasing => {
                        e.fade(dt_ms, e.release, e.release_target, e.release_curve);
                    }
                    Phase::Settled => {}
                }
            }
            for k in release {
                c.release(k);
            }
            c.entries
                .retain(|_, e| !(e.phase == Phase::Releasing && e.timer <= 0.0));
            c.gain = c.held_at(None, true).map_or(1.0, |g| g.max(c.floor));
        }
    }

    /// A category's own duck gain.
    pub fn own_gain(&self, category: usize) -> f32 {
        self.categories.get(category).map_or(1.0, |c| c.gain)
    }

    /// A category's effective ducking: its own gain times its parents'.
    pub fn gain(&self, category: usize) -> f32 {
        let mut g = 1.0;
        let mut at = Some(category);
        let mut steps = 0;
        while let Some(i) = at {
            let Some(c) = self.categories.get(i) else {
                break;
            };
            g *= c.gain;
            at = c.parent;
            steps += 1;
            if steps > 64 {
                break;
            }
        }
        g
    }

    /// The entry of `source` on `category`, if any.
    pub fn entry(&self, category: usize, source: Source) -> Option<&Entry> {
        self.categories.get(category)?.entries.get(&source.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(
        target: i32,
        db: f32,
        attack: f32,
        hold: f32,
        release: f32,
        prio: i16,
    ) -> AudioCategoryDuckingRule {
        AudioCategoryDuckingRule {
            target_audio_category_index: target,
            ducking_volume_db: db,
            attack_ms: attack,
            hold_ms: hold,
            release_ms: release,
            curve: FadeCurve::LINEAR,
            release_curve: FadeCurve::LINEAR,
            priority: prio,
        }
    }

    fn cats(n: usize) -> Ducking {
        let mut d = Ducking::default();
        let list: Vec<_> = (0..n)
            .map(|i| {
                (
                    i,
                    AudioCategory {
                        parent_audio_category_index: if i == 0 { -1 } else { 0 },
                        max_ducking_db: -100.0,
                        ..Default::default()
                    },
                )
            })
            .collect();
        d.set_categories(&list);
        d
    }

    #[test]
    fn gains_from_decibels() {
        assert_eq!(db_gain(-100.0), 0.0);
        assert!((db_gain(-6.0) - 0.501).abs() < 1e-3);
        assert_eq!(db_gain(0.0), 1.0);
        assert_eq!(db_gain(f32::NAN), 1.0);
    }

    #[test]
    fn curves_at_their_ends_and_middle() {
        for c in 0..5 {
            let c = FadeCurve(c);
            assert_eq!(curve(c, -1.0, false), 0.0);
            assert!((curve(c, 2.0, true) - 1.0).abs() < 1e-6);
        }
        assert!((curve(FadeCurve::S_CURVE, 0.5, false) - 0.5).abs() < 1e-6);
        assert!((curve(FadeCurve::LOGARITHMIC, 1.0 / 9.0, false) - 2f32.log10()).abs() < 1e-6);
        let up = curve(FadeCurve::EQUAL_POWER_SINE, 0.5, false);
        let down = curve(FadeCurve::EQUAL_POWER_SINE, 0.5, true);
        assert!((up - (0.25 * std::f32::consts::PI).sin()).abs() < 1e-6);
        assert!((down - (1.0 - (0.25 * std::f32::consts::PI).cos())).abs() < 1e-6);
    }

    #[test]
    fn attack_hold_release() {
        let mut d = cats(2);
        let s = Source::SoundEvent(7);
        d.start(s, &[rule(1, -100.0, 100.0, 50.0, 100.0, 0)]);
        d.update(0.05);
        assert!((d.own_gain(1) - 0.5).abs() < 1e-4, "{}", d.own_gain(1));
        d.update(0.06);
        assert_eq!(d.own_gain(1), 0.0);
        d.stop(s);
        assert_eq!(d.entry(1, s).unwrap().phase, Phase::Holding);
        d.update(0.06);
        assert_eq!(d.entry(1, s).unwrap().phase, Phase::Releasing);
        d.update(0.05);
        assert!((d.own_gain(1) - 0.5).abs() < 1e-4, "{}", d.own_gain(1));
        d.update(0.06);
        assert!(d.entry(1, s).is_none(), "removed once released");
        assert_eq!(d.own_gain(1), 1.0);
    }

    #[test]
    fn no_attack_jumps_at_once() {
        let mut d = cats(2);
        d.start(Source::SoundEvent(1), &[rule(1, -100.0, 0.0, 0.0, 0.0, 0)]);
        d.update(0.0);
        assert_eq!(d.own_gain(1), 0.0);
        assert_eq!(
            d.entry(1, Source::SoundEvent(1)).unwrap().phase,
            Phase::Settled
        );
    }

    #[test]
    fn the_highest_priority_wins_and_equal_ones_take_the_deeper() {
        let mut d = cats(2);
        let half = 20.0 * 0.5f32.log10();
        let quarter = 20.0 * 0.25f32.log10();
        d.start(Source::SoundEvent(1), &[rule(1, quarter, 0.0, 0.0, 0.0, 0)]);
        d.start(Source::SoundEvent(2), &[rule(1, half, 0.0, 0.0, 0.0, 0)]);
        d.update(0.0);
        assert!(
            (d.own_gain(1) - 0.25).abs() < 1e-4,
            "same priority: the deeper"
        );
        d.start(Source::SoundEvent(3), &[rule(1, half, 0.0, 0.0, 0.0, 5)]);
        d.update(0.0);
        assert!(
            (d.own_gain(1) - 0.5).abs() < 1e-4,
            "higher priority overrides"
        );
    }

    #[test]
    fn a_release_slides_to_the_duck_still_held() {
        let mut d = cats(2);
        let half = 20.0 * 0.5f32.log10();
        let a = Source::SoundEvent(1);
        d.start(a, &[rule(1, -100.0, 0.0, 0.0, 100.0, 0)]);
        d.start(Source::SoundEvent(2), &[rule(1, half, 0.0, 0.0, 0.0, 0)]);
        d.update(0.0);
        d.stop(a);
        d.update(0.1);
        assert!((d.own_gain(1) - 0.5).abs() < 1e-4, "{}", d.own_gain(1));
    }

    #[test]
    fn the_floor_and_the_parents() {
        let mut d = Ducking::default();
        let list = vec![
            (
                0,
                AudioCategory {
                    parent_audio_category_index: -1,
                    max_ducking_db: -100.0,
                    ..Default::default()
                },
            ),
            (
                1,
                AudioCategory {
                    parent_audio_category_index: 0,
                    max_ducking_db: 20.0 * 0.5f32.log10(),
                    ..Default::default()
                },
            ),
        ];
        d.set_categories(&list);
        d.start(Source::SoundEvent(1), &[rule(1, -100.0, 0.0, 0.0, 0.0, 0)]);
        d.set_direct(Source::Damage(1), 0, 0.5, 0);
        d.update(0.0);
        assert!((d.own_gain(1) - 0.5).abs() < 1e-4, "never under the floor");
        assert!((d.gain(1) - 0.25).abs() < 1e-4, "times the parent");
        d.release_direct(Source::Damage(1), 0.0, FadeCurve::LINEAR);
        d.update(0.0);
        assert!((d.gain(1) - 0.5).abs() < 1e-4);
    }
}
