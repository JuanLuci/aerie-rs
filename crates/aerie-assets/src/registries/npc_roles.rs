//! What the server needs to make a creature from an NPC role (spec 37).
//!
//! The role files (`Server/NPC/Roles`) are templates: a *variant* names a
//! parent role (`Reference`), gives values to the parent's parameters
//! (`Modify`, each an expression over the variant's own `Parameters`) and
//! the parent reads them (`{"Compute": "Name"}`). This module follows that
//! chain and keeps what clients can see of the creature: its model, health,
//! held items, armor, the interface components it shows and how long it is
//! "new" after it is made. The behaviour (instructions, motion) is not read.
//!
//! Text lines for the start-up cache:
//! - `X use <index>`: the root interaction a creature is used with;
//! - `R key <json>`: a role that can be spawned: `model`, `health`, `lock`
//!   (seconds), `hotbar`, `offhand`, `armor`, `offhand_slot`, `ui` (the
//!   interface components shown, by index), `invulnerable`, `death` and
//!   `names` (the display names it may pick from);
//! - `M key <json>`: a model asset's own numbers at unit scale: `min`, `max`
//!   (scale range), `box` and `details` (hit boxes as written, in double
//!   precision), `sets` (random attachment sets, per set: id, weight, model,
//!   texture, gradient set, gradient id).
//!
//! The models themselves (`models`) are packed as `u32 len, key, u32 len,
//! packet` repeated.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

use super::{entity_configs, models, root_interactions};
use crate::Result;
use crate::ctx::Ctx;
use crate::store::Values;
use crate::values::Get;

pub const ROLES: &str = "NPC/Roles";

/// A value in a role's parameter scope.
#[derive(Clone, Debug, PartialEq)]
enum V {
    N(f64),
    S(String),
    B(bool),
    L(Vec<V>),
}

fn from_json(v: &Value) -> Option<V> {
    Some(match v {
        Value::Number(n) => V::N(n.as_f64()?),
        Value::String(s) => V::S(s.clone()),
        Value::Bool(b) => V::B(*b),
        Value::Array(a) => V::L(a.iter().map(from_json).collect::<Option<Vec<_>>>()?),
        _ => return None,
    })
}

type Scope = HashMap<String, V>;

// ---- the expression language of `Compute` -------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Id(String),
    Op(&'static str),
}

fn lex(s: &str) -> Option<Vec<Tok>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit() || ch == '.' {
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            out.push(Tok::Num(c[st..i].iter().collect::<String>().parse().ok()?));
        } else if ch.is_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect()));
        } else if ch == '"' {
            let st = i + 1;
            i += 1;
            while i < c.len() && c[i] != '"' {
                i += 1;
            }
            out.push(Tok::Str(c[st..i.min(c.len())].iter().collect()));
            i += 1;
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let op = ["&&", "||", "==", "!=", ">=", "<="]
                .into_iter()
                .find(|o| *o == two);
            if let Some(o) = op {
                out.push(Tok::Op(o));
                i += 2;
            } else {
                let o = ["+", "-", "*", "/", "(", ")", "!", ">", "<", "[", "]", ","]
                    .into_iter()
                    .find(|o| o.starts_with(ch))?;
                out.push(Tok::Op(o));
                i += 1;
            }
        }
    }
    Some(out)
}

