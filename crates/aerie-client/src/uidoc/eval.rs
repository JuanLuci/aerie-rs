//! Turns parsed interface documents into a tree of controls: references
//! resolved (`@Name`, `$Doc.@Name`, template parameters), tuples spread and
//! merged, arithmetic done, templates instantiated with their parameters
//! and the children an instance adds or fills in by id.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::parse::{Doc, Elem, Entry, Expr, Head};

/// A value ready to use.
#[derive(Clone, Debug)]
pub enum Val {
    Num(f64),
    Str(String),
    Color([f32; 4]),
    Word(String),
    /// A translation key.
    Text(String),
    /// Fields in order; a later field of the same name replaced the earlier.
    Tuple(Vec<(String, Val)>),
    /// An element (a template), with where it was written.
    Elem(Rc<Elem>, Rc<Ctx>),
    /// `[a, b, …]`.
    List(Vec<Val>),
    None,
}

impl Val {
    pub fn num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn field(&self, k: &str) -> Option<&Val> {
        match self {
            Val::Tuple(f) => f.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn fnum(&self, k: &str) -> Option<f64> {
        self.field(k).and_then(Val::num)
    }
    pub fn truthy(&self) -> Option<bool> {
        match self {
            Val::Word(w) if w == "true" => Some(true),
            Val::Word(w) if w == "false" => Some(false),
            _ => None,
        }
    }
    pub fn word(&self) -> Option<&str> {
        match self {
            Val::Word(w) => Some(w),
            _ => None,
        }
    }
}

/// A document with its imports, its definitions evaluated once.
pub struct DocCtx {
    pub path: String,
    pub doc: Doc,
    pub imports: HashMap<String, Rc<DocCtx>>,
    memo: RefCell<HashMap<String, Val>>,
}

impl DocCtx {
    pub fn new(path: String, doc: Doc, imports: HashMap<String, Rc<DocCtx>>) -> Rc<Self> {
        Rc::new(Self {
            path,
            doc,
            imports,
            memo: RefCell::new(HashMap::new()),
        })
    }

    /// The definition `name`, evaluated in the document's own scope.
    pub fn def(self: &Rc<Self>, name: &str) -> Val {
        if let Some(v) = self.memo.borrow().get(name) {
            return v.clone();
        }
        let Some((_, e)) = self.doc.defs.iter().rev().find(|(n, _)| n == name) else {
            return Val::None;
        };
        // Against a definition that names itself.
        self.memo.borrow_mut().insert(name.to_owned(), Val::None);
        let v = eval(e, &Ctx::root(self.clone()));
        self.memo.borrow_mut().insert(name.to_owned(), v.clone());
        v
    }
}

/// Where a value is evaluated: a document and the template parameters in
/// scope (innermost first).
pub struct Ctx {
    pub doc: Rc<DocCtx>,
    params: HashMap<String, Val>,
    parent: Option<Rc<Ctx>>,
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ctx({})", self.doc.path)
    }
}

impl Ctx {
    pub fn root(doc: Rc<DocCtx>) -> Rc<Ctx> {
        Rc::new(Ctx {
            doc,
            params: HashMap::new(),
            parent: None,
        })
    }
    fn with(self: &Rc<Self>, params: HashMap<String, Val>) -> Rc<Ctx> {
        Rc::new(Ctx {
            doc: self.doc.clone(),
            params,
            parent: Some(self.clone()),
        })
    }
    fn lookup(&self, name: &str) -> Val {
        if let Some(v) = self.params.get(name) {
            return v.clone();
        }
        match &self.parent {
            Some(p) => p.lookup(name),
            None => self.doc.def(name),
        }
    }
}

pub fn eval(e: &Expr, ctx: &Rc<Ctx>) -> Val {
    match e {
        Expr::Num(n) => Val::Num(*n),
        Expr::Str(s) => Val::Str(s.clone()),
        Expr::Color(c) => Val::Color(*c),
        Expr::Word(w) => Val::Word(w.clone()),
        Expr::Text(k) => Val::Text(k.clone()),
        Expr::Ref { doc: None, name } => {
            let v = ctx.lookup(name);
            if matches!(v, Val::None) {
                log::debug!("{}: @{name} is not defined", ctx.doc.path);
            }
            v
        }
        Expr::Ref { doc: Some(d), name } => match ctx.doc.imports.get(d) {
            Some(dc) => {
                let v = dc.def(name);
                if matches!(v, Val::None) {
                    log::debug!(
                        "{}: ${d}.@{name} is not defined in {}",
                        ctx.doc.path,
                        dc.path
                    );
                }
                v
            }
            None => {
                log::debug!("{}: no import ${d} (for @{name})", ctx.doc.path);
                Val::None
            }
        },
        Expr::Tuple(entries) => {
            let mut out: Vec<(String, Val)> = Vec::new();
            let put = |k: String, v: Val, out: &mut Vec<(String, Val)>| {
                out.retain(|(n, _)| *n != k);
                out.push((k, v));
            };
            for en in entries {
                match en {
                    Entry::Field(k, v) => put(k.clone(), eval(v, ctx), &mut out),
                    Entry::Spread(v) => {
                        if let Val::Tuple(f) = eval(v, ctx) {
                            for (k, v) in f {
                                put(k, v, &mut out);
                            }
                        }
                    }
                }
            }
            Val::Tuple(out)
        }
        Expr::Elem(el) => Val::Elem(Rc::new((**el).clone()), ctx.clone()),
        Expr::List(items) => Val::List(items.iter().map(|e| eval(e, ctx)).collect()),
        Expr::Op(a, op, b) => match (eval(a, ctx), eval(b, ctx)) {
            (Val::Num(x), Val::Num(y)) => Val::Num(match op {
                '+' => x + y,
                '-' => x - y,
                '*' => x * y,
                '/' if y != 0.0 => x / y,
                _ => x,
            }),
            (x, _) => x,
        },
    }
}

/// A control of a page.
#[derive(Clone, Debug)]
pub struct Node {
    pub kind: String,
    pub id: Option<String>,
    pub props: Vec<(String, Val)>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn get(&self, k: &str) -> Option<&Val> {
        self.props
            .iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v)
    }
    pub fn set(&mut self, k: &str, v: Val) {
        self.props.retain(|(n, _)| n != k);
        self.props.push((k.to_owned(), v));
    }
    /// The first control below this one (or this one) with the id.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.id.as_deref() == Some(id) {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }
}

