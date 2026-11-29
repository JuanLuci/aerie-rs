//! The world's gameplay configuration, switched while the world runs (spec
//! 15 and 28).
//!
//! A world names its configuration by a text (`Default` unless it was
//! started with `--gameplay NAME`, or changed with `/world settings
//! gameplayconfig set NAME`). The name is only stored: the configuration in
//! effect is the asset of that name (any letter case), or the built-in one
//! when there is none, so a name that is no asset is accepted and read back
//! as typed. What follows from the configuration:
//!
//! - the building rules, at once ([`Gameplay::rules`]);
//! - what players joining later are sent: the gameplay, time and movement
//!   packets ([`Config`]);
//! - what players already in the world are sent: only the time settings,
//!   and only when they differ from the last ones sent
//!   ([`Gameplay::time_to_send`]). The gameplay and movement packets are
//!   not repeated to them.

use std::collections::HashMap;

use crate::gather::{Table, WorldRules};
use crate::join::{TIME_SETTINGS, WORLD_GAMEPLAY};
use crate::messages::Msg;

/// The name of the configuration a world uses when it is not told another.
pub const DEFAULT_NAME: &str = "Default";
/// The name of the world the command talks about (Aerie has one).
const WORLD_NAME: &str = "default";
pub use aerie_assets::registries::world_config::BUILTIN;

/// What one configuration gives a player joining the world: the encoded
/// packets (`None` when the assets did not give them).
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub gameplay: Option<Vec<u8>>,
    pub time: Option<Vec<u8>>,
    /// The movement settings of a creative and of an adventure player.
    pub creative_movement: Option<Vec<u8>>,
    pub adventure_movement: Option<Vec<u8>>,
    /// The builder tools' sound set (`BuilderToolsSetSoundSet`).
    pub creative_sound_set: Option<Vec<u8>>,
}

/// The world's gameplay configuration.
#[derive(Debug)]
pub struct Gameplay {
    /// The name as stored: what the command reads back.
    name: String,
    /// Every configuration by lower-cased name.
    configs: HashMap<String, Config>,
    /// The one used when the name is no asset.
    builtin: Config,
    /// The building rules of the configuration in effect.
    rules: WorldRules,
    /// The time settings the players were last sent.
    sent_time: Option<Vec<u8>>,
}

impl Default for Gameplay {
    fn default() -> Self {
        Self {
            name: DEFAULT_NAME.to_owned(),
            configs: HashMap::new(),
            builtin: Config::default(),
            rules: WorldRules::default(),
            sent_time: None,
        }
    }
}

impl Gameplay {
    /// The configurations the server table built (the extras named
    /// `KIND:NAME`), for a world that starts with the configuration `name`.
    pub fn new(extras: &[(String, Vec<u8>)], name: &str, table: &Table) -> Self {
        let mut configs: HashMap<String, Config> = HashMap::new();
        let mut builtin = Config::default();
        for (key, bytes) in extras {
            let Some((kind, config)) = key.split_once(':') else {
                continue;
            };
            let slot = if config == BUILTIN {
                &mut builtin
            } else {
                configs.entry(config.to_lowercase()).or_default()
            };
            let bytes = Some(bytes.clone());
            match kind {
                WORLD_GAMEPLAY => slot.gameplay = bytes,
                TIME_SETTINGS => slot.time = bytes,
                crate::join::MOVEMENT_SETTINGS => slot.creative_movement = bytes,
                crate::gamemode::MOVEMENT_ADVENTURE => slot.adventure_movement = bytes,
                crate::join::CREATIVE_SOUND_SET => slot.creative_sound_set = bytes,
                _ => {}
            }
        }
        let mut g = Self {
            name: name.to_owned(),
            configs,
            builtin,
            rules: table.rules_for(name),
            sent_time: None,
        };
        g.sent_time = g.config().time.clone();
        g
    }

