//! Command lines (spec 28): how a chat line starting with `/` is split into
//! words, matched against the command tree, checked, and what each failure
//! answers. The world only runs a command once its line passed here.
//!
//! The tree holds the commands the official server has and Aerie knows: for
//! each, its sub-commands, variants (the same command with more required
//! words), arguments and options. A node that Aerie can run is marked
//! `done`; the others are still part of the tree because the usage hints the
//! official server prints list the whole tree.

use std::sync::OnceLock;

use aerie_assets::chm::java_hash;
use aerie_protocol::proto;

use crate::messages::Msg;
use crate::pages::{Page, js};
use crate::permissions::{ADMIN, ADVENTURER, BUILDER, WORLD_EDITOR};

/// What the world tells the parser about itself.
pub trait Env {
    /// The names of the players online.
    fn players(&self) -> Vec<String>;
    /// The name of the player online with this UUID.
    fn name_of(&self, _uuid: &str) -> Option<String> {
        None
    }
    /// A block type by key (any case); `None` when there is no such block.
    /// A world without a block registry (tests) answers with the input.
    fn block_key(&self, name: &str) -> Option<String>;
    /// An item by key.
    fn item_key(&self, name: &str) -> Option<String>;
    /// An item quality by key (any case); `None` when there is no such one.
    /// A world without the registry (tests) answers with the input.
    fn quality_key(&self, name: &str) -> Option<String>;
    /// An entity stat by key (any case).
    fn stat_key(&self, name: &str) -> Option<String>;
    /// Every block key, for the "did you mean" hints.
    fn block_keys(&self) -> Vec<String>;
    fn item_keys(&self) -> Vec<String>;
    /// Every item quality key, in the official asset map's order.
    fn quality_keys(&self) -> Vec<String>;
    fn stat_keys(&self) -> Vec<String>;
}

/// What became of a command line.
pub enum Outcome {
    /// Answered here (errors, usage, `/help`, `/who`): send these lines.
    Replies(Vec<Msg>),
    /// A page for the player (`/help`).
    Page(proto::CustomPage),
    /// Valid: the world runs it from these words (the command name first,
    /// in its main spelling, players by their real names).
    Run(String),
    /// Valid, but a form Aerie cannot run yet.
    Unavailable,
    /// Not one of the commands in the tree: Aerie's own (`/pos`, `/tp` …).
    Other,
}

/// Aerie's own commands, outside the tree (see spec 28, "In Aerie").
const OTHER: &[&str] = &[
    "pos", "perf", "setblock", "fill", "clear", "entity", "npc", "spawning",
];

// ---------------------------------------------------------------------
// Words

/// One word of a command line, or the reason the line cannot be split.
fn tokenize(input: &str) -> Result<Vec<String>, Msg> {
    let mut out = Vec::new();
    let (first, rest) = match input.split_once(' ') {
        Some((a, b)) => (a, Some(b)),
        None => (input, None),
    };
    out.push(first.to_owned());
    let Some(rest) = rest else { return Ok(out) };
    let mut s: Vec<char> = rest.chars().collect();
    let mut quote = '\0';
    let mut start = 0usize;
    let mut in_list = false;
    let mut i = 0usize;
    let text =
        |s: &[char], a: usize, b: usize| -> String { s[a.min(b)..b.min(s.len())].iter().collect() };
    while i < s.len() {
        let c = s[i];
        let mut extract = false;
        match c {
            ' ' => {
                if quote == '\0' {
                    if start < i {
                        out.push(text(&s, start, i));
                    }
                    start = i + 1;
                }
            }
            '"' => {
                if quote == '\0' {
                    quote = '"';
                } else if quote == '"' {
                    quote = '\0';
                    out.push(text(&s, start, i + 1));
                    start = i + 1;
                }
            }
            '\'' => {
                if quote == '\0' && start == i {
                    quote = '\'';
                } else if quote == '\'' {
                    quote = '\0';
                    out.push(text(&s, start, i + 1));
                    start = i + 1;
                }
            }
            ',' => {
                if quote == '\0' {
                    let t = text(&s, start, i);
                    if !t.is_empty() {
                        out.push(t);
                    }
                    start = i;
                    extract = true;
                }
            }
            '[' => {
                if quote == '\0' {
                    if in_list {
                        return Err(Msg::key(
                            "server.commands.parsing.error.cannotBeginListInsideList",
                        )
                        .int("index", i as i32));
                    }
                    in_list = true;
                    start = i;
                    extract = true;
                }
            }
            '\\' => {
                if s.len() <= i + 1 {
                    return Err(Msg::key("server.commands.parsing.error.invalidEscape")
                        .int("index", i as i32 + 1)
                        .text("input", input));
                }
                let next = s[i + 1];
                if matches!(next, '"' | '\'' | ',' | '[' | '\\' | ']') {
                    // The backslash goes; the escaped character is kept and
                    // the one after it is not looked at.
                    s.remove(i);
                    i += 1;
                } else {
                    return Err(
                        Msg::key("server.commands.parsing.error.invalidEscapeForSymbol")
                            .int("symbol", next as i32)
                            .int("index", i as i32 + 1)
                            .text("input", input)
                            .text("command", input),
                    );
                }
            }
            ']' => {
                if quote == '\0' {
                    if !in_list {
                        return Err(Msg::key(
                            "server.commands.parsing.error.cannotEndListWithoutStarting",
                        )
                        .int("index", i as i32));
                    }
                    let t = text(&s, start, i);
                    if !t.is_empty() {
                        out.push(t);
                    }
                    start = i;
                    in_list = false;
                    extract = true;
                }
            }
            _ => {}
        }
        if extract {
            out.push(text(&s, start, i + 1));
            start = i + 1;
        }
        if start > s.len() {
            start = s.len();
            break;
        }
        i += 1;
    }
    if quote != '\0' {
        return Err(Msg::key("server.commands.parsing.error.unbalancedQuotes"));
    }
    if start != s.len() {
        out.push(text(&s, start, s.len()));
    }
    Ok(out)
}

/// A word slot before the options: one word, or a list of them.
#[derive(Debug)]
enum Slot {
    One(String),
    List(ListSlot),
}

#[derive(Debug, Default)]
struct ListSlot {
    words: Vec<String>,
    first_sep: bool,
    per_arg: usize,
    since_sep: usize,
    items: usize,
}

impl ListSlot {
    fn show(&self) -> String {
        let mut s = String::from("[");
        for (i, w) in self.words.iter().enumerate() {
            if i != 0 && self.per_arg != 0 && i % self.per_arg == 0 && i != self.words.len() - 1 {
                s.push_str(" ,");
            }
            s.push(' ');
            s.push_str(w);
        }
        s.push_str("<-- *HERE* ... ]");
        s
    }

    fn add(&mut self, w: &str) -> Result<(), Msg> {
        let same_length = |l: &ListSlot| {
            Msg::key("server.commands.parsing.error.allArgumentsInListNeedSameLength")
                .text("error", &l.show())
        };
        if w == "," {
            if !self.first_sep {
                self.first_sep = true;
                self.since_sep = 0;
                self.items += 1;
            } else if self.since_sep != self.per_arg {
                self.words.push(w.to_owned());
                return Err(same_length(self));
            } else {
                self.since_sep = 0;
                self.items += 1;
            }
            if self.items > 10 {
                return Err(
                    Msg::key("server.commands.parsing.error.tooManyListItems").int("amount", 10)
                );
            }
        } else {
            self.since_sep += 1;
            if self.items == 0 {
                self.per_arg += 1;
            }
            if self.first_sep && self.since_sep > self.per_arg {
                self.words.push(w.to_owned());
                return Err(same_length(self));
            }
            self.words.push(w.to_owned());
        }
        Ok(())
    }
}

/// The words of a line, sorted into positional slots and `--options`.
#[derive(Debug, Default)]
struct Line {
    slots: Vec<Slot>,
    /// Options in the order first seen: lower-cased name, value groups.
    opts: Vec<(String, Vec<Vec<String>>)>,
    /// Positional words before any list.
    singles_before_list: usize,
}

fn opt_name(t: &str) -> Option<&str> {
    let r = t.strip_prefix("--")?;
    let n = r
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(r.len());
    Some(&r[..n])
}

/// `--name=value`: the value, quotes taken off.
fn inline_value(t: &str) -> Option<String> {
    let r = t.strip_prefix("--")?;
    let eq = r.find('=')?;
    let name = &r[..eq];
    let v = &r[eq + 1..];
    if name.is_empty()
        || v.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    let b = v.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        return Some(v[1..v.len() - 1].to_owned());
    }
    Some(v.to_owned())
}

impl Line {
    /// Starts (or restarts) the option `name`; its position in the list.
    fn new_opt(&mut self, name: &str) -> usize {
        let name = name.to_lowercase();
        match self.opts.iter().position(|(n, _)| *n == name) {
            Some(i) => {
                self.opts[i].1 = Vec::new();
                i
            }
            None => {
                self.opts.push((name, Vec::new()));
                self.opts.len() - 1
            }
        }
    }
}

/// Sorts the words (the first is the command name).
fn contextualize(tokens: &[String]) -> Result<Line, Msg> {
    let mut line = Line::default();
    let mut began_opts = false;
    let mut in_list = false;
    let mut single_list = false;
    let mut last_special = false;
    let mut entered_before = false;
    let mut last_opt: Option<usize> = None;
    let special = |t: &str| matches!(t, "[" | "]" | ",");
    for (i, t) in tokens.iter().enumerate() {
        if in_list {
            entered_before = true;
        }
        if special(t) {
            let ends_and_starts = i > 0 && tokens[i - 1] == "]" && !in_list && t == "[";
            if last_special && !ends_and_starts {
                let mut shown = String::new();
                for (j, w) in tokens.iter().enumerate() {
                    shown.push_str(w);
                    shown.push(' ');
                    if j == i {
                        shown.push_str(" <--- *HERE!* ");
                    }
                }
                // Two lines: the reason, then the line with a marker.
                return Err(
                    Msg::key("server.commands.parsing.error.cantDoublePlaceSpecialTokens")
                        .child(Msg::raw("\n"))
                        .child(Msg::raw(&shown)),
                );
            }
            last_special = true;
        } else {
            last_special = false;
        }
        if let Some(name) = opt_name(t) {
            began_opts = true;
            last_opt = Some(line.new_opt(name));
            if let Some(v) = inline_value(t) {
                if let Some(k) = last_opt {
                    let groups = &mut line.opts[k].1;
                    if groups.is_empty() {
                        groups.push(vec![v]);
                    } else {
                        groups.last_mut().unwrap().push(v);
                    }
                }
            }
        } else if began_opts {
            if let Some(k) = last_opt {
                let (_, groups) = &mut line.opts[k];
                match t.as_str() {
                    "[" | "]" => {}
                    "," => groups.push(Vec::new()),
                    _ if groups.is_empty() => groups.push(vec![t.clone()]),
                    _ => groups.last_mut().unwrap().push(t.clone()),
                }
            }
        } else if t == "[" {
            in_list = true;
            single_list = false;
            line.slots.push(Slot::List(ListSlot::default()));
        } else if t == "]" {
            in_list = false;
        } else if in_list {
            if let Some(Slot::List(l)) = line.slots.last_mut() {
                l.add(t)?;
            }
            if single_list && !last_special && tokens.get(i + 1).is_some_and(|n| n != ",") {
                in_list = false;
            }
        } else if tokens.get(i + 1).is_some_and(|n| n == ",") {
            in_list = true;
            single_list = true;
            let mut l = ListSlot::default();
            l.add(t)?;
            line.slots.push(Slot::List(l));
        } else {
            if !entered_before {
                line.singles_before_list += 1;
            }
            line.slots.push(Slot::One(t.clone()));
        }
    }
    if in_list && !single_list {
        return Err(
            Msg::key("server.commands.parsing.error.endCommandWithOpenList")
                .text("listEndToken", "]"),
        );
    }
    Ok(line)
}

impl Line {
    /// How many required words the slots from `from` on make.
    fn words(&self, from: usize) -> usize {
        self.slots[from.min(self.slots.len())..]
            .iter()
            .map(|s| match s {
                Slot::One(_) => 1,
                Slot::List(l) => l.per_arg,
            })
            .sum()
    }

    fn first(&self, at: usize) -> Option<&str> {
        match self.slots.get(at)? {
            Slot::One(w) => Some(w),
            Slot::List(l) => l.words.first().map(String::as_str),
        }
    }
}

// ---------------------------------------------------------------------
// The tree

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Int,
    Double,
    /// A float of an hour of the day: 0 to 24, both included.
    Hour,
    /// A float above 0.01 and at most 4 (the tick scale of `/time dilation`).
    Dilation,
    Str,
    /// `true` or `false`; any other text reads as `false`.
    Bool,
    /// Three words: x y z, each a number or `~` relative.
    Pos,
    /// One such word.
    Coord,
    Block,
    Item,
    Quality,
    Weather,
    Player,
    /// A player's UUID, or the name of one who is online.
    PlayerUuid,
    /// The same for a player to be removed: online by name, or a UUID.
    Connected,
    Mode,
    /// A text that must be an entity stat.
    Stat,
    World,
    /// A decimal coordinate: `5.0`, `~-2.3`, `_` for the ground height.
    Dbl,
    /// A rotation in degrees, `~` relative to the current one.
    Rel,
    /// Three decimal coordinates.
    Pos3,
    /// Three numbers: pitch, yaw, roll.
    Rot3,
}

impl Ty {
    fn count(self) -> usize {
        if matches!(self, Ty::Pos | Ty::Pos3 | Ty::Rot3) {
            3
        } else {
            1
        }
    }

