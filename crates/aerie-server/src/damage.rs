//! Damage, death and respawn (spec 39): the rules that need no world. The
//! damage causes and the gameplay configuration's death rules come from the
//! stats table (aerie-assets `entity_stat_types`, lines `C` and `L`); the
//! world (`world/hurt.rs`) applies a hit to a player or a creature and sends
//! what clients see of it.

use std::collections::HashMap;

use aerie_protocol::proto;
use serde_json::Value;

use crate::messages::Msg;
use crate::pages::{Page, js};

/// A hit larger than any health: what `/kill` and the void deal.
pub const KILL: f32 = 2.147_483_6e9;

/// Seconds a player cannot be hurt after it spawned or respawned.
pub const SPAWN_PROTECTION: f32 = 3.0;

/// Seconds a creature's corpse stays before it is removed (the role
/// default), and the particles shown then.
pub const CORPSE_TIME: f32 = 1.5;
pub const CORPSE_PARTICLES: &str = "Effect_Death";

/// The fall rules of the default movement configuration: a landing faster
/// than this hurts.
pub const MIN_FALL_SPEED: f64 = 21.0;
/// Up to this speed a roll takes the whole fall, up to the next a part.
pub const ROLL_FULL_SPEED: f64 = 25.0;
pub const ROLL_PART_SPEED: f64 = 31.0;
pub const ROLL_PART_PERCENT: f64 = 33.0;

/// A damage cause (`Server/Entity/Damage`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cause {
    pub key: String,
    pub inherits: Option<String>,
    pub durability_loss: bool,
    pub stamina_loss: bool,
    pub bypass_resistances: bool,
    pub text_color: Option<String>,
    /// The hurt and death animations (`Hurt`, `Death` unless set).
    pub animation: String,
    pub death_animation: String,
    pub death_message: Option<String>,
}

/// What a player loses when it dies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossMode {
    None,
    All,
    Configured,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeathRules {
    pub mode: LossMode,
    pub amount_percent: f64,
    pub durability_percent: f64,
}

impl Default for DeathRules {
    fn default() -> Self {
        DeathRules {
            mode: LossMode::None,
            amount_percent: 10.0,
            durability_percent: 10.0,
        }
    }
}

/// The causes and the death rules.
#[derive(Clone, Debug, Default)]
pub struct Book {
    causes: HashMap<String, Cause>,
    pub death: DeathRules,
    /// The camera shake a player gets from a hit, by cause.
    shakes: HashMap<String, Shake>,
}

/// A camera shake (its index in the registry) and how a hit's share of
/// the player's health becomes its intensity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shake {
    pub index: i32,
    pub mode: proto::AccumulationMode,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Shake {
    /// The intensity for a hit that took `share` (0 to 1) of the health:
    /// mapped through the effect's points, piece by piece.
    pub fn intensity(&self, share: f32) -> f32 {
        let n = self.input.len().min(self.output.len());
        if n == 0 {
            return share;
        }
        let (mut lo_in, mut lo_out) = (self.input[0], self.output[0]);
        if share < lo_in {
            return lo_out;
        }
        for i in 1..n {
            let (hi_in, hi_out) = (self.input[i], self.output[i]);
            if !(share > hi_in) {
                let a = (share - lo_in) / (hi_in - lo_in);
                return lo_out + a * (hi_out - lo_out);
            }
            lo_in = hi_in;
            lo_out = hi_out;
        }
        lo_out
    }
}

