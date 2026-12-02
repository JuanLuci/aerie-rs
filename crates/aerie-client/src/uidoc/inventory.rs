//! The inventory screen: Aerie's own layout (`assets/ui/Inventory.ui`) in
//! the game's interface language, with its rows of item slots made here
//! for the sections the server says the player has.

use std::collections::HashMap;

use super::Library;
use super::eval::{Ctx, Node, Val, instantiate};
use super::page::Page;

pub const DOC: &str = include_str!("../../assets/ui/Inventory.ui");
/// The pause menu (`assets/ui/Pause.ui`).
pub const PAUSE: &str = include_str!("../../assets/ui/Pause.ui");

/// The pause menu's page.
pub fn pause(lib: &Library) -> Option<Page> {
    let doc = lib.compile("Pause.ui", PAUSE)?;
    let ctx = Ctx::root(doc.clone());
    Some(Page {
        key: "Pause".into(),
        roots: doc
            .doc
            .roots
            .iter()
            .map(|r| instantiate(r, &ctx, HashMap::new()))
            .collect(),
        ..Default::default()
    })
}

/// A slot's side and the gap after it, in interface units.
pub const SLOT: f64 = 73.0;
pub const GAP: f64 = 4.0;
/// The sections the recipe list's slots and the chosen recipe's inputs use
/// (not inventory sections).
pub const RECIPES: i32 = -100;
pub const INPUTS: i32 = -101;
/// How many recipes the list shows.
pub const RECIPES_SHOWN: i32 = 12;

fn tuple(f: &[(&str, f64)]) -> Val {
    Val::Tuple(
        f.iter()
            .map(|(k, v)| (k.to_string(), Val::Num(*v)))
            .collect(),
    )
}

fn group(props: Vec<(String, Val)>, children: Vec<Node>) -> Node {
    Node {
        kind: "Group".into(),
        id: None,
        props,
        children,
    }
}

fn slot(section: i32, index: i32, last: bool) -> Node {
    Node {
        kind: "ItemSlot".into(),
        id: None,
        props: vec![
            (
                "Anchor".into(),
                tuple(&[("Width", SLOT), ("Right", if last { 0.0 } else { GAP })]),
            ),
            ("Section".into(), Val::Num(section as f64)),
            ("Index".into(), Val::Num(index as f64)),
        ],
        children: Vec::new(),
    }
}

/// Rows of `cols` slots for `count` slots of `section`.
fn rows(section: i32, count: i32, cols: i32) -> Vec<Node> {
    (0..(count + cols - 1) / cols)
        .map(|r| {
            let kids = (0..cols)
                .map(|c| r * cols + c)
                .filter(|i| *i < count)
                .map(|i| slot(section, i, (i + 1) % cols == 0))
                .collect();
            group(
                vec![
                    ("LayoutMode".into(), Val::Word("Left".into())),
                    ("Anchor".into(), tuple(&[("Height", SLOT), ("Bottom", GAP)])),
                ],
                kids,
            )
        })
        .collect()
}

/// The screen for a player with `storage` and `hotbar` slots and `recipes`
/// craftable things.
pub fn page(
    lib: &Library,
    storage: i32,
    hotbar: i32,
    recipes: i32,
    armor: i32,
    utility: i32,
) -> Option<Page> {
    let doc = lib.compile("Inventory.ui", DOC)?;
    let ctx = Ctx::root(doc.clone());
    let mut p = Page {
        key: "Inventory".into(),
        roots: doc
            .doc
            .roots
            .iter()
            .map(|r| instantiate(r, &ctx, HashMap::new()))
            .collect(),
        ..Default::default()
    };
    let root = &mut p.roots[0];
    if let Some(g) = root.find_mut("Grid") {
        g.children = rows(super::super::play::items::STORAGE, storage, 9);
    }
    if let Some(h) = root.find_mut("Hotbar") {
        h.children = (0..hotbar)
            .map(|i| slot(super::super::play::items::HOTBAR, i, i + 1 == hotbar))
            .collect();
    }
    if let Some(r) = root.find_mut("Recipes") {
        r.children = rows(RECIPES, recipes.min(RECIPES_SHOWN), 3);
    }
    // The armour down the left of the character, the utility slots under
    // it.
    if let Some(a) = root.find_mut("Armor") {
        a.children = (0..armor)
            .map(|i| {
                let mut s = slot(super::super::play::items::ARMOR, i, true);
                s.set(
                    "Anchor",
                    tuple(&[("Width", SLOT), ("Height", SLOT), ("Bottom", GAP)]),
                );
                s
            })
            .collect();
    }
    if let Some(u) = root.find_mut("Utility") {
        u.set(
            "Anchor",
            tuple(&[
                ("Width", utility.max(0) as f64 * (SLOT + GAP) - GAP),
                ("Height", SLOT),
            ]),
        );
        u.children = (0..utility)
            .map(|i| slot(super::super::play::items::UTILITY, i, i + 1 == utility))
            .collect();
    }
    Some(p)
}