    /// The name as stored.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The configuration in effect: the asset of that name, else the
    /// built-in one. A built-in one that lacks a packet (the movement
    /// settings are not built for it) borrows the default asset's.
    pub fn config(&self) -> Config {
        let mut c = self
            .configs
            .get(&self.name.to_lowercase())
            .cloned()
            .unwrap_or_else(|| self.builtin.clone());
        if let Some(d) = self.configs.get(&DEFAULT_NAME.to_lowercase()) {
            c.gameplay = c.gameplay.or_else(|| d.gameplay.clone());
            c.time = c.time.or_else(|| d.time.clone());
            c.creative_movement = c.creative_movement.or_else(|| d.creative_movement.clone());
            c.adventure_movement = c
                .adventure_movement
                .or_else(|| d.adventure_movement.clone());
            c.creative_sound_set = c
                .creative_sound_set
                .or_else(|| d.creative_sound_set.clone());
        }
        c
    }

    /// The building rules in effect (spec 12, 15).
    pub fn rules(&self) -> &WorldRules {
        &self.rules
    }

    /// The movement settings a player of the game mode gets.
    pub fn movement(&self, creative: bool) -> Option<Vec<u8>> {
        let c = self.config();
        if creative {
            c.creative_movement
        } else {
            c.adventure_movement
        }
    }

    /// Switches to the configuration `name` (any text), and returns the one
    /// it had.
    pub fn set(&mut self, name: &str, table: &Table) -> String {
        self.rules = table.rules_for(name);
        std::mem::replace(&mut self.name, name.to_owned())
    }

    /// The time settings to send every player in the world, when the ones
    /// in effect are not the ones they were last sent. Checked every tick.
    pub fn time_to_send(&mut self) -> Option<Vec<u8>> {
        let now = self.config().time?;
        if self.sent_time.as_ref() == Some(&now) {
            return None;
        }
        self.sent_time = Some(now.clone());
        Some(now)
    }
}

/// The chat line of `/world settings gameplayconfig` (the current value).
pub fn current_msg(value: &str) -> Msg {
    Msg::key("server.commands.world.settings.currentValue")
        .msg("display", display())
        .text("worldName", WORLD_NAME)
        .text("currentValue", value)
}

/// The chat line of `… set NAME` and `… reset` (`reset` = a reset to the
/// default).
pub fn changed_msg(new: &str, old: &str, reset: bool) -> Msg {
    Msg::key(if reset {
        "server.commands.world.settings.displaySetDefault"
    } else {
        "server.commands.world.settings.displaySet"
    })
    .msg("display", display())
    .text("worldName", WORLD_NAME)
    .text("newValue", new)
    .text("oldValue", old)
}

fn display() -> Msg {
    Msg::key("server.commands.world.settings.gameplayconfig.name")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extras() -> Vec<(String, Vec<u8>)> {
        let e = |k: &str, b: u8| (k.to_owned(), vec![b]);
        vec![
            e("world_gameplay_config:Default", 1),
            e("time_settings:Default", 2),
            e("movement_settings:Default", 3),
            e("movement_settings_adventure:Default", 4),
            e("world_gameplay_config:Hub", 5),
            e("time_settings:Hub", 6),
            e("world_gameplay_config:*", 7),
            e("time_settings:*", 8),
        ]
    }

    #[test]
    fn a_name_is_stored_as_typed_and_found_in_any_case() {
        let t = Table::default();
        let mut g = Gameplay::new(&extras(), "Default", &t);
        assert_eq!(g.name(), "Default");
        assert_eq!(g.config().gameplay, Some(vec![1]));
        assert_eq!(g.set("hUB", &t), "Default");
        assert_eq!(g.name(), "hUB");
        assert_eq!(g.config().gameplay, Some(vec![5]));
        // What the configuration lacks comes from the default one.
        assert_eq!(g.movement(true), Some(vec![3]));
        assert_eq!(g.set("Nothing", &t), "hUB");
        assert_eq!(g.config().gameplay, Some(vec![7]));
        assert_eq!(g.config().time, Some(vec![8]));
    }

    #[test]
    fn players_are_sent_time_settings_only_when_they_change() {
        let t = Table::default();
        let mut g = Gameplay::new(&extras(), "Default", &t);
        assert_eq!(g.time_to_send(), None);
        g.set("Hub", &t);
        assert_eq!(g.time_to_send(), Some(vec![6]));
        assert_eq!(g.time_to_send(), None);
        g.set("Nothing", &t);
        assert_eq!(g.time_to_send(), Some(vec![8]));
        // The same settings under another name: nothing to send.
        g.set("Other", &t);
        assert_eq!(g.time_to_send(), None);
        g.set("Default", &t);
        assert_eq!(g.time_to_send(), Some(vec![2]));
    }
}
