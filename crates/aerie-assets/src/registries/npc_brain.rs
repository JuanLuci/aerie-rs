//! An NPC role's behaviour as one self-contained tree (spec 41).
//!
//! Role files are templates (`Abstract`), roles (`Generic`) and variants
//! (`Variant`: a parent role plus values for its parameters), and any object
//! inside them may instead be a reference to a component file
//! (`{"Reference": NAME, "Modify": {...}}`). This module follows the variant
//! chain and inlines every component, so the server gets one tree with:
//! - every `{"Compute": expr}` worked out in the scope it is read in (an
//!   expression with `random`/`randomInRange` is kept as
//!   `{"$Compute": expr, "$Scope": {names it reads}}`: it is worked out each
//!   time a creature is made);
//! - every state name resolved: a `State` sensor or action names
//!   `{"Main": m, "Sub": s, "DefaultSub": bool}` (role states: `".Sub"` is a
//!   sub-state of the state the nearest enclosing `State` sensor tests), or
//!   `{"Local": id, "Sub": s}` inside a component with its own states; a
//!   `ParentState` action names the caller's exported `{"Main", "Sub"}`.
//! - each component with local states marked with `"$Component": {"Id",
//!   "DefaultState", "ResetOnStateChange"}`.
//!   Disabled instructions (`"Enabled": false`) are dropped.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

use crate::npc_expr::{self, Random, Scope as ExprScope, Value as EV};

/// Default sub-state name.
const DEFAULT_SUB: &str = "Default";

/// Values given at load time never draw random numbers.
struct NoRandom;
impl Random for NoRandom {
    fn next(&mut self) -> f64 {
        0.0
    }
}

/// A scope: parameter name → value, or an expression kept for later.
#[derive(Clone, Debug, Default)]
struct Scope {
    values: ExprScope,
    /// Parameters whose value is drawn per creature: name → (expr, scope).
    later: HashMap<String, Value>,
}

/// Where states resolve.
#[derive(Clone, Debug)]
enum States {
    /// The role's own machine; the stack of (state, depth) from `State`
    /// sensors.
    Role,
    /// A component's local machine, and the caller's states its imports map
    /// to (alias → (main, sub)).
    Component {
        id: String,
        imports: HashMap<String, (String, String)>,
    },
    /// A component without local states (its imports still map).
    Plain {
        imports: HashMap<String, (String, String)>,
    },
}

struct Ctx<'a> {
    files: &'a BTreeMap<String, Value>,
    next_component: usize,
    errors: Vec<String>,
    /// Whether the object being read sits in a sensor slot (a `State`
    /// sensor and a `State` action share the type name).
    in_sensor: bool,
}

struct Frame {
    scope: Scope,
    states: States,
    /// (main state, depth) pushed by `State` sensors of enclosing
    /// instructions.
    parents: Vec<(String, usize)>,
    depth: usize,
}

impl Frame {
    fn parent_state(&self) -> Option<&str> {
        self.parents.last().map(|p| p.0.as_str())
    }
}

/// A parameter block's values (literals and computed ones, in order).
fn parameters(block: Option<&Value>, outer: &Scope) -> (Scope, Vec<String>) {
    let mut s = outer.clone();
    let mut imports = Vec::new();
    let Some(m) = block.and_then(Value::as_object) else {
        return (s, imports);
    };
    for (k, p) in m {
        if k == "_ImportStates" {
            imports = p
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect();
            continue;
        }
        let Some(v) = p.get("Value") else { continue };
        match evaluate(v, &s) {
            Some(Ok(x)) => {
                s.values.insert(k.clone(), x);
            }
            Some(Err(later)) => {
                s.later.insert(k.clone(), later);
            }
            None => {
                // `[]` with a type hint: an empty array of that type.
                if v.as_array().is_some_and(Vec::is_empty) {
                    s.values.insert(k.clone(), EV::Empty);
                }
            }
        }
    }
    (s, imports)
}