/// A container's slots (`section`, `count` of them) in place of the
/// crafting panel's content, nine to a row.
pub fn container(p: &mut Page, section: i32, count: i32) {
    let Some(panel) = p.roots.first_mut().and_then(|r| r.find_mut("Crafting")) else {
        return;
    };
    if let Some(c) = panel.find_mut("Content") {
        c.set("LayoutMode", Val::Word("Top".into()));
        c.children = rows(section, count, 9);
    }
}

/// For a touch screen: the character panel left out, the other two
/// panels alone in the middle (they are drawn larger then).
pub fn compact(p: &mut Page) {
    let Some(root) = p.roots.first_mut() else {
        return;
    };
    if let Some(c) = root.find_mut("Character") {
        c.set("Visible", Val::Word("false".into()));
    }
    // Side by side: a phone is held sideways.
    if let Some(panels) = root.find_mut("Panels") {
        panels.set("Anchor", tuple(&[("Width", 1474.0), ("Height", 461.0)]));
    }
    for (id, left) in [("Crafting", 0.0), ("Storage", 747.0)] {
        if let Some(n) = root.find_mut(id) {
            n.set(
                "Anchor",
                tuple(&[
                    ("Left", left),
                    ("Top", 0.0),
                    ("Width", 727.0),
                    ("Height", 461.0),
                ]),
            );
        }
    }
    for id in ["Tabs", "Back", "Hints"] {
        if let Some(n) = root.find_mut(id) {
            n.set("Visible", Val::Word("false".into()));
        }
    }
}

fn label(text: &str, size: f64, color: [f32; 4], bold: bool) -> Node {
    Node {
        kind: "Label".into(),
        id: None,
        props: vec![
            ("Text".into(), Val::Str(text.to_owned())),
            (
                "Style".into(),
                Val::Tuple(vec![
                    ("FontSize".into(), Val::Num(size)),
                    ("TextColor".into(), Val::Color(color)),
                    ("RenderBold".into(), Val::Word(bold.to_string())),
                ]),
            ),
        ],
        children: Vec::new(),
    }
}

/// The chosen recipe: its name and one row per input (its picture, its
/// name, how many the player has of how many, green when enough).
pub fn show_recipe(p: &mut Page, name: &str, inputs: &[(String, i32, i32)]) {
    let Some(root) = p.roots.first_mut() else {
        return;
    };
    if let Some(n) = root.find_mut("RecipeName") {
        n.set("Text", Val::Str(name.to_owned()));
    }
    let Some(list) = root.find_mut("Ingredients") else {
        return;
    };
    let ok = crate::ui::theme::rgba(0x6cc070, 1.0);
    let short = crate::ui::theme::rgba(0xd9534f, 1.0);
    let grey = crate::ui::theme::rgba(0x96a9be, 1.0);
    list.children = inputs
        .iter()
        .enumerate()
        .map(|(i, (what, have, need))| {
            let mut s = slot(INPUTS, i as i32, false);
            s.set(
                "Anchor",
                tuple(&[("Width", 56.0), ("Height", 56.0), ("Right", 12.0)]),
            );
            let count = format!("{have}/{need}");
            let text = group(
                vec![
                    ("LayoutMode".into(), Val::Word("Top".into())),
                    ("FlexWeight".into(), Val::Num(1.0)),
                    ("Padding".into(), tuple(&[("Top", 8.0)])),
                ],
                vec![
                    label(what, 14.0, grey, false),
                    label(&count, 14.0, if have >= need { ok } else { short }, true),
                ],
            );
            group(
                vec![
                    ("LayoutMode".into(), Val::Word("Left".into())),
                    ("Anchor".into(), tuple(&[("Height", 56.0), ("Bottom", 8.0)])),
                ],
                vec![s, text],
            )
        })
        .collect();
}

/// Puts `text` in the label `id` (its `#Value` child when it has one).
pub fn set_text(p: &mut Page, id: &str, text: &str) {
    let Some(n) = p.roots.first_mut().and_then(|r| r.find_mut(id)) else {
        return;
    };
    let n = match n.kind.as_str() {
        "Label" => n,
        _ => match n.find_mut("Value") {
            Some(v) => v,
            None => return,
        },
    };
    n.set("Text", Val::Str(text.to_owned()));
}
