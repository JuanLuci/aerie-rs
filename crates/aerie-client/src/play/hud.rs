//! What is drawn over the world while playing: the crosshair, the outline
//! of the block aimed at, the hotbar along the bottom, and the inventory
//! screen. Laid out in dp with the UI toolkit; the hotbar's slots and the
//! inventory's are hit areas (`Play::press`).

use super::items::{HOTBAR, STORAGE, UTILITY, display_name};
use super::{Play, craft};
use crate::gfx::UiVertex;
use crate::input::Controls;
use crate::ui::theme::Color;
use crate::ui::{Face, Rect, Style, Ui};

/// A slot's side, dp.
const SLOT: f32 = 44.0;
const GAP: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// A slot: section, index.
    Slot(i32, i32),
    /// The inventory's close button.
    Close,
    /// The inventory panel itself (a tap there does nothing).
    Panel,
    /// A control of the server's page (an index into `Play::page_paths`).
    Page(usize),
    /// The chat button (touch).
    Chat,
    /// The pause button (touch).
    PauseButton,
    /// Switches between first and third person (touch screens).
    CameraButton,
    /// A button of the pause menu: back, touch controls, leave.
    Pause(u8),
    /// A recipe of the pocket crafting list.
    Recipe(i32),
    /// The craft button.
    Craft,
    /// The interaction prompt (touch): use the block aimed at.
    Use,
    /// The frame rate in the corner: shows the graph and the debug screen.
    Perf,
}

fn white(a: f32) -> Color {
    [1.0, 1.0, 1.0, a]
}
fn black(a: f32) -> Color {
    [0.0, 0.0, 0.0, a]
}

/// The hit flash and the low-health vignette over the whole screen, under
/// the rest of the HUD (spec client-20), each the game's own picture at the
/// opacity the feedback gives it. A missing picture is skipped.
fn screen_effects(ui: &mut Ui<Hit>, p: &Play, size: (f32, f32)) {
    let f = &p.feedback;
    for (path, opacity) in [
        ("/Common/UI/HealthAlertScreenEffect.png", f.vignette),
        ("/Common/UI/DamageScreenEffect.png", f.flash),
    ] {
        if opacity <= 0.0 {
            continue;
        }
        match p.ui.picture(path) {
            Some(pic) => ui.image_px((0.0, 0.0), size, pic.a, pic.b, white(opacity.min(1.0))),
            None => log::debug!("Missing damage asset {path}"),
        }
    }
}

pub fn draw(p: &mut Play, size: (f32, f32), c: &Controls) -> Vec<UiVertex> {
    let mut ui: Ui<Hit> = Ui::new(size, false);
    ui.set_insets(crate::platform::safe_insets());
    // Set again below while the inventory shows the character.
    p.preview = None;
    screen_effects(&mut ui, p, size);
    nameplates(&mut ui, p, size, c);
    perf(&mut ui, p, c.touch_seen);
    if !p.wants_pointer() {
        crosshair(&mut ui);
        if let Some(h) = p.hint.clone() {
            prompt(&mut ui, &h, c.touch_seen);
        }
    }
    let fsize = size;
    if !p.inventory_open {
        hotbar(&mut ui, p);
    }
    if p.inventory_open {
        if !inventory_doc(&mut ui, p, fsize, c.touch_seen) {
            hotbar(&mut ui, p);
            inventory(&mut ui, p);
        }
    } else {
        let open = p.chat_input.is_some();
        chat(&mut ui, p, open);
        if let Some(line) = p.chat_input.clone() {
            chat_input(&mut ui, &line);
        } else if c.touch_seen {
            chat_button(&mut ui);
            pause_button(&mut ui);
            camera_button(&mut ui);
        } else {
            hints(&mut ui, &[("Chat", "ENTER"), ("Inventory", "TAB")]);
        }
    }
    if p.page.is_some() {
        page(&mut ui, p, fsize, c.touch_seen);
    } else if p.paused {
        pause_menu(&mut ui, p, fsize, c.touch_seen);
    }
    let (verts, hits) = ui.finish();
    p.hud_hits = hits;
    verts
}

/// The picture of an item, from the top of the assets.
fn item_icon(p: &Play, id: &str) -> Option<String> {
    p.items
        .types
        .get(id)
        .and_then(|t| t.icon.clone())
        .map(|i| format!("Common/{}", i.trim_start_matches('/')))
}

/// What an inventory slot shows, for the interface documents.
fn slot_view(p: &Play, section: i32, index: i32) -> crate::uidoc::view::SlotView {
    use crate::uidoc::inventory::{INPUTS, RECIPES};
    use crate::uidoc::view::SlotView;
    if section == RECIPES {
        let list = p.crafting.pocket();
        let Some(r) = list.get(index as usize) else {
            return SlotView::default();
        };
        return SlotView {
            icon: item_icon(p, &r.output.0),
            name: Some(p.item_name(&r.output.0)),
            quantity: r.output.1,
            lit: p.crafting.selected.as_deref() == Some(r.id.as_str()),
            wear: None,
        };
    }
    if section == INPUTS {
        let Some((need, _)) = p
            .crafting
            .chosen()
            .and_then(|r| r.inputs.get(index as usize))
        else {
            return SlotView::default();
        };
        let icon = match need {
            craft::Need::Item(i) => item_icon(p, i),
            craft::Need::Resource(r) => p
                .crafting
                .resources
                .get(r)
                .cloned()
                .flatten()
                .map(|i| format!("Common/{}", i.trim_start_matches('/'))),
            craft::Need::Tag(_) => None,
        };
        return SlotView {
            icon,
            ..Default::default()
        };
    }
    let lit = p.picked == Some((section, index))
        || (section == HOTBAR && index == p.shown_slot() && p.picked.is_none());
    let Some(stack) = p.items.stack(section, index) else {
        return SlotView {
            lit,
            ..Default::default()
        };
    };
    let icon = p
        .items
        .types
        .get(&stack.id)
        .and_then(|t| t.icon.clone())
        .map(|i| format!("Common/{}", i.trim_start_matches('/')));
    let wear = (stack.max_durability > 0.0 && stack.durability < stack.max_durability)
        .then(|| (stack.durability / stack.max_durability).clamp(0.0, 1.0) as f32);
    SlotView {
        icon,
        name: Some(display_name(&stack.id)),
        quantity: stack.quantity,
        lit,
        wear,
    }
}