impl Book {
    /// Reads the `C` and `L` lines of the stats table.
    pub fn parse(text: &str) -> Self {
        let mut b = Book::default();
        for l in text.lines() {
            if let Some(rest) = l.strip_prefix("C ") {
                let Some((key, json)) = rest.split_once(' ') else {
                    continue;
                };
                let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
                let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
                let f = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
                b.causes.insert(
                    key.to_owned(),
                    Cause {
                        key: key.to_owned(),
                        inherits: s("Inherits"),
                        durability_loss: f("DurabilityLoss"),
                        stamina_loss: f("StaminaLoss"),
                        bypass_resistances: f("BypassResistances"),
                        text_color: s("DamageTextColor"),
                        animation: s("AnimationId").unwrap_or_else(|| "Hurt".into()),
                        death_animation: s("DeathAnimationId").unwrap_or_else(|| "Death".into()),
                        death_message: s("DeathMessageKey"),
                    },
                );
            } else if let Some(rest) = l.strip_prefix("K ") {
                let Some((cause, json)) = rest.split_once(' ') else {
                    continue;
                };
                let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
                let list = |k: &str| -> Vec<f32> {
                    v.get(k)
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_f64)
                                .map(|x| x as f32)
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let mode = match v.get("Mode").and_then(Value::as_str) {
                    Some("Sum") => proto::AccumulationMode::SUM,
                    Some("Average") => proto::AccumulationMode::AVERAGE,
                    _ => proto::AccumulationMode::SET,
                };
                b.shakes.insert(
                    cause.to_owned(),
                    Shake {
                        index: v.get("Shake").and_then(Value::as_i64).unwrap_or(0) as i32,
                        mode,
                        input: list("Input"),
                        output: list("Output"),
                    },
                );
            } else if let Some(rest) = l.strip_prefix("L ") {
                let w: Vec<&str> = rest.split_whitespace().collect();
                if let [mode, amount, durability] = w[..] {
                    b.death = DeathRules {
                        mode: match mode.to_ascii_lowercase().as_str() {
                            "all" => LossMode::All,
                            "configured" => LossMode::Configured,
                            _ => LossMode::None,
                        },
                        amount_percent: amount.parse().unwrap_or(10.0),
                        durability_percent: durability.parse().unwrap_or(10.0),
                    };
                }
            }
        }
        b
    }

    /// A cause by key; an unknown one has the defaults.
    pub fn cause(&self, key: &str) -> Cause {
        self.causes.get(key).cloned().unwrap_or_else(|| Cause {
            key: key.to_owned(),
            animation: "Hurt".into(),
            death_animation: "Death".into(),
            ..Default::default()
        })
    }

    pub fn shake(&self, cause: &str) -> Option<&Shake> {
        self.shakes.get(cause)
    }
}

/// Who or what dealt a hit.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Nothing in particular (a fall, the void).
    None,
    /// A command, typed by `sender`.
    Command { sender: String, command: String },
    /// An entity (its network id).
    Entity(i32),
}

/// One hit.
#[derive(Clone, Debug, PartialEq)]
pub struct Damage {
    pub source: Source,
    pub cause: String,
    pub amount: f32,
}

impl Damage {
    pub fn new(source: Source, cause: &str, amount: f32) -> Self {
        Damage {
            source,
            cause: cause.to_owned(),
            amount,
        }
    }

    /// The line the death screen shows. `name` gives an entity's display
    /// name, when it has one.
    pub fn death_message(&self, book: &Book, name: impl Fn(i32) -> Option<Msg>) -> Msg {
        match &self.source {
            Source::Command { sender, command } => Msg::key("server.general.killedByCommand")
                .text("displayName", sender)
                .text("commandName", command),
            Source::Entity(id) => match name(*id) {
                Some(n) => Msg::key("server.general.killedByEntity").msg("damageSource", n),
                None => Msg::key("server.general.deathCause.unknown"),
            },
            Source::None => match book.cause(&self.cause).death_message {
                Some(k) => Msg::key(&k),
                None => Msg::key("server.general.deathCause.unknown"),
            },
        }
    }
}

/// What a hit did to a creature, for its behaviour to sense (the brain's
/// damage sensor): who hit it, how, how hard and when (the world's tick).
#[derive(Clone, Debug, PartialEq)]
pub struct Hurt {
    /// The attacker's network id, when an entity dealt it.
    pub attacker: Option<i32>,
    pub cause: String,
    /// The health it took, after resistances and rounding.
    pub amount: f32,
    pub tick: u64,
}

/// A player's side of damage: whether it is dead (and of what), its fall,
/// how long it is still protected after spawning, and how long ago it was
/// last hurt.
#[derive(Clone, Debug, Default)]
pub struct Life {
    pub dead: Option<Death>,
    pub fall: Fall,
    pub protected_for: f32,
    pub since_damage: Option<f32>,
}

/// A death waiting for its respawn.
#[derive(Clone, Debug)]
pub struct Death {
    /// What it died of.
    pub cause: String,
}

/// A hit's amount as health takes it: rounded half up to a whole number
/// (as Java rounds a float).
pub fn rounded(amount: f32) -> f32 {
    if amount.is_nan() {
        return 0.0;
    }
    let r = (amount + 0.5).floor();
    r.clamp(i32::MIN as f32, i32::MAX as f32)
}