struct Parser<'a> {
    t: Vec<Tok>,
    p: usize,
    scope: &'a Scope,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.p)
    }
    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == op) {
            self.p += 1;
            true
        } else {
            false
        }
    }
    fn or(&mut self) -> Option<V> {
        let mut a = self.and()?;
        while self.eat("||") {
            let b = self.and()?;
            a = V::B(truthy(&a)? || truthy(&b)?);
        }
        Some(a)
    }
    fn and(&mut self) -> Option<V> {
        let mut a = self.cmp()?;
        while self.eat("&&") {
            let b = self.cmp()?;
            a = V::B(truthy(&a)? && truthy(&b)?);
        }
        Some(a)
    }
    fn cmp(&mut self) -> Option<V> {
        let a = self.sum()?;
        for op in ["==", "!=", ">=", "<=", ">", "<"] {
            if self.eat(op) {
                let b = self.sum()?;
                return Some(V::B(match (&a, &b) {
                    (V::N(x), V::N(y)) => match op {
                        "==" => x == y,
                        "!=" => x != y,
                        ">=" => x >= y,
                        "<=" => x <= y,
                        ">" => x > y,
                        _ => x < y,
                    },
                    _ => match op {
                        "==" => a == b,
                        "!=" => a != b,
                        _ => return None,
                    },
                }));
            }
        }
        Some(a)
    }
    fn sum(&mut self) -> Option<V> {
        let mut a = self.prod()?;
        loop {
            let add = self.eat("+");
            if !add && !self.eat("-") {
                return Some(a);
            }
            let b = self.prod()?;
            a = match (a, b) {
                (V::N(x), V::N(y)) => V::N(if add { x + y } else { x - y }),
                (V::S(x), V::S(y)) if add => V::S(x + &y),
                _ => return None,
            };
        }
    }
    fn prod(&mut self) -> Option<V> {
        let mut a = self.unary()?;
        loop {
            let mul = self.eat("*");
            if !mul && !self.eat("/") {
                return Some(a);
            }
            let b = self.unary()?;
            a = match (a, b) {
                (V::N(x), V::N(y)) => V::N(if mul { x * y } else { x / y }),
                _ => return None,
            };
        }
    }
    fn unary(&mut self) -> Option<V> {
        if self.eat("!") {
            return Some(V::B(!truthy(&self.unary()?)?));
        }
        if self.eat("-") {
            return match self.unary()? {
                V::N(x) => Some(V::N(-x)),
                _ => None,
            };
        }
        self.atom()
    }
    fn atom(&mut self) -> Option<V> {
        let t = self.t.get(self.p)?.clone();
        self.p += 1;
        match t {
            Tok::Num(n) => Some(V::N(n)),
            Tok::Str(s) => Some(V::S(s)),
            Tok::Id(id) if id == "true" => Some(V::B(true)),
            Tok::Id(id) if id == "false" => Some(V::B(false)),
            Tok::Id(id) => {
                if self.eat("(") {
                    // Functions: only the two that ask about emptiness.
                    let a = self.or()?;
                    if !self.eat(")") {
                        return None;
                    }
                    return match (id.as_str(), a) {
                        ("isEmpty", V::S(s)) => Some(V::B(s.is_empty())),
                        ("isEmptyStringArray", V::L(l)) => Some(V::B(l.is_empty())),
                        _ => None,
                    };
                }
                self.scope.get(&id).cloned()
            }
            Tok::Op("(") => {
                let v = self.or()?;
                self.eat(")").then_some(v)
            }
            Tok::Op("[") => {
                let mut l = Vec::new();
                if !self.eat("]") {
                    loop {
                        l.push(self.or()?);
                        if self.eat("]") {
                            break;
                        }
                        if !self.eat(",") {
                            return None;
                        }
                    }
                }
                Some(V::L(l))
            }
            _ => None,
        }
    }
}

fn truthy(v: &V) -> Option<bool> {
    match v {
        V::B(b) => Some(*b),
        _ => None,
    }
}

fn compute(expr: &str, scope: &Scope) -> Option<V> {
    let mut p = Parser {
        t: lex(expr)?,
        p: 0,
        scope,
    };
    let v = p.or()?;
    (p.p == p.t.len()).then_some(v)
}

/// A role value: a literal, or `{"Compute": expression}` over the scope.
fn eval(v: &Value, scope: &Scope) -> Option<V> {
    match v.get("Compute").and_then(Value::as_str) {
        Some(e) => compute(e, scope),
        None => from_json(v),
    }
}

// ---- following a variant to the role that reads its values --------------

