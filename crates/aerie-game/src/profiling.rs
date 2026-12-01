//! The profiling module: cheap wall-clock timing of the frame's steps, for
//! our own debug overlay.
//!
//! The session starts and stops a measure around each step of spec
//! client-08's frame and around each render pass. Measures are listed in
//! the order they run.

use std::time::{Duration, Instant};

use crate::render::RenderPass;

/// A measured step, in the order the frame runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Measure {
    /// The whole frame.
    Frame,
    /// Finishing work queued by other threads.
    QueuedWork,
    /// The whole new-frame step.
    NewFrame,
    /// Loading progress while the world loads.
    Loading,
    /// Uploading finished chunk meshes.
    MeshUpload,
    /// Spawning and removing entities.
    EntityPrep,
    /// All fixed ticks of the frame.
    Ticks,
    /// Module pre-update.
    PreUpdate,
    /// Picking chunks to mesh and remesh.
    ChunkPrep,
    /// Gathering, sorting and preparing visible chunks.
    VisibleChunks,
    /// Module update.
    Update,
    /// Building the scene data.
    SceneData,
    /// The whole render step.
    Render,
    /// One render pass.
    Pass(RenderPass),
}

impl Measure {
    /// The measures before the render passes.
    const STEPS: [Measure; 13] = [
        Self::Frame,
        Self::QueuedWork,
        Self::NewFrame,
        Self::Loading,
        Self::MeshUpload,
        Self::EntityPrep,
        Self::Ticks,
        Self::PreUpdate,
        Self::ChunkPrep,
        Self::VisibleChunks,
        Self::Update,
        Self::SceneData,
        Self::Render,
    ];

    /// How many measures there are.
    pub const COUNT: usize = Self::STEPS.len() + RenderPass::ALL.len();

    /// Every measure, in frame order.
    pub fn all() -> impl Iterator<Item = Measure> {
        Self::STEPS
            .into_iter()
            .chain(RenderPass::ALL.into_iter().map(Measure::Pass))
    }

    /// The position in frame order.
    pub fn index(self) -> usize {
        match self {
            Self::Pass(pass) => Self::STEPS.len() + pass.index(),
            step => Self::STEPS.iter().position(|s| *s == step).unwrap_or(0),
        }
    }

    /// A short name for the overlay.
    pub fn name(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::QueuedWork => "queued work",
            Self::NewFrame => "new frame",
            Self::Loading => "loading",
            Self::MeshUpload => "mesh upload",
            Self::EntityPrep => "entity prep",
            Self::Ticks => "ticks",
            Self::PreUpdate => "pre-update",
            Self::ChunkPrep => "chunk prep",
            Self::VisibleChunks => "visible chunks",
            Self::Update => "update",
            Self::SceneData => "scene data",
            Self::Render => "render",
            Self::Pass(pass) => pass.name(),
        }
    }
}

/// The timing of one measure.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    started: Option<Instant>,
    /// The last completed measurement.
    pub last: Duration,
    /// Sum of all measurements since the last reset.
    pub total: Duration,
    /// How many measurements since the last reset.
    pub samples: u32,
}

impl Timing {
    /// The mean since the last reset.
    pub fn average(&self) -> Duration {
        if self.samples == 0 {
            Duration::ZERO
        } else {
            self.total / self.samples
        }
    }
}

/// The profiling module.
#[derive(Debug)]
pub struct Profiling {
    /// When off, start and stop do nothing.
    pub enabled: bool,
    timings: [Timing; Measure::COUNT],
}

impl Default for Profiling {
    fn default() -> Self {
        Self {
            enabled: true,
            timings: [Timing::default(); Measure::COUNT],
        }
    }
}

impl Profiling {
    /// Starts measuring a step.
    pub fn start(&mut self, measure: Measure) {
        if self.enabled {
            self.timings[measure.index()].started = Some(Instant::now());
        }
    }

    /// Stops measuring a step; a stop without a start is ignored.
    pub fn stop(&mut self, measure: Measure) {
        if !self.enabled {
            return;
        }
        let timing = &mut self.timings[measure.index()];
        if let Some(started) = timing.started.take() {
            let elapsed = started.elapsed();
            timing.last = elapsed;
            timing.total += elapsed;
            timing.samples = timing.samples.saturating_add(1);
        }
    }

    /// The timing of one measure.
    pub fn timing(&self, measure: Measure) -> &Timing {
        &self.timings[measure.index()]
    }

    /// Every measure with its timing, in frame order.
    pub fn timings(&self) -> impl Iterator<Item = (Measure, &Timing)> {
        Measure::all().map(|m| (m, &self.timings[m.index()]))
    }

    /// Clears totals and sample counts (the last values stay).
    pub fn reset(&mut self) {
        for timing in &mut self.timings {
            timing.total = Duration::ZERO;
            timing.samples = 0;
        }
    }

    /// The module update.
    pub fn update(&mut self) {
        // TODO(spec client-08): the official module's per-frame work is not
        // described; ours keeps its timings in start/stop.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_follow_frame_order() {
        for (i, m) in Measure::all().enumerate() {
            assert_eq!(m.index(), i, "{m:?}");
        }
        assert_eq!(Measure::all().count(), Measure::COUNT);
    }

    #[test]
    fn start_stop_counts_samples() {
        let mut p = Profiling::default();
        p.start(Measure::Ticks);
        p.stop(Measure::Ticks);
        p.stop(Measure::Ticks);
        assert_eq!(p.timing(Measure::Ticks).samples, 1);
        p.enabled = false;
        p.start(Measure::Ticks);
        p.stop(Measure::Ticks);
        assert_eq!(p.timing(Measure::Ticks).samples, 1);
        p.reset();
        assert_eq!(p.timing(Measure::Ticks).samples, 0);
    }
}