/// A value: `Some(Ok)` worked out, `Some(Err(kept))` drawn later, `None`
/// not a value (an object other than Compute).
fn evaluate(v: &Value, scope: &Scope) -> Option<Result<EV, Value>> {
    if let Some(e) = v.get("Compute").and_then(Value::as_str) {
        let Ok(parsed) = npc_expr::parse(e) else {
            return Some(Ok(EV::Str(None)));
        };
        let mut names = Vec::new();
        parsed.names(&mut names);
        let depends_later = names.iter().any(|n| scope.later.contains_key(n));
        if parsed.is_variant() || depends_later {
            let mut sc = Map::new();
            for n in names {
                if let Some(x) = scope.values.get(&n) {
                    sc.insert(n, x.to_json());
                } else if let Some(l) = scope.later.get(&n) {
                    sc.insert(n, l.clone());
                }
            }
            return Some(Err(json!({"$Compute": e, "$Scope": sc})));
        }
        return Some(
            parsed
                .eval(&scope.values, &mut NoRandom)
                .map_err(|_| Value::Null),
        );
    }
    if v.is_object() {
        return None;
    }
    EV::from_json(v).map(Ok)
}

/// A state string read in the current frame.
fn state(f: &Frame, s: &str) -> Value {
    let (main, sub) = match s.split_once('.') {
        Some((m, sub)) => (m, Some(sub)),
        None => (s, None),
    };
    match &f.states {
        States::Component { id, .. } => json!({"Local": id, "Sub": sub.unwrap_or(main)}),
        _ => {
            let main = if main.is_empty() {
                f.parent_state().unwrap_or("")
            } else {
                main
            };
            json!({"Main": main, "Sub": sub.unwrap_or(DEFAULT_SUB), "DefaultSub": sub.is_none()})
        }
    }
}

fn imports(f: &Frame) -> Option<&HashMap<String, (String, String)>> {
    match &f.states {
        States::Component { imports, .. } | States::Plain { imports } => Some(imports),
        States::Role => None,
    }
}