/// The parameters a role declares with their default values.
fn defaults(role: &Value) -> Scope {
    role.get("Parameters")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, p)| Some((k.clone(), from_json(p.get("Value")?)?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The role that holds the values, and the scope it reads them in.
fn follow<'a>(
    roles: &'a Values,
    name: &str,
    over: Scope,
    depth: u32,
) -> Option<(&'a Value, Scope)> {
    if depth > 8 {
        return None;
    }
    let role = roles.get(name)?;
    let mut scope = defaults(role);
    scope.extend(over);
    if role.str_at("Type").as_deref() != Some("Variant") {
        return Some((role, scope));
    }
    let parent = role.str_at("Reference")?;
    let mut next = Scope::new();
    if let Some(m) = role.get("Modify").and_then(Value::as_object) {
        for (k, v) in m {
            if k.starts_with('_') {
                continue;
            }
            // A value that cannot be worked out is simply not passed on:
            // the parent then uses its own default.
            if let Some(v) = eval(v, &scope) {
                next.insert(k.clone(), v);
            }
        }
    }
    follow(roles, &parent, next, depth + 1)
}

fn strings(v: Option<V>) -> Vec<String> {
    match v {
        Some(V::L(l)) => l
            .into_iter()
            .filter_map(|x| match x {
                V::S(s) => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What the table keeps of a role, or `None` when it cannot be spawned.
fn read(roles: &Values, key: &str, ui: &[String]) -> Option<(Value, String)> {
    let top = roles.get(key)?;
    if !matches!(top.str_at("Type").as_deref(), Some("Variant" | "Generic")) {
        return None;
    }
    let (role, scope) = follow(roles, key, Scope::new(), 0)?;
    if !matches!(
        role.str_at("Type").as_deref(),
        Some("Variant" | "Generic" | "Abstract")
    ) {
        return None;
    }
    let at = |k: &str| role.get(k).and_then(|v| eval(v, &scope));
    let model = match at("Appearance")? {
        V::S(s) if !s.is_empty() => s,
        _ => return None,
    };
    let health = match at("MaxHealth")? {
        V::N(n) => n,
        _ => return None,
    };
    let num = |k: &str, d: f64| match at(k) {
        Some(V::N(n)) => n,
        _ => d,
    };
    let hidden: BTreeSet<String> = strings(at("HiddenUIComponents"))
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let shown: Vec<usize> = if hidden.is_empty() {
        (0..ui.len()).collect()
    } else {
        (0..ui.len())
            .filter(|i| !hidden.contains(&ui[*i].to_lowercase()))
            .collect()
    };
    let flag = |k: &str| matches!(at(k), Some(V::B(true)));
    let j = json!({
        "model": model,
        "health": health,
        "lock": num("SpawnLockTime", 1.5),
        "hotbar": strings(at("HotbarItems")),
        "offhand": strings(at("OffHandItems")),
        "armor": strings(at("Armor")),
        "offhand_slot": num("DefaultOffHandSlot", -1.0) as i64,
        "ui": shown,
        "invulnerable": flag("Invulnerable"),
        "death": match at("DeathInteraction") { Some(V::S(s)) => Some(s), _ => None },
        "names": strings(at("DisplayNames")),
        // What it leaves when it dies (spec 39): its drop list, how long
        // its corpse stays, whether the drops come at once, the particles
        // of its corpse's removal ("" for none).
        "drops": match at("DropList") { Some(V::S(s)) if !s.is_empty() => Some(s), _ => None },
        "corpse": num("DeathAnimationTime", 1.5),
        "drop_now": flag("DropDeathItemsInstantly"),
        "particles": match at("DeathParticles") { Some(V::S(s)) => s, _ => "Effect_Death".into() },
    });
    Some((j, model))
}

// ---- models ---------------------------------------------------------------

fn triple(v: Option<&Value>) -> [f64; 3] {
    match v {
        Some(v) => [v.f64_or("X", 0.0), v.f64_or("Y", 0.0), v.f64_or("Z", 0.0)],
        None => [0.0; 3],
    }
}

fn boxed(b: &Value) -> [f64; 6] {
    let (lo, hi) = (triple(b.get("Min")), triple(b.get("Max")));
    [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]
}

fn model_facts(ctx: &Ctx, key: &str) -> Result<Option<Value>> {
    let store = ctx.store(models::MODELS)?;
    let Some(k) = store
        .own
        .keys()
        .find(|k| k.eq_ignore_ascii_case(key))
        .cloned()
    else {
        return Ok(None);
    };
    let a = store.resolved(&k, "ModelAsset");
    let details: BTreeMap<String, Value> = a
        .obj("DetailBoxes")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(n, l)| {
                    let l: Vec<Value> = l
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|d| {
                            json!({
                                "offset": triple(d.get("Offset")),
                                "box": d.get("Box").map(boxed),
                            })
                        })
                        .collect();
                    (n.clone(), Value::Array(l))
                })
                .collect()
        })
        .unwrap_or_default();
    let sets: BTreeMap<String, Value> = a
        .obj("RandomAttachmentSets")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(set, l)| {
                    let l: Vec<Value> = l
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(id, x)| {
                            json!({
                                "id": id,
                                "weight": x.f64_or("Weight", 1.0),
                                "model": x.str_at("Model"),
                                "texture": x.str_at("Texture"),
                                "gradient_set": x.str_at("GradientSet"),
                                "gradient_id": x.str_at("GradientId"),
                            })
                        })
                        .collect();
                    (set.clone(), Value::Array(l))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(json!({
        "key": k,
        "min": a.f32_or("MinScale", 0.95),
        "max": a.f32_or("MaxScale", 1.05),
        "box": a.get("HitBox").filter(|h| h.is_object()).map(boxed),
        "details": details,
        "sets": sets,
        "mass": a.obj("PhysicsValues").map_or(68.0, |p| p.f64_or("Mass", 68.0)),
        "drag": a.obj("PhysicsValues").map_or(0.5, |p| p.f64_or("DragCoefficient", 0.5)),
    })))
}

