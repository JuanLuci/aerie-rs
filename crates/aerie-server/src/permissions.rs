//! Who may run which command (spec 25, "Permissions").
//!
//! A player has permission nodes of their own and belongs to groups; a group
//! has nodes and a parent. `permissions.json` keeps the same layout as the
//! official server's file, so a file from that server can be reused. The
//! built-in groups form a chain, each one inheriting the nodes of the one
//! before it: `hytale:None`, `Adventurer`, `Builder`, `WorldEditor`,
//! `ServerEditor`, `Admin` (which holds `*`). A command is put into the group
//! its definition names (the "virtual groups", built from the command tree
//! by `commands`), so a group's nodes are what its file says plus the
//! commands it was given.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};
use tracing::warn;
use uuid::Uuid;

pub const NONE: &str = "hytale:None";
pub const ADVENTURER: &str = "hytale:Adventurer";
pub const BUILDER: &str = "hytale:Builder";
pub const WORLD_EDITOR: &str = "hytale:WorldEditor";
pub const SERVER_EDITOR: &str = "hytale:ServerEditor";
pub const ADMIN: &str = "hytale:Admin";

/// How far a chain of parents is followed before it is given up as a loop.
const MAX_DEPTH: usize = 32;

/// The nodes each group gets from the commands: group name to nodes.
pub type Virtual = HashMap<String, HashSet<String>>;

#[derive(Debug, Clone, PartialEq)]
struct Group {
    parent: Option<String>,
    perms: HashSet<String>,
}

/// The built-in groups: name, parent, nodes.
fn builtin() -> Vec<(&'static str, Option<&'static str>, &'static [&'static str])> {
    vec![
        (NONE, None, &[]),
        (ADVENTURER, Some(NONE), &[]),
        (BUILDER, Some(ADVENTURER), &[]),
        (WORLD_EDITOR, Some(BUILDER), &[]),
        (SERVER_EDITOR, Some(WORLD_EDITOR), &[]),
        (ADMIN, Some(SERVER_EDITOR), &["*"]),
    ]
}

/// Older group names, read as the group they became (any case).
fn legacy(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "op" => ADMIN,
        "adventure" | "adventurer" | "default" => ADVENTURER,
        "creative" => WORLD_EDITOR,
        _ => return name.to_owned(),
    }
    .to_owned()
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// A group name: a letter or digit, then letters, digits, `_`, `:` or `-`.
pub fn valid_group(name: &str) -> bool {
    let mut it = name.chars();
    it.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && it.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'))
}

/// A node: an optional `-`, then dot-separated parts made of word
/// characters and `-`, where every part after the first may also hold `*`.
pub fn valid_node(node: &str) -> bool {
    let body = node.strip_prefix('-').unwrap_or(node);
    let mut parts = body.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let mut c = first.chars();
    let first_ok = c.next().is_some_and(word) && c.all(|c| word(c) || c == '-');
    first_ok
        && parts.all(|p| {
            let mut c = p.chars();
            c.next().is_some_and(|c| word(c) || c == '*')
                && c.all(|c| word(c) || c == '*' || c == '-')
        })
}

/// What a set of nodes says about `node`: `Some(false)` when it denies it,
/// `Some(true)` when it allows it, `None` when it says nothing. A deny wins
/// over an allow at the same level; the exact node comes before wildcards,
/// and the longest deny wildcard before `*`.
fn decide(nodes: &HashSet<String>, node: &str) -> Option<bool> {
    if nodes.is_empty() {
        return None;
    }
    if nodes.contains("-*") || nodes.contains(&format!("-{node}")) {
        return Some(false);
    }
    if nodes.contains(node) {
        return Some(true);
    }
    let parts: Vec<&str> = node.split('.').collect();
    let wildcard = |i: usize| format!("{}.*", parts[..=i].join("."));
    for i in (0..parts.len()).rev() {
        if nodes.contains(&format!("-{}", wildcard(i))) {
            return Some(false);
        }
    }
    if nodes.contains("*") {
        return Some(true);
    }
    for i in 0..parts.len() {
        if nodes.contains(&wildcard(i)) {
            return Some(true);
        }
    }
    None
}

/// The permission state, as `permissions.json` holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Permissions {
    users: HashMap<Uuid, HashSet<String>>,
    groups: HashMap<String, Group>,
    /// A player with no entry here is in the default group only.
    user_groups: HashMap<Uuid, BTreeSet<String>>,
}