    /// (name key, usage key, examples)
    fn info(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Ty::Int => (
                "server.commands.parsing.argtype.integer.name",
                "server.commands.parsing.argtype.integer.usage",
                &["-27432", "-1", "0", "1", "56346"],
            ),
            Ty::Double => (
                "server.commands.parsing.argtype.double.name",
                "server.commands.parsing.argtype.double.usage",
                &["-3.14", "0.0", "3.141596"],
            ),
            Ty::Hour | Ty::Dilation => (
                "server.commands.parsing.argtype.float.name",
                "server.commands.parsing.argtype.float.usage",
                &["3.14159", "-2.5", "7"],
            ),
            Ty::Str | Ty::Stat => (
                "server.commands.parsing.argtype.string.name",
                "server.commands.parsing.argtype.string.usage",
                &[
                    "\"Hytale is really cool!\"",
                    "\"Numbers work 2!\"",
                    "\"If you can type it...\"",
                ],
            ),
            Ty::Bool => (
                "server.commands.parsing.argtype.boolean.name",
                "server.commands.parsing.argtype.boolean.usage",
                &["true", "false"],
            ),
            Ty::Pos => (
                "server.commands.parsing.argtype.relativeBlockPosition.name",
                "server.commands.parsing.argtype.relativeBlockPosition.usage",
                &["124 232 234", "~5 ~ ~-3", "~ ~ ~"],
            ),
            Ty::Coord => (
                "server.commands.parsing.argtype.integerCoordinate.name",
                "server.commands.parsing.argtype.integerCoordinate.usage",
                &["5", "~-2", "0"],
            ),
            Ty::Block => (
                "server.commands.parsing.argtype.asset.blocktype.name",
                "server.commands.parsing.argtype.asset.blocktype.usage",
                &[],
            ),
            Ty::Item => (
                "server.commands.parsing.argtype.asset.item.name",
                "server.commands.parsing.argtype.asset.item.usage",
                &[],
            ),
            Ty::Quality => (
                "server.commands.parsing.argtype.asset.itemquality.name",
                "server.commands.parsing.argtype.asset.itemquality.usage",
                &[],
            ),
            Ty::Weather => (
                "server.commands.parsing.argtype.asset.weather.name",
                "server.commands.parsing.argtype.asset.weather.usage",
                &[],
            ),
            Ty::Player => (
                "server.commands.parsing.argtype.player.name",
                "server.commands.parsing.argtype.player.usage",
                &["john_doe", "user123"],
            ),
            Ty::PlayerUuid => (
                "server.commands.parsing.argtype.playerUuid.name",
                "server.commands.parsing.argtype.playerUuid.usage",
                &["john_doe", "user123"],
            ),
            Ty::Connected => (
                "server.commands.parsing.argtype.playerUuidLookup.name",
                "server.commands.parsing.argtype.playerUuidLookup.usage",
                &["john_doe", "user123"],
            ),
            Ty::Mode => (
                "server.commands.parsing.argtype.gamemode.name",
                "server.commands.parsing.argtype.gamemode.usage",
                &["adventure", "creative", "a", "c"],
            ),
            Ty::World => (
                "server.commands.parsing.argtype.world.name",
                "server.commands.parsing.argtype.world.usage",
                &["default"],
            ),
            Ty::Dbl => (
                "server.commands.parsing.argtype.doubleCoordinate.name",
                "server.commands.parsing.argtype.doubleCoordinate.usage",
                &["5.0", "~-2.3", "0.0"],
            ),
            Ty::Rel => (
                "server.commands.parsing.argtype.relativeFloat.name",
                "server.commands.parsing.argtype.relativeFloat.usage",
                &["90.0", "~-45.5", "~"],
            ),
            Ty::Pos3 => (
                "server.commands.parsing.argtype.relativePosition.name",
                "server.commands.parsing.argtype.relativePosition.usage",
                &["124.63 232.27 234.22", "~5.5 ~ ~", "~ ~ ~"],
            ),
            Ty::Rot3 => (
                "server.commands.parsing.argtype.rotation.name",
                "server.commands.parsing.argtype.rotation.usage",
                &["124.63 232.27 234.22"],
            ),
        }
    }
}

/// A required argument.
struct Arg {
    name: &'static str,
    ty: Ty,
    desc: &'static str,
    /// Suggestions come from this type instead, over its number of words
    /// (the three coordinates of a teleport, from the position type).
    over: Option<Ty>,
}

/// An option (`--name`): a flag when `ty` is `None`; with `def` it has a
/// default value.
struct Opt {
    name: &'static str,
    ty: Option<Ty>,
    def: Option<&'static str>,
    desc: &'static str,
}

struct Node {
    name: &'static str,
    aliases: &'static [&'static str],
    desc: &'static str,
    perm: &'static str,
    /// Prints its usage when called with nothing (a group of sub-commands).
    collection: bool,
    req: Vec<Arg>,
    opts: Vec<Opt>,
    /// The same command with another number of required words (no name).
    variants: Vec<Node>,
    subs: Vec<Node>,
    /// Aerie runs this form.
    done: bool,
    /// The permission node (spec 25): `perm` when set, else the parent's
    /// node with this name added (a variant has the parent's).
    node: String,
    /// The group this command was put into; none means its parent's.
    group: Option<&'static str>,
    /// Needs no permission at all.
    open: bool,
}

impl Node {
    fn new(name: &'static str, desc: &'static str) -> Self {
        Node {
            name,
            aliases: &[],
            desc,
            perm: "",
            collection: false,
            req: vec![],
            opts: vec![],
            variants: vec![],
            subs: vec![],
            done: false,
            node: String::new(),
            group: None,
            open: false,
        }
    }
    fn aliases(mut self, a: &'static [&'static str]) -> Self {
        self.aliases = a;
        self
    }
    fn perm(mut self, p: &'static str) -> Self {
        self.perm = p;
        self
    }
    fn group(mut self) -> Self {
        self.collection = true;
        self
    }
    /// Puts the command in a permission group (`Builder`, `WorldEditor` …).
    fn grp(mut self, g: &'static str) -> Self {
        self.group = Some(g);
        self
    }
    /// Anyone may run it.
    fn open(mut self) -> Self {
        self.open = true;
        self
    }
    fn req(mut self, name: &'static str, ty: Ty, desc: &'static str) -> Self {
        self.req.push(Arg {
            name,
            ty,
            desc,
            over: None,
        });
        self
    }
    /// The last required argument's suggestions come from `ty`.
    fn over(mut self, ty: Ty) -> Self {
        if let Some(a) = self.req.last_mut() {
            a.over = Some(ty);
        }
        self
    }
    fn opt(mut self, name: &'static str, ty: Ty, desc: &'static str) -> Self {
        self.opts.push(Opt {
            name,
            ty: Some(ty),
            def: None,
            desc,
        });
        self
    }
    fn dflt(mut self, name: &'static str, ty: Ty, def: &'static str, desc: &'static str) -> Self {
        self.opts.push(Opt {
            name,
            ty: Some(ty),
            def: Some(def),
            desc,
        });
        self
    }
    fn flag(mut self, name: &'static str, desc: &'static str) -> Self {
        self.opts.push(Opt {
            name,
            ty: None,
            def: None,
            desc,
        });
        self
    }
    fn variant(mut self, v: Node) -> Self {
        self.variants.push(v);
        self
    }
    fn sub(mut self, s: Node) -> Self {
        self.subs.push(s);
        self
    }
    fn done(mut self) -> Self {
        self.done = true;
        self
    }
    fn total(&self) -> usize {
        self.req.iter().map(|a| a.ty.count()).sum()
    }
    fn find_sub(&self, word: &str) -> Option<&Node> {
        let w = word.to_lowercase();
        self.subs
            .iter()
            .find(|s| s.name == w)
            .or_else(|| self.subs.iter().find(|s| s.aliases.contains(&w.as_str())))
    }
    fn find_opt(&self, word: &str) -> Option<&Opt> {
        // An exact name, else the only name it begins, else the only one
        // that contains it.
        let w = word.to_lowercase();
        if let Some(o) = self.opts.iter().find(|o| o.name.to_lowercase() == w) {
            return Some(o);
        }
        let by = |f: &dyn Fn(&str) -> bool| {
            let m: Vec<_> = self
                .opts
                .iter()
                .filter(|o| f(&o.name.to_lowercase()))
                .collect();
            if m.len() == 1 { Some(m[0]) } else { None }
        };
        by(&|n| n.starts_with(&w)).or_else(|| by(&|n| n.contains(&w)))
    }
}

/// The player's options, as every `player` leaf has.
fn who(n: Node) -> Node {
    n.opt("player", Ty::Player, "server.commands.argtype.player.desc")
}

