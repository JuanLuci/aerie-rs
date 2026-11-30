//! Entity effects (spec 19): what is active on an entity, how effects
//! overlap, their periodic stat changes, and the updates viewers get.

use aerie_protocol::proto::{self as p, OverlapBehavior as Overlap};
use aerie_protocol::wire::Wire;

use crate::stats::Cond;

/// The name of the effects table among the registry extras.
pub const TABLE: &str = "entity-effects";

/// What removing an effect does.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Removal {
    /// The effect goes.
    #[default]
    Complete,
    /// It stops being infinite and runs out its duration.
    Infinite,
    /// Its duration ends: it goes at the next tick.
    Duration,
}

#[derive(Clone, Debug, Default)]
pub struct Effect {
    /// The effect's asset name (what a player's save calls it).
    pub name: String,
    pub duration: f32,
    pub infinite: bool,
    pub debuff: bool,
    pub icon: Option<String>,
    pub overlap: Overlap,
    /// Seconds between stat changes; 0: once.
    pub cooldown: f32,
    /// Stat changes of a cycle: (stat, amount).
    pub stats: Vec<(i32, f32)>,
    pub percent: bool,
    pub removal: Removal,
    pub invulnerable: bool,
    /// Modifiers on stat maximums while active: (stat, multiplicative,
    /// amount).
    pub modifiers: Vec<(i32, bool, f32)>,
    /// The entity must meet these for the effect to apply and to stay.
    pub conditions: Vec<Cond>,
    /// What a knockback on the entity is multiplied by while it is active
    /// (none: 1).
    pub knockback: Option<f64>,
    /// What it does to the damage the entity takes and deals, by cause
    /// (spec 39).
    pub resist: Vec<Resistance>,
    pub outgoing: Vec<Resistance>,
}

/// A change to the damage of a cause: subtracted (`flat`) or a share
/// (`percent`); an unnamed kind counts for neither.
#[derive(Clone, Debug, PartialEq)]
pub struct Resistance {
    pub cause: String,
    pub flat: Option<bool>,
    pub amount: f32,
}

/// `{cause: [{Amount, CalculationType}]}`.
fn resistances(v: Option<&serde_json::Value>) -> Vec<Resistance> {
    let mut out = Vec::new();
    for (cause, list) in v.and_then(|x| x.as_object()).into_iter().flatten() {
        for m in list.as_array().into_iter().flatten() {
            out.push(Resistance {
                cause: cause.clone(),
                flat: match m.get("CalculationType").and_then(|x| x.as_str()) {
                    Some("Flat") => Some(true),
                    Some("Percent") => Some(false),
                    _ => None,
                },
                amount: m.get("Amount").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
            });
        }
    }
    out
}

#[derive(Default)]
pub struct Book {
    pub effects: Vec<Option<Effect>>,
}

impl Book {
    /// From the effects registry packet and the server table (one line
    /// per effect: `index<TAB>{RemovalBehavior, Invulnerable,
    /// RawStatModifiers: [[stat, multiplicative, amount]], ApplyConditions,
    /// KnockbackMultiplier}`).
    pub fn build(registry: &[u8], table: &str) -> anyhow::Result<Book> {
        let (m, _) = p::UpdateEntityEffects::decode(registry, 0)?;
        let mut book = Book::default();
        for (i, e) in m.entity_effects.into_iter().flatten() {
            let Ok(i) = usize::try_from(i) else { continue };
            if book.effects.len() <= i {
                book.effects.resize_with(i + 1, || None);
            }
            book.effects[i] = Some(Effect {
                name: e.id.unwrap_or_default(),
                duration: e.duration,
                infinite: e.infinite,
                debuff: e.debuff,
                icon: e.status_effect_icon,
                overlap: e.overlap_behavior,
                cooldown: e.damage_calculator_cooldown as f32,
                stats: e.stat_modifiers.unwrap_or_default(),
                percent: e.value_type == p::ValueType::PERCENT,
                ..Default::default()
            });
        }
        for l in table.lines() {
            let Some((i, json)) = l.split_once('\t') else {
                continue;
            };
            let (Ok(i), Ok(v)) = (
                i.parse::<usize>(),
                serde_json::from_str::<serde_json::Value>(json),
            ) else {
                continue;
            };
            let Some(Some(e)) = book.effects.get_mut(i) else {
                continue;
            };
            e.removal = match v.get("RemovalBehavior").and_then(|x| x.as_str()) {
                Some(s) if s.eq_ignore_ascii_case("Infinite") => Removal::Infinite,
                Some(s) if s.eq_ignore_ascii_case("Duration") => Removal::Duration,
                _ => Removal::Complete,
            };
            e.invulnerable = v.get("Invulnerable").and_then(|x| x.as_bool()) == Some(true);
            for m in v
                .get("RawStatModifiers")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
            {
                if let (Some(stat), Some(mult), Some(amount)) = (
                    m.get(0).and_then(|x| x.as_i64()),
                    m.get(1).and_then(|x| x.as_bool()),
                    m.get(2).and_then(|x| x.as_f64()),
                ) {
                    e.modifiers.push((stat as i32, mult, amount as f32));
                }
            }
            e.conditions = crate::stats::conds(v.get("ApplyConditions"));
            if let Some(m) = v.get("KnockbackMultiplier").and_then(|x| x.as_f64()) {
                e.knockback = Some(m);
            }
            e.resist = resistances(v.get("DamageResistance"));
            e.outgoing = resistances(v.get("OutgoingDamage"));
        }
        Ok(book)
    }

