//! The game session and its frame loop (spec client-08).
//!
//! The shell calls [`GameSession::frame`] once per displayed frame while in
//! game. It runs the new-frame step (fixed 60 Hz ticks, pre-update with the
//! interpolation alpha, update, scene data) and then the render order
//! through [`RenderHooks`].

use crate::modules::{DrawStats, Modules};
use crate::profiling::Measure;
use crate::render::{RenderHooks, RenderPass};

/// Length of one fixed tick: 60 ticks per second.
pub const TICK_LENGTH: f64 = 1.0 / 60.0;

/// The most time the tick accumulator holds, so at most 5 ticks run in one
/// frame; slower frames drop time.
pub const MAX_ACCUMULATED: f64 = 1.0 / 12.0;

/// The longest the session stays in loading, in seconds.
pub const LOADING_TIMEOUT: f64 = 30.0;

/// The fixed tick accumulator.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FixedTicker {
    accumulator: f64,
}

impl FixedTicker {
    /// Adds a frame's time (capped) and returns how many ticks to run.
    pub fn advance(&mut self, dt: f64) -> u32 {
        self.accumulator = (self.accumulator + dt.max(0.0)).min(MAX_ACCUMULATED);
        let mut ticks = 0;
        while self.accumulator >= TICK_LENGTH {
            self.accumulator -= TICK_LENGTH;
            ticks += 1;
        }
        ticks
    }

    /// The interpolation alpha: the share of a tick left over, at most 1.
    pub fn alpha(&self) -> f32 {
        (self.accumulator / TICK_LENGTH).min(1.0) as f32
    }

    /// The time held over to the next frame.
    pub fn accumulated(&self) -> f64 {
        self.accumulator
    }
}

/// Runs one module call, writing its name to the call log first.
macro_rules! call {
    ($self:ident, $name:literal, $($call:tt)*) => {{
        $self.log($name);
        $self.modules.$($call)*;
    }};
}

/// One game session: created when the player joins a world.
#[derive(Debug)]
pub struct GameSession {
    /// Every module, in creation order.
    pub modules: Modules,
    /// While paused the clock stands still and some module steps skip.
    pub paused: bool,
    /// Scales the frame time before the new-frame step.
    pub time_scale: f64,
    frame_count: u64,
    clock: f64,
    frame_time: f64,
    ticker: FixedTicker,
    ticks_last_frame: u32,
    alpha: f32,
    /// Seconds spent loading; `None` once the world is loaded.
    loading: Option<f64>,
    has_scene_data: bool,
    draw_stats: DrawStats,
    /// When set, every step's name is appended (tests, debugging).
    pub call_log: Option<Vec<&'static str>>,
}

impl Default for GameSession {
    fn default() -> Self {
        Self::new()
    }
}

impl GameSession {
    /// Creates the session and its modules, in the spec's order.
    pub fn new() -> Self {
        let modules = Modules::new();
        // TODO(spec client-08): the session also owns chat, notifications,
        // hit detection, voice, the packet handler, the scene renderer, the
        // main and sun-shadow views, the post-effect renderer and, after
        // the modules, the trigger-volume and point gizmo renderers.
        Self {
            modules,
            paused: false,
            time_scale: 1.0,
            frame_count: 0,
            clock: 0.0,
            frame_time: 0.0,
            ticker: FixedTicker::default(),
            ticks_last_frame: 0,
            alpha: 0.0,
            loading: Some(0.0),
            has_scene_data: false,
            draw_stats: DrawStats::default(),
            call_log: None,
        }
    }

    /// Frames counted so far.
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// The session clock in seconds; it stands still while paused.
    pub fn clock(&self) -> f64 {
        self.clock
    }

    /// The last frame time given to the new-frame step (already scaled).
    pub fn frame_time(&self) -> f64 {
        self.frame_time
    }

    /// Fixed ticks run by the last new-frame step.
    pub fn ticks_last_frame(&self) -> u32 {
        self.ticks_last_frame
    }

    /// The interpolation alpha of the last new-frame step.
    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// The fixed tick accumulator.
    pub fn ticker(&self) -> &FixedTicker {
        &self.ticker
    }

    /// Whether the world is still loading.
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Whether the last new-frame step produced scene data to draw.
    pub fn has_scene_data(&self) -> bool {
        self.has_scene_data
    }