/// Builds the control `el` describes in `ctx`; `given` are parameters an
/// instance passed (they win over the element's own defaults).
pub fn instantiate(el: &Elem, ctx: &Rc<Ctx>, given: HashMap<String, Val>) -> Node {
    match &el.head {
        Head::Template { doc, name } => {
            let t = eval(
                &Expr::Ref {
                    doc: doc.clone(),
                    name: name.clone(),
                },
                ctx,
            );
            // The instance's parameters, in the caller's scope.
            let mut params: HashMap<String, Val> = el
                .params
                .iter()
                .map(|(k, e)| (k.clone(), eval(e, ctx)))
                .collect();
            params.extend(given);
            let mut node = match &t {
                Val::Elem(tel, tctx) => instantiate(tel, tctx, params.clone()),
                _ => Node {
                    kind: "Group".into(),
                    id: None,
                    props: Vec::new(),
                    children: Vec::new(),
                },
            };
            if el.id.is_some() {
                node.id = el.id.clone();
            }
            let inner = ctx.with(params);
            apply(&mut node, el, &inner);
            node
        }
        Head::Kind(_) | Head::Child => {
            // The element's own parameters are defaults the given ones replace.
            let mut params: HashMap<String, Val> = HashMap::new();
            let scope = ctx.with(HashMap::new());
            for (k, e) in &el.params {
                if !given.contains_key(k) {
                    let v = eval(e, &scope);
                    params.insert(k.clone(), v);
                }
            }
            params.extend(given);
            let inner = ctx.with(params);
            let kind = match &el.head {
                Head::Kind(k) => k.clone(),
                _ => "Group".into(),
            };
            let mut node = Node {
                kind,
                id: el.id.clone(),
                props: Vec::new(),
                children: Vec::new(),
            };
            apply(&mut node, el, &inner);
            node
        }
    }
}

/// Puts `el`'s properties on `node` and adds its children, filling in a
/// child of the template where `el` names one by id (`#Title { … }`).
/// A picture path written in the document at `doc` (a file path), made
/// relative to the interface root: the official documents name their
/// pictures from their own folder (`Pages/RespawnPage.ui` names
/// `RespawnPageSkull.png`, which is `Pages/RespawnPageSkull.png`).
fn from_doc(doc: &str, path: &str) -> String {
    match doc.rsplit_once('/') {
        Some((dir, _)) if !path.starts_with('/') && !dir.is_empty() => format!("{dir}/{path}"),
        _ => path.to_owned(),
    }
}

/// The picture paths of a property's value (`Background` and the texture
/// properties, or a tuple's `TexturePath`) resolved from the document.
fn pictures_from(doc: &str, key: &str, v: Val) -> Val {
    const PICTURES: [&str; 3] = ["Background", "TexturePath", "MaskTexturePath"];
    match v {
        Val::Str(p) if PICTURES.contains(&key) => Val::Str(from_doc(doc, &p)),
        Val::Tuple(fields) if PICTURES.contains(&key) => Val::Tuple(
            fields
                .into_iter()
                .map(|(f, fv)| {
                    let fv = pictures_from(doc, &f, fv);
                    (f, fv)
                })
                .collect(),
        ),
        v => v,
    }
}