impl Default for Permissions {
    fn default() -> Self {
        let mut p = Permissions {
            users: HashMap::new(),
            groups: HashMap::new(),
            user_groups: HashMap::new(),
        };
        p.add_builtins();
        p
    }
}

impl Permissions {
    /// Puts the built-in groups in: their parent is fixed and their nodes
    /// are those of the file plus their own.
    fn add_builtins(&mut self) {
        for (name, parent, perms) in builtin() {
            let g = self.groups.entry(name.to_owned()).or_insert(Group {
                parent: None,
                perms: HashSet::new(),
            });
            g.parent = parent.map(str::to_owned);
            g.perms.extend(perms.iter().map(|s| s.to_string()));
        }
    }

    /// Reads a file's text. A bad node or group name is skipped with a
    /// warning; text that is not a JSON object is an error.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let Some(root) = root.as_object() else {
            return Err("not a JSON object".into());
        };
        let mut p = Permissions {
            users: HashMap::new(),
            groups: HashMap::new(),
            user_groups: HashMap::new(),
        };
        let strings = |v: &Value| -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let nodes = |v: &Value, whose: &str| -> HashSet<String> {
            strings(v)
                .into_iter()
                .filter(|n| {
                    let ok = valid_node(n);
                    if !ok {
                        warn!("permissions: skipping invalid node '{n}' for {whose}");
                    }
                    ok
                })
                .collect()
        };
        if let Some(users) = root.get("users").and_then(Value::as_object) {
            for (key, user) in users {
                let Ok(uuid) = key.parse::<Uuid>() else {
                    warn!("permissions: skipping user '{key}': not a UUID");
                    continue;
                };
                if let Some(v) = user.get("permissions") {
                    p.users.insert(uuid, nodes(v, key));
                }
                if let Some(v) = user.get("groups") {
                    let set = strings(v)
                        .iter()
                        .map(|g| legacy(g))
                        .filter(|g| {
                            let ok = valid_group(g);
                            if !ok {
                                warn!("permissions: skipping invalid group '{g}' for user {key}");
                            }
                            ok
                        })
                        .collect();
                    p.user_groups.insert(uuid, set);
                }
            }
        }
        if let Some(groups) = root.get("groups").and_then(Value::as_object) {
            for (key, value) in groups {
                let name = legacy(key);
                if !valid_group(&name) {
                    warn!("permissions: skipping invalid group '{key}'");
                    continue;
                }
                let (parent, perms) = if value.is_array() {
                    (None, nodes(value, &name))
                } else if let Some(o) = value.as_object() {
                    let parent = o
                        .get("parent")
                        .and_then(Value::as_str)
                        .map(legacy)
                        .filter(|p| {
                            let ok = valid_group(p);
                            if !ok {
                                warn!("permissions: skipping invalid parent '{p}' of '{name}'");
                            }
                            ok
                        });
                    let perms = o
                        .get("permissions")
                        .map(|v| nodes(v, &name))
                        .unwrap_or_default();
                    (parent, perms)
                } else {
                    continue;
                };
                p.groups.insert(name, Group { parent, perms });
            }
        }
        p.add_builtins();
        Ok(p)
    }

    /// The file's text: only what differs from the built-in groups.
    pub fn to_json(&self) -> String {
        let sorted = |s: &HashSet<String>| -> Vec<Value> {
            let mut v: Vec<&String> = s.iter().collect();
            v.sort();
            v.into_iter().map(|s| json!(s)).collect()
        };
        let mut root = Map::new();
        let mut users = Map::new();
        let mut ids: Vec<&Uuid> = self.users.keys().chain(self.user_groups.keys()).collect();
        ids.sort();
        ids.dedup();
        for id in ids {
            let mut u = Map::new();
            if let Some(p) = self.users.get(id) {
                u.insert("permissions".into(), Value::Array(sorted(p)));
            }
            if let Some(g) = self.user_groups.get(id) {
                u.insert("groups".into(), json!(g));
            }
            users.insert(id.to_string(), Value::Object(u));
        }
        if !users.is_empty() {
            root.insert("users".into(), Value::Object(users));
        }
        let mut groups = Map::new();
        let mut names: Vec<&String> = self.groups.keys().collect();
        names.sort();
        for name in names {
            let g = &self.groups[name];
            let plain = builtin().into_iter().any(|(n, parent, perms)| {
                n == name
                    && parent.map(str::to_owned) == g.parent
                    && g.perms == perms.iter().map(|s| s.to_string()).collect()
            });
            if plain {
                continue;
            }
            let mut o = Map::new();
            if let Some(p) = &g.parent {
                o.insert("parent".into(), json!(p));
            }
            o.insert("permissions".into(), Value::Array(sorted(&g.perms)));
            groups.insert(name.clone(), Value::Object(o));
        }
        if !groups.is_empty() {
            root.insert("groups".into(), Value::Object(groups));
        }
        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
    }

    /// The groups a player is in.
    pub fn groups_of(&self, uuid: Uuid) -> Vec<String> {
        match self.user_groups.get(&uuid) {
            Some(g) => g.iter().cloned().collect(),
            None => vec![ADVENTURER.to_owned()],
        }
    }

    /// Adds a player to a group. A player who was in the default group only
    /// ends up in the new group alone. False when nothing changed.
    pub fn add_to_group(&mut self, uuid: Uuid, group: &str) -> bool {
        self.user_groups
            .entry(uuid)
            .or_default()
            .insert(group.to_owned())
    }

    /// Takes a player out of a group; a player left in none is in the
    /// default group again. False when nothing changed.
    pub fn remove_from_group(&mut self, uuid: Uuid, group: &str) -> bool {
        let Some(set) = self.user_groups.get_mut(&uuid) else {
            return false;
        };
        let changed = set.remove(group);
        if set.is_empty() {
            self.user_groups.remove(&uuid);
        }
        changed
    }

    /// Whether the player may use `node`: their own nodes first, then each
    /// group's nodes, the nodes the commands gave that group, and the same
    /// for its parents. Without an answer the player may not.
    pub fn has(&self, uuid: Uuid, node: &str, virt: &Virtual) -> bool {
        if let Some(r) = self.users.get(&uuid).and_then(|n| decide(n, node)) {
            return r;
        }
        for group in self.groups_of(uuid) {
            let own = |g: &str| {
                self.groups
                    .get(g)
                    .and_then(|g| decide(&g.perms, node))
                    .or_else(|| virt.get(g).and_then(|v| decide(v, node)))
            };
            if let Some(r) = own(&group) {
                return r;
            }
            let mut cur = self.groups.get(&group).and_then(|g| g.parent.clone());
            for _ in 0..MAX_DEPTH {
                let Some(c) = cur else { break };
                if let Some(r) = own(&c) {
                    return r;
                }
                cur = self.groups.get(&c).and_then(|g| g.parent.clone());
            }
        }
        false
    }
}