fn tree() -> &'static Vec<Node> {
    static TREE: OnceLock<Vec<Node>> = OnceLock::new();
    TREE.get_or_init(|| {
        let block_pos = |n: Node| n.req("x y z", Ty::Pos, "server.commands.block.set.arg.coords");
        let world = |n: Node| n.opt("world", Ty::World, "server.commands.worldthread.arg.desc");
        let give_opts = |n: Node| {
            n.opt(
                "durability",
                Ty::Double,
                "server.commands.give.durability.desc",
            )
            .opt("quality", Ty::Quality, "server.commands.give.quality.desc")
            .opt("metadata", Ty::Str, "server.commands.give.metadata.desc")
            .dflt(
                "quantity",
                Ty::Int,
                "1",
                "server.commands.give.quantity.desc",
            )
        };
        let block = Node::new("block", "server.commands.block.desc")
            .aliases(&["blocks"])
            .perm("hytale.universe.command.block")
            .grp(WORLD_EDITOR)
            .group()
            .sub(
                world(block_pos(Node::new(
                    "set",
                    "server.commands.block.set.desc",
                )))
                .req("block", Ty::Block, "server.commands.block.set.arg.block")
                .grp(BUILDER)
                .done(),
            )
            .sub(
                world(block_pos(Node::new(
                    "setticking",
                    "server.commands.block.setticking.desc",
                )))
                .grp(WORLD_EDITOR)
                .done(),
            )
            .sub(world(block_pos(Node::new(
                "get",
                "server.commands.block.get.desc",
            ))))
            .sub(world(block_pos(Node::new(
                "getstate",
                "server.commands.block.getstate.desc",
            ))))
            .sub(Node::new("row", "server.commands.block.row.desc").req(
                "wildcard block query",
                Ty::Str,
                "server.commands.block.row.arg.desc",
            ))
            .sub(
                Node::new("bulk", "server.commands.block.bulk.desc")
                    .grp(WORLD_EDITOR)
                    .group()
                    .sub(
                        Node::new("find", "server.commands.block.find.desc")
                            .req(
                                "chunkX",
                                Ty::Coord,
                                "server.commands.block.find.chunkX.desc",
                            )
                            .req(
                                "chunkZ",
                                Ty::Coord,
                                "server.commands.block.find.chunkZ.desc",
                            )
                            .req("block", Ty::Str, "server.commands.block.find.block.desc")
                            .req("count", Ty::Int, "server.commands.block.find.count.desc")
                            .req(
                                "timeout",
                                Ty::Int,
                                "server.commands.block.find.timeout.desc",
                            )
                            .opt(
                                "chunkY",
                                Ty::Coord,
                                "server.commands.block.find.chunkY.desc",
                            )
                            .opt("radius", Ty::Int, "server.commands.block.find.radius.desc")
                            .opt("world", Ty::World, "server.commands.worldthread.arg.desc")
                            .flag("confirm", ""),
                    )
                    .sub(
                        Node::new("find-here", "server.commands.block.find-here.desc")
                            .req(
                                "block",
                                Ty::Str,
                                "server.commands.block.find-here.block.desc",
                            )
                            .dflt(
                                "radius",
                                Ty::Int,
                                "3",
                                "server.commands.block.find-here.radius.desc",
                            )
                            .flag("print", "server.commands.block.find-here.print.desc"),
                    )
                    .sub(
                        Node::new("replace", "server.commands.block.bulk.replace.desc")
                            .req(
                                "find",
                                Ty::Str,
                                "server.commands.block.bulk.replace.find.desc",
                            )
                            .req(
                                "replaceWith",
                                Ty::Str,
                                "server.commands.block.bulk.replace.replace.desc",
                            )
                            .req(
                                "radius",
                                Ty::Int,
                                "server.commands.block.bulk.replace.radius.desc",
                            ),
                    ),
            )
            .sub(
                Node::new("inspectphys", "server.commands.block.inspectphys.desc")
                    .grp(WORLD_EDITOR)
                    .flag("all", "server.commands.block.inspectphys.all.desc"),
            )
            .sub(
                Node::new("inspectfiller", "server.commands.block.inspectfiller.desc")
                    .grp(WORLD_EDITOR),
            )
            .sub(
                Node::new(
                    "inspectrotation",
                    "server.commands.block.inspectrotation.desc",
                )
                .grp(WORLD_EDITOR),
            )
            .sub(
                world(block_pos(Node::new(
                    "setstate",
                    "server.commands.block.setstate.desc",
                )))
                .req(
                    "state",
                    Ty::Str,
                    "server.commands.block.setstate.arg.state",
                ),
            );

        let give = give_opts(
            Node::new("give", "server.commands.give.desc")
                .perm("hytale.command.give.self")
                .grp(BUILDER)
                .req("item", Ty::Item, "server.commands.give.item.desc")
                .done(),
        )
        .variant(give_opts(
            Node::new("", "server.commands.give.other.desc")
                .perm("hytale.command.give.other")
                .grp(WORLD_EDITOR)
                .req("player", Ty::Player, "server.commands.argtype.player.desc")
                .req("item", Ty::Item, "server.commands.give.item.desc")
                .done(),
        ))
        .sub(
            Node::new("armor", "server.commands.givearmor.desc")
                .grp(BUILDER)
                .req("search", Ty::Str, "server.commands.givearmor.search.desc")
                .opt("player", Ty::Str, "server.commands.givearmor.player.desc")
                .flag("set", "server.commands.givearmor.set.desc"),
        );

        let gamemode = Node::new("gamemode", "server.commands.gamemode.desc")
            .aliases(&["gm"])
            .perm("hytale.command.gamemode.self")
            .grp(BUILDER)
            .req(
                "gamemode",
                Ty::Mode,
                "server.commands.gamemode.gamemode.desc",
            )
            .done()
            .variant(
                Node::new("", "server.commands.gamemode.other.desc")
                    .perm("hytale.command.gamemode.other")
                    .grp(WORLD_EDITOR)
                    .req(
                        "gamemode",
                        Ty::Mode,
                        "server.commands.gamemode.gamemode.desc",
                    )
                    .req("player", Ty::Player, "server.commands.argtype.player.desc")
                    .done(),
            );

        let recipe_arg =
            |n: Node| n.req("item", Ty::Item, "server.commands.recipe.learn.item.desc");
        let recipe = Node::new("recipe", "server.commands.recipe.desc")
            .perm("hytale.command.recipe")
            .grp(WORLD_EDITOR)
            .group()
            .sub(
                recipe_arg(Node::new("learn", "server.commands.recipe.learn.desc"))
                    .perm("hytale.command.recipe.learn")
                    .grp(BUILDER)
                    .done()
                    .variant(
                        recipe_arg(Node::new("", "server.commands.recipe.learn.other.desc"))
                            .req("player", Ty::Player, "server.commands.argtype.player.desc")
                            .perm("hytale.command.recipe.learn.other")
                            .done(),
                    ),
            )
            .sub(
                Node::new("forget", "server.commands.recipe.forget.desc")
                    .req("item", Ty::Item, "server.commands.recipe.forget.item.desc")
                    .perm("hytale.command.recipe.forget")
                    .grp(BUILDER)
                    .done()
                    .variant(
                        Node::new("", "server.commands.recipe.forget.other.desc")
                            .req("item", Ty::Item, "server.commands.recipe.forget.item.desc")
                            .req("player", Ty::Player, "server.commands.argtype.player.desc")
                            .perm("hytale.command.recipe.forget.other")
                            .done(),
                    ),
            )
            .sub(
                Node::new("list", "server.commands.recipe.list.desc")
                    .perm("hytale.command.recipe.list")
                    .grp(ADVENTURER)
                    .done()
                    .variant(
                        Node::new("", "server.commands.recipe.list.other.desc")
                            .req("player", Ty::Player, "server.commands.argtype.player.desc")
                            .perm("hytale.command.recipe.list.other")
                            .done(),
                    ),
            );

        let stat = |n: &'static str, d: &'static str| Node::new(n, d);
        let stats = Node::new("stats", "server.commands.player.stats.desc")
            .grp(BUILDER)
            .aliases(&["stat"])
            .group()
            .sub(who(stat("add", "server.commands.player.stats.add.desc")
                .req(
                    "statName",
                    Ty::Stat,
                    "server.commands.player.stats.add.statName.desc",
                )
                .req(
                    "statAmount",
                    Ty::Int,
                    "server.commands.player.stats.add.statAmount.desc",
                )
                .done()))
            .sub(who(stat("get", "server.commands.player.stats.get.desc")
                .req(
                    "statName",
                    Ty::Stat,
                    "server.commands.player.stats.get.statName.desc",
                )
                .done()))
            .sub(who(stat("set", "server.commands.player.stats.set.desc")
                .req(
                    "statName",
                    Ty::Stat,
                    "server.commands.player.stats.set.statName.desc",
                )
                .req(
                    "statValue",
                    Ty::Int,
                    "server.commands.player.stats.set.statValue.desc",
                )
                .done()))
            .sub(who(stat(
                "settomax",
                "server.commands.player.stats.settomax.desc",
            )
            .req(
                "statName",
                Ty::Stat,
                "server.commands.player.stats.settomax.statName.desc",
            )
            .done()))
            .sub(who(stat("dump", "server.commands.player.stats.dump.desc")))
            .sub(who(stat(
                "reset",
                "server.commands.player.stats.reset.desc",
            )
            .req(
                "statName",
                Ty::Stat,
                "server.commands.player.stats.reset.statName.desc",
            )
            .done()));
        let player = Node::new("player", "server.commands.player.desc")
            .perm("hytale.system.command.player")
            .grp(WORLD_EDITOR)
            .group()
            .sub(who(
                Node::new("reset", "server.commands.player.reset.desc").grp(ADMIN)
            ))
            .sub(stats)
            .sub(
                Node::new("effect", "server.commands.player.effect.desc")
                    .grp(BUILDER)
                    .group()
                    .sub(
                        Node::new("apply", "server.commands.player.effect.apply.desc")
                            .perm("hytale.command.player.effect.apply.self")
                            .grp(BUILDER)
                            .req("effect", Ty::Str, "")
                            .dflt("duration", Ty::Double, "100.0", "")
                            .variant(
                                Node::new("", "")
                                    .perm("hytale.command.player.effect.apply.other")
                                    .grp(WORLD_EDITOR)
                                    .req("player", Ty::Player, "")
                                    .req("effect", Ty::Str, "")
                                    .dflt("duration", Ty::Double, "100.0", ""),
                            ),
                    )
                    .sub(
                        Node::new("clear", "server.commands.player.effect.clear.desc")
                            .perm("hytale.command.player.effect.clear.self")
                            .grp(BUILDER)
                            .variant(
                                Node::new("", "")
                                    .perm("hytale.command.player.effect.clear.other")
                                    .grp(WORLD_EDITOR)
                                    .req("player", Ty::Player, ""),
                            ),
                    ),
            )
            .sub(
                Node::new("respawn", "server.commands.player.respawn.desc")
                    .grp(BUILDER)
                    .done()
                    .variant(
                        Node::new("", "server.commands.player.respawn.other.desc")
                            .perm("hytale.command.player.respawn.other")
                            .grp(WORLD_EDITOR)
                            .req("player", Ty::Player, "server.commands.argtype.player.desc")
                            .done(),
                    ),
            )
            .sub(
                Node::new("lives", "server.commands.player.lives.desc")
                    .grp(WORLD_EDITOR)
                    .group()
                    .sub(who(Node::new("get", "")))
                    .sub(who(Node::new("set", "").req("count", Ty::Int, "")))
                    .sub(who(Node::new("clear", ""))),
            )
            .sub(
                Node::new("camera", "server.commands.camera.desc")
                    .group()
                    .sub(who(Node::new("reset", "")))
                    .sub(who(Node::new("topdown", "")))
                    .sub(who(Node::new("sidescroller", "")))
                    .sub(
                        Node::new("demo", "")
                            .group()
                            .sub(who(Node::new("activate", "")))
                            .sub(who(Node::new("deactivate", ""))),
                    ),
            )
            .sub(
                Node::new("viewradius", "server.commands.player.viewradius.desc")
                    .group()
                    .sub(who(Node::new(
                        "get",
                        "server.commands.player.viewradius.get.desc",
                    )
                    .done()))
                    .sub(who(Node::new(
                        "set",
                        "server.commands.player.viewradius.set.desc",
                    )
                    .req(
                        "radius",
                        Ty::Str,
                        "server.commands.player.viewradius.set.radius.desc",
                    )
                    .flag(
                        "blocks",
                        "server.commands.player.viewradius.set.blocks.desc",
                    )
                    .flag(
                        "bypass",
                        "server.commands.player.viewradius.set.bypass.desc",
                    )
                    .done())),
            )
            .sub(who(
                Node::new("zone", "server.commands.player.zone.desc").grp(BUILDER)
            ));

        // Teleport (spec 31). The rotation options are listed in the order
        // the official usage prints them.
        let at_plain = |n: Node| {
            n.req("x", Ty::Dbl, "server.commands.teleport.x.desc")
                .req("y", Ty::Dbl, "server.commands.teleport.y.desc")
                .req("z", Ty::Dbl, "server.commands.teleport.z.desc")
        };
        // The forms that teleport the player suggest a whole position at x.
        let at = |n: Node| {
            n.req("x", Ty::Dbl, "server.commands.teleport.x.desc")
                .over(Ty::Pos3)
                .req("y", Ty::Dbl, "server.commands.teleport.y.desc")
                .req("z", Ty::Dbl, "server.commands.teleport.z.desc")
        };
        let pitch = |n: Node| n.opt("pitch", Ty::Rel, "server.commands.teleport.pitch.desc");
        let yaw = |n: Node| n.opt("yaw", Ty::Rel, "server.commands.teleport.yaw.desc");
        let roll = |n: Node| n.opt("roll", Ty::Rel, "server.commands.teleport.roll.desc");
        let tp = Node::new("tp", "server.commands.tp.desc")
            .aliases(&["teleport"])
            .perm("hytale.teleport.command.tp")
            .grp(WORLD_EDITOR)
            .group()
            .variant(
                Node::new("", "server.commands.teleport.otherToPlayer.desc")
                    .req("player", Ty::Player, "server.commands.argtype.player.desc")
                    .req(
                        "targetPlayer",
                        Ty::Player,
                        "server.commands.teleport.targetPlayer.desc",
                    )
                    .done(),
            )
            .variant(
                roll(yaw(pitch(at(Node::new(
                    "",
                    "server.commands.teleport.toCoordinates.desc",
                )
                .req(
                    "player",
                    Ty::Player,
                    "server.commands.teleport.targetPlayer.desc",
                )))))
                .done(),
            )
            .variant(
                Node::new("", "server.commands.teleport.toPlayer.desc")
                    .req(
                        "targetPlayer",
                        Ty::Player,
                        "server.commands.teleport.targetPlayer.desc",
                    )
                    .done(),
            )
            .variant(
                roll(yaw(pitch(at(Node::new(
                    "",
                    "server.commands.teleport.toCoordinates.desc",
                )))))
                .done(),
            )
            .sub(
                roll(world(yaw(pitch(at_plain(Node::new(
                    "all",
                    "server.commands.tpall.desc",
                ))))))
                .perm("hytale.command.teleport.all")
                .grp(ADMIN)
                .done(),
            )
            .sub(
                Node::new("home", "server.commands.home.desc")
                    .perm("hytale.command.teleport.home")
                    .done(),
            )
            .sub(
                Node::new("top", "server.commands.top.desc")
                    .perm("hytale.command.teleport.top")
                    .done(),
            )
            .sub(
                Node::new("back", "server.commands.teleport.recent.desc")
                    .perm("hytale.command.teleport.back")
                    .opt("count", Ty::Int, "server.commands.teleport.back.count.desc")
                    .done(),
            )
            .sub(
                Node::new("forward", "server.commands.teleport.next.desc")
                    .perm("hytale.command.teleport.forward")
                    .opt(
                        "count",
                        Ty::Int,
                        "server.commands.teleport.forward.count.desc",
                    )
                    .done(),
            )
            .sub(
                Node::new("history", "server.commands.teleport.dump.desc")
                    .perm("hytale.command.teleport.history")
                    .done(),
            )
            .sub(
                who(Node::new("world", "server.commands.worldport.desc").req(
                    "worldName",
                    Ty::World,
                    "server.commands.worldport.worldName.desc",
                ))
                .perm("hytale.command.teleport.world")
                .grp(WORLD_EDITOR)
                .done(),
            );
        let spawn_index =
            |n: Node| n.opt("spawnIndex", Ty::Int, "server.commands.spawn.index.desc");
        let spawn = spawn_index(
            Node::new("spawn", "server.commands.spawn.desc")
                .perm("hytale.command.spawn.self")
                .grp(BUILDER)
                .done(),
        )
        .variant(spawn_index(
            Node::new("", "server.commands.spawn.other.desc")
                .perm("hytale.command.spawn.other")
                .req("player", Ty::Player, "server.commands.argtype.player.desc")
                .done(),
        ))
        .sub(
            world(Node::new("set", "server.commands.spawn.set.desc"))
                .grp(WORLD_EDITOR)
                .dflt(
                    "rotation",
                    Ty::Rot3,
                    "Rotation3f{x=0.0, y=0.0, z=0.0}",
                    "server.commands.spawn.set.rotation.desc",
                )
                .opt(
                    "position",
                    Ty::Pos3,
                    "server.commands.spawn.set.position.desc",
                ),
        )
        .sub(
            world(Node::new(
                "default",
                "server.commands.spawn.set.default.desc",
            ))
            .grp(ADMIN),
        );
        let name = |n: Node, d: &'static str| n.req("name", Ty::Str, d);
        let warp = Node::new("warp", "server.commands.warp.desc")
            .perm("hytale.teleport.command.warp")
            .group()
            .variant(
                Node::new("", "server.commands.warp.go.desc")
                    .perm("hytale.command.warp.go")
                    .req("warpName", Ty::Str, "server.commands.warp.warpName.desc")
                    .done(),
            )
            .sub(
                Node::new("go", "server.commands.warp.go.desc")
                    .perm("hytale.command.warp.go")
                    .grp(BUILDER)
                    .req("warpName", Ty::Str, "server.commands.warp.warpName.desc")
                    .done(),
            )
            .sub(
                Node::new("list", "server.commands.warp.list.desc")
                    .perm("hytale.command.warp.list")
                    .grp(BUILDER)
                    .opt("page", Ty::Int, "server.commands.warp.list.page.desc")
                    .done(),
            )
            .sub(
                name(
                    Node::new("remove", "server.commands.warp.remove.desc"),
                    "server.commands.warp.remove.name.desc",
                )
                .flag("force", "server.commands.warp.remove.force.desc")
                .perm("hytale.command.warp.remove")
                .done(),
            )
            .sub(
                Node::new("reload", "server.commands.warp.reload.desc")
                    .perm("hytale.command.warp.reload")
                    .done(),
            )
            .sub(
                name(
                    Node::new("set", "server.commands.warp.set.desc"),
                    "server.commands.warp.set.name.desc",
                )
                .flag("force", "server.commands.warp.set.force.desc")
                .perm("hytale.command.warp.set")
                .done(),
            );
        let help = Node::new("help", "server.commands.help.desc")
            .aliases(&["?"])
            .perm("hytale.system.command.help")
            .grp(ADVENTURER)
            .done()
            .variant(
                Node::new("", "server.commands.help.command.desc")
                    .req("command", Ty::Str, "server.commands.help.command.name.desc")
                    .done(),
            );
        // `world settings`: one sub-command per world setting, each with its
        // `set` and `reset` forms. Only the gameplay configuration runs.
        let setting = |name: &'static str, desc: &'static str, ty: Ty, run: bool| {
            let n = |n: Node| n.opt("world", Ty::World, "server.commands.worldthread.arg.desc");
            let set = n(Node::new("set", "server.commands.world.settings.set.desc")).req(
                "value",
                ty,
                "server.commands.world.settings.value.desc",
            );
            let reset = n(Node::new(
                "reset",
                "server.commands.world.settings.reset.desc",
            ));
            let (set, reset) = if run {
                (set.done(), reset.done())
            } else {
                (set, reset)
            };
            let top = n(Node::new(name, desc)).sub(set).sub(reset);
            if run { top.done() } else { top }
        };
        let region = |name: &'static str, desc: &'static str| {
            let n = |n: Node| n.opt("world", Ty::World, "server.commands.worldthread.arg.desc");
            n(Node::new(name, desc))
                .sub(
                    n(Node::new("set", "server.commands.world.settings.set.desc"))
                        .req(
                            "minX",
                            Ty::Double,
                            "server.commands.world.settings.box2d.minX.desc",
                        )
                        .req(
                            "minZ",
                            Ty::Double,
                            "server.commands.world.settings.box2d.minZ.desc",
                        )
                        .req(
                            "maxX",
                            Ty::Double,
                            "server.commands.world.settings.box2d.maxX.desc",
                        )
                        .req(
                            "maxZ",
                            Ty::Double,
                            "server.commands.world.settings.box2d.maxZ.desc",
                        ),
                )
                .sub(n(Node::new(
                    "reset",
                    "server.commands.world.settings.reset.desc",
                )))
        };
        let list_of = |name: &'static str, desc: &'static str| {
            let n = |n: Node| n.opt("world", Ty::World, "server.commands.worldthread.arg.desc");
            n(Node::new(name, desc))
                .sub(
                    n(Node::new(
                        "add",
                        "server.commands.world.settings.set.add.desc",
                    ))
                    .req(
                        "value",
                        Ty::Str,
                        "server.commands.world.settings.set.add.value.desc",
                    ),
                )
                .sub(
                    n(Node::new(
                        "remove",
                        "server.commands.world.settings.set.remove.desc",
                    ))
                    .req(
                        "value",
                        Ty::Str,
                        "server.commands.world.settings.set.remove.value.desc",
                    ),
                )
                .sub(n(Node::new(
                    "clear",
                    "server.commands.world.settings.set.clear.desc",
                )))
        };
        let settings = Node::new("settings", "server.commands.world.settings.desc")
            .aliases(&["ws"])
            .group()
            .sub(setting(
                "worldgentype",
                "server.commands.world.settings.worldgentype.desc",
                Ty::Str,
                false,
            ))
            .sub(setting(
                "worldmaptype",
                "server.commands.world.settings.worldmaptype.desc",
                Ty::Str,
                false,
            ))
            .sub(setting(
                "chunkstoragetype",
                "server.commands.world.settings.chunkstoragetype.desc",
                Ty::Str,
                false,
            ))
            .sub(setting(
                "ticking",
                "server.commands.world.settings.ticking.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "blockticking",
                "server.commands.world.settings.blockticking.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "pvp",
                "server.commands.world.settings.pvp.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "timepaused",
                "server.commands.world.settings.timepaused.desc",
                Ty::Bool,
                true,
            ))
            .sub(setting(
                "spawningnpc",
                "server.commands.world.settings.spawningnpc.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "spawnmarkers",
                "server.commands.world.settings.spawnmarkers.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "freezeallnpcs",
                "server.commands.world.settings.freezeallnpcs.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "compassupdating",
                "server.commands.world.settings.compassupdating.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "playersaving",
                "server.commands.world.settings.playersaving.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "chunksaving",
                "server.commands.world.settings.chunkSaving.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "chunkunloading",
                "server.commands.world.settings.chunkUnload.desc",
                Ty::Bool,
                false,
            ))
            .sub(setting(
                "gamemode",
                "server.commands.world.settings.gamemode.desc",
                Ty::Mode,
                false,
            ))
            .sub(setting(
                "gameplayconfig",
                "server.commands.world.settings.gameplayconfig.desc",
                Ty::Str,
                true,
            ))
            .sub(region(
                "pregenerate",
                "server.commands.world.settings.pregenerate.desc",
            ))
            .sub(region(
                "keeploaded",
                "server.commands.world.settings.keeploaded.desc",
            ))
            .sub(list_of(
                "disabledfluidtickers",
                "server.commands.world.settings.disabledfluidtickers.desc",
            ));
        // Only `settings` is here of the sub-commands of `world`.
        let world_cmd = Node::new("world", "server.commands.world.desc")
            .aliases(&["worlds"])
            .perm("hytale.universe.command.world")
            .group()
            .sub(settings);
        let who_cmd = Node::new("who", "server.commands.who.desc")
            .perm("hytale.system.command.who")
            .grp(ADVENTURER)
            .done();
        // The server-management commands (spec 25). None is put into a
        // group, so only a player holding `*` (the admin group) may use them.
        // Damage and death (spec 39).
        let damage_opts = |n: Node| {
            n.opt(
                "amount",
                Ty::Double,
                "server.commands.damage.arg.amount.desc",
            )
            .flag("silent", "server.commands.damage.arg.silent.desc")
        };
        let damage = damage_opts(Node::new("damage", "server.commands.damage.desc"))
            .aliases(&["hurt"])
            .perm("hytale.command.damage.self")
            .grp(BUILDER)
            .done()
            .variant(
                damage_opts(Node::new("", "server.commands.damage.other.desc").req(
                    "player",
                    Ty::Player,
                    "server.commands.argtype.player.desc",
                ))
                .perm("hytale.command.damage.other")
                .grp(WORLD_EDITOR)
                .done(),
            );
        let kill = Node::new("kill", "server.commands.kill.desc")
            .perm("hytale.command.kill.self")
            .grp(BUILDER)
            .done()
            .variant(
                Node::new("", "server.commands.kill.other.desc")
                    .req("player", Ty::Player, "server.commands.argtype.player.desc")
                    .perm("hytale.command.kill.other")
                    .grp(WORLD_EDITOR)
                    .done(),
            );
        let kick = Node::new("kick", "server.commands.kick.desc")
            .perm("hytale.system.command.kick")
            .req("player", Ty::Connected, "server.commands.kick.desc")
            .done();
        let maxplayers = Node::new("maxplayers", "server.commands.maxplayers.desc")
            .perm("hytale.system.command.maxplayers")
            .opt("amount", Ty::Int, "server.commands.maxplayers.amount.desc")
            .done();
        let stop = Node::new("stop", "server.commands.stop.desc")
            .perm("hytale.system.command.stop")
            .aliases(&["shutdown"])
            .flag("crash", "server.commands.stop.crash.desc")
            .done();
        let op = Node::new("op", "server.commands.op.desc")
            .perm("hytale.system.command.op")
            .open()
            .group()
            .sub(
                Node::new("self", "server.commands.op.self.desc")
                    .open()
                    .done(),
            )
            .sub(
                Node::new("add", "server.commands.op.add.desc")
                    .perm("hytale.command.op.add")
                    .req(
                        "player",
                        Ty::PlayerUuid,
                        "server.commands.op.add.player.desc",
                    )
                    .done(),
            )
            .sub(
                Node::new("remove", "server.commands.op.remove.desc")
                    .perm("hytale.command.op.remove")
                    .req(
                        "player",
                        Ty::PlayerUuid,
                        "server.commands.op.remove.player.desc",
                    )
                    .done(),
            );
        // The clock's commands (spec 36). The periods of the day are
        // sub-commands of `time` and of `time set`; an hour is the
        // variant with one word.
        let period = |name: &'static str, aliases: &'static [&'static str], desc: &'static str| {
            world(Node::new(name, desc))
                .aliases(aliases)
                .grp(WORLD_EDITOR)
                .done()
        };
        let periods = |n: Node| {
            n.sub(period(
                "dawn",
                &["day", "morning"],
                "server.commands.time.period.dawn.desc",
            ))
            .sub(period(
                "midday",
                &["noon"],
                "server.commands.time.period.midday.desc",
            ))
            .sub(period(
                "dusk",
                &["night"],
                "server.commands.time.period.dusk.desc",
            ))
            .sub(period(
                "midnight",
                &[],
                "server.commands.time.period.midnight.desc",
            ))
        };
        let hour = |n: Node| {
            world(n)
                .req("time", Ty::Hour, "server.commands.time.set.timeArg.desc")
                .grp(WORLD_EDITOR)
                .done()
        };
        let time = periods(
            world(Node::new("time", "server.commands.time.get.desc"))
                .aliases(&["daytime"])
                .perm("hytale.timemodule.command.time")
                .grp(WORLD_EDITOR)
                .done()
                .variant(hour(Node::new("", "server.commands.time.set.desc"))),
        )
        .sub(periods(
            Node::new("set", "server.commands.time.set.desc")
                .grp(WORLD_EDITOR)
                .group()
                .variant(hour(Node::new("", "server.commands.time.set.desc"))),
        ))
        .sub(
            world(Node::new("pause", "server.commands.pausetime.desc"))
                .aliases(&["stop"])
                .grp(WORLD_EDITOR)
                .done(),
        )
        .sub(
            world(Node::new("dilation", "server.commands.time.dilation.desc"))
                .grp(ADMIN)
                .req(
                    "timeDilation",
                    Ty::Dilation,
                    "server.commands.time.dilation.timeDilation.desc",
                )
                .done(),
        );
        // The world's forced weather (spec 36).
        let weather = Node::new("weather", "server.commands.weather.desc")
            .grp(WORLD_EDITOR)
            .group()
            .sub(
                world(Node::new("set", "server.commands.weather.set.desc"))
                    .req(
                        "weather",
                        Ty::Weather,
                        "server.commands.weather.set.weather.desc",
                    )
                    .done(),
            )
            .sub(world(Node::new("get", "server.commands.weather.get.desc")).done())
            .sub(
                world(Node::new("reset", "server.commands.weather.reset.desc"))
                    .aliases(&["clear"])
                    .done(),
            );
        // Fluids (spec 45): the block looked at, moved by `--offset`.
        let offset = |n: Node, desc: &'static str| n.opt("offset", Ty::Pos, desc);
        let fluid = Node::new("fluid", "server.commands.fluid.desc")
            .perm("hytale.fluid.command.fluid")
            .grp(WORLD_EDITOR)
            .group()
            .sub(
                offset(
                    Node::new("set", "server.commands.fluid.set.desc")
                        .req("fluid", Ty::Str, "server.commands.fluid.set.fluid.desc")
                        .req("level", Ty::Int, "server.commands.fluid.set.level.desc"),
                    "server.commands.fluid.set.offset.desc",
                )
                .done(),
            )
            .sub(
                offset(
                    Node::new("get", "server.commands.fluid.get.desc"),
                    "server.commands.fluid.get.offset.desc",
                )
                .done(),
            )
            .sub(
                offset(
                    Node::new("setradius", "server.commands.fluid.setradius.desc")
                        .req(
                            "radius",
                            Ty::Int,
                            "server.commands.fluid.setradius.radius.desc",
                        )
                        .req(
                            "fluid",
                            Ty::Str,
                            "server.commands.fluid.setradius.fluid.desc",
                        )
                        .req(
                            "level",
                            Ty::Int,
                            "server.commands.fluid.setradius.level.desc",
                        ),
                    "server.commands.fluid.setradius.offset.desc",
                )
                .done(),
            );
        let mut all = vec![
            block, damage, fluid, gamemode, give, help, kick, kill, maxplayers, op, player, recipe,
            spawn, stop, time, tp, warp, weather, who_cmd, world_cmd,
        ];
        for n in &mut all {
            finalize(n, None);
        }
        all
    })
}