/// The amount a command prints: one decimal, as `%.1f` writes it.
pub fn one_decimal(v: f64) -> String {
    format!("{v:.1}")
}

/// A percentage as the death screen writes it: at most two decimals, no
/// trailing zeros or point.
pub fn percent(v: f64) -> String {
    let s = format!("{:.2}", (v * 100.0).round() / 100.0);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_owned() }
}

/// The damage of a landing at `speed` (blocks per second, downwards) for
/// an entity with `max_health`: none below the rolling speed; rolling
/// takes all of it up to one speed and a part up to the next.
pub fn fall_damage(speed: f64, max_health: f32, rolling: bool) -> i32 {
    if !(speed > MIN_FALL_SPEED) {
        return 0;
    }
    let percent = (0.58f32 as f64 * (speed - MIN_FALL_SPEED)).powi(2) + 10.0;
    let mut d = (max_health as f64 / 100.0 * percent).floor() as i32;
    if rolling {
        if speed <= ROLL_FULL_SPEED {
            d = 0;
        } else if speed <= ROLL_PART_SPEED {
            d = (d as f64 * (1.0 - ROLL_PART_PERCENT / 100.0)) as i32;
        }
    }
    d
}

/// What a client reported, in the order the server takes it.
#[derive(Clone, Debug)]
enum Input {
    States(proto::MovementStates),
    Velocity(f64),
    MoveTo(f64),
}

/// A player's fall: the distance it has fallen without touching the
/// ground, and what its client reported since the last tick. Each tick
/// the landings reported are checked first (with the fall distance as it
/// was before the tick), then the reports are applied.
#[derive(Clone, Debug, Default)]
pub struct Fall {
    pub distance: f64,
    velocity: f64,
    states: proto::MovementStates,
    y: Option<f64>,
    queue: Vec<Input>,
}

impl Fall {
    /// A movement packet's parts: its states, its velocity, its position.
    pub fn report(
        &mut self,
        states: Option<&proto::MovementStates>,
        vy: Option<f64>,
        y: Option<f64>,
    ) {
        if let Some(s) = states {
            self.queue.push(Input::States(s.clone()));
        }
        if let Some(v) = vy {
            self.queue.push(Input::Velocity(v));
        }
        if let Some(y) = y {
            self.queue.push(Input::MoveTo(y));
        }
    }

    /// The player was moved (a teleport): where it is now; what it has
    /// fallen stays.
    pub fn placed(&mut self, y: f64) {
        self.y = Some(y);
    }

    /// One tick: the damage of each landing (nothing when `enabled` is
    /// off), then the reports are applied.
    pub fn tick(&mut self, max_health: f32, enabled: bool) -> Vec<i32> {
        let queue = std::mem::take(&mut self.queue);
        let mut hits = Vec::new();
        if enabled {
            let mut speed = self.velocity.abs();
            for i in &queue {
                match i {
                    Input::Velocity(v) => speed = v.abs(),
                    Input::States(s) if s.on_ground && self.distance > 0.0 => {
                        if speed > MIN_FALL_SPEED && !s.in_fluid {
                            let d = fall_damage(speed, max_health, s.rolling);
                            if d > 0 {
                                hits.push(d);
                            }
                        }
                        self.distance = 0.0;
                    }
                    _ => {}
                }
            }
        }
        for i in queue {
            match i {
                Input::States(s) => self.states = s,
                Input::Velocity(v) => self.velocity = v,
                Input::MoveTo(y) => {
                    let s = &self.states;
                    if s.in_fluid || s.climbing || s.flying || s.gliding || s.on_ground {
                        self.distance = 0.0;
                    } else if let Some(from) = self.y
                        && from > y
                    {
                        self.distance += from - y;
                    }
                    self.y = Some(y);
                }
            }
        }
        hits
    }
}

/// The first of `ids` the model has an animation set for.
pub fn first_bound(model: Option<&proto::Model>, ids: &[String]) -> Option<String> {
    let sets = model?.animation_sets.as_ref()?;
    ids.iter()
        .find(|id| sets.iter().any(|(k, _)| k == *id))
        .cloned()
}