fn apply(node: &mut Node, el: &Elem, ctx: &Rc<Ctx>) {
    for (k, e) in &el.props {
        let v = pictures_from(&ctx.doc.path, k, eval(e, ctx));
        // A tuple property merges into the template's (an instance's
        // `Anchor: (…)` keeps what it does not say).
        node.set(k, v);
    }
    for c in &el.children {
        if c.head == Head::Child
            && let Some(id) = &c.id
            && let Some(target) = node.find_mut(id)
        {
            apply(target, c, ctx);
            continue;
        }
        node.children.push(instantiate(c, ctx, HashMap::new()));
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::parse;
    use super::*;

    #[test]
    fn pictures_are_named_from_their_documents_folder() {
        assert_eq!(
            from_doc("Pages/RespawnPage.ui", "Skull.png"),
            "Pages/Skull.png"
        );
        assert_eq!(from_doc("Common.ui", "Skull.png"), "Skull.png");
        assert_eq!(
            from_doc("Pages/A.ui", "/Common/UI/X.png"),
            "/Common/UI/X.png"
        );
        let bg = Val::Tuple(vec![
            ("TexturePath".into(), Val::Str("Bg.png".into())),
            ("Border".into(), Val::Num(4.0)),
        ]);
        let Val::Tuple(f) = pictures_from("Pages/A.ui", "Background", bg) else {
            panic!()
        };
        assert!(matches!(&f[0].1, Val::Str(p) if p == "Pages/Bg.png"));
        assert!(matches!(
            pictures_from("Pages/A.ui", "Text", Val::Str("x.png".into())),
            Val::Str(p) if p == "x.png"
        ));
    }

    fn ctx(src: &str, imports: &[(&str, &str)]) -> Rc<DocCtx> {
        let imp = imports
            .iter()
            .map(|(n, s)| {
                (
                    n.to_string(),
                    DocCtx::new(n.to_string(), parse(s).unwrap(), HashMap::new()),
                )
            })
            .collect();
        DocCtx::new("page".into(), parse(src).unwrap(), imp)
    }

    #[test]
    fn products_before_sums() {
        let d = ctx(
            "@A = 2 + 3 * 4; @B = 3 * 4 + 2; @C = 20 / 4 - 1; @D = 10 - 2 * 3; @E = 74 + (2 * 2); @F = (3 + 4) * 2;",
            &[],
        );
        let c = Ctx::root(d);
        let n = |k: &str| {
            eval(
                &Expr::Ref {
                    doc: None,
                    name: k.into(),
                },
                &c,
            )
            .num()
        };
        assert_eq!(n("A"), Some(14.0));
        assert_eq!(n("B"), Some(14.0));
        assert_eq!(n("C"), Some(4.0));
        assert_eq!(n("D"), Some(4.0));
        assert_eq!(n("E"), Some(78.0));
        assert_eq!(n("F"), Some(14.0));
    }

    #[test]
    fn templates_take_parameters_and_fill_children_by_id() {
        let common = r#"
            @Height = 40;
            @Big = @Height * 2 + 4;
            @Style = (FontSize: 16, Color: #ffffff);
            @Button = TextButton {
              @Text = "";
              @Anchor = ();
              Anchor: (...@Anchor, Height: @Height);
              Text: @Text;
            };
            @Box = Group {
              Group #Title { Anchor: (Height: 38); }
              Group #Content { LayoutMode: Top; }
            };"#;
        let page = r#"
            $C = "common";
            $C.@Box {
              #Title { Label { Text: %a.b; Style: (...$C.@Style, FontSize: 20); } }
              #Content { $C.@Button #Ok { @Text = "OK"; @Anchor = (Width: 100); } }
            }"#;
        let d = ctx(page, &[("C", common)]);
        let root = instantiate(&d.doc.roots[0], &Ctx::root(d.clone()), HashMap::new());
        let title = &root.children[0];
        assert_eq!(title.id.as_deref(), Some("Title"));
        let label = &title.children[0];
        assert!(matches!(label.get("Text"), Some(Val::Text(k)) if k == "a.b"));
        assert_eq!(label.get("Style").unwrap().fnum("FontSize"), Some(20.0));
        let ok = &root.children[1].children[0];
        assert_eq!(ok.id.as_deref(), Some("Ok"));
        assert!(matches!(ok.get("Text"), Some(Val::Str(s)) if s == "OK"));
        let a = ok.get("Anchor").unwrap();
        assert_eq!(
            (a.fnum("Width"), a.fnum("Height")),
            (Some(100.0), Some(40.0))
        );
        let c = d.imports.get("C").unwrap();
        assert_eq!(c.def("Big").num(), Some(84.0));
    }
}