/// Fills in each node's permission node from its parent's (spec 25).
fn finalize(n: &mut Node, parent: Option<&str>) {
    n.node = if !n.perm.is_empty() {
        n.perm.to_owned()
    } else {
        match parent {
            Some(p) if n.name.is_empty() => p.to_owned(),
            Some(p) => format!("{p}.{}", n.name),
            None => String::new(),
        }
    };
    let me = n.node.clone();
    for c in n.subs.iter_mut().chain(n.variants.iter_mut()) {
        finalize(c, Some(&me));
    }
}

/// The nodes each group gets from the commands: a command belongs to the
/// group it names, or else to its parent's own group (one level only, not
/// the grandparent's); variants are never listed (the permission module adds
/// these to the group's own nodes).
pub fn virtual_groups() -> crate::permissions::Virtual {
    fn walk(n: &Node, parent: Option<&str>, out: &mut crate::permissions::Virtual) {
        if let (Some(g), false) = (n.group.or(parent), n.open) {
            out.entry(g.to_owned()).or_default().insert(n.node.clone());
        }
        for c in &n.subs {
            walk(c, n.group, out);
        }
    }
    let mut out = crate::permissions::Virtual::new();
    for n in tree() {
        walk(n, None, &mut out);
    }
    out
}

/// Whether a player may run this node: it needs its own permission, and
/// its parent's too unless it was put into a group of its own.
fn allowed(n: &Node, up: Option<bool>, can: &dyn Fn(&str) -> bool) -> bool {
    if n.open {
        return true;
    }
    can(&n.node) && (up.is_none() || n.group.is_some() || up == Some(true))
}

fn find_command(name: &str) -> Option<&'static Node> {
    let n = name.to_lowercase();
    tree()
        .iter()
        .find(|c| c.name == n)
        .or_else(|| tree().iter().find(|c| c.aliases.contains(&n.as_str())))
}

// ---------------------------------------------------------------------
// Fuzzy hints

/// How well `query` fits `term`: matching letters in order, more for runs.
fn fuzzy(term: &str, query: &str) -> i32 {
    let t: Vec<char> = term.to_lowercase().chars().collect();
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let (mut score, mut ti, mut prev) = (0i32, 0usize, i64::MIN);
    for qc in q {
        let mut found = false;
        while ti < t.len() && !found {
            if t[ti] == qc {
                score += 1;
                if prev + 1 == ti as i64 {
                    score += 2;
                }
                prev = ti as i64;
                found = true;
            }
            ti += 1;
        }
    }
    score
}

/// The best `n` of `items` for `query`, best first, equal ones in the order
/// given.
fn best(query: &str, items: &[String], n: usize) -> Vec<String> {
    let mut v: Vec<(i32, &String)> = items.iter().map(|s| (fuzzy(s, query), s)).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().take(n).map(|(_, s)| s.clone()).collect()
}

fn list_text(v: &[String]) -> String {
    format!("[{}]", v.join(", "))
}

/// The order a Java `HashSet` of these strings iterates (built from the
/// first `n` and grown by the rest).
fn java_set_order(names: &[String], first: usize) -> Vec<String> {
    let mut cap = 16usize;
    let want = (first as f32 / 0.75) as usize + 1;
    while cap < want {
        cap *= 2;
    }
    while names.len() * 4 > cap * 3 {
        cap *= 2;
    }
    let mut v: Vec<(usize, usize, &String)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let h = java_hash(s);
            (((h ^ (h >> 16)) as usize) & (cap - 1), i, s)
        })
        .collect();
    v.sort_by_key(|&(b, i, _)| (b, i));
    v.into_iter().map(|(_, _, s)| s.clone()).collect()
}

// ---------------------------------------------------------------------
// Messages

const ARG_COLOR: &str = "#C1E0FF";
const OPT_COLOR: &str = "#7E9EBC";

fn one_liner_req(a: &Arg) -> Msg {
    Msg::raw("<")
        .child(Msg::raw(a.name))
        .child(Msg::raw(">"))
        .color(ARG_COLOR)
}

fn one_liner_opt(o: &Opt) -> Msg {
    let m = Msg::raw("[--").child(Msg::raw(o.name));
    let m = match (o.ty, o.def) {
        (None, _) => m.child(Msg::raw("]")),
        (Some(_), Some(d)) => m
            .child(Msg::raw("="))
            .child(Msg::raw(d))
            .child(Msg::raw("]")),
        (Some(_), None) => m.child(Msg::raw("=?]")),
    };
    m.color(OPT_COLOR)
}

/// The short usage of a command (`fully` writes the whole name).
fn usage_short(
    n: &Node,
    fqn: &str,
    depth: usize,
    fully: bool,
    can: &dyn Fn(&str) -> bool,
    up: Option<bool>,
) -> Msg {
    // Only what the player may use is listed (spec 25).
    let me = allowed(n, up, can);
    let indent = " ".repeat(depth);
    if n.subs.is_empty() && n.variants.is_empty() {
        let name = if fully { fqn } else { n.name };
        let mut m = Msg::raw(&indent).child(Msg::raw(name));
        for a in &n.req {
            m = m.child(Msg::raw(" ")).child(one_liner_req(a));
        }
        for o in &n.opts {
            m = m.child(Msg::raw(" ")).child(one_liner_opt(o));
        }
        return m;
    }
    let prefix = if depth == 0 {
        "/".to_owned()
    } else {
        indent.clone()
    };
    let mut m = Msg::raw(&prefix).child(Msg::raw(n.name));
    let mut any = false;
    for v in n.variants.iter().filter(|v| allowed(v, Some(me), can)) {
        any = true;
        m = m
            .child(Msg::raw("\n "))
            .child(Msg::raw(&indent))
            .child(usage_short(v, fqn, depth + 1, fully, can, Some(me)));
    }
    for s in n.subs.iter().filter(|s| allowed(s, Some(me), can)) {
        any = true;
        let sub_fqn = format!("{fqn} {}", s.name);
        m = m
            .child(Msg::raw("\n "))
            .child(Msg::raw(&indent))
            .child(usage_short(s, &sub_fqn, depth + 1, fully, can, Some(me)));
    }
    if !any {
        m = m
            .child(Msg::raw("\n "))
            .child(Msg::key("server.commands.help.noPermissibleSubCommand"));
    }
    m
}

/// What a group answers when called with nothing.
fn group_usage(
    n: &Node,
    fqn: &str,
    depth: usize,
    can: &dyn Fn(&str) -> bool,
    up: Option<bool>,
) -> Msg {
    Msg::key("server.commands.help.usage")
        .child(Msg::raw(":"))
        .child(Msg::raw("  ("))
        .child(Msg::key("server.commands.help.useHelpOnAnySubCommand"))
        .child(Msg::raw(")"))
        .child(Msg::raw("\n"))
        .child(usage_short(n, fqn, depth, false, can, up))
}

