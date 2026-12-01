//! A page a server opened (spec 33): its controls, built and changed by the
//! interface commands of `CustomPage` packets, and the event bindings that
//! say what to send back when a control is used.

use std::collections::HashMap;

use aerie_protocol::proto;
use serde_json::Value as Json;

use super::Library;
use super::eval::{Ctx, Node, Val, instantiate};

/// What a control sends back when it is used.
#[derive(Clone, Debug)]
pub struct Binding {
    pub kind: proto::CustomUIEventBindingType,
    /// The control, as a path of child indices from the page's top.
    pub path: Vec<usize>,
    pub data: Option<String>,
    /// The page waits for the server's answer (not honoured yet).
    #[allow(dead_code)]
    pub locks: bool,
}

#[derive(Default)]
pub struct Page {
    pub key: String,
    pub roots: Vec<Node>,
    pub binds: Vec<Binding>,
    pub can_dismiss: bool,
}

impl Page {
    /// A page of the document `doc` alone, its texts as sample words (the
    /// screenshots, `--screen ui:…`).
    pub fn demo(&mut self, lib: &Library, doc: &str) {
        let Some(d) = lib.doc(doc) else {
            log::error!("no interface document {doc}");
            return;
        };
        let ctx = Ctx::root(d.clone());
        self.roots = d
            .doc
            .roots
            .iter()
            .map(|r| instantiate(r, &ctx, HashMap::new()))
            .collect();
    }

    /// Applies one `CustomPage` packet.
    pub fn apply(&mut self, lib: &Library, m: &proto::CustomPage) {
        if m.clear {
            self.roots.clear();
            self.binds.clear();
        }
        if let Some(k) = &m.key {
            self.key = k.clone();
        }
        self.can_dismiss = m.lifetime != proto::CustomPageLifetime::CANT_CLOSE;
        for c in m.commands.iter().flatten() {
            self.command(lib, c);
        }
        // A page the player may close shows its container's close button
        // (a phone has no escape key).
        if self.can_dismiss {
            fn show(n: &mut Node) {
                if n.id.as_deref() == Some("CloseButton") {
                    n.set("Visible", Val::Word("true".into()));
                }
                n.children.iter_mut().for_each(show);
            }
            self.roots.iter_mut().for_each(show);
        }
        for b in m.event_bindings.iter().flatten() {
            let Some(path) = b
                .selector
                .as_deref()
                .and_then(|s| self.find(s).map(|(p, _)| p))
            else {
                continue;
            };
            self.binds.push(Binding {
                kind: b.r#type,
                path,
                data: b.data.clone(),
                locks: b.locks_interface,
            });
        }
    }