    /// Adds draws to this frame's counters.
    pub fn count_draws(&mut self, draw_calls: u32, triangles: u64) {
        self.draw_stats.draw_calls += draw_calls;
        self.draw_stats.triangles += triangles;
    }

    fn log(&mut self, step: &'static str) {
        if let Some(log) = &mut self.call_log {
            log.push(step);
        }
    }

    /// One displayed frame in game: queued work, new frame (with the frame
    /// time scaled by the time scale), render.
    pub fn frame(&mut self, real_dt: f64, rendering: bool, hooks: &mut impl RenderHooks) {
        self.modules.profiling.start(Measure::Frame);

        self.modules.profiling.start(Measure::QueuedWork);
        self.log("finish_queued_work");
        // TODO(spec client-08): finish work queued by other threads.
        let previous = std::mem::take(&mut self.draw_stats);
        self.modules.fps_overlay.set_previous_draw_stats(previous);
        self.modules.profiling.stop(Measure::QueuedWork);

        self.new_frame(real_dt * self.time_scale, rendering);
        self.render(hooks);

        self.modules.profiling.stop(Measure::Frame);
    }

    /// The new-frame step with an already scaled frame time.
    pub fn new_frame(&mut self, dt: f64, rendering: bool) {
        self.modules.profiling.start(Measure::NewFrame);
        self.has_scene_data = false;

        // 1. Count the frame, run the clock.
        self.frame_count += 1;
        if !self.paused {
            self.clock += dt;
        }
        self.frame_time = dt;

        // 2. Loading.
        if let Some(elapsed) = self.loading {
            self.modules.profiling.start(Measure::Loading);
            self.log("loading.upload_meshes");
            // TODO(spec client-08): upload finished chunk meshes, show the
            // progress (`LoadingProgress::fraction`).
            self.log("loading.progress");
            let progress = self.modules.map.loading_progress();
            let elapsed = elapsed + dt;
            self.loading = (!progress.complete() && elapsed < LOADING_TIMEOUT).then_some(elapsed);
            self.modules.profiling.stop(Measure::Loading);
        }

        // 3. Chunk meshes to the GPU.
        self.modules.profiling.start(Measure::MeshUpload);
        self.log("upload_chunk_meshes");
        // TODO(spec client-08, client-10)
        self.modules.profiling.stop(Measure::MeshUpload);

        // 4. Entities the network delivered.
        self.modules.profiling.start(Measure::EntityPrep);
        self.log("prepare_entities");
        // TODO(spec client-08): spawn and remove entities.
        self.modules.profiling.stop(Measure::EntityPrep);

        // 5. Fixed ticks; 6. interpolation alpha.
        self.modules.profiling.start(Measure::Ticks);
        self.ticks_last_frame = self.ticker.advance(dt);
        for _ in 0..self.ticks_last_frame {
            self.tick();
        }
        self.alpha = self.ticker.alpha();
        self.modules.profiling.stop(Measure::Ticks);

        // 7. Pre-update.
        self.modules.profiling.start(Measure::PreUpdate);
        self.pre_update(self.alpha);
        self.modules.profiling.stop(Measure::PreUpdate);

        // 8. Chunks to mesh and remesh.
        self.modules.profiling.start(Measure::ChunkPrep);
        self.log("prepare_chunks");
        // TODO(spec client-08)
        self.modules.profiling.stop(Measure::ChunkPrep);

        // 9. Visible chunks.
        if rendering {
            self.modules.profiling.start(Measure::VisibleChunks);
            self.log("gather_visible_chunks");
            // TODO(spec client-08, client-10): gather the visible chunks
            // into the main view, sort, prepare for drawing, early
            // animation, occlusion culling setup.
            self.modules.profiling.stop(Measure::VisibleChunks);
        }

        // 10. Update.
        self.modules.profiling.start(Measure::Update);
        self.update();
        self.modules.profiling.stop(Measure::Update);

        // 11. Scene data.
        if rendering {
            self.modules.profiling.start(Measure::SceneData);
            self.build_scene_data();
            self.has_scene_data = true;
            self.modules.profiling.stop(Measure::SceneData);
        }

        self.modules.profiling.stop(Measure::NewFrame);
    }