    pub fn get(&self, i: i32) -> Option<&Effect> {
        self.effects.get(usize::try_from(i).ok()?)?.as_ref()
    }

    /// The index of the effect with this name.
    pub fn index_of(&self, name: &str) -> Option<i32> {
        self.effects
            .iter()
            .position(|e| e.as_ref().is_some_and(|e| e.name == name))
            .map(|i| i as i32)
    }
}

/// An active effect as a player's save keeps it (spec 35).
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub name: String,
    pub initial: f32,
    pub remaining: f32,
    /// Time since the last cycle (the official save calls it the time since
    /// the last damage).
    pub since_cycle: f32,
    pub cycled: bool,
    pub infinite: bool,
    pub debuff: bool,
    pub icon: Option<String>,
    pub invulnerable: bool,
}

#[derive(Clone, Debug)]
pub struct Active {
    pub index: i32,
    initial: f32,
    pub remaining: f32,
    pub infinite: bool,
    debuff: bool,
    icon: Option<String>,
    since_cycle: f32,
    cycled: bool,
    invulnerable: bool,
}

impl Active {
    fn update(&self, infinite: bool) -> p::EntityEffectUpdate {
        p::EntityEffectUpdate {
            r#type: p::EffectOp::ADD,
            id: self.index,
            remaining_time: self.remaining,
            infinite,
            debuff: self.debuff,
            status_effect_icon: self.icon.clone(),
        }
    }
}

/// The effects active on one entity.
#[derive(Clone, Debug, Default)]
pub struct Controller {
    active: Vec<Active>,
    changes: Vec<p::EntityEffectUpdate>,
    /// An active effect makes the entity invulnerable.
    pub invulnerable: bool,
}