fn wrong_count(
    n: &Node,
    fqn: &str,
    depth: usize,
    actual: usize,
    can: &dyn Fn(&str) -> bool,
    up: Option<bool>,
) -> Msg {
    Msg::key("server.commands.parsing.error.wrongNumberRequiredParameters")
        .int("expected", n.total() as i32)
        .int("actual", actual as i32)
        .child(Msg::raw("\n"))
        .child(
            Msg::key("server.commands.help.usagecolon")
                .msg("usage", usage_short(n, fqn, depth, true, can, up)),
        )
        .child(Msg::raw("\n"))
        .child(Msg::key("server.commands.help.useHelpToLearnMore").text("command", fqn))
}

pub(crate) fn not_found(kind: &str, input: &str, choices: &[String]) -> Vec<Msg> {
    vec![
        Msg::key("server.commands.notfound")
            .text("type", kind)
            .text("id", input)
            .color("#ff0000"),
        Msg::key("server.general.failed.didYouMean")
            .text("choices", &list_text(&best(input, choices, 5))),
    ]
}

// ---------------------------------------------------------------------
// Checking words against their types

fn parse_int(s: &str) -> bool {
    s.parse::<i32>().is_ok()
}

/// A float as Java's `Float.parseFloat` reads it: blanks around it and a
/// type letter after it are allowed.
fn parse_float(s: &str) -> Option<f32> {
    let t = s.trim();
    let u = t.trim_end_matches(['f', 'F', 'd', 'D']);
    match t {
        "NaN" => Some(f32::NAN),
        "Infinity" | "+Infinity" => Some(f32::INFINITY),
        "-Infinity" => Some(f32::NEG_INFINITY),
        _ if !u.is_empty() && !u.contains(['n', 'N', 'i', 'I']) => u.parse::<f32>().ok(),
        _ => None,
    }
}

fn parse_double(s: &str) -> bool {
    let t = s.trim();
    let u = t.trim_end_matches(['f', 'F', 'd', 'D']);
    matches!(t, "NaN" | "Infinity" | "+Infinity" | "-Infinity")
        || (!u.is_empty() && u.parse::<f64>().is_ok() && !u.contains(['n', 'N', 'i', 'I']))
}

/// `~`, `_` and `c` marks, then an integer.
fn parse_coord(s: &str) -> bool {
    let mut rest = s;
    loop {
        match rest.chars().next() {
            Some('_' | 'c' | '~') => {
                rest = &rest[1..];
                if rest.is_empty() {
                    return true;
                }
            }
            Some(_) => return parse_int(rest),
            None => return false,
        }
    }
}

/// The player online whose name is equal (any case), else the shortest one
/// it begins.
fn player_named(env: &dyn Env, w: &str) -> Option<String> {
    let lw = w.to_lowercase();
    let names = env.players();
    names
        .iter()
        .find(|n| n.to_lowercase() == lw)
        .or_else(|| {
            names
                .iter()
                .filter(|n| n.to_lowercase().starts_with(&lw))
                .min_by_key(|n| n.len())
        })
        .cloned()
}

/// Checks `words` as a `ty`; the text to run with, or the replies.
fn check(ty: Ty, words: &[&str], env: &dyn Env) -> Result<Vec<String>, Vec<Msg>> {
    let w = words[0];
    let one = |s: String| Ok(vec![s]);
    match ty {
        Ty::Int => {
            if parse_int(w) {
                one(w.to_owned())
            } else {
                Err(vec![
                    Msg::key("server.commands.parsing.argtype.integer.fail").text("input", w),
                ])
            }
        }
        Ty::Double => {
            if parse_double(w) {
                one(w.to_owned())
            } else {
                Err(vec![
                    Msg::key("server.commands.parsing.argtype.double.fail").text("input", w),
                ])
            }
        }
        Ty::Hour | Ty::Dilation => match parse_float(w) {
            None => Err(vec![
                Msg::key("server.commands.parsing.argtype.float.fail").text("input", w),
            ]),
            Some(v) => {
                let fail = |why: &str| Err(vec![Msg::raw(&format!("\tFAIL: {why}\n"))]);
                let (low, high) = (v.total_cmp(&0.0), v.total_cmp(&24.0));
                match ty {
                    Ty::Hour if low.is_lt() => fail("Must be greater than or equal to 0.0"),
                    Ty::Hour if high.is_gt() => fail("Must be less than or equal to 24.0"),
                    Ty::Dilation if v.total_cmp(&0.01).is_le() => fail("Must be greater than 0.01"),
                    Ty::Dilation if v.total_cmp(&4.0).is_gt() => {
                        fail("Must be less than or equal to 4.0")
                    }
                    _ => one(w.to_owned()),
                }
            }
        },
        // Looked up when run (`/weather set`).
        Ty::Weather => one(w.to_owned()),
        Ty::Quality => match env.quality_key(w) {
            Some(k) => one(k),
            None => Err(not_found("ItemQuality", w, &env.quality_keys())),
        },
        Ty::Str | Ty::Bool => one(w.to_owned()),
        Ty::Stat => one(w.to_owned()),
        Ty::Pos | Ty::Coord => {
            for x in words {
                if !parse_coord(x) {
                    return Err(vec![
                        Msg::key("server.commands.parsing.argtype.integerCoordinate.fail")
                            .text("input", x),
                    ]);
                }
            }
            Ok(words.iter().map(|s| s.to_string()).collect())
        }
        Ty::Dbl => {
            if crate::teleport::Coord::parse(w).is_some() {
                one(w.to_owned())
            } else {
                Err(vec![
                    Msg::key("server.commands.parsing.argtype.doubleCoordinate.fail")
                        .text("input", w),
                ])
            }
        }
        Ty::Rel => match crate::teleport::RelFloat::parse(w) {
            Ok(_) => one(w.to_owned()),
            Err(shown) => Err(vec![Msg::raw(&format!("Invalid float: {shown}"))]),
        },
        Ty::Pos3 => {
            for x in words {
                if crate::teleport::Coord::parse(x).is_none() {
                    return Err(vec![
                        Msg::key("server.commands.parsing.argtype.doubleCoordinate.fail")
                            .text("input", x),
                    ]);
                }
            }
            Ok(words.iter().map(|s| s.to_string()).collect())
        }
        Ty::Rot3 => Ok(words.iter().map(|s| s.to_string()).collect()),
        Ty::Block => match env.block_key(w) {
            Some(k) => one(k),
            None => Err(not_found("BlockType", w, &env.block_keys())),
        },
        Ty::Item => match env.item_key(w) {
            Some(k) => one(k),
            None => Err(not_found("Item", w, &env.item_keys())),
        },
        Ty::Player => match player_named(env, w) {
            Some(n) => one(n),
            None => Err(vec![
                Msg::key("server.commands.errors.noSuchPlayer").text("username", w),
            ]),
        },
        Ty::PlayerUuid => {
            if w.parse::<uuid::Uuid>().is_ok() {
                one(w.to_lowercase())
            } else {
                match player_named(env, w) {
                    Some(n) => one(n),
                    None => Err(vec![
                        Msg::key("server.commands.parsing.argtype.playerUuid.fail")
                            .text("input", w),
                    ]),
                }
            }
        }
        // A player online by name; anything else would be looked up in the
        // profile service, which Aerie does not have: the official server
        // without a login answers the same.
        Ty::Connected => match env.name_of(w).or_else(|| player_named(env, w)) {
            Some(n) => one(n),
            None => Err(vec![
                Msg::key("server.commands.parsing.argtype.playerUuidLookup.noAuth")
                    .text("input", w),
            ]),
        },
        Ty::Mode => {
            let l = w.to_lowercase();
            if matches!(l.as_str(), "a" | "c" | "adventure" | "creative") {
                one(l)
            } else {
                let all = ["c", "a", "creative", "adventure"].map(String::from);
                Err(vec![
                    Msg::key("server.commands.parsing.argtype.gamemode.invalid")
                        .text("input", w)
                        .text("suggestions", &list_text(&best(&l, &all, 5))),
                ])
            }
        }
        Ty::World => {
            if w.eq_ignore_ascii_case("default") {
                one("default".to_owned())
            } else {
                Err(vec![
                    Msg::key("server.commands.errors.noSuchWorld").text("name", w),
                ])
            }
        }
    }
}

// ---------------------------------------------------------------------
// Running a line

/// Parses and checks one command line (without the `/`).
#[cfg(test)]
pub fn handle(line: &str, env: &dyn Env) -> Outcome {
    handle_as(line, env, &|_| true)
}

/// The same for a player who has the permission nodes `can` says (spec 25).
pub fn handle_as(line: &str, env: &dyn Env, can: &dyn Fn(&str) -> bool) -> Outcome {
    let name = line.split(' ').next().unwrap_or("").to_lowercase();
    let Some(cmd) = find_command(&name) else {
        if OTHER.contains(&name.as_str()) {
            return Outcome::Other;
        }
        return Outcome::Replies(vec![
            Msg::key("server.modules.command.notFound").text("cmd", line),
        ]);
    };
    let tokens = match tokenize(line) {
        Ok(t) => t,
        Err(m) => return Outcome::Replies(vec![m]),
    };
    let ctx = match contextualize(&tokens) {
        Ok(c) => c,
        Err(m) => return Outcome::Replies(vec![m]),
    };
    match run(
        cmd,
        cmd.name.to_owned(),
        0,
        1,
        &ctx,
        &tokens,
        env,
        can,
        None,
    ) {
        Step::Fail(m) => Outcome::Replies(m),
        Step::Unavailable => Outcome::Unavailable,
        Step::Valid(path, words) => finish(cmd, &path, words, env, can),
    }
}