    /// One fixed tick of the modules.
    fn tick(&mut self) {
        call!(self, "tick.time", time.tick());
        call!(
            self,
            "tick.entity_interpolation",
            entity_store.tick_interpolation()
        );
        call!(self, "tick.map", map.tick());
        if !self.paused {
            call!(
                self,
                "tick.character_controller",
                character_controller.tick()
            );
        }
        self.log("tick.interaction");
        let modules = &mut self.modules;
        modules.interaction.tick(&mut modules.network);
        call!(self, "tick.movement_sounds", movement_sounds.tick());
        call!(self, "tick.machinima", machinima.tick());
        call!(self, "tick.debug_status_bar", debug_status_bar.tick());
        call!(self, "tick.fps_overlay", fps_overlay.tick());
    }

    /// The module pre-update, with the interpolation alpha.
    fn pre_update(&mut self, alpha: f32) {
        call!(self, "pre_update.time", time.pre_update());
        call!(self, "pre_update.inventory", inventory.pre_update());
        call!(
            self,
            "pre_update.entity_store",
            entity_store.pre_update(alpha)
        );
        call!(self, "pre_update.map", map.pre_update());
        if !self.paused {
            call!(
                self,
                "pre_update.character_controller",
                character_controller.pre_update()
            );
            call!(self, "pre_update.camera", camera.pre_update());
        }
        self.log("pre_update.camera_lights");
        // TODO(spec client-08): lights near the camera.
        call!(self, "pre_update.interaction", interaction.pre_update());
        call!(
            self,
            "pre_update.particle_systems",
            particle_systems.pre_update()
        );
    }

    /// The module update.
    fn update(&mut self) {
        call!(self, "update.audio", audio.update());
        if !self.paused {
            call!(self, "update.map", map.update());
            call!(self, "update.entity_store", entity_store.update());
        }
        call!(self, "update.beams", beams.update());
        call!(self, "update.machinima", machinima.update());
        call!(self, "update.ambience_fx", ambience_fx.update());
        call!(self, "update.builder_tools", builder_tools.update());
        self.log("update.trigger_volume_gizmos");
        // TODO(spec client-08): the trigger-volume gizmo renderer.
        call!(self, "update.weather", weather.update());
        if !self.paused {
            call!(self, "update.screen_effects", screen_effects.update());
            call!(self, "update.damage_effects", damage_effects.update());
            call!(self, "update.portal_escalation", portal_escalation.update());
        }
        call!(self, "update.profiling", profiling.update());
        call!(
            self,
            "update.audio_debugger",
            fps_overlay.update_audio_debugger()
        );
        call!(self, "update.sleep", sleep.update());
        call!(
            self,
            "update.interface_render_preview",
            interface_render_preview.update()
        );
        call!(self, "update.world_map", world_map.update());
        call!(
            self,
            "update.character_controller_late",
            character_controller.late_update()
        );
        call!(self, "update.movement_sounds", movement_sounds.update());
        self.log("update.voice");
        // TODO(spec client-08): voice, with the camera position and
        // orientation.
        call!(self, "update.audio_final", audio.final_update());
    }

    /// The scene data, after the module update.
    fn build_scene_data(&mut self) {
        // TODO(spec client-08, client-10) for each step below.
        // Chunks for the sun-shadow view (shadows on), at most 2000.
        self.log("scene.shadow_chunks");
        self.log("scene.animated_chunks");
        // Entities for the main and (shadows on) the shadow view, sorted.
        self.log("scene.entities");
        // FX: update, gather, simulate particles.
        self.log("scene.fx");
        self.log("scene.animation");
        self.log("scene.prepare_entities");
        self.log("scene.shadow_cascades");
        self.log("scene.point_lights");
        // Clear, cluster, refine, fill the light grid.
        self.log("scene.clustered_lighting");
        // Per-frame data to the GPU, FX prepared for drawing.
        self.log("scene.upload");
    }

    /// The render step: the world and post-processing when the frame has
    /// scene data, then the screen effects and the interface every frame.
    pub fn render(&mut self, hooks: &mut impl RenderHooks) {
        self.modules.profiling.start(Measure::Render);
        self.pass(hooks, RenderPass::Clear);
        if self.has_scene_data {
            for &pass in RenderPass::scene() {
                self.pass(hooks, pass);
            }
        }
        self.pass(hooks, RenderPass::BeginScreenEffects);
        self.pass(hooks, RenderPass::ScreenEffects);
        self.pass(hooks, RenderPass::Interface);
        self.modules.profiling.stop(Measure::Render);
    }