impl Ctx<'_> {
    fn file(&self, name: &str) -> Option<&Value> {
        self.files.get(name).or_else(|| {
            self.files
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    }

    /// Inlines a component reference read in frame `f`.
    fn reference(&mut self, obj: &Map<String, Value>, f: &mut Frame) -> Value {
        let name = match obj.get("Reference").map(|r| evaluate(r, &f.scope)) {
            Some(Some(Ok(EV::Str(Some(s))))) => s,
            _ => {
                self.errors
                    .push(format!("bad reference {:?}", obj.get("Reference")));
                return Value::Null;
            }
        };
        if name == "$Null" {
            return Value::Null;
        }
        let Some(file) = self.file(&name).cloned() else {
            self.errors.push(format!("missing component {name}"));
            return Value::Null;
        };
        // The component's own parameters, then the caller's values for them.
        let (mut scope, import_names) = parameters(file.get("Parameters"), &Scope::default());
        let mut exports = Vec::new();
        if let Some(m) = obj.get("Modify").and_then(Value::as_object) {
            for (k, v) in m {
                match k.as_str() {
                    "_ExportStates" => {
                        for e in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
                            let (main, sub) = e.split_once('.').unwrap_or((e, DEFAULT_SUB));
                            // Exports name the caller's states (through its own
                            // imports when the caller is a component).
                            let mapped = imports(f).and_then(|i| i.get(main)).cloned();
                            exports.push(mapped.unwrap_or((main.to_owned(), sub.to_owned())));
                        }
                    }
                    "_InterfaceParameters" => {
                        let interface = file.get("Interface").and_then(Value::as_str);
                        if let Some(block) =
                            interface.and_then(|i| v.get(i)).and_then(Value::as_object)
                        {
                            for (pk, pv) in block {
                                set_param(&mut scope, pk, pv, &f.scope);
                            }
                        }
                    }
                    k if k.starts_with('_') => {}
                    _ => set_param(&mut scope, k, v, &f.scope),
                }
            }
        }
        if exports.len() != import_names.len() && !import_names.is_empty() {
            self.errors.push(format!(
                "{name}: exported states do not match imported states"
            ));
        }
        let imports: HashMap<String, (String, String)> =
            import_names.into_iter().zip(exports).collect();
        let local = file.get("DefaultState").and_then(Value::as_str);
        let states = match local {
            Some(d) => {
                self.next_component += 1;
                let id = format!("c{}", self.next_component);
                let _ = d;
                States::Component { id, imports }
            }
            None => States::Plain { imports },
        };
        let mut inner = Frame {
            scope,
            states,
            parents: Vec::new(),
            depth: 0,
        };
        let content = file.get("Content").cloned().unwrap_or(Value::Null);
        let mut out = self.expand(&content, &mut inner);
        if let (Some(d), States::Component { id, .. }, Value::Object(o)) =
            (local, &inner.states, &mut out)
        {
            o.insert(
                "$Component".into(),
                json!({
                    "Id": id,
                    "DefaultState": d.trim_start_matches('.'),
                    "ResetOnStateChange": file.get("ResetOnStateChange").and_then(Value::as_bool).unwrap_or(false),
                }),
            );
        }
        out
    }

    /// Expands any value read in frame `f`.
    fn expand(&mut self, v: &Value, f: &mut Frame) -> Value {
        match v {
            Value::Array(a) => Value::Array(
                a.iter()
                    .map(|x| self.expand(x, f))
                    .filter(|x| !x.is_null() || a.is_empty())
                    .collect(),
            ),
            Value::Object(o) => {
                if o.contains_key("Compute") {
                    return match evaluate(v, &f.scope) {
                        Some(Ok(x)) => x.to_json(),
                        Some(Err(kept)) => kept,
                        None => Value::Null,
                    };
                }
                if o.contains_key("Reference") {
                    return self.reference(o, f);
                }
                if is_instruction(o) {
                    return self.instruction(o, f);
                }
                self.object(o, f)
            }
            _ => v.clone(),
        }
    }

    /// An instruction: sensor first (it may set the parent state), then the
    /// rest, one level deeper.
    fn instruction(&mut self, o: &Map<String, Value>, f: &mut Frame) -> Value {
        if let Some(e) = o.get("Enabled")
            && let Some(Ok(EV::Bool(false))) = evaluate(e, &f.scope)
        {
            return Value::Null;
        }
        f.depth += 1;
        let mut out = Map::new();
        let was = self.in_sensor;
        if let Some(s) = o.get("Sensor") {
            self.in_sensor = true;
            out.insert("Sensor".into(), self.expand(s, f));
        }
        self.in_sensor = false;
        for (k, v) in o {
            if k == "Sensor" || k == "Enabled" {
                continue;
            }
            out.insert(k.clone(), self.expand(v, f));
        }
        self.in_sensor = was;
        f.depth -= 1;
        while f.parents.last().is_some_and(|p| f.depth < p.1) {
            f.parents.pop();
        }
        Value::Object(out)
    }

    fn object(&mut self, o: &Map<String, Value>, f: &mut Frame) -> Value {
        let ty = o.get("Type").and_then(Value::as_str);
        let mut out = Map::new();
        for (k, v) in o {
            let x = match (ty, k.as_str()) {
                (Some("State"), "State") => {
                    let s = v.as_str().unwrap_or("");
                    let st = state(f, s);
                    // A State sensor makes its main state the parent of
                    // ".Sub" names below it (actions do not).
                    if self.in_sensor
                        && let Some(m) = st.get("Main").and_then(Value::as_str)
                    {
                        f.parents.push((m.to_owned(), f.depth));
                    }
                    st
                }
                (Some("ParentState"), "State") => {
                    let alias = v.as_str().unwrap_or("");
                    match imports(f).and_then(|i| i.get(alias)) {
                        Some((m, s)) => json!({"Main": m, "Sub": s}),
                        None => {
                            self.errors
                                .push(format!("ParentState {alias} is not imported"));
                            Value::Null
                        }
                    }
                }
                _ => self.expand(v, f),
            };
            out.insert(k.clone(), x);
        }
        Value::Object(out)
    }
}

/// Instructions are objects with instruction keys (and no `Type` other than
/// `Random`).
fn is_instruction(o: &Map<String, Value>) -> bool {
    let ty = o.get("Type").and_then(Value::as_str);
    (ty.is_none() || ty == Some("Random"))
        && [
            "Sensor",
            "Instructions",
            "Actions",
            "BodyMotion",
            "HeadMotion",
            "Continue",
            "TreeMode",
        ]
        .iter()
        .any(|k| o.contains_key(*k))
}

fn set_param(scope: &mut Scope, k: &str, v: &Value, caller: &Scope) {
    match evaluate(v, caller) {
        Some(Ok(x)) => {
            scope.values.insert(k.to_owned(), x);
            scope.later.remove(k);
        }
        Some(Err(kept)) => {
            scope.values.remove(k);
            scope.later.insert(k.to_owned(), kept);
        }
        None => {}
    }
}