/// The animations tried for a hurt or a death: the cause's own (with
/// `Swim` or `Fly` first when swimming or flying), then the default.
pub fn animation_ids(own: &str, default: &str, states: &proto::MovementStates) -> Vec<String> {
    let mut v = Vec::new();
    if states.swimming {
        v.push(format!("{own}Swim"));
    } else if states.flying {
        v.push(format!("{own}Fly"));
    }
    v.push(own.to_owned());
    v.push(default.to_owned());
    v
}

/// A message as interface text takes it (`{"MessageId": …}`).
pub fn msg_json(m: &proto::FormattedMessage) -> String {
    let mut parts = Vec::new();
    if let Some(t) = &m.raw_text {
        parts.push(format!("\"RawText\": {}", js(t)));
    }
    if let Some(k) = &m.message_id {
        parts.push(format!("\"MessageId\": {}", js(k)));
    }
    if let Some(mp) = m.message_params.as_ref().filter(|v| !v.is_empty()) {
        let v: Vec<String> = mp
            .iter()
            .map(|(n, x)| format!("{}: {}", js(n), msg_json(x)))
            .collect();
        parts.push(format!("\"MessageParams\": {{{}}}", v.join(", ")));
    }
    if let Some(p) = m.params.as_ref().filter(|v| !v.is_empty()) {
        let v: Vec<String> = p
            .iter()
            .map(|(n, x)| format!("{}: {}", js(n), param_json(x)))
            .collect();
        parts.push(format!("\"Params\": {{{}}}", v.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

fn param_json(v: &proto::ParamValue) -> String {
    match v {
        proto::ParamValue::StringParamValue(s) => js(s.value.as_deref().unwrap_or("")),
        proto::ParamValue::IntParamValue(i) => i.value.to_string(),
        proto::ParamValue::LongParamValue(i) => i.value.to_string(),
        proto::ParamValue::DoubleParamValue(d) => d.value.to_string(),
        proto::ParamValue::BoolParamValue(b) => b.value.to_string(),
    }
}

/// The page key Aerie gives the death screen.
pub const RESPAWN_PAGE: &str = "aerie.respawn";

/// The death screen: why the player died, and (`show_data`, not in
/// creative) what it lost, then the button that respawns it.
pub fn respawn_page(
    reason: Msg,
    show_data: bool,
    rules: &DeathRules,
    lost: &[(String, i32)],
) -> proto::CustomPage {
    let mut p = Page::default();
    p.append(None, "Pages/RespawnPage.ui");
    p.set("#DeathReason.TextSpans", msg_json(&reason.into_inner()));
    if !show_data {
        p.show("#DeathData.Visible", false);
    } else {
        let status = if rules.mode == LossMode::None {
            Msg::key("server.general.itemsLossPrevented")
        } else {
            Msg::key("server.general.itemsDurabilityLoss")
                .text("percentage", &percent(rules.durability_percent))
        };
        p.set("#ItemsLossStatus.TextSpans", msg_json(&status.into_inner()));
        if lost.is_empty() {
            p.show("#ItemsAmountLoss.Visible", false);
            p.show("#DroppedItemsContainer.Visible", false);
        } else {
            p.set(
                "#ItemsAmountLoss.TextSpans",
                msg_json(&Msg::key("server.general.itemsAmountLoss").into_inner()),
            );
            p.show("#DroppedItemsContainer.Visible", true);
            p.clear("#DroppedItemsContainer");
            for (i, (item, n)) in lost.iter().enumerate() {
                let at = format!("#DroppedItemsContainer[{i}] ");
                p.append(Some("#DroppedItemsContainer"), "Pages/DroppedItemSlot.ui");
                p.set_text(&format!("{at}#ItemIcon.ItemId"), item);
                p.set(&format!("{at}#ItemIcon.Quantity"), n.to_string());
                if *n > 1 {
                    p.set_text(&format!("{at}#QuantityLabel.Text"), &n.to_string());
                } else {
                    p.show(&format!("{at}#QuantityLabel.Visible"), false);
                }
            }
        }
    }
    p.bind(
        proto::CustomUIEventBindingType::ACTIVATING,
        "#RespawnButton",
        format!("{{{}: {}}}", js("Action"), js("Confirm")),
        true,
    );
    let mut page = p.finish(RESPAWN_PAGE, true);
    page.lifetime = proto::CustomPageLifetime::CANT_CLOSE;
    page
}

/// Whether a death screen event asks to respawn.
pub fn is_confirm(data: &str) -> bool {
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| {
            v.get("Action")
                .and_then(Value::as_str)
                .map(|s| s == "Confirm")
        })
        .unwrap_or(false)
}

/// The stacks lost to a death in the `Configured` mode: from each stack
/// that drops on death, the given part of it (at least one). The death
/// screen lists them merged by item for items that stack, single ones
/// first.
pub fn lose_part(quantity: i32, percent: f64) -> i32 {
    ((quantity as f64 * percent / 100.0).floor() as i32).max(1)
}

/// The lost stacks as the death screen lists them: items that do not
/// stack one by one, then the others summed per item (in the order of a
/// Java hash map of their keys).
pub fn merged_for_screen(lost: &[(String, i32, i32)]) -> Vec<(String, i32)> {
    let mut single = Vec::new();
    let mut merged: Vec<(String, i32)> = Vec::new();
    for (item, n, max_stack) in lost {
        if *max_stack <= 1 {
            single.push((item.clone(), *n));
        } else if let Some(m) = merged.iter_mut().find(|m| &m.0 == item) {
            m.1 += n;
        } else {
            merged.push((item.clone(), *n));
        }
    }
    // A Java hash map's order: by bucket, insertion order within one.
    let mut table = 16usize;
    while merged.len() * 4 > table * 3 {
        table *= 2;
    }
    merged.sort_by_key(|(k, _)| {
        let h = aerie_assets::chm::java_hash(k);
        ((h ^ (h >> 16)) as usize) & (table - 1)
    });
    single.extend(merged);
    single
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_is_half_up() {
        assert_eq!(rounded(7.4), 7.0);
        assert_eq!(rounded(7.5), 8.0);
        assert_eq!(rounded(-0.5), 0.0);
        assert_eq!(rounded(KILL), i32::MAX as f32);
    }

    #[test]
    fn falls() {
        assert_eq!(fall_damage(20.0, 100.0, false), 0);
        // (0.58 * 4)² + 10 = 15.38… percent of 100.
        assert_eq!(fall_damage(25.0, 100.0, false), 15);
        assert_eq!(fall_damage(25.0, 100.0, true), 0);
        assert_eq!(fall_damage(30.0, 100.0, false), 37);
        assert_eq!(fall_damage(30.0, 100.0, true), 24);
    }

    #[test]
    fn a_landing_after_a_fall_hurts_the_next_tick() {
        let air = proto::MovementStates::default();
        let ground = proto::MovementStates {
            on_ground: true,
            ..Default::default()
        };
        let mut f = Fall::default();
        f.placed(100.0);
        assert_eq!(f.distance, 0.0);
        f.report(Some(&air), Some(-30.0), Some(90.0));
        assert!(f.tick(100.0, true).is_empty());
        assert_eq!(f.distance, 10.0);
        f.report(Some(&ground), None, None);
        assert_eq!(f.tick(100.0, true), vec![fall_damage(30.0, 100.0, false)]);
        assert_eq!(f.distance, 0.0);
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(10.0), "10");
        assert_eq!(percent(12.5), "12.5");
        assert_eq!(percent(33.3333), "33.33");
    }

    #[test]
    fn causes_and_messages() {
        let b = Book::parse(
            "C Fall {\"Inherits\":\"Environment\",\"DeathMessageKey\":\"server.general.deathCause.fall\"}\n\
             C Environment {\"DurabilityLoss\":true,\"BypassResistances\":true}\n\
             L Configured 50 10\n",
        );
        assert_eq!(b.death.mode, LossMode::Configured);
        let d = Damage::new(Source::None, "Fall", 10.0);
        let m = d.death_message(&b, |_| None).into_inner();
        assert_eq!(
            m.message_id.as_deref(),
            Some("server.general.deathCause.fall")
        );
        let k = Damage::new(
            Source::Command {
                sender: "P".into(),
                command: "kill".into(),
            },
            "Command",
            KILL,
        );
        assert_eq!(
            msg_json(&k.death_message(&b, |_| None).into_inner()),
            "{\"MessageId\": \"server.general.killedByCommand\", \"Params\": {\"commandName\": \"kill\", \"displayName\": \"P\"}}"
        );
    }
}