/// NPC groups (sets of roles, `$player` and `$self` included) and
/// attitude groups (an attitude per NPC group).
pub const GROUPS: &str = "NPC/Groups";
pub const ATTITUDES: &str = "NPC/Attitude/Roles";
pub const BALANCING: &str = "NPC/Balancing";

/// How long each combat balance asset (a role's `CombatConfig`) keeps its
/// targets in memory, as `T <asset> <seconds>` lines (15 s unless given).
fn memory_lines(ctx: &Ctx) -> String {
    let Ok(store) = ctx.file_store(BALANCING) else {
        return String::new();
    };
    let mut out = String::new();
    for (key, v) in &store.own {
        if v.get("Type").and_then(Value::as_str) != Some("CombatActionEvaluator") {
            continue;
        }
        let d = v
            .get("TargetMemoryDuration")
            .and_then(Value::as_f64)
            .unwrap_or(15.0);
        out += &format!("T {key} {d}\n");
    }
    out
}

fn glob(p: &str, s: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &s[1..]),
            _ => false,
        }
    }
    go(p.as_bytes(), s.as_bytes())
}

/// The roles of an NPC group: included groups, minus excluded groups,
/// plus included roles (glob patterns), minus excluded roles.
fn group_roles(
    key: &str,
    groups: &Values,
    tags: &[String],
    done: &mut BTreeMap<String, BTreeSet<String>>,
    path: &mut Vec<String>,
) -> BTreeSet<String> {
    if let Some(s) = done.get(key) {
        return s.clone();
    }
    let mut set = BTreeSet::new();
    let Some(g) = groups.get(key) else {
        return set;
    };
    if path.iter().any(|p| p == key) {
        return set;
    }
    path.push(key.to_owned());
    let list = |k: &str| -> Vec<String> {
        g.get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect()
    };
    for n in list("IncludeGroups") {
        set.extend(group_roles(&n, groups, tags, done, path));
    }
    for n in list("ExcludeGroups") {
        for r in group_roles(&n, groups, tags, done, path) {
            set.remove(&r);
        }
    }
    let matching = |pat: &str| -> Vec<String> {
        if pat.contains('*') || pat.contains('?') {
            tags.iter().filter(|t| glob(pat, t)).cloned().collect()
        } else {
            tags.iter().filter(|t| *t == pat).cloned().collect()
        }
    };
    for p in list("IncludeRoles") {
        set.extend(matching(&p));
    }
    for p in list("ExcludeRoles") {
        for r in matching(&p) {
            set.remove(&r);
        }
    }
    path.pop();
    done.insert(key.to_owned(), set.clone());
    set
}