enum Step {
    Fail(Vec<Msg>),
    Unavailable,
    /// The names down the tree that were walked and the words to run with.
    Valid(Vec<&'static str>, Vec<String>),
}

fn run(
    n: &'static Node,
    fqn: String,
    depth: usize,
    at: usize,
    ctx: &Line,
    tokens: &[String],
    env: &dyn Env,
    can: &dyn Fn(&str) -> bool,
    up: Option<bool>,
) -> Step {
    let have = ctx.words(at);
    // Whether this node may be used; judged where the walk stops (below),
    // but handed to the nodes under it.
    let me = allowed(n, up, can);
    // A sub-command by the first word, else a variant by the word count.
    if !n.subs.is_empty() {
        if let Some(first) = ctx.first(at) {
            if let Some(s) = n.find_sub(first) {
                let f = format!("{fqn} {}", s.name);
                return match run(s, f, depth + 1, at + 1, ctx, tokens, env, can, Some(me)) {
                    Step::Valid(mut p, w) => {
                        p.insert(0, s.name);
                        Step::Valid(p, w)
                    }
                    other => other,
                };
            }
        }
    }
    if n.total() != have {
        if let Some(v) = n.variants.iter().find(|v| v.total() == have) {
            return match run(v, fqn, depth + 1, at, ctx, tokens, env, can, Some(me)) {
                Step::Valid(mut p, w) => {
                    p.insert(0, "");
                    Step::Valid(p, w)
                }
                other => other,
            };
        }
    }
    if !me {
        return Step::Fail(vec![Msg::key(
            "server.commands.parsing.error.noPermissionForCommand",
        )]);
    }
    if n.collection && have != 0 {
        let first = ctx.first(at).unwrap_or("");
        let mut names: Vec<String> = n.subs.iter().map(|s| s.name.to_owned()).collect();
        let first_n = names.len();
        for s in &n.subs {
            names.extend(s.aliases.iter().map(|a| a.to_string()));
        }
        let ordered = java_set_order(&names, first_n);
        let top = best(first, &ordered, 5);
        let prefix = format!("\n/{fqn} ");
        let sug = format!("{prefix}{}", top.join(&prefix));
        return Step::Fail(vec![
            Msg::key("server.commands.parsing.error.commandCollectionSubcommandNotFound")
                .text("subcommand", first)
                .text("suggestions", &sug),
        ]);
    }
    if ctx.opts.iter().any(|(k, _)| k == "help") {
        return Step::Unavailable;
    }
    if n.total() != have {
        return Step::Fail(vec![wrong_count(n, &fqn, depth, have, can, up)]);
    }
    if n.collection {
        return Step::Fail(vec![group_usage(n, &fqn, depth, can, up)]);
    }
    // Required words.
    let mut words: Vec<String> = Vec::new();
    let mut slot = at;
    for a in &n.req {
        let c = a.ty.count();
        let mut got: Vec<&str> = Vec::new();
        for _ in 0..c {
            match ctx.slots.get(slot) {
                Some(Slot::One(w)) => got.push(w),
                _ => {
                    return Step::Fail(vec![
                        Msg::key("server.commands.parsing.error.notAList").text("name", a.name),
                    ]);
                }
            }
            slot += 1;
        }
        match check(a.ty, &got, env) {
            Ok(v) => words.extend(v),
            Err(m) => return Step::Fail(m),
        }
    }
    // Options.
    let mut opt_words: Vec<String> = Vec::new();
    for (key, groups) in &ctx.opts {
        let Some(o) = n.find_opt(key) else {
            return Step::Fail(vec![
                Msg::key("server.commands.parsing.error.couldNotFindOptionalArgName")
                    .text("input", key),
            ]);
        };
        let given: Vec<&str> = groups
            .first()
            .map(|g| g.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let want = o.ty.map_or(0, Ty::count);
        if given.is_empty() && o.def.is_some() {
            continue;
        }
        if given.len() != want {
            return Step::Fail(vec![
                Msg::key("server.commands.parsing.error.wrongNumberOfParametersForArgument")
                    .text("argument", o.name)
                    .int("expected", want as i32)
                    .int("actual", given.len() as i32)
                    .text("input", &given.join(" ")),
            ]);
        }
        if let Some(ty) = o.ty {
            match check(ty, &given, env) {
                Ok(v) => {
                    // Aerie has one world: nothing to pass on.
                    if ty != Ty::World {
                        let text = v.join(" ");
                        // A document may hold spaces and quotes: the line
                        // the world runs carries it as hex.
                        let text = if o.name == "metadata" {
                            text.bytes().map(|b| format!("{b:02x}")).collect()
                        } else {
                            text
                        };
                        opt_words.push(format!("--{}={}", o.name, text));
                    }
                }
                Err(m) => return Step::Fail(m),
            }
        } else {
            opt_words.push(format!("--{}", o.name));
        }
    }
    // Stat names are looked up when the command runs, after every word
    // was read.
    for (a, w) in n.req.iter().zip(words.iter_mut()) {
        if a.ty == Ty::Stat {
            match env.stat_key(w) {
                Some(k) => *w = k,
                None => {
                    let mut m = vec![
                        Msg::key("server.commands.entityStats.entityStatNotFound").text("name", w),
                    ];
                    m.push(
                        Msg::key("server.general.failed.didYouMean")
                            .text("choices", &list_text(&best(w, &env.stat_keys(), 5))),
                    );
                    return Step::Fail(m);
                }
            }
        }
    }
    if !n.done {
        return Step::Unavailable;
    }
    words.extend(opt_words);
    Step::Valid(vec![], words)
}

/// The line the world runs.
fn finish(
    cmd: &Node,
    path: &[&str],
    words: Vec<String>,
    env: &dyn Env,
    can: &dyn Fn(&str) -> bool,
) -> Outcome {
    match cmd.name {
        "help" => {
            return match words.first() {
                None => Outcome::Page(help_page(None, can)),
                Some(c) => Outcome::Page(help_page(Some(c), can)),
            };
        }
        "who" => return Outcome::Replies(vec![who_list(&env.players())]),
        _ => {}
    }
    let mut out = vec![cmd.name.to_owned()];
    // `/give ITEM` gives to oneself, as `/give <you> ITEM` does.
    if cmd.name == "give" && path.is_empty() {
        out.push("@s".to_owned());
    }
    // Sub-command names (the empty ones are variants).
    out.extend(path.iter().filter(|p| !p.is_empty()).map(|p| p.to_string()));
    out.extend(words);
    Outcome::Run(out.join(" "))
}

// ---------------------------------------------------------------------
// /who

fn who_list(players: &[String]) -> Msg {
    let header = Msg::key("server.formatting.list.header")
        .int("count", players.len() as i32)
        .msg("header", Msg::raw("default"));
    let one = |n: &str| {
        Msg::key("server.commands.who.playerWithDisplayName")
            .text("username", n)
            .msg("displayName", Msg::raw(n))
    };
    let mut m = Msg::default().child(header);
    if players.len() <= 4 {
        m = m.child(Msg::key("server.formatting.list.inlineHeaderSuffix"));
    }
    if players.is_empty() {
        return m.child(Msg::key("server.formatting.list.empty"));
    }
    if players.len() <= 4 {
        for (i, p) in players.iter().enumerate() {
            m = m.child(one(p));
            if i + 1 < players.len() {
                m = m.child(Msg::key("server.formatting.list.itemSeparator"));
            }
        }
    } else {
        for p in players {
            m = m
                .child(Msg::raw("\n"))
                .child(Msg::key("server.formatting.list.row").msg("value", one(p)));
        }
    }
    m
}

// ---------------------------------------------------------------------
// /help: the page

/// A message as the interface language writes it.
enum Ui {
    Raw(String, Vec<Ui>),
    Id(String),
    IdWith(String, Vec<(&'static str, Ui)>, Vec<(&'static str, String)>),
}

impl Ui {
    fn json(&self) -> String {
        match self {
            Ui::Raw(t, ch) if ch.is_empty() => format!("{{\"RawText\": {}}}", js(t)),
            Ui::Raw(t, ch) => {
                let c: Vec<String> = ch.iter().map(Ui::json).collect();
                format!(
                    "{{\"RawText\": {}, \"Children\": [{}]}}",
                    js(t),
                    c.join(", ")
                )
            }
            Ui::Id(k) => format!("{{\"MessageId\": {}}}", js(k)),
            Ui::IdWith(k, mp, p) => {
                let mut s = format!("{{\"MessageId\": {}", js(k));
                if !mp.is_empty() {
                    let v: Vec<String> = mp
                        .iter()
                        .map(|(n, m)| format!("{}: {}", js(n), m.json()))
                        .collect();
                    s.push_str(&format!(", \"MessageParams\": {{{}}}", v.join(", ")));
                }
                if !p.is_empty() {
                    let v: Vec<String> = p
                        .iter()
                        .map(|(n, m)| format!("{}: {}", js(n), js(m)))
                        .collect();
                    s.push_str(&format!(", \"Params\": {{{}}}", v.join(", ")));
                }
                s.push('}');
                s
            }
        }
    }
}

fn raw(t: &str) -> Ui {
    Ui::Raw(t.to_owned(), vec![])
}

fn id(k: &str) -> Ui {
    Ui::Id(k.to_owned())
}

/// The short usage on the page: name, required words, an options marker.
fn usage_simple(n: &Node, fqn: &str) -> Ui {
    let mut ch = vec![raw(fqn)];
    for a in &n.req {
        ch.push(raw(" <"));
        ch.push(id(a.name));
        ch.push(raw(">"));
    }
    if !n.opts.is_empty() {
        ch.push(raw(" ["));
        ch.push(id("server.customUI.commandListPage.optionsIndicator"));
        ch.push(raw("]"));
    }
    Ui::Raw("/".to_owned(), ch)
}

/// Putting a message on a page.
trait SetUi {
    fn set_ui(&mut self, sel: &str, m: &Ui);
}

impl SetUi for Page {
    fn set_ui(&mut self, sel: &str, m: &Ui) {
        self.set(sel, m.json());
    }
}

/// The order the page lists a command's argument types in.
fn type_order(n: &Node) -> Vec<Ty> {
    let mut v: Vec<Ty> = Vec::new();
    let all = n
        .req
        .iter()
        .map(|a| a.ty)
        .chain(n.opts.iter().filter_map(|o| o.ty));
    for t in all {
        let t = if t == Ty::Stat { Ty::Str } else { t };
        if !v.contains(&t) {
            v.push(t);
        }
    }
    // The official page keeps a hash set's order; the known ones.
    let rank = |t: &Ty| match t {
        Ty::Quality => 0,
        Ty::Double => 1,
        Ty::Item => 2,
        Ty::Int => 3,
        Ty::Str => 4,
        _ => 5,
    };
    v.sort_by_key(rank);
    v
}

fn select(p: &mut Page, n: &Node, can: &dyn Fn(&str) -> bool) {
    // What the player may use of this command (spec 25).
    let top = allowed(n, None, can);
    let subs: Vec<&Node> = n
        .subs
        .iter()
        .filter(|s| allowed(s, Some(top), can))
        .collect();
    let variants: Vec<&Node> = n
        .variants
        .iter()
        .filter(|v| allowed(v, Some(top), can))
        .collect();
    p.set_ui("#CommandName.TextSpans", &raw(n.name));
    // Sub-command cards, three to a row.
    p.clear("#SubcommandCards");
    if n.subs.is_empty() {
        p.show("#SubcommandSection.Visible", false);
    } else {
        p.show("#SubcommandSection.Visible", true);
        for (i, s) in subs.iter().enumerate() {
            let (row, col) = (i / 3, i % 3);
            if col == 0 {
                p.cmd(
                    proto::CustomUICommandType::APPEND_INLINE,
                    Some("#SubcommandCards"),
                    None,
                    Some("Group { LayoutMode: Left; Anchor: (Bottom: 0); }"),
                );
            }
            p.append(
                Some(&format!("#SubcommandCards[{row}]")),
                "Pages/SubcommandCard.ui",
            );
            let at = format!("#SubcommandCards[{row}][{col}]");
            p.set_ui(&format!("{at} #SubcommandName.TextSpans"), &raw(s.name));
            p.set_ui(
                &format!("{at} #SubcommandUsage.TextSpans"),
                &usage_simple(s, &format!("{} {}", n.name, s.name)),
            );
            p.set_ui(
                &format!("{at} #SubcommandDescription.TextSpans"),
                &if s.desc.is_empty() {
                    raw("")
                } else {
                    id(s.desc)
                },
            );
            p.click(&at, "Subcommand", s.name);
        }
    }
    p.show("#BackButton.Visible", false);
    // The command itself.
    p.set_ui(
        "#CommandDescription.TextSpans",
        &if n.desc.is_empty() {
            raw("")
        } else {
            id(n.desc)
        },
    );
    p.clear("#VariantsList");
    if n.variants.is_empty() {
        p.show("#VariantsSection.Visible", false);
    } else {
        p.show("#VariantsSection.Visible", true);
        for (i, v) in variants.iter().enumerate() {
            p.append(Some("#VariantsList"), "Pages/VariantCard.ui");
            p.set_ui(
                &format!("#VariantsList[{i}] #VariantUsage.TextSpans"),
                &usage_simple(v, n.name),
            );
            p.click(
                &format!("#VariantsList[{i}]"),
                "Variant",
                &v.total().to_string(),
            );
        }
    }
    if n.aliases.is_empty() {
        p.show("#AliasesSection.Visible", false);
    } else {
        p.show("#AliasesSection.Visible", true);
        p.set_ui("#AliasesList.TextSpans", &raw(&n.aliases.join(", ")));
    }
    if n.perm.is_empty() {
        p.show("#PermissionSection.Visible", false);
    } else {
        p.show("#PermissionSection.Visible", true);
        p.set_ui("#PermissionLabel.TextSpans", &raw(n.perm));
    }
    p.set_ui("#CommandUsageLabel.TextSpans", &usage_simple(n, n.name));
    // Parameters.
    for l in [
        "#RequiredArgumentsList",
        "#OptionalArgumentsList",
        "#DefaultArgumentsList",
        "#FlagArgumentsList",
    ] {
        p.clear(l);
    }
    let desc_ui = |d: &str| {
        if d.is_empty() {
            id("server.customUI.commandListPage.noDescription")
        } else {
            id(d)
        }
    };
    let ty_ui = |t: Ty| {
        let t = if t == Ty::Stat { Ty::Str } else { t };
        Ui::IdWith(
            "server.customUI.commandListPage.paramType".into(),
            vec![("type", id(t.info().0))],
            vec![],
        )
    };
    for (i, a) in n.req.iter().enumerate() {
        let at = format!("#RequiredArgumentsList[{i}]");
        p.append(Some("#RequiredArgumentsList"), "Pages/ParameterItem.ui");
        p.set_ui(&format!("{at} #ParamName.TextSpans"), &raw(a.name));
        p.set_ui(
            &format!("{at} #ParamTag.TextSpans"),
            &id("server.customUI.commandListPage.required"),
        );
        p.set_ui(&format!("{at} #ParamType.TextSpans"), &ty_ui(a.ty));
        p.set_ui(
            &format!("{at} #ParamDescription.TextSpans"),
            &desc_ui(a.desc),
        );
    }
    let (mut oi, mut di, mut fi) = (0, 0, 0);
    for o in &n.opts {
        let (list, k, tag) = match (o.ty, o.def) {
            (None, _) => ("#FlagArgumentsList", &mut fi, "flag"),
            (Some(_), Some(_)) => ("#DefaultArgumentsList", &mut di, "default"),
            (Some(_), None) => ("#OptionalArgumentsList", &mut oi, "optional"),
        };
        let at = format!("{list}[{k}]");
        *k += 1;
        p.append(Some(list), "Pages/ParameterItem.ui");
        let name = if o.ty.is_none() {
            format!("--{}", o.name)
        } else {
            format!("--{} <{}>", o.name, o.name)
        };
        p.set_ui(&format!("{at} #ParamName.TextSpans"), &raw(&name));
        p.set_ui(
            &format!("{at} #ParamTag.TextSpans"),
            &id(&format!("server.customUI.commandListPage.{tag}")),
        );
        let ty = match (o.ty, o.def) {
            (None, _) => id("server.customUI.commandListPage.paramTypeFlag"),
            (Some(t), Some(d)) => Ui::IdWith(
                "server.customUI.commandListPage.paramTypeDefault".into(),
                vec![("default", id(d)), ("type", id(t.info().0))],
                vec![],
            ),
            (Some(t), None) => ty_ui(t),
        };
        p.set_ui(&format!("{at} #ParamType.TextSpans"), &ty);
        p.set_ui(
            &format!("{at} #ParamDescription.TextSpans"),
            &desc_ui(o.desc),
        );
    }
    p.show(
        "#ParametersSection.Visible",
        !n.req.is_empty() || !n.opts.is_empty(),
    );
    // Argument types.
    p.clear("#ArgumentTypesList");
    let types = type_order(n);
    p.show("#ArgumentTypesSection.Visible", !types.is_empty());
    for (i, t) in types.iter().enumerate() {
        let (name, usage, ex) = t.info();
        let at = format!("#ArgumentTypesList[{i}]");
        p.append(Some("#ArgumentTypesList"), "Pages/ArgumentTypeItem.ui");
        p.set_ui(&format!("{at} #TypeName.TextSpans"), &id(name));
        p.set_ui(&format!("{at} #TypeDescription.TextSpans"), &id(usage));
        if ex.is_empty() {
            p.show(&format!("{at} #TypeExamples.Visible"), false);
        } else {
            p.set_ui(
                &format!("{at} #TypeExamples.TextSpans"),
                &Ui::IdWith(
                    "server.customUI.commandListPage.examples".into(),
                    vec![],
                    vec![("examples", ex.join("', '"))],
                ),
            );
        }
    }
}

/// The page `/help` opens, with `first` (a command or alias) selected when
/// it is one of the commands listed.
fn help_page(first: Option<&str>, can: &dyn Fn(&str) -> bool) -> proto::CustomPage {
    let mut names: Vec<&Node> = tree().iter().filter(|n| allowed(n, None, can)).collect();
    names.sort_by_key(|n| n.name);
    let mut p = Page::default();
    p.append(None, "Pages/CommandListPage.ui");
    p.bind(
        proto::CustomUIEventBindingType::VALUE_CHANGED,
        "#SearchInput",
        "{\"@SearchQuery\": \"#SearchInput.Value\"}".into(),
        false,
    );
    p.click("#BackButton", "NavigateUp", "true");
    p.click("#SendToChatButton", "SendToChat", "true");
    p.clear("#CommandList");
    for (i, n) in names.iter().enumerate() {
        p.append(Some("#CommandList"), "Pages/BasicTextButton.ui");
        p.set_ui(&format!("#CommandList[{i}].TextSpans"), &raw(n.name));
        p.click(&format!("#CommandList[{i}]"), "Command", n.name);
    }
    let pick = first
        .and_then(find_command)
        .and_then(|c| names.iter().position(|n| n.name == c.name))
        .unwrap_or(0);
    if let Some(n) = names.get(pick) {
        select(&mut p, n, can);
    }
    p.set(
        &format!("#CommandList[{pick}].Style"),
        "{\"$Document\": \"Pages/BasicTextButton.ui\", \"@Value\": \"SelectedLabelStyle\"}".into(),
    );
    p.finish("CommandListPage", true)
}

// ---------------------------------------------------------------------
// The command list for completion, and suggestions (spec 28)

/// What answers the suggestions of a type. On the official server each type
/// has an id of its own (random each run), and some types take another's id
/// because they suggest the same things; Aerie keeps one fixed id for each
/// group of types that share one there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Integer,
    Double,
    Float,
    Text,
    Boolean,
    BlockPos,
    /// A single coordinate, decimal or whole, and a relative rotation.
    Coord,
    Block,
    Item,
    Quality,
    /// An online player, and a player looked up by name.
    Player,
    PlayerUuid,
    Connected,
    GameMode,
    World,
    Position,
    Rotation,
}

impl Kind {
    const ALL: [Kind; 17] = [
        Kind::Integer,
        Kind::Double,
        Kind::Float,
        Kind::Text,
        Kind::Boolean,
        Kind::BlockPos,
        Kind::Coord,
        Kind::Block,
        Kind::Item,
        Kind::Quality,
        Kind::Player,
        Kind::PlayerUuid,
        Kind::Connected,
        Kind::GameMode,
        Kind::World,
        Kind::Position,
        Kind::Rotation,
    ];