impl Controller {
    pub fn has(&self, index: i32) -> bool {
        self.active.iter().any(|a| a.index == index)
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// The active effects in the order the official server lists them.
    fn order(&self) -> Vec<i32> {
        crate::changes::map_order(self.active.iter().map(|a| a.index))
    }

    /// Adds an effect, for `duration` seconds or the effect's own way
    /// (infinite or its duration). `ok`: its conditions hold. True when a
    /// new effect became active (stat modifiers must be recomputed).
    pub fn add(&mut self, book: &Book, index: i32, duration: Option<f32>, ok: bool) -> bool {
        let Some(e) = book.get(index) else {
            return false;
        };
        if !ok {
            return false;
        }
        let at = self.active.iter().position(|a| a.index == index);
        if duration.is_none() && e.infinite {
            let new = at.is_none();
            let i = at.unwrap_or_else(|| {
                self.active.push(Active {
                    index,
                    initial: 1.0,
                    remaining: 1.0,
                    infinite: true,
                    debuff: false,
                    icon: Some(String::new()),
                    since_cycle: 0.0,
                    cycled: false,
                    invulnerable: e.invulnerable,
                });
                self.active.len() - 1
            });
            self.active[i].infinite = true;
            let u = self.active[i].update(true);
            self.changes.push(u);
            return new;
        }
        let duration = duration.unwrap_or(e.duration);
        match at {
            Some(i) => {
                let a = &mut self.active[i];
                if a.infinite || e.overlap == Overlap::IGNORE {
                    return false;
                }
                a.remaining = if e.overlap == Overlap::EXTEND {
                    a.remaining + duration
                } else {
                    duration
                };
                let u = a.update(false);
                self.changes.push(u);
                false
            }
            None => {
                let a = Active {
                    index,
                    initial: duration,
                    remaining: duration,
                    infinite: false,
                    debuff: e.debuff,
                    icon: e.icon.clone(),
                    since_cycle: 0.0,
                    cycled: false,
                    invulnerable: e.invulnerable,
                };
                self.changes.push(a.update(false));
                self.active.push(a);
                true
            }
        }
    }

    /// Removes every effect, each the way its own removal behaviour says
    /// (a death, a respawn). True when one left.
    pub fn clear(&mut self, book: &Book) -> bool {
        let mut left = false;
        for i in self.order() {
            let how = book.get(i).map(|e| e.removal).unwrap_or_default();
            left |= self.remove(i, how);
        }
        left
    }

    /// Removes an effect the way `how` says. True when it left.
    pub fn remove(&mut self, index: i32, how: Removal) -> bool {
        let Some(i) = self.active.iter().position(|a| a.index == index) else {
            return false;
        };
        match how {
            Removal::Complete => {
                self.active.remove(i);
                self.changes.push(p::EntityEffectUpdate {
                    r#type: p::EffectOp::REMOVE,
                    id: index,
                    remaining_time: 0.0,
                    infinite: false,
                    debuff: false,
                    status_effect_icon: Some(String::new()),
                });
                return true;
            }
            Removal::Infinite => self.active[i].infinite = false,
            Removal::Duration => self.active[i].remaining = 0.0,
        }
        let mut u = self.active[i].update(self.active[i].infinite);
        u.r#type = p::EffectOp::REMOVE;
        self.changes.push(u);
        false
    }

    /// One tick: every effect whose conditions still hold (`ok`) runs its
    /// cycle — `change(stats, percent)` applies a cycle's stat changes —
    /// and loses time; the ones that ran out or no longer apply leave.
    /// True when an effect left.
    pub fn tick(
        &mut self,
        book: &Book,
        dt: f32,
        mut ok: impl FnMut(&Effect) -> bool,
        mut change: impl FnMut(&[(i32, f32)], bool),
    ) -> bool {
        if self.active.is_empty() {
            return false;
        }
        let mut gone = Vec::new();
        let mut invulnerable = false;
        for index in self.order() {
            let Some(a) = self.active.iter_mut().find(|a| a.index == index) else {
                continue;
            };
            let Some(e) = book.get(index).filter(|e| ok(e)) else {
                gone.push(index);
                continue;
            };
            let dt = a.remaining.min(dt);
            let cycles = if e.cooldown > 0.0 {
                a.since_cycle += dt;
                let n = (a.since_cycle / e.cooldown).floor() as i32;
                a.since_cycle %= e.cooldown;
                n
            } else if !a.cycled {
                a.cycled = true;
                1
            } else {
                0
            };
            if cycles > 0 && !e.stats.is_empty() {
                change(&e.stats, e.percent);
            }
            if !a.infinite {
                a.remaining -= dt;
                if a.remaining <= 0.0 {
                    gone.push(index);
                }
            }
            invulnerable |= a.invulnerable;
        }
        self.invulnerable = invulnerable;
        for i in &gone {
            self.remove(*i, Removal::Complete);
        }
        !gone.is_empty()
    }

    /// The modifiers active effects put on stat maximums: (stat,
    /// multiplicative, amount).
    pub fn modifiers(&self, book: &Book) -> Vec<(i32, bool, f32)> {
        self.active
            .iter()
            .filter(|a| a.infinite || a.remaining > 0.0)
            .filter_map(|a| book.get(a.index))
            .flat_map(|e| e.modifiers.iter().copied())
            .collect()
    }

    /// The damage changes of its active effects: taken (`outgoing` false)
    /// or dealt.
    pub fn resistances<'a>(
        &'a self,
        book: &'a Book,
        outgoing: bool,
    ) -> impl Iterator<Item = &'a Resistance> {
        self.active
            .iter()
            .filter_map(|a| book.get(a.index))
            .flat_map(move |e| if outgoing { &e.outgoing } else { &e.resist })
    }

    /// What a knockback on the entity is multiplied by: the product of its
    /// active effects' multipliers.
    pub fn knockback(&self, book: &Book) -> f64 {
        self.active
            .iter()
            .filter_map(|a| book.get(a.index))
            .map(|e| e.knockback.unwrap_or(1.0))
            .product()
    }

    /// The changes since the last call, for the entity's viewers.
    pub fn take_changes(&mut self) -> Option<p::EntityEffectsUpdate> {
        if self.changes.is_empty() {
            return None;
        }
        Some(p::EntityEffectsUpdate {
            entity_effect_updates: std::mem::take(&mut self.changes),
        })
    }

    /// What the save keeps of the active effects.
    pub fn saved(&self, book: &Book) -> Vec<Saved> {
        self.order()
            .into_iter()
            .filter_map(|i| self.active.iter().find(|a| a.index == i))
            .filter_map(|a| {
                Some(Saved {
                    name: book.get(a.index)?.name.clone(),
                    initial: a.initial,
                    remaining: a.remaining,
                    since_cycle: a.since_cycle,
                    cycled: a.cycled,
                    infinite: a.infinite,
                    debuff: a.debuff,
                    icon: a.icon.clone(),
                    invulnerable: a.invulnerable,
                })
            })
            .collect()
    }

    /// Puts saved effects back (a player joining again): the ones the
    /// assets no longer know are dropped. They go out to the player with
    /// its first entity update (nothing is queued for viewers).
    pub fn restore(&mut self, book: &Book, saved: &[Saved]) {
        for s in saved {
            let Some(index) = book.index_of(&s.name) else {
                continue;
            };
            self.active.retain(|a| a.index != index);
            self.active.push(Active {
                index,
                initial: s.initial,
                remaining: s.remaining,
                infinite: s.infinite,
                debuff: s.debuff,
                icon: s.icon.clone(),
                since_cycle: s.since_cycle,
                cycled: s.cycled,
                invulnerable: s.invulnerable,
            });
        }
    }

    /// Everything active, for a viewer that starts seeing the entity.
    pub fn init(&self) -> p::EntityEffectsUpdate {
        p::EntityEffectsUpdate {
            entity_effect_updates: self
                .order()
                .into_iter()
                .filter_map(|i| self.active.iter().find(|a| a.index == i))
                .map(|a| a.update(a.infinite))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> Book {
        let regen = Effect {
            name: "Regen".into(),
            duration: 60.0,
            icon: Some("regen.png".into()),
            ..Default::default()
        };
        Book {
            effects: vec![None, Some(regen)],
        }
    }

    #[test]
    fn saved_effects_come_back_with_their_time() {
        let book = book();
        let mut c = Controller::default();
        assert!(c.add(&book, 1, Some(20.0), true));
        c.tick(&book, 1.5, |_| true, |_, _| {});
        let saved = c.saved(&book);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name, "Regen");
        assert_eq!((saved[0].initial, saved[0].remaining), (20.0, 18.5));

        let mut back = Controller::default();
        back.restore(&book, &saved);
        assert!(back.has(1));
        // Nothing is queued for viewers: the player's own update lists it.
        assert!(back.take_changes().is_none());
        let u = back.init().entity_effect_updates;
        assert_eq!((u.len(), u[0].remaining_time), (1, 18.5));
        assert_eq!(back.saved(&book), saved);
    }

    #[test]
    fn effects_the_assets_dropped_are_not_restored() {
        let book = book();
        let mut c = Controller::default();
        let mut s = SavedFor::one();
        s.name = "Gone".into();
        c.restore(&book, &[s]);
        assert!(c.is_empty());
    }

    struct SavedFor;
    impl SavedFor {
        fn one() -> Saved {
            Saved {
                name: "Regen".into(),
                initial: 1.0,
                remaining: 1.0,
                since_cycle: 0.0,
                cycled: false,
                infinite: false,
                debuff: false,
                icon: None,
                invulnerable: false,
            }
        }
    }
}