/// Each attitude group as `A <group> {"role": "Attitude", …}` lines; roles
/// named `$player` and `$self` stand for players and the NPC's own role.
fn attitude_lines(ctx: &Ctx, roles: &Values) -> String {
    let (Ok(groups), Ok(atts)) = (ctx.file_store(GROUPS), ctx.file_store(ATTITUDES)) else {
        return String::new();
    };
    let mut tags: Vec<String> = vec!["$player".into(), "$self".into()];
    tags.extend(roles.keys().cloned());
    let mut done = BTreeMap::new();
    let mut out = String::new();
    // Each NPC group's members, for group filters.
    for key in groups.own.keys() {
        let set = group_roles(key, &groups.own, &tags, &mut done, &mut Vec::new());
        out += &format!(
            "G {key} {}\n",
            serde_json::to_string(&set).unwrap_or_default()
        );
    }
    for (key, a) in &atts.own {
        let mut map = serde_json::Map::new();
        // In the official order: later attitudes win.
        for att in ["Ignore", "Hostile", "Neutral", "Friendly", "Revered"] {
            let names = a
                .get("Groups")
                .and_then(|g| g.get(att))
                .and_then(Value::as_array);
            for n in names.into_iter().flatten().filter_map(Value::as_str) {
                for r in group_roles(n, &groups.own, &tags, &mut done, &mut Vec::new()) {
                    map.insert(r, Value::String(att.into()));
                }
            }
        }
        out += &format!("A {key} {}\n", Value::Object(map));
    }
    out
}