/// The role `key` as one tree, with any problems found.
pub fn expand_role(files: &BTreeMap<String, Value>, key: &str) -> Option<(Value, Vec<String>)> {
    let mut ctx = Ctx {
        files,
        next_component: 0,
        errors: Vec::new(),
        in_sensor: false,
    };
    // Follow the variant chain to the role that holds the behaviour.
    let mut role = ctx.file(key)?.clone();
    let mut caller = Scope::default();
    let mut extra = Map::new();
    for _ in 0..8 {
        if role.get("Type").and_then(Value::as_str) != Some("Variant") {
            break;
        }
        let (scope, _) = parameters(role.get("Parameters"), &caller);
        let mut next = Scope::default();
        if let Some(m) = role.get("Modify").and_then(Value::as_object) {
            for (k, v) in m {
                if k.starts_with('_') {
                    // Combat config and interaction vars: the nearest
                    // variant's own value wins.
                    extra.entry(k.clone()).or_insert_with(|| v.clone());
                    continue;
                }
                set_param(&mut next, k, v, &scope);
            }
        }
        let parent = role.get("Reference").and_then(Value::as_str)?.to_owned();
        role = ctx.file(&parent)?.clone();
        caller = next;
    }
    let (mut scope, _) = parameters(role.get("Parameters"), &Scope::default());
    for (k, v) in caller.values {
        scope.values.insert(k.clone(), v);
        scope.later.remove(&k);
    }
    for (k, v) in caller.later {
        scope.values.remove(&k);
        scope.later.insert(k, v);
    }
    let mut f = Frame {
        scope,
        states: States::Role,
        parents: Vec::new(),
        depth: 0,
    };
    let mut out = Map::new();
    for (k, v) in role.as_object()? {
        if k == "Parameters" || k == "Type" {
            continue;
        }
        out.insert(k.clone(), ctx.expand(v, &mut f));
    }
    for (k, v) in extra {
        out.insert(k, v);
    }
    Some((Value::Object(out), ctx.errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlines_components_and_resolves_states() {
        let mut files = BTreeMap::new();
        files.insert(
            "Base".to_string(),
            json!({"Type": "Abstract", "StartState": "Idle",
                "Parameters": {"Range": {"Value": 7}, "Speed": {"Value": 2}},
                "MotionControllerList": [{"Type": "Walk", "MaxWalkSpeed": {"Compute": "Speed"}}],
                "Instructions": [
                    {"Sensor": {"Type": "State", "State": "Idle"},
                     "Instructions": [
                        {"Sensor": {"Type": "Any"},
                         "Actions": [{"Type": "State", "State": ".Busy"}]},
                        {"Reference": "Comp", "Modify": {"R": {"Compute": "Range * 2"}, "_ExportStates": ["Alert"]}}
                     ]},
                    {"Enabled": false, "Sensor": {"Type": "Any"}}
                ]}),
        );
        files.insert(
            "Comp".to_string(),
            json!({"Type": "Component", "Class": "Instruction", "DefaultState": ".Wait",
                "Parameters": {"R": {"Value": 1}, "_ImportStates": ["Out"]},
                "Content": {"Sensor": {"Type": "State", "State": ".Wait"},
                    "Actions": [{"Type": "Timeout", "Delay": [{"Compute": "R"}, {"Compute": "randomInRange(1, R)"}]},
                                {"Type": "ParentState", "State": "Out"}]}}),
        );
        files.insert(
            "Pig".to_string(),
            json!({"Type": "Variant", "Reference": "Base",
                "Parameters": {"Fast": {"Value": 5}}, "Modify": {"Speed": {"Compute": "Fast"}}}),
        );
        let (r, errors) = expand_role(&files, "Pig").unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(r["MotionControllerList"][0]["MaxWalkSpeed"], 5.0);
        let idle = &r["Instructions"][0];
        assert_eq!(
            idle["Sensor"]["State"],
            json!({"Main": "Idle", "Sub": "Default", "DefaultSub": true})
        );
        assert_eq!(
            idle["Instructions"][0]["Actions"][0]["State"],
            json!({"Main": "Idle", "Sub": "Busy", "DefaultSub": false})
        );
        let comp = &idle["Instructions"][1];
        assert_eq!(
            comp["Sensor"]["State"],
            json!({"Local": "c1", "Sub": "Wait"})
        );
        assert_eq!(comp["Actions"][0]["Delay"][0], 14.0);
        assert_eq!(
            comp["Actions"][0]["Delay"][1]["$Compute"],
            "randomInRange(1, R)"
        );
        assert_eq!(
            comp["Actions"][1]["State"],
            json!({"Main": "Alert", "Sub": "Default"})
        );
        assert_eq!(comp["$Component"]["DefaultState"], "Wait");
        // The disabled instruction is gone.
        assert_eq!(r["Instructions"].as_array().unwrap().len(), 1);
    }
}
