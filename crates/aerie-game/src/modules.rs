//! The session's modules (spec client-08), one type each.
//!
//! Modules share no per-frame entry point: the session calls each one's
//! tick, pre-update and update by name, in the order of
//! [`crate::session`]. So every type here only has the methods the session
//! calls on it. The one behaviour all modules share is disposal
//! ([`Module::dispose`]).
//!
//! Every body is still empty: the `TODO(spec ...)` notes say where the
//! real work goes.

pub use crate::interaction::Interaction;
use crate::interaction::SyncBatch;
pub use crate::profiling::Profiling;

/// What every module has in common: it is disposed with the session.
pub trait Module {
    /// Releases what the module holds when the session ends.
    fn dispose(&mut self) {}
}

/// Declares empty module types with the common trait.
macro_rules! empty_modules {
    ($($(#[$doc:meta])* $name:ident;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Default)]
            pub struct $name {}

            impl Module for $name {}
        )*
    };
}

empty_modules! {
    /// The session's game time.
    Time;
    /// Sound playback and the listener.
    Audio;
    /// Chunks, meshing and the block grid around the player.
    Map;
    /// The item definitions the server sent.
    ItemLibrary;
    /// The local player's movement.
    CharacterController;
    /// The camera.
    Camera;
    /// Every entity, the local player included.
    EntityStore;
    /// Collision queries against blocks and entities.
    Collision;
    /// The connection to the server. Its tick sends the player's
    /// movement through [`crate::movement::MovementSender`] (spec
    /// client-17).
    Network;
    /// Footsteps and other movement sounds.
    MovementSounds;
    /// The local player's inventory.
    Inventory;
    /// Builder tools.
    BuilderTools;
    /// Machinima recording and playback.
    Machinima;
    /// Effects (spawned FX).
    Fx;
    /// Trails.
    Trails;
    /// Beams.
    Beams;
    /// Weather.
    Weather;
    /// Full-screen screen effects.
    ScreenEffects;
    /// Particle systems.
    ParticleSystems;
    /// Ambience effects.
    AmbienceFx;
    /// Screen feedback when hurt.
    DamageEffects;
    /// Sleeping.
    Sleep;
    /// Features the server turned on for the client.
    ClientFeatures;
    /// The in-game HUD.
    Hud;
    /// The portal escalation effect.
    PortalEscalation;
    /// Debug commands.
    DebugCommands;
    /// The debug status bar.
    DebugStatusBar;
    /// The FPS overlay and the audio debugger.
    FpsOverlay;
    /// The interface render preview.
    InterfaceRenderPreview;
    /// The world map.
    WorldMap;
    /// The debug display.
    DebugDisplay;
}

impl Module for Interaction {}
impl Module for Profiling {}

impl Time {
    pub fn tick(&mut self) {
        // TODO(spec client-08): advance game time by one tick.
    }

    pub fn pre_update(&mut self) {
        // TODO(spec client-08): per-frame time update.
    }
}

impl Audio {
    pub fn update(&mut self) {
        // TODO(spec client-08): first audio update of the frame.
    }

    /// The last step of the module update: the listener position.
    pub fn final_update(&mut self) {
        // TODO(spec client-08): move the listener to the camera.
    }
}

/// How many of the chunks the world needs before play are ready.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadingProgress {
    pub ready: usize,
    pub required: usize,
}

impl LoadingProgress {
    /// Whether every required chunk is ready.
    pub fn complete(&self) -> bool {
        self.ready >= self.required
    }

    /// The share of required chunks that are ready, 0 to 1.
    pub fn fraction(&self) -> f32 {
        if self.required == 0 {
            1.0
        } else {
            (self.ready as f32 / self.required as f32).min(1.0)
        }
    }
}

impl Map {
    pub fn tick(&mut self) {
        // TODO(spec client-08): per-tick map work.
    }

    pub fn pre_update(&mut self) {
        // TODO(spec client-08): per-frame map work before targeting.
    }

    pub fn update(&mut self) {
        // TODO(spec client-08): per-frame map work (skipped while paused).
    }

    /// Progress of the chunks needed before the session leaves loading.
    pub fn loading_progress(&self) -> LoadingProgress {
        // TODO(spec client-08): count required chunks and the ready ones.
        LoadingProgress::default()
    }
}

impl CharacterController {
    pub fn tick(&mut self) {
        // TODO(spec client-04, client-08): local player movement tick.
    }

    pub fn pre_update(&mut self) {
        // TODO(spec client-08): per-frame movement work.
    }

    /// Runs near the end of the module update.
    pub fn late_update(&mut self) {
        // TODO(spec client-08)
    }
}

impl Camera {
    pub fn pre_update(&mut self) {
        // TODO(spec client-08): follow the character controller; runs
        // before targeting.
    }
}

impl EntityStore {
    /// The entity interpolation tick.
    pub fn tick_interpolation(&mut self) {
        // TODO(spec client-08): advance entity interpolation by one tick.
    }

    /// Per-frame step with the interpolation alpha.
    pub fn pre_update(&mut self, alpha: f32) {
        let _ = alpha;
        // TODO(spec client-08): place entities between ticks.
    }

    pub fn update(&mut self) {
        // TODO(spec client-08): per-frame entity work (skipped while paused).
    }
}

impl Network {
    /// Sends one tick's interaction-chain syncs as one packet.
    pub fn send_interaction_chains(&mut self, batch: SyncBatch) {
        let _ = batch;
        // TODO(spec client-09, spec 18): encode as one
        // SyncInteractionChains packet; log `batch.dropped` when above 0.
    }
}