    fn pass(&mut self, hooks: &mut impl RenderHooks, pass: RenderPass) {
        self.log(pass.name());
        self.modules.profiling.start(Measure::Pass(pass));
        hooks.pass(pass);
        self.modules.profiling.stop(Measure::Pass(pass));
    }

    /// Disposes every module, in creation order.
    pub fn dispose(&mut self) {
        for module in self.modules.in_creation_order() {
            module.dispose();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::NoRender;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    /// A session out of loading with an empty call log.
    fn session() -> GameSession {
        let mut s = GameSession::new();
        s.new_frame(0.0, false);
        assert!(!s.is_loading());
        s.call_log = Some(Vec::new());
        s
    }

    fn take_log(s: &mut GameSession) -> Vec<&'static str> {
        std::mem::take(s.call_log.as_mut().unwrap())
    }

    #[test]
    fn one_tick_per_sixtieth() {
        let mut t = FixedTicker::default();
        for _ in 0..600 {
            assert_eq!(t.advance(TICK_LENGTH), 1);
        }
        assert!(close(t.alpha(), 0.0));
    }

    #[test]
    fn long_frame_capped_at_five_ticks() {
        let mut t = FixedTicker::default();
        assert_eq!(t.advance(0.2), 5);
        assert!(t.accumulated() < TICK_LENGTH);
        assert_eq!(t.advance(10.0), 5);
    }

    #[test]
    fn alpha_is_leftover_share_of_a_tick() {
        let mut t = FixedTicker::default();
        assert_eq!(t.advance(TICK_LENGTH / 2.0), 0);
        assert!(close(t.alpha(), 0.5));
        assert_eq!(t.advance(TICK_LENGTH * 0.75), 1);
        assert!(close(t.alpha(), 0.25));
        // 120 Hz frames: a tick every other frame.
        let mut t = FixedTicker::default();
        let ticks: u32 = (0..120).map(|_| t.advance(1.0 / 120.0)).sum();
        assert_eq!(ticks, 60);
    }

    #[test]
    fn negative_time_runs_nothing() {
        let mut t = FixedTicker::default();
        assert_eq!(t.advance(-1.0), 0);
        assert_eq!(t.accumulated(), 0.0);
    }

    #[test]
    fn session_counts_frames_and_ticks() {
        let mut s = session();
        s.new_frame(0.2, true);
        assert_eq!(s.ticks_last_frame(), 5);
        assert_eq!(s.frame_count(), 2);
        assert!(s.alpha() < 1e-5);
        s.new_frame(TICK_LENGTH * 1.5, true);
        assert_eq!(s.ticks_last_frame(), 1);
        assert!(close(s.alpha(), 0.5));
        let ticks = take_log(&mut s)
            .iter()
            .filter(|c| **c == "tick.time")
            .count();
        assert_eq!(ticks, 6);
    }

    #[test]
    fn time_scale_scales_the_frame() {
        let mut s = session();
        s.time_scale = 0.5;
        s.frame(TICK_LENGTH * 2.0, false, &mut NoRender);
        assert_eq!(s.ticks_last_frame(), 1);
        assert!((s.clock() - TICK_LENGTH).abs() < 1e-12);
        assert!((s.frame_time() - TICK_LENGTH).abs() < 1e-12);
    }

    #[test]
    fn pause_stops_the_clock_and_skips_steps() {
        let mut s = session();
        s.new_frame(0.5, true);
        let clock = s.clock();
        take_log(&mut s);

        s.paused = true;
        s.new_frame(TICK_LENGTH, true);
        assert_eq!(s.clock(), clock);
        assert_eq!(s.frame_count(), 3);
        // Ticks still run while paused.
        assert_eq!(s.ticks_last_frame(), 1);
        let log = take_log(&mut s);
        for skipped in [
            "tick.character_controller",
            "pre_update.character_controller",
            "pre_update.camera",
            "update.map",
            "update.entity_store",
            "update.screen_effects",
            "update.damage_effects",
            "update.portal_escalation",
        ] {
            assert!(!log.contains(&skipped), "{skipped} ran while paused");
        }
        assert!(log.contains(&"tick.interaction"));
        assert!(log.contains(&"update.audio_final"));

        s.paused = false;
        s.new_frame(TICK_LENGTH, true);
        assert!(s.clock() > clock);
        assert!(take_log(&mut s).contains(&"update.map"));
    }

    #[test]
    fn loading_ends_when_chunks_ready() {
        // The map's progress is still a stub with nothing required.
        let mut s = GameSession::new();
        assert!(s.is_loading());
        s.new_frame(0.0, true);
        assert!(!s.is_loading());
    }

    #[test]
    fn new_frame_call_order() {
        let mut s = session();
        s.new_frame(TICK_LENGTH, true);
        let expected = [
            "upload_chunk_meshes",
            "prepare_entities",
            "tick.time",
            "tick.entity_interpolation",
            "tick.map",
            "tick.character_controller",
            "tick.interaction",
            "tick.movement_sounds",
            "tick.machinima",
            "tick.debug_status_bar",
            "tick.fps_overlay",
            "pre_update.time",
            "pre_update.inventory",
            "pre_update.entity_store",
            "pre_update.map",
            "pre_update.character_controller",
            "pre_update.camera",
            "pre_update.camera_lights",
            "pre_update.interaction",
            "pre_update.particle_systems",
            "prepare_chunks",
            "gather_visible_chunks",
            "update.audio",
            "update.map",
            "update.entity_store",
            "update.beams",
            "update.machinima",
            "update.ambience_fx",
            "update.builder_tools",
            "update.trigger_volume_gizmos",
            "update.weather",
            "update.screen_effects",
            "update.damage_effects",
            "update.portal_escalation",
            "update.profiling",
            "update.audio_debugger",
            "update.sleep",
            "update.interface_render_preview",
            "update.world_map",
            "update.character_controller_late",
            "update.movement_sounds",
            "update.voice",
            "update.audio_final",
            "scene.shadow_chunks",
            "scene.animated_chunks",
            "scene.entities",
            "scene.fx",
            "scene.animation",
            "scene.prepare_entities",
            "scene.shadow_cascades",
            "scene.point_lights",
            "scene.clustered_lighting",
            "scene.upload",
        ];
        assert_eq!(take_log(&mut s), expected);
        assert!(s.has_scene_data());
    }

    #[test]
    fn not_rendering_skips_gather_and_scene_data() {
        let mut s = session();
        s.new_frame(TICK_LENGTH, false);
        let log = take_log(&mut s);
        assert!(!log.contains(&"gather_visible_chunks"));
        assert!(!log.iter().any(|c| c.starts_with("scene.")));
        assert!(!s.has_scene_data());
    }

    #[derive(Default)]
    struct Recorder(Vec<RenderPass>);

    impl RenderHooks for Recorder {
        fn pass(&mut self, pass: RenderPass) {
            self.0.push(pass);
        }
    }

    #[test]
    fn render_order_with_scene_data() {
        let mut s = session();
        let mut r = Recorder::default();
        s.frame(TICK_LENGTH, true, &mut r);
        assert_eq!(r.0, RenderPass::ALL);
        let log = take_log(&mut s);
        assert_eq!(log[0], "finish_queued_work");
        assert_eq!(log.last(), Some(&"interface"));
    }

    #[test]
    fn render_without_scene_data_draws_screen_effects_and_interface() {
        let mut s = session();
        let mut r = Recorder::default();
        s.frame(TICK_LENGTH, false, &mut r);
        assert_eq!(
            r.0,
            [
                RenderPass::Clear,
                RenderPass::BeginScreenEffects,
                RenderPass::ScreenEffects,
                RenderPass::Interface
            ]
        );
    }

    #[test]
    fn profiling_measures_frame_steps_and_passes() {
        let mut s = session();
        s.modules.profiling.reset();
        s.frame(TICK_LENGTH, true, &mut NoRender);
        let p = &s.modules.profiling;
        for m in [
            Measure::Frame,
            Measure::NewFrame,
            Measure::Ticks,
            Measure::SceneData,
        ] {
            assert_eq!(p.timing(m).samples, 1, "{m:?}");
        }
        assert_eq!(p.timing(Measure::Pass(RenderPass::Bloom)).samples, 1);
        // Loading ended in `session()`, before this frame.
        assert_eq!(p.timing(Measure::Loading).samples, 0);
    }
}