/// The inventory screen drawn from its document (`uidoc::inventory`); false
/// when the documents are not there (no assets).
fn inventory_doc(ui: &mut Ui<Hit>, p: &mut Play, size: (f32, f32), touch: bool) -> bool {
    use crate::uidoc::inventory;
    // A chest open: its slots where the recipes are (the key tells the
    // screens apart).
    let chest = p
        .container
        .as_ref()
        .map(|(id, _)| (*id, p.items.sections.get(id).map_or(0, |s| s.capacity)));
    let cap = |s: i32, or: i32| p.items.sections.get(&s).map_or(or, |s| s.capacity);
    let counts = (
        cap(STORAGE, 36),
        p.items.hotbar_size(),
        match chest {
            Some((id, cap)) => -1 - id * 1000 - cap,
            None => p.crafting.pocket().len() as i32,
        },
        cap(crate::play::items::ARMOR, 4).clamp(0, 8),
        cap(crate::play::items::UTILITY, 3).clamp(0, 8),
    );
    if p.inventory_screen.as_ref().map(|s| s.1) != Some(counts) {
        let recipes = if chest.is_some() { 0 } else { counts.2 };
        p.inventory_screen = inventory::page(
            &p.ui, counts.0, counts.1, recipes, counts.3, counts.4,
        )
        .map(|mut pg| {
            if let Some((id, cap)) = chest {
                inventory::container(&mut pg, id, cap);
            }
            if touch {
                inventory::compact(&mut pg);
            }
            (pg, counts)
        });
    }
    let Some((mut page, _)) = p.inventory_screen.take() else {
        return false;
    };
    inventory::set_text(&mut page, "Name", &p.name);
    // A bench's own name over its recipes.
    let bench = p.crafting.bench.as_ref();
    let named = bench
        .and_then(|b| b.name.as_deref())
        .map(|k| k.trim_start_matches("server."))
        .map(|k| format!("server.{k}"))
        .filter(|k| p.ui.has_text(k));
    let chest_item = p.container.as_ref().map(|(_, i)| i.clone());
    let title = match (
        named,
        bench
            .and_then(|b| b.item.clone())
            .or(chest_item.clone().flatten()),
    ) {
        _ if chest_item.as_ref().is_some_and(|i| i.is_none()) => "Container".to_owned(),
        (Some(k), _) => p.ui.text(&k, &[]),
        (None, Some(item)) => p.item_name(&item),
        (None, None) => "Pocket Crafting".to_owned(),
    };
    inventory::set_text(&mut page, "CraftTitle", &title);
    for (id, stat, pct) in [
        ("Health", "Health", false),
        ("Stamina", "Stamina", false),
        ("Mana", "Mana", false),
    ] {
        let _ = pct;
        if let Some(b) = p.stats.get(stat) {
            inventory::set_text(&mut page, id, &format!("{:.0}/{:.0}", b.value, b.max));
        }
    }
    // The chosen recipe (the first, until one is tapped).
    if p.crafting.chosen().is_none() {
        p.crafting.selected = p.crafting.pocket().first().map(|r| r.id.clone());
    }
    let shown = p.crafting.chosen().map(|r| {
        let inputs: Vec<(String, i32, i32)> = r
            .inputs
            .iter()
            .map(|(need, q)| {
                let name = match need {
                    craft::Need::Item(i) => p.item_name(i),
                    craft::Need::Resource(r) => {
                        format!("Any {}", crate::play::items::display_name(r))
                    }
                    craft::Need::Tag(t) => format!("Tag {t}"),
                };
                (name, p.crafting.have(need, &p.items), *q)
            })
            .collect();
        (p.item_name(&r.output.0), inputs)
    });
    match &shown {
        Some((name, inputs)) => inventory::show_recipe(&mut page, name, inputs),
        None => inventory::show_recipe(&mut page, "", &[]),
    }
    let items = |sec: i32, i: i32| slot_view(p, sec, i);
    let scale = screen_scale(&p.ui, &page.roots, size, touch);
    let drawn = crate::uidoc::view::draw_at(&p.ui, ui, &page.roots, size, None, &items, scale);
    // Where the character's model goes (the renderer draws it there).
    p.preview = drawn
        .boxes
        .iter()
        .find(|(_, id)| id == "Preview")
        .map(|(b, _)| [b.x, b.y, b.w, b.h])
        .filter(|r| r[2] > 1.0 && r[3] > 1.0);
    // Each stat's icon in its swatch (the stat's box comes first, then
    // the swatch inside it).
    let mut stat = None;
    for (b, id) in &drawn.boxes {
        match id.as_str() {
            "Health" | "Stamina" | "Mana" | "Defense" => stat = Some(id.clone()),
            "Swatch" => {
                let r = px_rect(ui, *b);
                let c = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                let s = r.w.min(r.h) * 0.85;
                match stat.take().as_deref() {
                    Some("Health") => heart(ui, c, s),
                    Some("Stamina") => bolt(ui, c, s),
                    Some("Mana") => drop_icon(ui, c, s, rgba_hud(0x4a90d9)),
                    Some("Defense") => shield(ui, c, s, rgba_hud(0x8a9bb0)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    // The panels first: what is on them is found before them.
    for (b, id) in &drawn.boxes {
        if matches!(id.as_str(), "Character" | "Crafting" | "Storage") {
            ui.hit(px_rect(ui, *b), Hit::Panel);
        }
    }
    for (b, path) in &drawn.hits {
        let n = node_at(&page, path);
        let num = |k: &str| {
            n.and_then(|n| n.get(k))
                .and_then(|v| v.num())
                .unwrap_or(0.0) as i32
        };
        let slot = n.is_some_and(|n| n.kind == "ItemSlot");
        let sec = num("Section");
        // An empty armour slot shows what goes in it.
        if slot && sec == crate::play::items::ARMOR && p.items.stack(sec, num("Index")).is_none() {
            armour_outline(ui, px_rect(ui, *b), num("Index"));
        }
        if slot && sec > inventory::RECIPES {
            ui.hit(px_rect(ui, *b), Hit::Slot(sec, num("Index")));
        } else if slot && sec == inventory::RECIPES {
            ui.hit(px_rect(ui, *b), Hit::Recipe(num("Index")));
        } else if n.and_then(|n| n.id.as_deref()) == Some("Craft") {
            ui.hit(px_rect(ui, *b), Hit::Craft);
        }
    }
    p.inventory_screen = Some((page, counts));
    true
}

fn node_at<'a>(
    page: &'a crate::uidoc::page::Page,
    path: &[usize],
) -> Option<&'a crate::uidoc::eval::Node> {
    page.node(path)
}

/// The desktop's scale, or on a touch screen the one that fills it.
fn screen_scale(
    lib: &crate::uidoc::Library,
    roots: &[crate::uidoc::eval::Node],
    size: (f32, f32),
    touch: bool,
) -> f32 {
    if touch {
        crate::uidoc::view::fit_scale(lib, roots, size)
    } else {
        crate::uidoc::view::scale_for(size)
    }
}

/// A box in pixels as the toolkit's rectangle (dp).
fn px_rect(ui: &Ui<Hit>, b: crate::uidoc::view::Bx) -> Rect {
    let s = ui.scale();
    Rect::new(b.x / s, b.y / s, b.w / s, b.h / s)
}

/// The pause menu over everything.
fn pause_menu(ui: &mut Ui<Hit>, p: &mut Play, size: (f32, f32), touch: bool) {
    if p.pause_page.is_none() {
        p.pause_page = crate::uidoc::inventory::pause(&p.ui);
    }
    let Some(page) = p.pause_page.take() else {
        return;
    };
    let items = |_: i32, _: i32| crate::uidoc::view::SlotView::default();
    let scale = screen_scale(&p.ui, &page.roots, size, touch);
    let drawn = crate::uidoc::view::draw_at(&p.ui, ui, &page.roots, size, None, &items, scale);
    let s = ui.scale();
    ui.hit(Rect::new(0.0, 0.0, size.0 / s, size.1 / s), Hit::Panel);
    for (b, path) in drawn.hits {
        let which = match page.node(&path).and_then(|n| n.id.as_deref()) {
            Some("Resume") => 0,
            Some("Controls") => 1,
            Some("Leave") => 2,
            _ => continue,
        };
        ui.hit(px_rect(ui, b), Hit::Pause(which));
    }
    p.pause_page = Some(page);
}

/// The pause button (a phone has no escape key), right of the chat's.
/// The camera button, right of the pause button: first or third person
/// (a phone has no V key). A camera: body, lens and viewfinder.
fn camera_button(ui: &mut Ui<Hit>) {
    let safe = ui.safe();
    let r = Rect::new(safe.x + 102.0, safe.y + 10.0, 40.0, 32.0);
    ui.rounded(r, 4.0, tone::plate());
    ui.border(r, 4.0, 1.0, tone::edge());
    let body = Rect::new(r.x + 9.0, r.y + 10.0, 22.0, 14.0);
    ui.rounded(body, 3.0, white(0.85));
    ui.fill(Rect::new(r.x + 13.0, r.y + 7.0, 7.0, 4.0), white(0.85));
    ui.disc((r.x + 20.0, r.y + 17.0), 4.5, tone::plate());
    ui.disc((r.x + 20.0, r.y + 17.0), 2.5, white(0.85));
    ui.hit(r, Hit::CameraButton);
}

fn pause_button(ui: &mut Ui<Hit>) {
    let safe = ui.safe();
    let r = Rect::new(safe.x + 56.0, safe.y + 10.0, 40.0, 32.0);
    ui.rounded(r, 4.0, tone::plate());
    ui.border(r, 4.0, 1.0, tone::edge());
    for dx in [14.0, 22.0] {
        ui.fill(Rect::new(r.x + dx, r.y + 9.0, 4.0, 14.0), white(0.85));
    }
    ui.hit(r, Hit::PauseButton);
}

/// The section a server page's slots that name an item go in.
const PAGE_ITEMS: i32 = -900;

/// Each `ItemSlot` under `n` that names an item (`ItemId`, and maybe a
/// `Quantity`) gets a place in `named` and points at it.
fn number_named_slots(n: &mut crate::uidoc::eval::Node, named: &mut Vec<(String, i32)>) {
    use crate::uidoc::eval::Val;
    if n.kind == "ItemSlot" {
        let id = match n.get("ItemId") {
            Some(Val::Str(s) | Val::Text(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        if let Some(id) = id {
            let quantity = match n.get("Quantity") {
                Some(Val::Num(q)) => *q as i32,
                Some(Val::Str(q) | Val::Text(q)) => q.trim().parse().unwrap_or(1),
                _ => 1,
            };
            // Its count shown elsewhere (the page's own label).
            let shown = !matches!(n.get("ShowQuantity"), Some(Val::Word(w)) if w == "false");
            let quantity = if shown { quantity } else { 1 };
            n.set("Section", Val::Num(PAGE_ITEMS as f64));
            n.set("Index", Val::Num(named.len() as f64));
            named.push((id, quantity));
        }
    }
    for c in &mut n.children {
        number_named_slots(c, named);
    }
}

/// The server's page over everything, its buttons hits.
fn page(ui: &mut Ui<Hit>, p: &mut Play, size: (f32, f32), touch: bool) {
    let Some(mut page) = p.page.take() else {
        return;
    };
    // Slots the server fills by item id (the respawn page's dropped
    // items): numbered in a section of the page's own.
    let mut named = Vec::new();
    for r in &mut page.roots {
        number_named_slots(r, &mut named);
    }
    let items = |sec: i32, i: i32| match named.get(i as usize).filter(|_| sec == PAGE_ITEMS) {
        Some((id, quantity)) => crate::uidoc::view::SlotView {
            icon: item_icon(p, id),
            name: Some(p.item_name(id)),
            quantity: *quantity,
            ..Default::default()
        },
        None => slot_view(p, sec, i),
    };
    let scale = screen_scale(&p.ui, &page.roots, size, touch);
    let drawn = crate::uidoc::view::draw_at(&p.ui, ui, &page.roots, size, None, &items, scale);
    p.page_paths.clear();
    // Everything under the page is covered: a tap there goes nowhere.
    let s = ui.scale();
    ui.hit(Rect::new(0.0, 0.0, size.0 / s, size.1 / s), Hit::Panel);
    for (b, path) in drawn.hits {
        let i = p.page_paths.len();
        p.page_paths.push(path);
        ui.hit(px_rect(ui, b), Hit::Page(i));
    }
    p.page = Some(page);
}

/// The frame rate in the top left corner; under it, when asked, the last
/// frames' times as bars, and the debug screen's lines.
fn perf(ui: &mut Ui<Hit>, p: &Play, touch: bool) {
    let safe = ui.safe();
    // On a touch screen the chat, pause and camera buttons hold the
    // corner: right of them, level with them.
    let (x, y) = if touch {
        (safe.x + 150.0, safe.y + 18.0)
    } else {
        (safe.x + 6.0, safe.y + 6.0)
    };
    let f = &p.perf;
    let st = Style::new(Face::SemiBold, 10.0, white(0.95));
    let text = format!("{:.0} FPS", f.fps);
    let w = ui.measure(st, &text);
    let r = Rect::new(x, y, w + 10.0, 16.0);
    ui.rounded(r, 3.0, black(0.45));
    ui.text(x + 5.0, y + 2.0, st, &text);
    // Tapped (or clicked) to show more.
    ui.hit(
        Rect::new(r.x - 6.0, r.y - 6.0, r.w + 12.0, r.h + 12.0),
        Hit::Perf,
    );
    let mut y = y + 20.0;
    if f.graph {
        // One bar a frame, 2 px a ms up to 50 ms; lines at 60 and 30 fps.
        let (gw, gh) = (f.frames.len().max(1) as f32, 60.0);
        let g = Rect::new(x, y, gw + 4.0, gh + 4.0);
        ui.fill(g, black(0.45));
        let n = f.frames.len();
        for (k, ms) in f.frames.iter().enumerate() {
            let h = (ms * 1.2).min(gh);
            let col = if *ms <= 17.0 {
                rgba_hud(0x6cc070)
            } else if *ms <= 34.0 {
                rgba_hud(0xe9b934)
            } else {
                rgba_hud(0xd9364f)
            };
            let bx = x + 2.0 + (k + crate::play::debug::GRAPH_FRAMES - n) as f32
                - (crate::play::debug::GRAPH_FRAMES - n) as f32;
            ui.fill(Rect::new(bx, y + 2.0 + gh - h, 1.0, h), col);
        }
        for ms in [1000.0 / 60.0, 1000.0 / 30.0] {
            ui.fill(
                Rect::new(x + 2.0, y + 2.0 + gh - ms * 1.2, gw, 0.5),
                white(0.35),
            );
        }
        let small = Style::new(Face::Regular, 8.0, white(0.85));
        let line = format!(
            "frame {:.1} ms (worst {:.0}) · cpu {:.1} ms · gpu {}",
            f.frames.back().copied().unwrap_or(0.0),
            f.worst(),
            f.cpu_ms,
            f.gpu_ms.map_or("–".to_owned(), |g| format!("{g:.1} ms")),
        );
        ui.text(x + 4.0, y + gh + 6.0, small, &line);
        y += gh + 20.0;
    }
    if f.screen {
        let st = Style::new(Face::Regular, 9.0, white(0.95));
        let lh = ui.line_h(st) + 1.0;
        let w = p
            .debug_lines
            .iter()
            .map(|l| ui.measure(st, l))
            .fold(0.0, f32::max);
        ui.fill(
            Rect::new(x, y, w + 10.0, lh * p.debug_lines.len() as f32 + 6.0),
            black(0.45),
        );
        for (k, l) in p.debug_lines.iter().enumerate() {
            ui.text(x + 5.0, y + 3.0 + k as f32 * lh, st, l);
        }
    }
}

fn rgba_hud(c: u32) -> Color {
    crate::ui::theme::rgba(c, 1.0)
}

/// Names over the entities that have one, nearest last (on top).
fn nameplates(ui: &mut Ui<Hit>, p: &Play, size: (f32, f32), c: &Controls) {
    use glam::{Mat4, Vec3};
    // From the camera (behind the player in third person).
    let (eye, yaw, pitch) = p.camera.unwrap_or((c.eye(), c.yaw, c.pitch));
    let view = Mat4::look_to_rh(eye, crate::gfx::look_dir(yaw, pitch), Vec3::Y);
    let aspect = size.0 / size.1.max(1.0);
    let proj = Mat4::perspective_rh(super::fov_y().to_radians(), aspect, 0.1, 2000.0);
    let vp = proj * view;
    let mut list: Vec<&(Vec3, String)> = p
        .nameplates
        .iter()
        .filter(|(at, _)| at.distance(eye) < 32.0)
        .collect();
    list.sort_by(|a, b| b.0.distance(eye).total_cmp(&a.0.distance(eye)));
    let s = ui.scale().max(0.01);
    for (at, name) in list {
        let q = vp * at.extend(1.0);
        if q.w <= 0.05 {
            continue;
        }
        let x = (q.x / q.w * 0.5 + 0.5) * size.0 / s;
        let y = (0.5 - q.y / q.w * 0.5) * size.1 / s;
        let st = Style::new(Face::SemiBold, 9.0, white(0.95));
        let w = ui.measure(st, name);
        ui.rounded(
            Rect::new(x - w / 2.0 - 4.0, y - 13.0, w + 8.0, 13.0),
            2.0,
            black(0.4),
        );
        ui.text(x - w / 2.0, y - 12.0, st, name);
    }
    // Damage numbers: bold, in their colour, fading as they rise.
    for (at, text, col, k) in &p.combat_texts {
        if at.distance(eye) > 32.0 {
            continue;
        }
        let q = vp * at.extend(1.0);
        if q.w <= 0.05 {
            continue;
        }
        let x = (q.x / q.w * 0.5 + 0.5) * size.0 / s;
        let y = (0.5 - q.y / q.w * 0.5) * size.1 / s;
        let a = (1.0 - k * k).clamp(0.0, 1.0);
        let rgba = |c: [u8; 3], a: f32| {
            crate::ui::theme::rgba((c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32, a)
        };
        // A little bigger at first, settling.
        let size_pt = 11.0 + 4.0 * (1.0 - (k * 4.0).min(1.0));
        let w = ui.measure(Style::new(Face::SemiBold, size_pt, white(a)), text);
        // A dark outline under it, then the number.
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            ui.text(
                x - w / 2.0 + dx,
                y + dy,
                Style::new(Face::SemiBold, size_pt, black(0.7 * a)),
                text,
            );
        }
        ui.text(
            x - w / 2.0,
            y,
            Style::new(Face::SemiBold, size_pt, rgba(*col, a)),
            text,
        );
    }
}

fn crosshair(ui: &mut Ui<Hit>) {
    let (w, h) = ui.size_dp();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (len, th) = (9.0, 2.0);
    for (col, grow) in [(black(0.55), 1.0), (white(0.9), 0.0)] {
        ui.fill(
            Rect::new(
                cx - len - grow,
                cy - th / 2.0 - grow,
                2.0 * (len + grow),
                th + 2.0 * grow,
            ),
            col,
        );
        ui.fill(
            Rect::new(
                cx - th / 2.0 - grow,
                cy - len - grow,
                th + 2.0 * grow,
                2.0 * (len + grow),
            ),
            col,
        );
    }
}
/// The in-game palette: a dark slate blue, a lighter edge, the gold of
/// what is chosen (Aerie's own, after the game's look).
pub mod tone {
    use crate::ui::theme::{Color, rgba};
    pub fn plate() -> Color {
        rgba(0x18212e, 0.78)
    }
    pub fn edge() -> Color {
        rgba(0x3c4d63, 0.95)
    }
    pub fn label() -> Color {
        rgba(0x96a9be, 1.0)
    }
    pub fn gold() -> Color {
        rgba(0xe8a93b, 1.0)
    }
    pub fn oxygen() -> Color {
        rgba(0x4fb3e8, 1.0)
    }
    pub fn health() -> Color {
        rgba(0xd9364f, 1.0)
    }
    pub fn stamina() -> Color {
        rgba(0xe9b934, 1.0)
    }
    pub fn key() -> Color {
        rgba(0x2f4c78, 0.95)
    }
}

/// One slot: its plate, the item's icon (or its name), how many, and its
/// number (`label`) in the corner.
fn slot(
    ui: &mut Ui<Hit>,
    p: &mut Play,
    r: Rect,
    section: i32,
    index: i32,
    active: bool,
    label: Option<&str>,
) {
    let picked = p.picked == Some((section, index));
    ui.rounded(r, 2.0, tone::plate());
    ui.border(r, 2.0, 1.0, tone::edge());
    if active || picked {
        ui.border(r, 2.0, 2.0, tone::gold());
    }
    ui.hit(r, Hit::Slot(section, index));
    if let Some(l) = label {
        let st = Style::new(Face::SemiBold, 8.0, tone::label());
        ui.text(r.x + 3.0, r.y + 1.5, st, l);
    }
    let Some(stack) = p.items.stack(section, index).cloned() else {
        return;
    };
    let icon = p.items.types.get(&stack.id).and_then(|t| t.icon.clone());
    match p.icons.get(&stack.id, icon.as_deref()) {
        Some(uv) => {
            let pad = r.w * 0.14;
            let side = r.w - 2.0 * pad;
            let (w, h) = if uv.aspect >= 1.0 {
                (side, side / uv.aspect)
            } else {
                (side * uv.aspect, side)
            };
            let ir = Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
            ui.image(ir, uv.a, uv.b, white(1.0));
        }
        None => {
            let st = Style::new(Face::SemiBold, 9.0, white(0.9));
            let name: String = display_name(&stack.id).chars().take(7).collect();
            ui.text_centered(r.x + r.w / 2.0, r.y + r.h * 0.3, st, &name);
        }
    }
    if stack.quantity > 1 {
        let st = Style::new(Face::SemiBold, 11.0, white(1.0));
        let t = stack.quantity.to_string();
        let tw = ui.measure(st, &t);
        let (x, y) = (r.x + r.w - tw - 3.0, r.y + r.h - ui.line_h(st));
        let shadow = Style::new(Face::SemiBold, 11.0, black(0.85));
        ui.text(x + 1.0, y + 1.0, shadow, &t);
        ui.text(x, y, st, &t);
    }
    if stack.max_durability > 0.0 && stack.durability < stack.max_durability {
        let f = (stack.durability / stack.max_durability).clamp(0.0, 1.0) as f32;
        let back = Rect::new(r.x + 4.0, r.y + r.h - 5.0, r.w - 8.0, 2.5);
        ui.fill(back, black(0.6));
        let bar = Rect::new(back.x, back.y, back.w * f, back.h);
        ui.fill(bar, [1.0 - f, 0.35 + 0.55 * f, 0.25, 0.95]);
    }
}

/// Where the hotbar's row is: its left edge, top, and the width of its
/// slots (the utility slot sits apart on its left).
fn hotbar_row(ui: &Ui<Hit>, n: i32) -> (f32, f32, f32) {
    let safe = ui.safe();
    let total = n as f32 * SLOT + (n - 1) as f32 * GAP;
    let x0 = safe.x + (safe.w - total) / 2.0;
    let y = safe.y + safe.h - SLOT - 6.0;
    (x0, y, total)
}

/// The hotbar: centred along the bottom, numbered, the active slot in gold;
/// the utility slot apart on its left; health and stamina in one thin bar
/// above it; the held item's name a moment after it changes.
fn hotbar(ui: &mut Ui<Hit>, p: &mut Play) {
    let n = p.items.hotbar_size();
    let (x0, y, total) = hotbar_row(ui, n);
    let active = p.shown_slot();
    // With the game's files: its slot pictures; else plain plates.
    let docs =
        p.ui.picture("/Common/UI/ItemQualities/Slots/SlotDefault.png")
            .is_some();
    let ua = p.items.active_of(UTILITY).max(0);
    let u = Rect::new(x0 - SLOT - 3.0 * GAP - 6.0, y, SLOT, SLOT);
    let mut cells: Vec<(Rect, i32, i32, Option<String>)> = (0..n)
        .map(|i| {
            let r = Rect::new(x0 + i as f32 * (SLOT + GAP), y, SLOT, SLOT);
            (r, HOTBAR, i, Some((i + 1).to_string()))
        })
        .collect();
    cells.push((u, UTILITY, ua, None));
    for (r, sec, i, label) in cells {
        if docs {
            let us = ui.scale();
            let b = crate::uidoc::view::Bx {
                x: r.x * us,
                y: r.y * us,
                w: r.w * us,
                h: r.h * us,
            };
            let mut v = slot_view(p, sec, i);
            v.lit = sec == HOTBAR && i == active;
            crate::uidoc::view::draw_slot(&p.ui, ui, b, &v, b.w / 73.0, label.as_deref(), false);
            ui.hit(r, Hit::Slot(sec, i));
        } else {
            slot(
                ui,
                p,
                r,
                sec,
                i,
                sec == HOTBAR && i == active,
                label.as_deref(),
            );
        }
    }
    if !p.inventory_open {
        vitals(ui, p, x0, y - 10.0, total);
    }
    // The held item's name for two seconds after the slot changes.
    let now = std::time::Instant::now();
    if p.hud_slot.0 != active {
        p.hud_slot = (active, (p.hud_slot.0 >= 0).then_some(now));
    }
    let fade = p.hud_slot.1.map_or(0.0, |t| {
        1.0 - ((now - t).as_secs_f32() - 1.5).clamp(0.0, 0.5) * 2.0
    });
    if fade > 0.0
        && !p.inventory_open
        && let Some(s) = p.items.held()
    {
        let st = Style::new(Face::SemiBold, 13.0, white(0.95 * fade));
        let name = display_name(&s.id);
        let ty = y - 34.0;
        let cx = x0 + total / 2.0;
        let shadow = Style::new(Face::SemiBold, 13.0, black(0.7 * fade));
        ui.text_centered(cx + 1.0, ty + 1.0, shadow, &name);
        ui.text_centered(cx, ty, st, &name);
    }
}

/// Health from the left to the middle, stamina from the middle to the
/// right, `y` its top, as wide as the hotbar.
fn vitals(ui: &mut Ui<Hit>, p: &Play, x: f32, y: f32, w: f32) {
    let (h, t) = (5.0, 4.0);
    let half = (w - 8.0) / 2.0;
    let health = p.stats.get("Health");
    let stamina = p.stats.get("Stamina");
    // Health empties toward the heart, stamina toward the bolt.
    if let Some(b) = health {
        let back = Rect::new(x + 13.0, y, half - 13.0, h);
        ui.fill(back, black(0.55));
        let f = b.fraction();
        ui.fill(Rect::new(back.x, y, back.w * f, h), tone::health());
        ui.fill(Rect::new(back.x, y, back.w * f, 1.5), white(0.25));
        heart(ui, (x + 4.0, y + h / 2.0), 10.0);
    }
    if let Some(b) = stamina {
        let back = Rect::new(x + w - half, y, half - 13.0, h);
        ui.fill(back, black(0.55));
        let f = b.fraction();
        let fw = back.w * f;
        ui.fill(Rect::new(back.x + back.w - fw, y, fw, h), tone::stamina());
        ui.fill(Rect::new(back.x + back.w - fw, y, fw, 1.5), white(0.3));
        bolt(ui, (x + w - 4.0, y + h / 2.0), 11.0);
    }
    // Breath, while it is not full (under water): over the health bar.
    if let Some(b) = p.stats.get("Oxygen")
        && b.fraction() < 0.999
    {
        let back = Rect::new(x + 13.0, y - h - t, half - 13.0, h);
        ui.fill(back, black(0.55));
        let f = b.fraction();
        ui.fill(Rect::new(back.x, back.y, back.w * f, h), tone::oxygen());
        ui.fill(Rect::new(back.x, back.y, back.w * f, 1.5), white(0.3));
        ui.disc((x + 4.0, back.y + h / 2.0), 4.0, tone::oxygen());
    }
}

/// A heart centred on `c`, `s` dp across.
fn heart(ui: &mut Ui<Hit>, c: (f32, f32), s: f32) {
    let r = s * 0.28;
    let col = tone::health();
    ui.disc((c.0 - r * 0.85, c.1 - r * 0.45), r, col);
    ui.disc((c.0 + r * 0.85, c.1 - r * 0.45), r, col);
    ui.tri(
        (c.0 - s * 0.5, c.1 - r * 0.2),
        (c.0 + s * 0.5, c.1 - r * 0.2),
        (c.0, c.1 + s * 0.5),
        col,
    );
}

/// The faint shape of what an empty armour slot takes (the game's
/// order: head, chest, hands, legs), in the middle of `r`. Aerie's own
/// shapes: the game's pictures for them are not in the assets.
fn armour_outline(ui: &mut Ui<Hit>, r: Rect, slot: i32) {
    let col = white(0.13);
    let s = r.w.min(r.h) * 0.5;
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::new(cx + x * s, cy + y * s, w * s, h * s);
    match slot {
        // A helmet: the dome and the cheek guards.
        0 => {
            ui.rounded(at(-0.5, -0.5, 1.0, 0.62), 0.3 * s, col);
            ui.fill(at(-0.5, 0.05, 0.22, 0.42), col);
            ui.fill(at(0.28, 0.05, 0.22, 0.42), col);
        }
        // A chest piece: the body and the shoulders.
        1 => {
            ui.rounded(at(-0.32, -0.42, 0.64, 0.92), 0.08 * s, col);
            ui.rounded(at(-0.56, -0.48, 0.3, 0.34), 0.08 * s, col);
            ui.rounded(at(0.26, -0.48, 0.3, 0.34), 0.08 * s, col);
        }
        // A glove: the palm, four fingers and the thumb.
        2 => {
            ui.rounded(at(-0.3, -0.05, 0.6, 0.55), 0.1 * s, col);
            for k in 0..4 {
                ui.rounded(at(-0.3 + k as f32 * 0.155, -0.5, 0.13, 0.5), 0.06 * s, col);
            }
            ui.rounded(at(0.3, -0.02, 0.2, 0.3), 0.08 * s, col);
        }
        // Leggings: the waist and two legs.
        _ => {
            ui.fill(at(-0.38, -0.5, 0.76, 0.22), col);
            ui.fill(at(-0.38, -0.28, 0.34, 0.78), col);
            ui.fill(at(0.04, -0.28, 0.34, 0.78), col);
        }
    }
}

/// A drop (mana) centred on `c`, `s` dp tall.
fn drop_icon(ui: &mut Ui<Hit>, c: (f32, f32), s: f32, col: Color) {
    let r = s * 0.3;
    let cy = c.1 + s * 0.18;
    ui.disc((c.0, cy), r, col);
    ui.tri(
        (c.0 - r * 0.97, cy - r * 0.25),
        (c.0 + r * 0.97, cy - r * 0.25),
        (c.0, c.1 - s * 0.5),
        col,
    );
}

/// A shield (defense) centred on `c`, `s` dp tall.
fn shield(ui: &mut Ui<Hit>, c: (f32, f32), s: f32, col: Color) {
    let w = s * 0.76;
    let top = c.1 - s * 0.45;
    ui.rounded(Rect::new(c.0 - w / 2.0, top, w, s * 0.5), s * 0.08, col);
    ui.tri(
        (c.0 - w / 2.0, top + s * 0.45),
        (c.0 + w / 2.0, top + s * 0.45),
        (c.0, c.1 + s * 0.5),
        col,
    );
}

/// A lightning bolt centred on `c`, `s` dp tall.
fn bolt(ui: &mut Ui<Hit>, c: (f32, f32), s: f32) {
    let col = tone::stamina();
    let (x, y) = (c.0, c.1 - s / 2.0);
    ui.tri(
        (x + 0.15 * s, y),
        (x - 0.35 * s, y + 0.58 * s),
        (x + 0.05 * s, y + 0.5 * s),
        col,
    );
    ui.tri(
        (x - 0.05 * s, y + 0.5 * s),
        (x + 0.35 * s, y + 0.42 * s),
        (x - 0.15 * s, y + s),
        col,
    );
}

/// The chat's recent lines at the bottom left, fading after a while; all
/// of the last ones while the chat is open.
fn chat(ui: &mut Ui<Hit>, p: &Play, open: bool) {
    const SHOWN: f32 = 10.0;
    const LINES: usize = 7;
    let st = Style::new(Face::Regular, 12.0, white(1.0));
    let lh = ui.line_h(st) + 2.0;
    let safe = ui.safe();
    let w = (safe.w * 0.42).clamp(220.0, 420.0);
    // Above the hotbar and its bar; above the typing box while it is open.
    let mut bottom = chat_floor(ui);
    if open {
        bottom -= chat_box_h(ui) + 8.0;
    }
    let now = std::time::Instant::now();
    let mut lines: Vec<(Vec<(String, aerie_game::markup::Style)>, f32)> = Vec::new();
    for (text, at) in p.chat_lines.iter().rev() {
        let age = (now - *at).as_secs_f32();
        let a = if open {
            1.0
        } else {
            (1.0 - (age - SHOWN).max(0.0)).clamp(0.0, 1.0)
        };
        if a <= 0.0 {
            break;
        }
        for l in wrap_runs(ui, w - 12.0, text).into_iter().rev() {
            lines.push((l, a));
        }
        if lines.len() >= LINES {
            break;
        }
    }
    lines.truncate(LINES);
    if lines.is_empty() {
        return;
    }
    let x = safe.x + 8.0;
    let top = bottom - lines.len() as f32 * lh;
    let alpha = lines.iter().map(|l| l.1).fold(0.0, f32::max);
    ui.rounded(
        Rect::new(x - 4.0, top - 4.0, w, bottom - top + 8.0),
        3.0,
        black(0.35 * alpha),
    );
    for (i, (l, a)) in lines.iter().rev().enumerate() {
        let y = top + i as f32 * lh;
        let mut cx = x;
        for (text, s) in l {
            let face = if s.bold {
                Face::SemiBold
            } else {
                Face::Regular
            };
            let col = match s.color {
                Some(c) => crate::ui::theme::rgba(c, 0.95 * a),
                None => white(0.95 * a),
            };
            let sh = Style::new(face, 12.0, black(0.8 * a));
            ui.text(cx + 1.0, y + 1.0, sh, text);
            let w = ui.text(cx, y, Style::new(face, 12.0, col), text);
            if s.underline || s.link.is_some() {
                ui.fill(Rect::new(cx, y + lh - 3.0, w, 1.0), col);
            }
            if s.strike {
                ui.fill(Rect::new(cx, y + lh / 2.0, w, 1.0), col);
            }
            cx += w;
        }
    }
}

/// Styled runs cut into lines at most `width` dp wide, at spaces where it
/// can (a word longer than a line is cut where it must).
fn wrap_runs(
    ui: &Ui<Hit>,
    width: f32,
    runs: &[aerie_game::markup::Run],
) -> Vec<Vec<(String, aerie_game::markup::Style)>> {
    let face = |s: &aerie_game::markup::Style| {
        if s.bold {
            Face::SemiBold
        } else {
            Face::Regular
        }
    };
    let mut lines: Vec<Vec<(String, aerie_game::markup::Style)>> = vec![Vec::new()];
    let mut used = 0.0f32;
    for r in runs {
        let st = Style::new(face(&r.style), 12.0, white(1.0));
        for (li, part) in r.text.split('\n').enumerate() {
            if li > 0 {
                lines.push(Vec::new());
                used = 0.0;
            }
            // Words with the spaces after them.
            let mut word = String::new();
            let mut words = Vec::new();
            for ch in part.chars() {
                word.push(ch);
                if ch == ' ' {
                    words.push(std::mem::take(&mut word));
                }
            }
            if !word.is_empty() {
                words.push(word);
            }
            for w in words {
                let ww = ui.measure(st, &w);
                if used + ww > width && used > 0.0 {
                    lines.push(Vec::new());
                    used = 0.0;
                }
                let line = lines.last_mut().unwrap();
                match line.last_mut() {
                    Some((t, s)) if *s == r.style => t.push_str(&w),
                    _ => line.push((w.clone(), r.style.clone())),
                }
                used += ww;
            }
        }
    }
    lines.retain(|l| !l.is_empty());
    lines
}

/// Where the chat's bottom is: above the hotbar, or above the phone's
/// keyboard while it is up.
fn chat_floor(ui: &Ui<Hit>) -> f32 {
    let safe = ui.safe();
    let normal = safe.y + safe.h - SLOT - 26.0;
    let keyboard = crate::platform::ime_height() / ui.scale();
    if keyboard > 0.0 {
        let (_, h) = ui.size_dp();
        normal.min(h - keyboard - 8.0)
    } else {
        normal
    }
}

fn chat_box_h(ui: &Ui<Hit>) -> f32 {
    ui.line_h(Style::new(Face::Regular, 13.0, white(1.0))) + 10.0
}

/// The game's interaction hint under the crosshair, its key in a chip
/// (`Press [F] to open Workbench`). On a touch screen it is a button.
fn prompt(ui: &mut Ui<Hit>, hint: &str, touch: bool) {
    let (w, h) = ui.size_dp();
    let st = Style::new(Face::SemiBold, 13.0, white(0.95));
    let kst = Style::new(Face::SemiBold, 11.0, white(1.0));
    // The text before, the key, the text after.
    let (before, key, after) = match (hint.find('['), hint.find(']')) {
        (Some(a), Some(b)) if a < b => (&hint[..a], &hint[a + 1..b], &hint[b + 1..]),
        _ => (hint, "", ""),
    };
    let kw = if key.is_empty() {
        0.0
    } else {
        ui.measure(kst, key) + 10.0
    };
    let total = ui.measure(st, before) + kw + ui.measure(st, after);
    let x0 = (w - total) / 2.0;
    let y = h / 2.0 + 36.0;
    let lh = ui.line_h(st);
    let pad = if touch { 10.0 } else { 6.0 };
    let back = Rect::new(x0 - pad, y - pad / 2.0, total + 2.0 * pad, lh + pad);
    ui.rounded(back, 4.0, black(if touch { 0.55 } else { 0.35 }));
    if touch {
        ui.border(back, 4.0, 1.0, tone::edge());
        ui.hit(back, Hit::Use);
    }
    let mut x = x0;
    let shadow = Style::new(Face::SemiBold, 13.0, black(0.7));
    for (i, part) in [before, after].iter().enumerate() {
        if i == 1 && !key.is_empty() {
            let chip = Rect::new(x, y + (lh - 16.0) / 2.0, kw, 16.0);
            ui.rounded(chip, 3.0, tone::key());
            ui.text_centered(chip.x + kw / 2.0, chip.y + 1.0, kst, key);
            x += kw;
        }
        ui.text(x + 1.0, y + 1.0, shadow, part);
        x += ui.text(x, y, st, part);
    }
}

/// The line being typed, in a box under the chat's lines, with a caret.
fn chat_input(ui: &mut Ui<Hit>, line: &str) {
    let safe = ui.safe();
    let w = (safe.w * 0.42).clamp(220.0, 420.0);
    let st = Style::new(Face::Regular, 13.0, white(1.0));
    let h = chat_box_h(ui);
    let y = chat_floor(ui) - h;
    let r = Rect::new(safe.x + 4.0, y, w, h);
    ui.rounded(r, 3.0, black(0.6));
    ui.border(r, 3.0, 1.0, tone::edge());
    let blink = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() / 500 % 2);
    // The end of a long line stays in view.
    let mut shown: String = line.to_owned();
    while ui.measure(st, &shown) > w - 20.0 && !shown.is_empty() {
        shown.remove(0);
    }
    let tw = ui.text(r.x + 6.0, r.y + 5.0, st, &shown);
    if blink == 0 {
        ui.fill(
            Rect::new(r.x + 7.0 + tw, r.y + 5.0, 1.5, h - 10.0),
            white(0.9),
        );
    }
    ui.hit(r, Hit::Panel);
}

/// A button that opens the chat (a phone has no Enter key), top left.
fn chat_button(ui: &mut Ui<Hit>) {
    let safe = ui.safe();
    let r = Rect::new(safe.x + 10.0, safe.y + 10.0, 40.0, 32.0);
    ui.rounded(r, 4.0, tone::plate());
    ui.border(r, 4.0, 1.0, tone::edge());
    // A speech bubble: a rounded box and its tail.
    let b = Rect::new(r.x + 10.0, r.y + 8.0, 20.0, 13.0);
    ui.rounded(b, 3.0, white(0.85));
    ui.tri(
        (b.x + 4.0, b.y + b.h - 1.0),
        (b.x + 10.0, b.y + b.h - 1.0),
        (b.x + 4.0, b.y + b.h + 5.0),
        white(0.85),
    );
    ui.hit(r, Hit::Chat);
}

/// The keys at the bottom right (on a desktop): what they open.
fn hints(ui: &mut Ui<Hit>, keys: &[(&str, &str)]) {
    let safe = ui.safe();
    let st = Style::new(Face::SemiBold, 10.0, white(0.85));
    let kst = Style::new(Face::SemiBold, 9.0, white(1.0));
    let lh = 18.0;
    let mut y = safe.y + safe.h - 8.0 - keys.len() as f32 * lh;
    for (what, key) in keys {
        let kw = ui.measure(kst, key) + 10.0;
        let kx = safe.x + safe.w - 10.0 - kw;
        let chip = Rect::new(kx, y + 1.0, kw, 14.0);
        ui.rounded(chip, 3.0, tone::key());
        ui.text_centered(kx + kw / 2.0, y + 2.0, kst, key);
        let tw = ui.measure(st, what);
        let sh = Style::new(Face::SemiBold, 10.0, black(0.7));
        ui.text(kx - 6.0 - tw + 1.0, y + 2.0, sh, what);
        ui.text(kx - 6.0 - tw, y + 1.0, st, what);
        y += lh;
    }
}

/// The inventory: the storage's rows above the hotbar's, on a panel in
/// the middle. A tap picks a stack up, a second tap puts it down.
fn inventory(ui: &mut Ui<Hit>, p: &mut Play) {
    let cap = p.items.sections.get(&STORAGE).map_or(36, |s| s.capacity);
    let cols = p.items.hotbar_size().max(9);
    let rows = (cap + cols - 1) / cols;
    let pad = 12.0;
    let title_h = 26.0;
    let grid_w = cols as f32 * SLOT + (cols - 1) as f32 * GAP;
    let grid_h = rows as f32 * (SLOT + GAP);
    let w = grid_w + 2.0 * pad;
    let h = title_h + grid_h + 10.0 + SLOT + 2.0 * pad;
    let safe = ui.safe();
    // Above the hotbar when it fits, else in the middle.
    let x = safe.x + (safe.w - w) / 2.0;
    let y = (safe.y + (safe.h - SLOT - 12.0 - h) / 2.0).max(safe.y + 4.0);
    let panel = Rect::new(x, y, w, h);
    ui.rounded(panel, 12.0, [0.08, 0.09, 0.12, 0.92]);
    ui.border(panel, 12.0, 1.0, white(0.25));
    ui.hit(panel, Hit::Panel);
    let st = Style::new(Face::SemiBold, 15.0, white(0.95));
    ui.text(x + pad, y + pad - 2.0, st, "Inventory");
    let close = Rect::new(x + w - pad - 24.0, y + pad - 4.0, 24.0, 24.0);
    ui.rounded(close, 6.0, white(0.12));
    ui.text_centered(close.x + close.w / 2.0, close.y + 3.0, st, "x");
    ui.hit(close, Hit::Close);
    let gx = x + pad;
    let gy = y + pad + title_h;
    for i in 0..cap {
        let (cx, cy) = (i % cols, i / cols);
        let r = Rect::new(
            gx + cx as f32 * (SLOT + GAP),
            gy + cy as f32 * (SLOT + GAP),
            SLOT,
            SLOT,
        );
        slot(ui, p, r, STORAGE, i, false, None);
    }
    let hy = gy + grid_h + 10.0;
    let active = p.shown_slot();
    for i in 0..p.items.hotbar_size() {
        let r = Rect::new(gx + i as f32 * (SLOT + GAP), hy, SLOT, SLOT);
        slot(ui, p, r, HOTBAR, i, i == active, None);
    }
}

impl Play {
    /// A tap or click at `at` (pixels): whether the HUD took it.
    pub fn press(&mut self, at: (f32, f32)) -> bool {
        let hit = self
            .hud_hits
            .iter()
            .find(|(r, _)| r.contains(at))
            .map(|h| h.1);
        if let Some(page) = &self.page {
            if let Some(Hit::Page(i)) = hit
                && let Some(path) = self.page_paths.get(i).cloned()
            {
                let close = page
                    .node(&path)
                    .is_some_and(|n| n.id.as_deref() == Some("CloseButton"));
                if close {
                    self.dismiss_page();
                } else if let Some(data) = page.activate(&path) {
                    self.page_event(aerie_protocol::proto::CustomPageEventType::DATA, Some(data));
                }
            }
            return true;
        }
        if self.paused {
            match hit {
                Some(Hit::Pause(0)) => self.paused = false,
                Some(Hit::Pause(1)) => {
                    self.paused = false;
                    self.touch_settings = true;
                }
                Some(Hit::Pause(2)) => {
                    self.paused = false;
                    self.leave = true;
                }
                _ => {}
            }
            return true;
        }
        if hit == Some(Hit::PauseButton) {
            self.paused = true;
            return true;
        }
        if hit == Some(Hit::CameraButton) {
            self.camera_toggle = true;
            return true;
        }
        if self.chat_input.is_some() {
            // A tap outside the line closes the chat.
            if hit != Some(Hit::Panel) {
                self.chat_input = None;
            }
            return true;
        }
        if hit == Some(Hit::Use) {
            self.use_tapped = true;
            return true;
        }
        if hit == Some(Hit::Perf) {
            self.perf.cycle();
            return true;
        }
        if hit == Some(Hit::Chat) {
            self.open_chat("");
            return true;
        }
        if !self.inventory_open {
            // Only the hotbar takes taps; the world gets the rest.
            if let Some(Hit::Slot(HOTBAR, i)) = hit {
                self.choose_slot(i);
                return true;
            }
            return false;
        }
        match hit {
            Some(Hit::Slot(sec, i)) => {
                // The inventory's own hotbar row is drawn after the bar
                // below it: both are the same slots.
                match self.picked.take() {
                    None if self.items.stack(sec, i).is_some() => self.picked = Some((sec, i)),
                    None => {}
                    Some(from) if from == (sec, i) => {}
                    Some(from) => self.move_stack(from, (sec, i)),
                }
            }
            // Out of the panels with an item picked up: it is dropped.
            None if self.picked.is_some() => {
                if let Some((sec, i)) = self.picked.take() {
                    let n = self.items.stack(sec, i).map_or(0, |s| s.quantity);
                    self.drop_stack(sec, i, n);
                }
            }
            Some(Hit::Close) | None => {
                self.inventory_open = false;
                self.picked = None;
            }
            Some(Hit::Recipe(i)) => {
                self.crafting.selected =
                    self.crafting.pocket().get(i as usize).map(|r| r.id.clone());
            }
            Some(Hit::Craft) => self.craft(),
            Some(
                Hit::Panel
                | Hit::Page(_)
                | Hit::Chat
                | Hit::PauseButton
                | Hit::CameraButton
                | Hit::Pause(_)
                | Hit::Use
                | Hit::Perf,
            ) => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::items::{ItemType, Stack};

    fn play() -> Play {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut p = Play::new(tx, None, None, [0.0; 3]);
        p.items.types.insert(
            "Rock_Stone".into(),
            ItemType {
                icon: None,
                block: Some(3),
                max_stack: 100,
                ..Default::default()
            },
        );
        let s = Stack {
            id: "Rock_Stone".into(),
            quantity: 12,
            durability: 0.0,
            max_durability: 0.0,
        };
        let mut u = crate::play::items::Section {
            capacity: 36,
            ..Default::default()
        };
        u.slots.insert(5, s);
        p.items.sections.insert(STORAGE, u);
        p
    }

    fn layout(p: &mut Play, size: (f32, f32)) {
        let mut ui: Ui<Hit> = Ui::new(size, true);
        hotbar(&mut ui, p);
        if p.inventory_open {
            inventory(&mut ui, p);
        }
        p.hud_hits = ui.finish().1;
    }

    fn centre(p: &Play, h: Hit) -> (f32, f32) {
        let r = p.hud_hits.iter().find(|x| x.1 == h).unwrap().0;
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    #[test]
    fn a_tap_on_the_hotbar_chooses_the_slot() {
        let mut p = play();
        let size = (2400.0, 1080.0);
        layout(&mut p, size);
        assert!(p.press(centre(&p, Hit::Slot(HOTBAR, 4))));
        assert_eq!(p.shown_slot(), 4);
        // The world is not the HUD's.
        assert!(!p.press((1200.0, 300.0)));
    }

    #[test]
    fn the_inventory_moves_a_stack_to_the_hotbar() {
        let mut p = play();
        let size = (2400.0, 1080.0);
        p.inventory_open = true;
        layout(&mut p, size);
        let at = centre(&p, Hit::Slot(STORAGE, 5));
        assert!(p.press(at));
        assert_eq!(p.picked, Some((STORAGE, 5)));
        layout(&mut p, size);
        // The first hit for a hotbar slot is the inventory's own row.
        let to = centre(&p, Hit::Slot(HOTBAR, 2));
        assert!(p.press(to));
        assert_eq!(p.items.stack(HOTBAR, 2).map(|s| s.quantity), Some(12));
        assert!(p.items.stack(STORAGE, 5).is_none());
        // A tap off the panel closes it.
        layout(&mut p, size);
        assert!(p.press((5.0, 5.0)));
        assert!(!p.inventory_open);
    }

    #[test]
    fn every_hit_of_the_inventory_is_on_screen() {
        for size in [(2400.0, 1080.0), (1280.0, 720.0), (1080.0, 2160.0)] {
            let mut p = play();
            p.inventory_open = true;
            layout(&mut p, size);
            for (r, h) in &p.hud_hits {
                assert!(
                    r.x >= 0.0
                        && r.y >= 0.0
                        && r.x + r.w <= size.0 + 0.5
                        && r.y + r.h <= size.1 + 0.5,
                    "{size:?} {h:?} {r:?}"
                );
            }
        }
    }
}