impl MovementSounds {
    pub fn tick(&mut self) {
        // TODO(spec client-08)
    }

    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl Inventory {
    pub fn pre_update(&mut self) {
        // TODO(spec client-08)
    }
}

impl BuilderTools {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl Machinima {
    pub fn tick(&mut self) {
        // TODO(spec client-08)
    }

    /// Playback, in the module update.
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl Beams {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl Weather {
    pub fn update(&mut self) {
        // TODO(spec client-07, client-08)
    }
}

impl ScreenEffects {
    pub fn update(&mut self) {
        // TODO(spec client-08): skipped while paused.
    }
}

impl ParticleSystems {
    /// Updates the particle systems near the camera.
    pub fn pre_update(&mut self) {
        // TODO(spec client-03, client-08)
    }
}

impl AmbienceFx {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl DamageEffects {
    pub fn update(&mut self) {
        // TODO(spec client-08): skipped while paused.
    }
}

impl Sleep {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl PortalEscalation {
    pub fn update(&mut self) {
        // TODO(spec client-08): skipped while paused.
    }
}

impl DebugStatusBar {
    pub fn tick(&mut self) {
        // TODO(spec client-08)
    }
}

/// The draw counters of one frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub draw_calls: u32,
    pub triangles: u64,
}

impl FpsOverlay {
    pub fn tick(&mut self) {
        // TODO(spec client-08)
    }

    /// Receives the previous frame's draw counters.
    pub fn set_previous_draw_stats(&mut self, stats: DrawStats) {
        let _ = stats;
        // TODO(spec client-08): show them.
    }

    /// The audio debugger's update.
    pub fn update_audio_debugger(&mut self) {
        // TODO(spec client-08)
    }
}

impl InterfaceRenderPreview {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

impl WorldMap {
    pub fn update(&mut self) {
        // TODO(spec client-08)
    }
}

/// All modules, as named fields in creation order (spec client-08).
#[derive(Debug, Default)]
pub struct Modules {
    pub time: Time,
    pub audio: Audio,
    pub map: Map,
    pub item_library: ItemLibrary,
    pub character_controller: CharacterController,
    pub camera: Camera,
    pub entity_store: EntityStore,
    pub collision: Collision,
    pub network: Network,
    pub movement_sounds: MovementSounds,
    pub inventory: Inventory,
    pub interaction: Interaction,
    pub builder_tools: BuilderTools,
    pub machinima: Machinima,
    pub fx: Fx,
    pub trails: Trails,
    pub beams: Beams,
    pub weather: Weather,
    pub screen_effects: ScreenEffects,
    pub particle_systems: ParticleSystems,
    pub ambience_fx: AmbienceFx,
    pub damage_effects: DamageEffects,
    pub sleep: Sleep,
    pub client_features: ClientFeatures,
    pub hud: Hud,
    pub portal_escalation: PortalEscalation,
    pub debug_commands: DebugCommands,
    pub debug_status_bar: DebugStatusBar,
    pub profiling: Profiling,
    pub fps_overlay: FpsOverlay,
    pub interface_render_preview: InterfaceRenderPreview,
    pub world_map: WorldMap,
    pub debug_display: DebugDisplay,
}

impl Modules {
    /// Creates every module, in the spec's creation order (field
    /// initialisers run in the order written).
    pub fn new() -> Self {
        Self {
            time: Time::default(),
            audio: Audio::default(),
            map: Map::default(),
            item_library: ItemLibrary::default(),
            character_controller: CharacterController::default(),
            camera: Camera::default(),
            entity_store: EntityStore::default(),
            collision: Collision::default(),
            network: Network::default(),
            movement_sounds: MovementSounds::default(),
            inventory: Inventory::default(),
            interaction: Interaction::default(),
            builder_tools: BuilderTools::default(),
            machinima: Machinima::default(),
            fx: Fx::default(),
            trails: Trails::default(),
            beams: Beams::default(),
            weather: Weather::default(),
            screen_effects: ScreenEffects::default(),
            particle_systems: ParticleSystems::default(),
            ambience_fx: AmbienceFx::default(),
            damage_effects: DamageEffects::default(),
            sleep: Sleep::default(),
            client_features: ClientFeatures::default(),
            hud: Hud::default(),
            portal_escalation: PortalEscalation::default(),
            debug_commands: DebugCommands::default(),
            debug_status_bar: DebugStatusBar::default(),
            profiling: Profiling::default(),
            fps_overlay: FpsOverlay::default(),
            interface_render_preview: InterfaceRenderPreview::default(),
            world_map: WorldMap::default(),
            debug_display: DebugDisplay::default(),
        }
    }

    /// Every module in creation order, for disposal.
    pub fn in_creation_order(&mut self) -> [&mut dyn Module; 33] {
        [
            &mut self.time,
            &mut self.audio,
            &mut self.map,
            &mut self.item_library,
            &mut self.character_controller,
            &mut self.camera,
            &mut self.entity_store,
            &mut self.collision,
            &mut self.network,
            &mut self.movement_sounds,
            &mut self.inventory,
            &mut self.interaction,
            &mut self.builder_tools,
            &mut self.machinima,
            &mut self.fx,
            &mut self.trails,
            &mut self.beams,
            &mut self.weather,
            &mut self.screen_effects,
            &mut self.particle_systems,
            &mut self.ambience_fx,
            &mut self.damage_effects,
            &mut self.sleep,
            &mut self.client_features,
            &mut self.hud,
            &mut self.portal_escalation,
            &mut self.debug_commands,
            &mut self.debug_status_bar,
            &mut self.profiling,
            &mut self.fps_overlay,
            &mut self.interface_render_preview,
            &mut self.world_map,
            &mut self.debug_display,
        ]
    }
}