/// The roles and models, as text lines; and the models as packed packets.
pub fn build(ctx: &Ctx) -> Result<(String, Vec<u8>)> {
    let roles = ctx.file_store(ROLES)?;
    let ui = ctx.order(entity_configs::UI, &[])?;
    let use_npc = ctx
        .indexes(root_interactions::PATH, root_interactions::BUILTIN)?
        .get("*usenpc")
        .copied();
    let mut out = String::new();
    if let Some(i) = use_npc {
        out += &format!("X use {i}\n");
    }
    out += &attitude_lines(ctx, &roles.own);
    out += &memory_lines(ctx);
    // The player's hit box height range (creatures aim within it).
    if let Ok(models) = ctx.file_store(super::models::MODELS)
        && let Some(hb) = models.own.get("Player").and_then(|m| m.get("HitBox"))
    {
        let y = |k: &str| hb.get(k).and_then(|v| v.get("Y")).and_then(Value::as_f64);
        if let (Some(lo), Some(hi)) = (y("Min"), y("Max")) {
            out += &format!("X playerbox {lo} {hi}\n");
        }
    }
    // The attack tags creatures read running chains by, and the tag of
    // the step they aim a ranged attack by.
    for t in [
        "Attack",
        "Attack=Melee",
        "Attack=Ranged",
        "Attack=Block",
        "AimingReference",
    ] {
        if let Some(i) = ctx.tag_known(t) {
            out += &format!("X tag {t} {i}\n");
        }
    }
    let mut used: BTreeSet<String> = BTreeSet::new();
    for key in roles.own.keys() {
        let Some((j, model)) = read(&roles.own, key, &ui) else {
            continue;
        };
        used.insert(model);
        out += &format!("R {key} {j}\n");
        // The behaviour tree as the brain reads it (references inlined,
        // states resolved).
        if let Some((tree, _)) = super::npc_brain::expand_role(&roles.own, key) {
            out += &format!(
                "B {key} {}\n",
                serde_json::to_string(&tree).unwrap_or_default()
            );
        }
    }
    let mut blob = Vec::new();
    for m in used {
        let Some(facts) = model_facts(ctx, &m)? else {
            continue;
        };
        let Some(unit) = models::model(ctx, &m, None)? else {
            continue;
        };
        out += &format!("M {} {facts}\n", facts["key"].as_str().unwrap_or(&m));
        let mut bytes = Vec::new();
        aerie_protocol::wire::Wire::encode(&unit, &mut bytes)?;
        let key = facts["key"].as_str().unwrap_or(&m).as_bytes();
        blob.extend((key.len() as u32).to_le_bytes());
        blob.extend(key);
        blob.extend((bytes.len() as u32).to_le_bytes());
        blob.extend(bytes);
    }
    Ok((out, blob))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(v: &[(&str, V)]) -> Scope {
        v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn expressions_over_parameters() {
        let s = scope(&[
            ("A", V::N(8.0)),
            ("Name", V::S("Pig".into())),
            ("Items", V::L(vec![])),
        ]);
        assert_eq!(compute("A", &s), Some(V::N(8.0)));
        assert_eq!(compute("A * 0.5 + 1", &s), Some(V::N(5.0)));
        assert_eq!(compute("!isEmpty(Name) && A > 3", &s), Some(V::B(true)));
        assert_eq!(compute("isEmptyStringArray(Items)", &s), Some(V::B(true)));
        assert_eq!(compute("Missing", &s), None);
        assert_eq!(
            compute("[ 1, 2 ]", &s),
            Some(V::L(vec![V::N(1.0), V::N(2.0)]))
        );
    }

    #[test]
    fn a_variant_gives_its_values_to_the_template() {
        let mut m = Values::default();
        m.insert(
            "Template".to_string(),
            json!({"Type": "Abstract",
                "Parameters": {"Appearance": {"Value": "Fox"}, "Hp": {"Value": 10}},
                "Appearance": {"Compute": "Appearance"},
                "MaxHealth": {"Compute": "Hp"}}),
        );
        m.insert(
            "Bear".to_string(),
            json!({"Type": "Variant", "Reference": "Template",
                "Parameters": {"Appearance": {"Value": "Bear"}},
                "Modify": {"Appearance": {"Compute": "Appearance"}, "Hp": 124}}),
        );
        let ui = vec!["CombatText".to_string(), "Healthbar".to_string()];
        let (j, model) = read(&m, "Bear", &ui).unwrap();
        assert_eq!(model, "Bear");
        assert_eq!(j["health"], 124.0);
        assert_eq!(j["ui"], json!([0, 1]));
        // The template itself cannot be spawned.
        assert!(read(&m, "Template", &ui).is_none());
    }
}

#[cfg(test)]
mod attitude_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_include_exclude_and_globs() {
        let mut groups = Values::default();
        groups.insert(
            "Birds".to_string(),
            json!({"IncludeRoles": ["Crow", "Owl_*"]}),
        );
        groups.insert("Player".to_string(), json!({"IncludeRoles": ["$player"]}));
        groups.insert("Flyers".to_string(), json!({"IncludeGroups": ["Birds"], "ExcludeRoles": ["Owl_Snow"], "IncludeRoles": ["Bat"]}));
        let tags: Vec<String> = [
            "$player",
            "$self",
            "Crow",
            "Owl_Brown",
            "Owl_Snow",
            "Bat",
            "Pig",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut done = BTreeMap::new();
        let f = group_roles("Flyers", &groups, &tags, &mut done, &mut Vec::new());
        assert_eq!(
            f.into_iter().collect::<Vec<_>>(),
            vec!["Bat", "Crow", "Owl_Brown"]
        );
        let p = group_roles("Player", &groups, &tags, &mut done, &mut Vec::new());
        assert!(p.contains("$player"));
        assert!(glob("Owl_*", "Owl_Snow") && !glob("Owl_?", "Owl_Snow"));
    }
}