/// The permissions a running server uses, saved to its file when a group
/// changes. `Access::open()` has no limits (tests, tools).
pub struct Access {
    state: Mutex<Option<(Permissions, Option<PathBuf>)>>,
    virt: Virtual,
}

impl Access {
    /// Everyone may do everything.
    pub fn open() -> Self {
        Access {
            state: Mutex::new(None),
            virt: Virtual::new(),
        }
    }

    /// Limits kept in memory only (tests).
    #[cfg(test)]
    pub fn in_memory(virt: Virtual) -> Self {
        Access {
            state: Mutex::new(Some((Permissions::default(), None))),
            virt,
        }
    }

    /// Reads `path`, creating it (an empty object) when it is missing, as
    /// the official server does. A file that cannot be read stops the start.
    pub fn load(path: &Path, virt: Virtual) -> Result<Self, String> {
        let p = match std::fs::read_to_string(path) {
            Ok(t) => Permissions::parse(&t).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(path, "{}").map_err(|e| format!("{}: {e}", path.display()))?;
                Permissions::default()
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Access {
            state: Mutex::new(Some((p, Some(path.to_owned())))),
            virt,
        })
    }

    /// Whether `uuid` may use `node`.
    pub fn can(&self, uuid: Uuid, node: &str) -> bool {
        match &*self.state.lock().unwrap() {
            None => true,
            Some((p, _)) => p.has(uuid, node, &self.virt),
        }
    }

    pub fn groups_of(&self, uuid: Uuid) -> Vec<String> {
        match &*self.state.lock().unwrap() {
            None => vec![ADMIN.to_owned()],
            Some((p, _)) => p.groups_of(uuid),
        }
    }

