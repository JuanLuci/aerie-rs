//! Breaking and placing shown before the server answers (spec client-04).
//!
//! A break the client is sure of (anything in Creative; in Adventure a
//! soft block or a harvest, which go in one blow) and a placement change
//! the client's world at once, remembering what was there. The server's
//! change of the cell settles it; one it refuses (it says nothing, or the
//! block took damage and stands) is put back. Health and cracks are never
//! guessed: they follow the server.

use std::collections::HashMap;

/// How long a guess waits for the server before it is taken back.
const PATIENCE: f32 = 1.5;

/// A cell as the world stores it: block, filler, rotation.
pub type Cell = (u16, u16, u16);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub at: [i32; 3],
    pub to: Cell,
}

struct Guess {
    was: Cell,
    now: Cell,
    age: f32,
}

#[derive(Default)]
pub struct Predict {
    /// Changes for the world, taken by the app each frame.
    pub out: Vec<Change>,
    guesses: HashMap<[i32; 3], Guess>,
}

impl Predict {
    /// The block `was` at `at` broken.
    pub fn remove(&mut self, at: [i32; 3], was: Cell) {
        if !self.guesses.contains_key(&at) && was.0 != 0 {
            self.guess(at, was, (0, 0, 0));
        }
    }

    /// The block `id` put at `at` with rotation `rot`, where `was` is.
    pub fn place(&mut self, at: [i32; 3], was: Cell, id: u16, rot: u16) {
        if !self.guesses.contains_key(&at) && was.0 != id {
            self.guess(at, was, (id, 0, rot));
        }
    }

    fn guess(&mut self, at: [i32; 3], was: Cell, now: Cell) {
        log::debug!("shown before the server: {at:?} is {now:?}");
        self.guesses.insert(at, Guess { was, now, age: 0.0 });
        self.out.push(Change { at, to: now });
    }

    /// The server set the cell: its word is final.
    pub fn server_set(&mut self, at: [i32; 3]) {
        self.guesses.remove(&at);
    }

    /// The server's word on a block's health: it stands, so a guess that
    /// it went is wrong.
    pub fn damage(&mut self, at: [i32; 3], health: f32) {
        if health > 0.0 && self.guesses.get(&at).is_some_and(|g| g.now.0 == 0) {
            self.undo(at);
        }
    }

    /// Time passes; guesses the server left unanswered are taken back.
    /// `now` reads the cell's block as the world has it.
    pub fn tick(&mut self, dt: f32, now: impl Fn([i32; 3]) -> Option<u16>) {
        let mut late = Vec::new();
        for (at, g) in &mut self.guesses {
            g.age += dt;
            if g.age >= PATIENCE {
                late.push(*at);
            }
        }
        for at in late {
            if now(at).is_some_and(|id| id == self.guesses[&at].now.0) {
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
    fn a_break_shows_at_once_and_the_server_settles_it() {
        let mut p = Predict::default();
        p.remove(AT, (7, 0, 5));
        assert_eq!(
            p.out,
            vec![Change {
                at: AT,
                to: (0, 0, 0)
            }]
        );
        p.out.clear();
        p.server_set(AT);
        p.tick(PATIENCE * 2.0, |_| Some(0));
        assert!(p.out.is_empty());
    }

    #[test]
    fn a_refused_break_comes_back_with_its_rotation() {
        let mut p = Predict::default();
        p.remove(AT, (9, 0, 2));
        p.out.clear();
        // The server says it stands.
        p.damage(AT, 0.6);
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
        p.place(AT, (0, 0, 0), 4, 3);
        assert_eq!(
            p.out,
            vec![Change {
                at: AT,
                to: (4, 0, 3)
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
