//! Breaking and placing shown before the server answers.
//!
//! A blow that should finish a block (what one blow of that item does to
//! that block is learned from the server's answers) and a placement show
//! at once; the server's change of the cell settles it. One it refuses
//! (it says nothing, or the block took damage and stands) is put back.

use std::collections::HashMap;

/// How long a guess waits for the server before it is taken back.
const PATIENCE: f32 = 1.5;
/// How long after a blow the server's answer is read as its result.
const BLOW_ANSWER: f32 = 1.0;

/// A cell as the world stores it: block, filler, rotation.
pub type Cell = (u16, u16, u16);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub at: [i32; 3],
    pub to: Cell,
}

struct Guess {
    was: Cell,
    now: u16,
    age: f32,
}

struct Blow {
    at: [i32; 3],
    key: (u16, Option<String>),
    health: f32,
    age: f32,
}

#[derive(Default)]
pub struct Predict {
    /// Changes for the world, taken by the app each frame.
    pub out: Vec<Change>,
    guesses: HashMap<[i32; 3], Guess>,
    /// What one blow takes off, by block and held item.
    blow: HashMap<(u16, Option<String>), f32>,
    blows: Vec<Blow>,
}

impl Predict {
    /// A blow of `held` on `was` at `at`, with `health` left before it.
    pub fn hit(&mut self, at: [i32; 3], was: Cell, held: Option<String>, health: f32) {
        let key = (was.0, held);
        if self.guesses.contains_key(&at) {
            return;
        }
        if let Some(d) = self.blow.get(&key)
            && health + d <= 1e-4
        {
            self.guess(at, was, 0);
        }
        self.blows.retain(|b| b.at != at);
        self.blows.push(Blow {
            at,
            key,
            health,
            age: 0.0,
        });
    }

    /// The block `id` put at `at`, where `was` is.
    pub fn place(&mut self, at: [i32; 3], was: Cell, id: u16) {
        if !self.guesses.contains_key(&at) && was.0 != id {
            self.guess(at, was, id);
        }
    }

    fn guess(&mut self, at: [i32; 3], was: Cell, now: u16) {
        log::debug!("shown before the server: {at:?} is {now}");
        self.guesses.insert(at, Guess { was, now, age: 0.0 });
        self.out.push(Change {
            at,
            to: (now, 0, 0),
        });
    }

    /// The server set the cell: its word is final.
    pub fn server_set(&mut self, at: [i32; 3], id: u16) {
        self.guesses.remove(&at);
        // A block that went in one blow from whole: one blow does that.
        if id == 0
            && let Some(i) = self.blows.iter().position(|b| b.at == at)
        {
            let b = self.blows.swap_remove(i);
            if b.health >= 1.0 {
                self.blow.insert(b.key, -1.0);
            }
        }
    }

    /// The server's word on a block's health after a blow.
    pub fn damage(&mut self, at: [i32; 3], health: f32, delta: f32) {
        if let Some(b) = self.blows.iter().find(|b| b.at == at)
            && delta < 0.0
        {
            self.blow.insert(b.key.clone(), delta);
        }
        // It stands: a guess that it went is wrong.
        if health > 0.0 && self.guesses.get(&at).is_some_and(|g| g.now == 0) {
            self.undo(at);
        }
    }

    /// Time passes; guesses the server left unanswered are taken back.
    /// `now` reads the cell as the world has it.
    pub fn tick(&mut self, dt: f32, now: impl Fn([i32; 3]) -> Option<u16>) {
        for b in &mut self.blows {
            b.age += dt;
        }
        self.blows.retain(|b| b.age < BLOW_ANSWER);
        let mut late = Vec::new();
        for (at, g) in &mut self.guesses {
            g.age += dt;
            if g.age >= PATIENCE {
                late.push(*at);
            }
        }
        for at in late {
            if now(at).is_some_and(|id| id == self.guesses[&at].now) {
                self.undo(at);
            } else {
                self.guesses.remove(&at);
            }
        }
    }

    fn undo(&mut self, at: [i32; 3]) {
        if let Some(g) = self.guesses.remove(&at) {
            log::info!("server refused the change at {at:?}: put back");
            self.out.push(Change { at, to: g.was });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: [i32; 3] = [1, 2, 3];

    #[test]
    fn a_learned_one_blow_break_shows_at_once() {
        let mut p = Predict::default();
        // Not known yet: nothing guessed; the server breaks it.
        p.hit(AT, (7, 0, 0), None, 1.0);
        assert!(p.out.is_empty());
        p.server_set(AT, 0);
        // Next time it goes before the server says so.
        let b = [5, 2, 3];
        p.hit(b, (7, 0, 0), None, 1.0);
        assert_eq!(
            p.out,
            vec![Change {
                at: b,
                to: (0, 0, 0)
            }]
        );
        p.out.clear();
        p.server_set(b, 0);
        p.tick(PATIENCE * 2.0, |_| Some(0));
        assert!(p.out.is_empty());
    }

    #[test]
    fn blows_learned_from_damage_and_refusals_put_back() {
        let mut p = Predict::default();
        p.hit(AT, (9, 0, 2), Some("Pick".into()), 1.0);
        p.damage(AT, 0.5, -0.5);
        assert!(p.out.is_empty());
        // The second blow finishes it.
        p.hit(AT, (9, 0, 2), Some("Pick".into()), 0.5);
        assert_eq!(p.out.len(), 1);
        p.out.clear();
        // The server says it stands: put back as it was.
        p.damage(AT, 0.2, -0.3);
        assert_eq!(
            p.out,
            vec![Change {
                at: AT,
                to: (9, 0, 2)
            }]
        );
    }

    #[test]
    fn an_unanswered_placement_is_taken_back() {
        let mut p = Predict::default();
        p.place(AT, (0, 0, 0), 4);
        assert_eq!(
            p.out,
            vec![Change {
                at: AT,
                to: (4, 0, 0)
            }]
        );
        p.out.clear();
        p.tick(PATIENCE + 0.1, |_| Some(4));
        assert_eq!(
            p.out,
            vec![Change {
                at: AT,
                to: (0, 0, 0)
            }]
        );
    }
}