    /// Changes a player's groups and saves the file. `add` puts them in
    /// `group`, otherwise takes them out. False when nothing changed.
    pub fn set_group(&self, uuid: Uuid, group: &str, add: bool) -> bool {
        let mut g = self.state.lock().unwrap();
        let Some((p, path)) = g.as_mut() else {
            return false;
        };
        let changed = if add {
            p.add_to_group(uuid, group)
        } else {
            p.remove_from_group(uuid, group)
        };
        if changed {
            if let Some(path) = path {
                if let Err(e) = std::fs::write(&path, p.to_json()) {
                    warn!("permissions: cannot save {}: {e}", path.display());
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn virt() -> Virtual {
        let mut v = Virtual::new();
        v.entry(ADVENTURER.into())
            .or_default()
            .insert("cmd.who".into());
        v.entry(BUILDER.into())
            .or_default()
            .insert("cmd.give".into());
        v.entry(WORLD_EDITOR.into())
            .or_default()
            .insert("cmd.block".into());
        v
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn names_and_nodes_are_checked() {
        assert!(valid_group("hytale:Admin") && valid_group("a-b_c"));
        assert!(!valid_group(":a") && !valid_group("") && !valid_group("a b"));
        assert!(valid_node("hytale.command.give.self") && valid_node("-hytale.*"));
        assert!(!valid_node("*"));
        assert!(!valid_node("a..b") && !valid_node("a b") && !valid_node(".a"));
        assert!(valid_node("a.*.b") && !valid_node("a*"));
    }

    #[test]
    fn a_new_player_is_an_adventurer() {
        let p = Permissions::default();
        assert!(p.has(id(1), "cmd.who", &virt()));
        assert!(!p.has(id(1), "cmd.give", &virt()));
        assert!(!p.has(id(1), "cmd.block", &virt()));
    }

    #[test]
    fn groups_inherit_the_ones_below() {
        let mut p = Permissions::default();
        p.users.clear();
        p.user_groups
            .insert(id(2), BTreeSet::from([WORLD_EDITOR.to_owned()]));
        assert!(p.has(id(2), "cmd.who", &virt()));
        assert!(p.has(id(2), "cmd.give", &virt()));
        assert!(p.has(id(2), "cmd.block", &virt()));
        assert!(!p.has(id(2), "cmd.kick", &virt()));
    }

    #[test]
    fn admin_holds_everything() {
        let mut p = Permissions::default();
        assert!(p.add_to_group(id(3), ADMIN));
        assert!(p.has(id(3), "anything.at.all", &virt()));
        // The player is in the new group alone: not an adventurer any more,
        // but the chain gives the same commands.
        assert_eq!(p.groups_of(id(3)), vec![ADMIN.to_owned()]);
        assert!(p.remove_from_group(id(3), ADMIN));
        assert_eq!(p.groups_of(id(3)), vec![ADVENTURER.to_owned()]);
        assert!(!p.has(id(3), "cmd.kick", &virt()));
    }

    #[test]
    fn deny_wins_and_wildcards_work() {
        let text = r#"{"groups":{"hytale:Adventurer":["hytale.*","-hytale.command.kick"]},
            "users":{"00000000-0000-0000-0000-000000000004":{"permissions":["-hytale.command.give"]}}}"#;
        let p = Permissions::parse(text).unwrap();
        let v = Virtual::new();
        assert!(p.has(id(9), "hytale.command.block", &v));
        assert!(!p.has(id(9), "hytale.command.kick", &v));
        assert!(!p.has(id(4), "hytale.command.give", &v));
        assert!(p.has(id(4), "hytale.command.block", &v));
        assert!(!p.has(id(9), "other.node", &v));
    }

    #[test]
    fn legacy_names_and_bad_entries() {
        let text = r#"{"groups":{"op":["*"],"bad name":["x"]},
            "users":{"00000000-0000-0000-0000-000000000005":{"groups":["OP","creative"]}}}"#;
        let p = Permissions::parse(text).unwrap();
        let g = p.groups_of(id(5));
        assert!(g.contains(&ADMIN.to_owned()) && g.contains(&WORLD_EDITOR.to_owned()));
        assert!(!p.groups.contains_key("bad name"));
        assert!(Permissions::parse("[]").is_err());
        assert!(Permissions::parse("nope").is_err());
    }

    #[test]
    fn the_file_keeps_only_what_differs() {
        let mut p = Permissions::default();
        assert_eq!(p.to_json(), "{}");
        p.add_to_group(id(6), ADMIN);
        let again = Permissions::parse(&p.to_json()).unwrap();
        assert_eq!(again, p);
        assert!(p.to_json().contains("hytale:Admin"));
    }

    #[test]
    fn open_access_allows_everything() {
        let a = Access::open();
        assert!(a.can(id(1), "x.y"));
    }
}