    /// Its id: a UUID like the official ones, fixed in Aerie.
    fn id(self) -> &'static str {
        match self {
            Kind::Integer => "d88c4189-b5ee-4038-99d5-cef301c12bbd",
            Kind::Double => "311c3d3f-cf05-4ad0-b95a-445791448cdc",
            Kind::Float => "c4940e0a-9e2d-4d6d-9da6-874d7240d627",
            Kind::Text => "8d83afb1-8f5e-421b-93dd-55a086d5826e",
            Kind::Boolean => "adeb3fab-b935-4803-a1e8-de6d32845547",
            Kind::BlockPos => "d531a614-5adc-438c-a6be-f95bccbd650a",
            Kind::Coord => "5ed5a98e-7cf0-4856-9022-835ef3d3e1a7",
            Kind::Block => "3b75caa2-0412-4187-9263-29fcbc3982ec",
            Kind::Item => "2a57a754-9c25-48ca-b10d-a3d4c19eb8ff",
            Kind::Quality => "042e13d3-bb97-44fd-9826-661a60f6cc20",
            Kind::Player => "d8def7c4-9668-4e83-91b4-83371935aafc",
            Kind::PlayerUuid => "8723c453-2ad8-44cf-a2bb-627375e2fcf1",
            Kind::Connected => "8602cf64-f67e-4e63-945a-12cd4faa967e",
            Kind::GameMode => "adce29a4-33a3-4992-a502-df4199c603ee",
            Kind::World => "dafb9769-8fb2-4d11-8422-92dca9b3ef32",
            Kind::Position => "5af81dd4-513d-4e79-bb9e-eded8b133962",
            Kind::Rotation => "b95b6a39-ca22-4644-862e-94b9d14024e5",
        }
    }

    fn of_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }
}

impl Ty {
    fn kind(self) -> Kind {
        match self {
            Ty::Int => Kind::Integer,
            Ty::Double => Kind::Double,
            Ty::Hour | Ty::Dilation => Kind::Float,
            Ty::Str | Ty::Stat | Ty::Weather => Kind::Text,
            Ty::Bool => Kind::Boolean,
            Ty::Pos => Kind::BlockPos,
            Ty::Coord | Ty::Dbl | Ty::Rel => Kind::Coord,
            Ty::Block => Kind::Block,
            Ty::Item => Kind::Item,
            Ty::Quality => Kind::Quality,
            Ty::Player => Kind::Player,
            Ty::PlayerUuid => Kind::PlayerUuid,
            Ty::Connected => Kind::Connected,
            Ty::Mode => Kind::GameMode,
            Ty::World => Kind::World,
            Ty::Pos3 => Kind::Position,
            Ty::Rot3 => Kind::Rotation,
        }
    }
}

/// The number of values a type has, where it has a fixed set (-1 if not).
struct Counts {
    blocks: i32,
    items: i32,
    qualities: i32,
}

impl Counts {
    fn of(env: &dyn Env) -> Self {
        Counts {
            blocks: env.block_keys().len() as i32,
            items: env.item_keys().len() as i32,
            qualities: env.quality_keys().len() as i32,
        }
    }

    fn get(&self, ty: Ty) -> i32 {
        match ty {
            Ty::Bool => 2,
            Ty::Mode => GAME_MODES.len() as i32,
            Ty::Block => self.blocks,
            Ty::Item => self.items,
            Ty::Quality => self.qualities,
            _ => -1,
        }
    }
}

/// The game mode words, in the order the official server suggests them.
const GAME_MODES: [&str; 4] = ["c", "a", "creative", "adventure"];

/// Whether the list for completion shows this node: Aerie runs it, or one of
/// its sub-commands or variants.
fn advertised(n: &Node) -> bool {
    n.done || n.variants.iter().any(|v| v.done) || n.subs.iter().any(advertised)
}

/// `<a> <b>`, the required arguments of a form.
fn arg_pattern(args: &[Arg]) -> String {
    args.iter()
        .map(|a| format!("<{}>", a.name))
        .collect::<Vec<_>>()
        .join(" ")
}

fn arg_usage(prefix: &str, args: &[Arg]) -> String {
    let mut s = prefix.to_owned();
    for a in args {
        s.push_str(&format!(" <{}>", a.name));
    }
    s
}

fn arg_infos(args: &[Arg], counts: &Counts) -> Vec<proto::CommandArgInfo> {
    args.iter()
        .map(|a| proto::CommandArgInfo {
            name: Some(a.name.to_owned()),
            arg_type_id: Some(a.ty.kind().id().to_owned()),
            arg_type_name: Some(a.ty.info().0.to_owned()),
            value_count: counts.get(a.ty),
            description: Some(a.desc.to_owned()),
        })
        .collect()
}

/// The arguments whose suggestions come from another type; none at all is
/// written as absent.
fn arg_overrides(args: &[Arg]) -> Option<Vec<proto::CommandSuggestionOverride>> {
    let v: Vec<_> = args
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            a.over.map(|t| proto::CommandSuggestionOverride {
                arg_start: i as i32,
                arg_count: t.count() as i32,
                arg_type_id: Some(t.kind().id().to_owned()),
            })
        })
        .collect();
    (!v.is_empty()).then_some(v)
}

/// What follows a sub-command's name in its parent's list: ` ...` when it
/// has forms of its own, else its arguments.
fn sub_hint(s: &Node) -> String {
    if s.subs.iter().any(advertised) || s.variants.iter().any(|v| v.done) {
        " ...".to_owned()
    } else {
        arg_pattern(&s.req)
    }
}

fn tree_entry(
    n: &Node,
    prefix: &str,
    counts: &Counts,
    can: &dyn Fn(&str) -> bool,
) -> proto::CommandTreeEntry {
    // The command and the variants Aerie runs, fewest arguments first.
    let mut forms: Vec<&Node> = std::iter::once(n)
        .chain(n.variants.iter().filter(|v| v.done))
        .collect();
    forms.sort_by_key(|f| f.req.len());
    let (usage, variants) = if forms.len() == 1 {
        (arg_usage(prefix, &n.req), vec![])
    } else {
        let usage = arg_usage(prefix, &forms[forms.len() - 1].req);
        let variants = forms
            .iter()
            // A group with no arguments of its own is no form of its own.
            .filter(|f| !(std::ptr::eq(**f, n) && n.collection && n.req.is_empty()))
            .map(|f| proto::CommandVariantEntry {
                pattern: Some(if f.req.is_empty() {
                    n.name.to_owned()
                } else {
                    arg_pattern(&f.req)
                }),
                required_args: Some(arg_infos(&f.req, counts)),
                usage_text: Some(arg_usage(prefix, &f.req)),
                suggestion_overrides: arg_overrides(&f.req),
                description: Some(f.desc.to_owned()),
            })
            .collect();
        (usage, variants)
    };
    let subs: Vec<&Node> = n
        .subs
        .iter()
        .filter(|s| allowed(s, Some(true), can) && advertised(s))
        .collect();
    let optional = n
        .opts
        .iter()
        .map(|o| proto::CommandOptionalArgEntry {
            name: Some(format!("--{}", o.name.to_lowercase())),
            hint: Some(match o.ty {
                Some(_) => format!("=<{}>", o.name),
                None => String::new(),
            }),
            arg_type_id: o.ty.map(|t| t.kind().id().to_owned()),
            description: Some(o.desc.to_owned()),
        })
        .collect();
    let aliases: Vec<String> = n.aliases.iter().map(|a| a.to_string()).collect();
    proto::CommandTreeEntry {
        name: Some(n.name.to_owned()),
        aliases: Some(java_set_order(&aliases, 0)),
        usage_text: Some(usage),
        description: Some(n.desc.to_owned()),
        variants: Some(variants),
        subcommands: Some(
            subs.iter()
                .map(|s| tree_entry(s, &format!("{prefix} {}", s.name), counts, can))
                .collect(),
        ),
        subcommand_hints: Some(subs.iter().map(|s| sub_hint(s)).collect()),
        required_args: Some(arg_infos(&n.req, counts)),
        optional_args: Some(optional),
        suggestion_overrides: arg_overrides(&n.req),
    }
}

/// Where a command name sits in the official server's table of commands
/// (an open hash table of 256 slots, read from the last slot down): the
/// order of the list.
fn table_slot(name: &str) -> u32 {
    let h = java_hash(name).wrapping_mul(0x9E37_79B9);
    (h ^ (h >> 16)) & 255
}

/// The list of commands a player may run, for the client's completion
/// (`CommandTreeSync`): sent when the player enters the world and again
/// when its groups change.
pub fn command_list(env: &dyn Env, can: &dyn Fn(&str) -> bool) -> proto::CommandTreeSync {
    let counts = Counts::of(env);
    let mut top: Vec<&Node> = tree()
        .iter()
        .filter(|n| allowed(n, None, can) && advertised(n))
        .collect();
    top.sort_by_key(|n| std::cmp::Reverse(table_slot(n.name)));
    proto::CommandTreeSync {
        commands: Some(
            top.iter()
                .map(|n| tree_entry(n, &format!("/{}", n.name), &counts, can))
                .collect(),
        ),
    }
}

/// The most values one answer holds.
const MAX_SUGGESTIONS: usize = 150;

/// The values found for a type, and whether some were left out.
#[derive(Default)]
struct Found {
    values: Vec<String>,
    cut: bool,
}

impl Found {
    fn add(&mut self, v: String) {
        if self.values.len() >= MAX_SUGGESTIONS {
            self.cut = true;
        } else {
            self.values.push(v);
        }
    }

    /// The candidates for `text`: all of them when it is empty; else those
    /// that begin with it, then those that contain it (each shortest first,
    /// then by name), then those it fits loosely enough (best first).
    fn filtered(&mut self, candidates: &[String], text: &str) {
        let add_all = |list: &[&String], f: &mut Found| {
            for c in list {
                if f.values.len() >= MAX_SUGGESTIONS {
                    f.cut = true;
                    return false;
                }
                f.values.push((*c).clone());
            }
            true
        };
        if text.is_empty() {
            add_all(&candidates.iter().collect::<Vec<_>>(), self);
            return;
        }
        let low = text.to_lowercase();
        let least = text.encode_utf16().count() as i32;
        let (mut begin, mut contain, mut loose) = (vec![], vec![], vec![]);
        for c in candidates {
            let l = c.to_lowercase();
            if l.starts_with(&low) {
                begin.push(c);
            } else if l.contains(&low) {
                contain.push(c);
            } else if fuzzy(c, text) >= least {
                loose.push(c);
            }
        }
        let short_first = |a: &&String, b: &&String| {
            a.encode_utf16()
                .count()
                .cmp(&b.encode_utf16().count())
                .then_with(|| a.encode_utf16().cmp(b.encode_utf16()))
        };
        begin.sort_by(short_first);
        contain.sort_by(short_first);
        loose.sort_by_key(|c| std::cmp::Reverse(fuzzy(c, text)));
        let _ = add_all(&begin, self) && add_all(&contain, self) && add_all(&loose, self);
    }

    /// The candidates that begin with `text`, any case.
    fn starting(&mut self, candidates: impl IntoIterator<Item = String>, text: &str) {
        let low = text.to_lowercase();
        for c in candidates {
            if c.to_lowercase().starts_with(&low) {
                self.add(c);
            }
        }
    }
}

