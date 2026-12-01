//! What the player can see of how the game runs: the frame rate in a
//! corner, a graph of the last frames' times under it, and the debug
//! screen (F3) with where the player is, what it looks at and what the
//! client holds.

use std::collections::VecDeque;

/// Frames the graph shows.
pub const GRAPH_FRAMES: usize = 180;

#[derive(Clone, Debug, Default)]
pub struct Perf {
    /// Milliseconds of the last frames (newest last).
    pub frames: VecDeque<f32>,
    /// Frames a second over the last half second.
    pub fps: f32,
    pub cpu_ms: f32,
    pub gpu_ms: Option<f32>,
    pub sections_drawn: usize,
    pub sections_meshed: usize,
    /// The world's share of the screen's resolution, percent.
    pub render_scale: u32,
    pub particles: usize,
    pub entities: usize,
    pub entities_drawn: usize,
    count: u32,
    span: f32,
    /// What is shown: the graph, the debug screen.
    pub graph: bool,
    pub screen: bool,
}

impl Perf {
    /// A frame that took `ms`.
    pub fn frame(&mut self, ms: f32) {
        self.frames.push_back(ms);
        while self.frames.len() > GRAPH_FRAMES {
            self.frames.pop_front();
        }
        self.count += 1;
        self.span += ms;
        if self.span >= 500.0 {
            self.fps = self.count as f32 * 1000.0 / self.span;
            self.count = 0;
            self.span = 0.0;
        }
    }

    /// The slowest of the frames kept, ms.
    pub fn worst(&self) -> f32 {
        self.frames.iter().copied().fold(0.0, f32::max)
    }

    /// A tap on the frame rate: nothing more → the graph → the graph and
    /// the debug screen → nothing more.
    pub fn cycle(&mut self) {
        (self.graph, self.screen) = match (self.graph, self.screen) {
            (false, _) => (true, false),
            (true, false) => (true, true),
            (true, true) => (false, false),
        };
    }
}

/// The compass word for a yaw (0 looks toward -Z, north).
pub fn facing(yaw: f32) -> &'static str {
    let a = (-yaw.to_degrees()).rem_euclid(360.0);
    match ((a + 45.0) / 90.0) as i32 % 4 {
        0 => "north (-Z)",
        1 => "east (+X)",
        2 => "south (+Z)",
        _ => "west (-X)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_per_second_over_half_a_second() {
        let mut p = Perf::default();
        for _ in 0..40 {
            p.frame(1000.0 / 60.0);
        }
        assert!((p.fps - 60.0).abs() < 1.0, "{}", p.fps);
        for _ in 0..300 {
            p.frame(5.0);
        }
        assert_eq!(p.frames.len(), GRAPH_FRAMES);
    }

    #[test]
    fn taps_cycle_what_shows() {
        let mut p = Perf::default();
        p.cycle();
        assert!(p.graph && !p.screen);
        p.cycle();
        assert!(p.graph && p.screen);
        p.cycle();
        assert!(!p.graph && !p.screen);
    }

    #[test]
    fn compass() {
        assert_eq!(facing(0.0), "north (-Z)");
        assert_eq!(facing(std::f32::consts::FRAC_PI_2), "west (-X)");
        assert_eq!(facing(-std::f32::consts::FRAC_PI_2), "east (+X)");
        assert_eq!(facing(std::f32::consts::PI), "south (+Z)");
    }
}