    fn command(&mut self, lib: &Library, c: &proto::CustomUICommand) {
        use proto::CustomUICommandType as T;
        let sel = c.selector.as_deref();
        match c.r#type {
            T::APPEND | T::APPEND_INLINE | T::INSERT_BEFORE | T::INSERT_BEFORE_INLINE => {
                let Some(text) = c.text.as_deref() else {
                    return;
                };
                let inline = matches!(c.r#type, T::APPEND_INLINE | T::INSERT_BEFORE_INLINE);
                let doc = if inline {
                    lib.compile("Pages/inline.ui", text)
                } else {
                    lib.doc(text)
                };
                let Some(doc) = doc else {
                    log::warn!("page {}: no document {text}", self.key);
                    return;
                };
                let ctx = Ctx::root(doc.clone());
                let nodes: Vec<Node> = doc
                    .doc
                    .roots
                    .iter()
                    .map(|r| instantiate(r, &ctx, HashMap::new()))
                    .collect();
                let before = matches!(c.r#type, T::INSERT_BEFORE | T::INSERT_BEFORE_INLINE);
                match sel.and_then(|s| self.find(s)) {
                    None if sel.is_none() => self.roots.extend(nodes),
                    None => log::debug!("page {}: no control {sel:?}", self.key),
                    Some((path, _)) if before => {
                        let (last, parent) = path.split_last().unwrap();
                        let list = self.children_mut(parent);
                        for (i, n) in nodes.into_iter().enumerate() {
                            list.insert(*last + i, n);
                        }
                    }
                    Some((path, _)) => self.node_mut(&path).children.extend(nodes),
                }
            }
            T::REMOVE => {
                if let Some((path, _)) = sel.and_then(|s| self.find(s)) {
                    let (last, parent) = path.split_last().unwrap();
                    self.children_mut(parent).remove(*last);
                }
            }
            T::CLEAR => {
                if let Some((path, _)) = sel.and_then(|s| self.find(s)) {
                    self.node_mut(&path).children.clear();
                }
            }
            T::SET => {
                let Some((path, Some(prop))) = sel.and_then(|s| self.find(s)) else {
                    return;
                };
                let Some(json) = c
                    .data
                    .as_deref()
                    .and_then(|d| serde_json::from_str::<Json>(d).ok())
                else {
                    return;
                };
                let v = json.get("0").map(|v| value(lib, v)).unwrap_or(Val::None);
                let prop = if prop == "TextSpans" {
                    "Text".into()
                } else {
                    prop
                };
                self.node_mut(&path).set(&prop, v);
            }
            _ => {}
        }
    }

    fn children_mut(&mut self, parent: &[usize]) -> &mut Vec<Node> {
        if parent.is_empty() {
            &mut self.roots
        } else {
            &mut self.node_mut(parent).children
        }
    }

    pub fn node_mut(&mut self, path: &[usize]) -> &mut Node {
        let mut n = &mut self.roots[path[0]];
        for i in &path[1..] {
            n = &mut n.children[*i];
        }
        n
    }

    pub fn node(&self, path: &[usize]) -> Option<&Node> {
        let mut n = self.roots.get(*path.first()?)?;
        for i in &path[1..] {
            n = n.children.get(*i)?;
        }
        Some(n)
    }

    /// The control a selector names (`#List[2] #Name`), and the property
    /// after its last dot (`.Text`).
    pub fn find(&self, sel: &str) -> Option<(Vec<usize>, Option<String>)> {
        let mut path: Vec<usize> = Vec::new();
        let mut prop = None;
        for (n, part) in sel.split_whitespace().enumerate() {
            let last = n + 1 == sel.split_whitespace().count();
            let mut part = part;
            if last && let Some((p, k)) = part.split_once('.') {
                part = p;
                prop = Some(k.to_owned());
            }
            let (id, rest) = match part.find('[') {
                Some(i) => (&part[..i], &part[i..]),
                None => (part, ""),
            };
            let id = id.trim_start_matches('#');
            if !id.is_empty() {
                path = self.search(&path, id)?;
            }
            for idx in rest.split('[').filter(|s| !s.is_empty()) {
                let i: usize = idx.trim_end_matches(']').parse().ok()?;
                let node = if path.is_empty() {
                    None
                } else {
                    self.node(&path)
                };
                let count = node.map_or(self.roots.len(), |n| n.children.len());
                if i >= count {
                    return None;
                }
                path.push(i);
            }
        }
        if path.is_empty() {
            return None;
        }
        Some((path, prop))
    }

    /// The path of the first control with `id` below `from` (depth first).
    fn search(&self, from: &[usize], id: &str) -> Option<Vec<usize>> {
        fn walk(n: &Node, id: &str, path: &mut Vec<usize>) -> bool {
            for (i, c) in n.children.iter().enumerate() {
                path.push(i);
                if c.id.as_deref() == Some(id) || walk(c, id, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = from.to_vec();
        if from.is_empty() {
            for (i, r) in self.roots.iter().enumerate() {
                path.push(i);
                if r.id.as_deref() == Some(id) || walk(r, id, &mut path) {
                    return Some(path);
                }
                path.pop();
            }
            return None;
        }
        let n = self.node(from)?;
        walk(n, id, &mut path).then_some(path)
    }

    /// What a control sends when it is activated (clicked, tapped), with
    /// `#Control.Value` references filled from the page.
    pub fn activate(&self, path: &[usize]) -> Option<String> {
        let b = self
            .binds
            .iter()
            .find(|b| b.kind == proto::CustomUIEventBindingType::ACTIVATING && b.path == path)?;
        Some(self.fill(b.data.as_deref().unwrap_or("{}")))
    }

    fn fill(&self, data: &str) -> String {
        let Ok(Json::Object(mut m)) = serde_json::from_str::<Json>(data) else {
            return data.to_owned();
        };
        for v in m.values_mut() {
            if let Json::String(s) = v
                && s.starts_with('#')
                && let Some((path, Some(_))) = self.find(s)
            {
                let text = match self.node(&path).and_then(|n| n.get("Value")) {
                    Some(Val::Str(t)) => t.clone(),
                    _ => String::new(),
                };
                *v = Json::String(text);
            }
        }
        Json::Object(m).to_string()
    }
}

/// A value a `Set` carries: text, a number, a flag, a message (shown as its
/// text) or a definition of a document (`{"$Document": …, "@Value": …}`).
fn value(lib: &Library, v: &Json) -> Val {
    match v {
        Json::String(s) => Val::Str(s.clone()),
        Json::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
        Json::Bool(b) => Val::Word(b.to_string()),
        Json::Object(m) => {
            if let (Some(Json::String(d)), Some(Json::String(name))) =
                (m.get("$Document"), m.get("@Value"))
            {
                return lib.doc(d).map(|d| d.def(name)).unwrap_or(Val::None);
            }
            Val::Str(message(lib, v))
        }
        _ => Val::None,
    }
}

/// A formatted message as text: its words or its translation, then its
/// children.
pub fn message(lib: &Library, v: &Json) -> String {
    let mut s = String::new();
    if let Some(Json::String(t)) = v.get("RawText") {
        s.push_str(t);
    } else if let Some(Json::String(k)) = v.get("MessageId") {
        let mut params: Vec<(String, String)> = Vec::new();
        if let Some(Json::Object(p)) = v.get("Params") {
            for (k, v) in p {
                let t = match v {
                    Json::String(s) => s.clone(),
                    o => o.to_string(),
                };
                params.push((k.clone(), t));
            }
        }
        if let Some(Json::Object(p)) = v.get("MessageParams") {
            for (k, v) in p {
                params.push((k.clone(), message(lib, v)));
            }
        }
        s.push_str(&lib.text(k, &params));
    }
    if let Some(Json::Array(ch)) = v.get("Children") {
        for c in ch {
            s.push_str(&message(lib, c));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(
        t: proto::CustomUICommandType,
        sel: Option<&str>,
        data: Option<&str>,
        text: Option<&str>,
    ) -> proto::CustomUICommand {
        proto::CustomUICommand {
            r#type: t,
            selector: sel.map(str::to_owned),
            data: data.map(str::to_owned),
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn commands_build_and_change_a_page() {
        use proto::CustomUICommandType as T;
        let lib = Library::new(None);
        let mut p = Page::default();
        let m = proto::CustomPage {
            key: Some("Test".into()),
            is_initial: true,
            clear: true,
            lifetime: proto::CustomPageLifetime::CAN_DISMISS,
            commands: Some(vec![
                cmd(T::APPEND_INLINE, None, None, None),
                cmd(T::APPEND, None, None, Some("missing.ui")),
            ]),
            event_bindings: None,
        };
        p.apply(&lib, &m);
        assert!(p.roots.is_empty());
        // Inline documents at the top (no selector) are not how servers
        // build pages, but the selector path is what matters here.
        p.roots.push(instantiate(
            &super::super::parse::parse("Group #Box { Group #List { } }")
                .unwrap()
                .roots[0],
            &Ctx::root(lib.compile("x.ui", "").unwrap()),
            HashMap::new(),
        ));
        let m = proto::CustomPage {
            key: None,
            is_initial: false,
            clear: false,
            lifetime: proto::CustomPageLifetime::CAN_DISMISS,
            commands: Some(vec![
                cmd(
                    T::APPEND_INLINE,
                    Some("#List"),
                    None,
                    Some("Group { Label #Name { Text: \"a\"; } }"),
                ),
                cmd(
                    T::APPEND_INLINE,
                    Some("#List"),
                    None,
                    Some("Group { Label #Name { Text: \"b\"; } }"),
                ),
                cmd(
                    T::SET,
                    Some("#List[1] #Name.Text"),
                    Some("{\"0\": {\"RawText\": \"bee\"}}"),
                    None,
                ),
                cmd(
                    T::SET,
                    Some("#List[0].Visible"),
                    Some("{\"0\": false}"),
                    None,
                ),
            ]),
            event_bindings: Some(vec![proto::CustomUIEventBinding {
                r#type: proto::CustomUIEventBindingType::ACTIVATING,
                selector: Some("#List[1]".into()),
                data: Some("{\"Pick\": \"b\"}".into()),
                locks_interface: false,
            }]),
        };
        p.apply(&lib, &m);
        let list = &p.roots[0].children[0];
        assert_eq!(list.children.len(), 2);
        assert!(
            matches!(list.children[1].children[0].get("Text"), Some(Val::Str(s)) if s == "bee")
        );
        assert_eq!(
            list.children[0].get("Visible").and_then(Val::truthy),
            Some(false)
        );
        let (path, _) = p.find("#List[1]").unwrap();
        assert_eq!(p.activate(&path).as_deref(), Some("{\"Pick\":\"b\"}"));
    }
}