/// The answer to a client asking for the values of a type while the player
/// types (`ArgValuesRequest`): the values and whether that is all of them.
/// `None` for an id that is no type. `at` is where the player stands.
pub fn suggest(
    type_id: &str,
    text: &str,
    env: &dyn Env,
    at: Option<[f64; 3]>,
) -> Option<(Vec<String>, bool)> {
    let kind = Kind::of_id(type_id)?;
    let mut f = Found::default();
    let tilde = text.is_empty() || text.starts_with('~');
    match kind {
        Kind::Integer
        | Kind::Double
        | Kind::Float
        | Kind::Text
        | Kind::PlayerUuid
        | Kind::Rotation => {}
        Kind::Boolean => {
            let order = if "false".starts_with(&text.to_lowercase()) {
                ["false", "true"]
            } else {
                ["true", "false"]
            };
            for v in order {
                f.add(v.to_owned());
            }
        }
        Kind::Coord => {
            if tilde {
                f.add("~".to_owned());
            }
        }
        Kind::BlockPos | Kind::Position => {
            if tilde {
                f.add("~ ~ ~".to_owned());
            }
            if let Some([x, y, z]) = at {
                f.add(if kind == Kind::BlockPos {
                    format!(
                        "{} {} {}",
                        x.floor() as i32,
                        y.floor() as i32,
                        z.floor() as i32
                    )
                } else {
                    format!("{x:.2} {y:.2} {z:.2}")
                });
            }
        }
        Kind::Block => f.filtered(&env.block_keys(), text),
        Kind::Item => f.filtered(&env.item_keys(), text),
        Kind::Quality => f.filtered(&env.quality_keys(), text),
        Kind::Player | Kind::Connected => f.starting(env.players(), text),
        Kind::GameMode => f.starting(GAME_MODES.map(String::from), text),
        Kind::World => f.starting(["default".to_owned()], text),
    }
    Some((f.values, !f.cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct W;
    impl Env for W {
        fn players(&self) -> Vec<String> {
            vec!["Prober3".into(), "Ana".into()]
        }
        fn block_key(&self, n: &str) -> Option<String> {
            ["Rock_Stone", "Empty"]
                .iter()
                .find(|k| k.eq_ignore_ascii_case(n))
                .map(|s| s.to_string())
        }
        fn item_key(&self, n: &str) -> Option<String> {
            self.block_key(n)
        }
        fn stat_key(&self, n: &str) -> Option<String> {
            ["Health", "Mana"]
                .iter()
                .find(|k| k.eq_ignore_ascii_case(n))
                .map(|s| s.to_string())
        }
        fn block_keys(&self) -> Vec<String> {
            vec!["Rock_Stone".into(), "Empty".into()]
        }
        fn item_keys(&self) -> Vec<String> {
            self.block_keys()
        }
        fn quality_key(&self, n: &str) -> Option<String> {
            Some(n.to_owned())
        }
        fn quality_keys(&self) -> Vec<String> {
            vec![]
        }
        fn stat_keys(&self) -> Vec<String> {
            vec!["Health".into(), "Mana".into()]
        }
    }

    #[test]
    fn metadata_travels_as_hex() {
        let run = |l: &str| match handle(l, &W) {
            Outcome::Run(r) => r,
            _ => panic!("not run"),
        };
        assert_eq!(
            run(r#"give Rock_Stone --metadata="{\"a\": 1}" --quality=Epic"#),
            "give @s Rock_Stone --metadata=7b2261223a20317d --quality=Epic"
        );
    }

    fn words(s: &str) -> Vec<String> {
        tokenize(s).ok().unwrap()
    }

    fn keys(o: Outcome) -> Vec<String> {
        match o {
            Outcome::Replies(v) => v
                .into_iter()
                .map(|m| m.into_inner().message_id.unwrap_or_default())
                .collect(),
            Outcome::Run(l) => vec![format!("run {l}")],
            Outcome::Page(_) => vec!["page".into()],
            Outcome::Unavailable => vec!["unavailable".into()],
            Outcome::Other => vec!["other".into()],
        }
    }

    #[test]
    fn splits_words_like_the_official_server() {
        assert_eq!(words("give  a   b"), ["give", "a", "b"]);
        assert_eq!(words("give \"a b\" c"), ["give", "\"a b\"", "c"]);
        assert_eq!(words("give a,b"), ["give", "a", ",", "b"]);
        assert_eq!(words("give [a b]"), ["give", "[", "a", "b", "]"]);
        assert!(tokenize("give \"a").is_err());
        assert!(tokenize("give a\\").is_err());
        assert!(tokenize("give a]").is_err());
    }

    #[test]
    fn unknown_and_other_commands() {
        assert_eq!(
            keys(handle("nothing a b", &W)),
            ["server.modules.command.notFound"]
        );
        assert_eq!(
            keys(handle("list", &W)),
            ["server.modules.command.notFound"]
        );
        assert_eq!(keys(handle("pos", &W)), ["other"]);
    }

    #[test]
    fn counts_and_types() {
        assert_eq!(
            keys(handle("block set 1 2", &W)),
            ["server.commands.parsing.error.wrongNumberRequiredParameters"]
        );
        assert_eq!(
            keys(handle("block set a b c Rock_Stone", &W)),
            ["server.commands.parsing.argtype.integerCoordinate.fail"]
        );
        assert_eq!(
            keys(handle("block set 1 2 3 Nope", &W)),
            [
                "server.commands.notfound",
                "server.general.failed.didYouMean"
            ]
        );
        assert_eq!(
            keys(handle("block set ~ 2 3 rock_stone --world=default", &W)),
            ["run block set ~ 2 3 Rock_Stone"]
        );
        assert_eq!(keys(handle("gm c", &W)), ["run gamemode c"]);
        assert_eq!(
            keys(handle("gamemode foo", &W)),
            ["server.commands.parsing.argtype.gamemode.invalid"]
        );
        assert_eq!(
            keys(handle("give prob Rock_Stone --quantity=2", &W)),
            ["run give Prober3 Rock_Stone --quantity=2"]
        );
        assert_eq!(
            keys(handle("give Rock_Stone --all", &W)),
            ["server.commands.parsing.error.couldNotFindOptionalArgName"]
        );
        assert_eq!(
            keys(handle("player stats get health", &W)),
            ["run player stats get Health"]
        );
        assert_eq!(
            keys(handle("player stats get Foo", &W)),
            [
                "server.commands.entityStats.entityStatNotFound",
                "server.general.failed.didYouMean"
            ]
        );
    }

    #[test]
    fn groups_print_usage_or_suggest() {
        assert_eq!(keys(handle("block", &W)), ["server.commands.help.usage"]);
        let sug = |l: &str| match handle(l, &W) {
            Outcome::Replies(v) => {
                let m = v[0].clone().into_inner();
                match &m
                    .params
                    .unwrap()
                    .iter()
                    .find(|p| p.0 == "suggestions")
                    .unwrap()
                    .1
                {
                    proto::ParamValue::StringParamValue(s) => s.value.clone().unwrap(),
                    _ => panic!(),
                }
            }
            _ => panic!(),
        };
        assert_eq!(
            sug("block foo"),
            "\n/block inspectfiller\n/block getstate\n/block set\n/block setstate\n/block get"
        );
        assert_eq!(
            sug("block stone"),
            "\n/block getstate\n/block inspectrotation\n/block set\n/block inspectfiller\n/block setstate"
        );
    }

    #[test]
    fn who_and_help() {
        assert_eq!(keys(handle("help", &W)), ["page"]);
        assert_eq!(keys(handle("help give", &W)), ["page"]);
        assert_eq!(keys(handle("?", &W)), ["page"]);
        assert_eq!(
            keys(handle("help a b", &W)),
            ["server.commands.parsing.error.wrongNumberRequiredParameters"]
        );
        assert!(keys(handle("who", &W)).len() == 1);
    }
    /// A player of the given group, as `permissions` would judge them.
    fn can_of(group: &'static str) -> impl Fn(&str) -> bool {
        use crate::permissions::Permissions;
        let virt = virtual_groups();
        let mut p = Permissions::default();
        let id = uuid::Uuid::from_u128(7);
        if group != crate::permissions::ADVENTURER {
            p.add_to_group(id, group);
        }
        move |n| p.has(id, n, &virt)
    }

    #[test]
    fn commands_need_their_group() {
        use crate::permissions::{ADMIN, ADVENTURER, BUILDER, WORLD_EDITOR};
        let denied = ["server.commands.parsing.error.noPermissionForCommand"];
        let adv = can_of(ADVENTURER);
        assert_eq!(keys(handle_as("who", &W, &adv)).len(), 1);
        assert_eq!(keys(handle_as("help", &W, &adv)), ["page"]);
        assert_eq!(keys(handle_as("block", &W, &adv)), denied);
        assert_eq!(keys(handle_as("gm c", &W, &adv)), denied);
        assert_eq!(keys(handle_as("give Rock_Stone", &W, &adv)), denied);
        assert_eq!(keys(handle_as("kick Ana", &W, &adv)), denied);
        // The permission check comes before the word count.
        assert_eq!(keys(handle_as("block set 1", &W, &adv)), denied);
        // `/op self` is open to everyone, `/op add` is not.
        assert_eq!(keys(handle_as("op self", &W, &adv)), ["run op self"]);
        assert_eq!(keys(handle_as("op add Ana", &W, &adv)), denied);

        let builder = can_of(BUILDER);
        assert_eq!(keys(handle_as("gm c", &W, &builder)), ["run gamemode c"]);
        assert_eq!(
            keys(handle_as("block set 1 2 3 Rock_Stone", &W, &builder)).len(),
            1
        );
        assert_ne!(
            keys(handle_as("block set 1 2 3 Rock_Stone", &W, &builder)),
            denied
        );
        // The group of `block` is above the builder's.
        assert_eq!(
            keys(handle_as("block setticking 1 2 3", &W, &builder)),
            denied
        );
        assert_eq!(keys(handle_as("give Ana Rock_Stone", &W, &builder)), denied);
        // A variant is in no group, even for the group it names: only `*`.
        assert_eq!(
            keys(handle_as("give Ana Rock_Stone", &W, &can_of(WORLD_EDITOR))),
            denied
        );
        assert_eq!(
            keys(handle_as("give Rock_Stone", &W, &builder)),
            ["run give @s Rock_Stone"]
        );

        let editor = can_of(WORLD_EDITOR);
        assert_ne!(
            keys(handle_as("block setticking 1 2 3", &W, &editor)),
            denied
        );
        assert_eq!(keys(handle_as("player reset", &W, &editor)), denied);
        assert_eq!(keys(handle_as("kick Ana", &W, &editor)), denied);

        let admin = can_of(ADMIN);
        assert_eq!(keys(handle_as("kick Ana", &W, &admin)), ["run kick Ana"]);
        assert_eq!(
            keys(handle_as("op add Ana", &W, &admin)),
            ["run op add Ana"]
        );
        assert_eq!(
            keys(handle_as("maxplayers", &W, &admin)),
            ["run maxplayers"]
        );
        assert_eq!(
            keys(handle_as("stop --crash", &W, &admin)),
            ["run stop --crash"]
        );
    }

    #[test]
    fn teleport_spawn_warp_and_recipe_groups() {
        use crate::permissions::{ADMIN, ADVENTURER, BUILDER, WORLD_EDITOR};
        let v = virtual_groups();
        let has = |g: &str, n: &str| v.get(g).is_some_and(|s| s.contains(n));
        assert!(has(WORLD_EDITOR, "hytale.teleport.command.tp"));
        assert!(has(WORLD_EDITOR, "hytale.command.teleport.home"));
        assert!(has(ADMIN, "hytale.command.teleport.all"));
        assert!(has(BUILDER, "hytale.command.spawn.self"));
        assert!(
            has(WORLD_EDITOR, "hytale.command.spawn.set")
                || has(WORLD_EDITOR, "hytale.command.spawn.self.set")
        );
        assert!(has(BUILDER, "hytale.command.warp.go"));
        assert!(has(BUILDER, "hytale.command.warp.list"));
        // warp itself, remove, reload and set are in no group.
        assert!(v.values().all(|s| !s.contains("hytale.command.warp.set")));
        assert!(
            v.values()
                .all(|s| !s.contains("hytale.teleport.command.warp"))
        );
        assert!(has(WORLD_EDITOR, "hytale.command.recipe"));
        assert!(has(BUILDER, "hytale.command.recipe.learn"));
        assert!(has(ADVENTURER, "hytale.command.recipe.list"));
    }

    fn entry<'a>(l: &'a proto::CommandTreeSync, name: &str) -> &'a proto::CommandTreeEntry {
        l.commands
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.name.as_deref() == Some(name))
            .unwrap()
    }

    #[test]
    fn the_command_list_holds_what_may_be_run() {
        let all = command_list(&W, &|_| true);
        let names: Vec<_> = all
            .commands
            .as_ref()
            .unwrap()
            .iter()
            .map(|c| c.name.clone().unwrap())
            .collect();
        // The official table's order, from its last slot down.
        assert_eq!(names[..3], ["warp", "help", "fluid"]);
        // A group with no arguments is no form of its own; forms sorted by
        // their number of arguments.
        let tp = entry(&all, "tp");
        let pats: Vec<_> = tp
            .variants
            .as_ref()
            .unwrap()
            .iter()
            .map(|v| v.pattern.clone().unwrap())
            .collect();
        assert_eq!(
            pats,
            [
                "<targetPlayer>",
                "<player> <targetPlayer>",
                "<x> <y> <z>",
                "<player> <x> <y> <z>"
            ]
        );
        assert_eq!(tp.usage_text.as_deref(), Some("/tp <player> <x> <y> <z>"));
        let over = tp.variants.as_ref().unwrap()[3]
            .suggestion_overrides
            .as_ref()
            .unwrap();
        assert_eq!((over[0].arg_start, over[0].arg_count), (1, 3));
        // A command without arguments among its forms is named by itself.
        let kill = entry(&all, "kill");
        assert_eq!(
            kill.variants.as_ref().unwrap()[0].pattern.as_deref(),
            Some("kill")
        );
        // Option names lower-cased, hints with the declared name; flags bare.
        let spawn = entry(&all, "spawn");
        let o = &spawn.optional_args.as_ref().unwrap()[0];
        assert_eq!(
            (o.name.as_deref(), o.hint.as_deref()),
            (Some("--spawnindex"), Some("=<spawnIndex>"))
        );
        let stop = entry(&all, "stop");
        let o = &stop.optional_args.as_ref().unwrap()[0];
        assert_eq!(
            (o.hint.as_deref(), o.arg_type_id.as_ref()),
            (Some(""), None)
        );
        // Sub-command hints; what Aerie cannot run is left out.
        let block = entry(&all, "block");
        assert_eq!(
            block.subcommand_hints.as_ref().unwrap(),
            &["<x y z> <block>".to_string(), "<x y z>".into()]
        );
        let recipe = entry(&all, "recipe");
        assert_eq!(recipe.subcommand_hints.as_ref().unwrap()[0], " ...");
        // The coordinate types share one id, each keeps its own name.
        let x = &tp.variants.as_ref().unwrap()[2]
            .required_args
            .as_ref()
            .unwrap()[0];
        assert_eq!(x.arg_type_id.as_deref(), Some(Kind::Coord.id()));
        assert_eq!(
            entry(&all, "gamemode").required_args.as_ref().unwrap()[0].value_count,
            4
        );

        let adv = can_of(ADVENTURER);
        let few = command_list(&W, &adv);
        let names: Vec<_> = few
            .commands
            .as_ref()
            .unwrap()
            .iter()
            .map(|c| c.name.clone().unwrap())
            .collect();
        assert!(names.contains(&"who".to_string()) && names.contains(&"op".to_string()));
        assert!(!names.contains(&"block".to_string()));
        // `/op self` is open to everyone, `/op add` is not.
        let op = entry(&few, "op");
        let subs: Vec<_> = op
            .subcommands
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.name.clone().unwrap())
            .collect();
        assert_eq!(subs, ["self"]);
    }

    #[test]
    fn suggestions_answer_like_the_official_server() {
        let ask = |k: Kind, t: &str| suggest(k.id(), t, &W, Some([1.5, 64.0, -2.25])).unwrap();
        assert!(suggest("nope", "", &W, None).is_none());
        assert_eq!(
            ask(Kind::GameMode, "").0,
            ["c", "a", "creative", "adventure"]
        );
        assert_eq!(ask(Kind::GameMode, "C").0, ["c", "creative"]);
        assert_eq!(ask(Kind::Boolean, "t").0, ["true", "false"]);
        assert_eq!(ask(Kind::Boolean, "").0, ["false", "true"]);
        assert_eq!(ask(Kind::Coord, "3").0, Vec::<String>::new());
        assert_eq!(ask(Kind::BlockPos, "").0, ["~ ~ ~", "1 64 -3"]);
        assert_eq!(ask(Kind::Position, "5").0, ["1.50 64.00 -2.25"]);
        assert_eq!(ask(Kind::Player, "pro").0, ["Prober3"]);
        assert_eq!(ask(Kind::World, "D").0, ["default"]);
        assert_eq!(ask(Kind::Integer, ""), (vec![], true));
        // Beginning, then containing, then loose matches.
        assert_eq!(ask(Kind::Block, "st").0, ["Rock_Stone"]);
        assert_eq!(ask(Kind::Block, "rk").0, ["Rock_Stone"]);
        let mut f = Found::default();
        let many: Vec<String> = (0..200).map(|i| format!("K{i}")).collect();
        f.filtered(&many, "k1");
        assert_eq!(&f.values[..3], ["K1", "K10", "K11"]);
        let mut f = Found::default();
        f.filtered(&many, "");
        assert_eq!((f.values.len(), f.cut), (150, true));
    }

    #[test]
    fn usage_lists_only_what_may_be_used() {
        let adv = can_of(crate::permissions::ADVENTURER);
        let text = |o: Outcome| match o {
            Outcome::Replies(v) => v
                .into_iter()
                .map(|m| format!("{:?}", m.into_inner()))
                .collect::<String>(),
            _ => String::new(),
        };
        let seen = text(handle_as("op", &W, &adv));
        assert!(seen.contains("self") && !seen.contains("remove"));
        let all = text(handle_as("op", &W, &|_| true));
        assert!(all.contains("remove"));
    }

    #[test]
    fn every_command_is_in_the_group_its_definition_names() {
        let v = virtual_groups();
        let has = |g: &str, n: &str| v.get(g).is_some_and(|s| s.contains(n));
        assert!(has(
            crate::permissions::ADVENTURER,
            "hytale.system.command.who"
        ));
        assert!(has(
            crate::permissions::BUILDER,
            "hytale.universe.command.block.set"
        ));
        assert!(has(
            crate::permissions::WORLD_EDITOR,
            "hytale.universe.command.block"
        ));
        assert!(!has(
            crate::permissions::WORLD_EDITOR,
            "hytale.command.gamemode.other"
        ));
        // Only the parent's own group is inherited, not the grandparent's.
        assert!(
            !v.values()
                .any(|s| s.contains("hytale.system.command.player.camera.reset"))
        );
        assert!(has(
            crate::permissions::BUILDER,
            "hytale.command.player.effect.apply.self"
        ));
        assert!(has(
            crate::permissions::ADMIN,
            "hytale.system.command.player.reset"
        ));
        // Management commands are in no group, and `/op self` needs nothing.
        assert!(
            v.values()
                .all(|s| !s.contains("hytale.system.command.kick"))
        );
        assert!(
            v.values()
                .all(|s| !s.contains("hytale.system.command.op.self"))
        );
    }
}
