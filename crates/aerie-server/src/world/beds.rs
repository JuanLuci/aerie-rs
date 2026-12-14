//! Beds as respawn points (spec 39): using a bed nobody claimed opens a
//! page to name it; once named it is the player's, and a dead player
//! comes back at the nearest of its beds that is free. A child of `world`
//! so it can reach the hub's state.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Packet, Pos, packet};
use crate::damage::msg_json;
use crate::messages::Msg;
use crate::pages::{Active, BedPage, Page};
use crate::respawn::{self, Point};

/// The page key Aerie gives the bed pages.
const BED_PAGE: &str = "aerie.respawn_point";

impl Hub {
    /// A player used a bed (`Bed` interaction): its own bed (it lies down
    /// to sleep, `world/sleep.rs`), another's (it is told so), or a free
    /// one (the page that names it: replacing the player's points near it,
    /// or a new one). `hit`: the part of the bed it used. Packets go to
    /// `to`.
    pub(super) fn use_bed(
        &self,
        g: &mut Inner,
        ground: &Ground,
        pid: i32,
        at: Pos,
        hit: Pos,
        to: &mut Vec<(i32, Packet)>,
    ) {
        let Some(e) = g.players.get(&pid) else {
            return;
        };
        match g.beds.get(&at) {
            Some(owner) if *owner == e.uuid => {
                self.sleep_in_bed(g, ground, pid, at, hit, to);
                return;
            }
            Some(_) => {
                if let Ok(p) = Msg::key("server.customUI.respawnPointClaimed").packet() {
                    to.push((pid, p));
                }
                return;
            }
            None => {}
        }
        let block = [at.0, at.1, at.2];
        let near = respawn::nearby(&e.respawn_points, block, respawn::RADIUS);
        let kind = if !near.is_empty() {
            BedPage::Nearby
        } else if e.respawn_points.len() >= respawn::MAX_POINTS {
            BedPage::Pick {
                points: e.respawn_points.iter().map(|p| p.block).collect(),
                picked: -1,
            }
        } else {
            BedPage::Name
        };
        let default_name =
            Msg::key("server.customUI.defaultRespawnPointName").text("name", &e.name);
        let look = (e.look.as_ref().map_or(0.0, |d| d.yaw) as f64).to_degrees();
        let mut p = Page::default();
        match &kind {
            BedPage::Nearby => {
                p.append(None, "Pages/OverrideNearbyRespawnPointPage.ui");
                let label = Msg::key("server.customUI.overrideNearbyRespawnPoint.label")
                    .int("respawnPointCount", near.len() as i32)
                    .int("minDistance", respawn::RADIUS);
                p.set("#DescriptionLabel.Text", msg_json(&label.into_inner()));
                for (i, n) in near.iter().enumerate() {
                    point_row(&mut p, i, n, block, look, true);
                }
            }
            BedPage::Pick { .. } => {
                p.append(None, "Pages/SelectOverrideRespawnPointPage.ui");
                p.clear("#RespawnPointList");
                for (i, n) in e.respawn_points.iter().enumerate() {
                    point_row(&mut p, i, n, block, look, false);
                    p.bind(
                        proto::CustomUIEventBindingType::ACTIVATING,
                        &format!("#RespawnPointList[{i}]"),
                        format!("{{\"Index\": \"{i}\"}}"),
                        false,
                    );
                }
            }
            BedPage::Name => p.append(None, "Pages/NameRespawnPointPage.ui"),
        }
        let name = e
            .respawn_points
            .iter()
            .find(|q| q.block == block)
            .map(|q| q.name.clone());
        match name.filter(|_| kind == BedPage::Name) {
            Some(n) => p.set_text("#NameInput.Value", &n),
            None => p.set("#NameInput.Value", msg_json(&default_name.into_inner())),
        }
        let button = if kind == BedPage::Name {
            "#SetButton"
        } else {
            "#ConfirmButton"
        };
        p.bind(
            proto::CustomUIEventBindingType::ACTIVATING,
            button,
            "{\"@RespawnPointName\": \"#NameInput.Value\"}".into(),
            true,
        );
        p.click("#CancelButton", "Action", "Cancel");
        let page = bed_page(p, true);
        if let Some(e) = g.players.get_mut(&pid) {
            e.pages.open(Active::Bed { at, page: kind });
        }
        if let Ok(pk) = packet(super::id::CUSTOM_PAGE, &page) {
            to.push((pid, pk));
        }
    }

    /// What the bed page sent: a point picked (on the page that picks
    /// one to give up), a name to set, or a cancel.
    pub(super) fn bed_page_event(&self, id: i32, at: Pos, page: BedPage, data: &str) {
        let v: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
        // The index comes as text; anything else drops the whole event.
        let index = match v.get("Index") {
            None => -1,
            Some(i) => match i.as_str().and_then(|s| s.parse::<i32>().ok()) {
                Some(i) => i,
                None => return,
            },
        };
        let mut give_up = None;
        if let BedPage::Pick { points, picked } = &page {
            if index != -1 {
                self.pick_respawn_point(id, points.len(), index);
                return;
            }
            if v.get("@RespawnPointName")
                .and_then(|n| n.as_str())
                .is_some()
            {
                if *picked == -1 {
                    self.bed_page_error(id, Msg::key("server.customUI.needToSelectRespawnPoint"));
                    return;
                }
                // A pick off the list (the page only sent rows it had).
                let Some(b) = usize::try_from(*picked).ok().and_then(|i| points.get(i)) else {
                    return;
                };
                give_up = Some(*b);
            }
        }
        let Some(typed) = v.get("@RespawnPointName").and_then(|n| n.as_str()) else {
            if v.get("Action").and_then(|a| a.as_str()) == Some("Cancel") {
                self.close_page(id);
            }
            return;
        };
        let name = match respawn::checked_name(typed) {
            Ok(n) => n,
            Err(m) => {
                self.bed_page_error(id, m);
                return;
            }
        };
        let ground = self.ground.lock().unwrap();
        let mut g = self.inner.lock().unwrap();
        let Some(uuid) = g.players.get(&id).map(|e| e.uuid) else {
            return;
        };
        if g.beds.get(&at).is_some_and(|o| *o != uuid) {
            drop(g);
            drop(ground);
            self.tell_msg(id, Msg::key("server.customUI.respawnPointClaimed"));
            self.close_page(id);
            return;
        }
        // The bed must still be there.
        let (block, rot) = {
            use crate::support::World;
            super::View {
                g: &g,
                ground: &ground,
                hub_rules: &self.rules,
            }
            .block(at.0, at.1, at.2)
        };
        let Some(hitbox) = self.rules.hit_boxes(block, rot).map(|l| overall(&l)) else {
            return;
        };
        let bed = [at.0, at.1, at.2];
        let Some(e) = g.players.get_mut(&id) else {
            return;
        };
        // The points this one replaces: those near it, or the one picked.
        let replaced: Vec<[i32; 3]> = match &page {
            BedPage::Name => Vec::new(),
            BedPage::Nearby => respawn::nearby(&e.respawn_points, bed, respawn::RADIUS)
                .iter()
                .map(|n| n.block)
                .collect(),
            BedPage::Pick { .. } => give_up.into_iter().collect(),
        };
        let mut gone = Vec::new();
        e.respawn_points.retain(|p| {
            let drop = replaced.contains(&p.block);
            if drop {
                gone.push((p.block[0], p.block[1], p.block[2]));
            }
            !drop
        });
        let renamed = page == BedPage::Name
            && match e.respawn_points.iter_mut().find(|p| p.block == bed) {
                Some(p) => {
                    p.name = name.clone();
                    true
                }
                None => false,
            };
        if !renamed {
            e.respawn_points.push(Point::on(bed, hitbox, &name));
        }
        for b in gone {
            if g.beds.get(&b) == Some(&uuid) {
                g.beds.remove(&b);
            }
        }
        g.beds.insert(at, uuid);
        drop(g);
        drop(ground);
        let m = if renamed {
            Msg::key("server.customUI.updatedRespawnPointName").text("name", &name)
        } else {
            Msg::key("server.customUI.respawnPointSet").text("name", &name)
        };
        self.tell_msg(id, m);
        self.close_page(id);
    }

    /// A row of the page that picks a point to give up was picked: every
    /// row gets its normal style back and the picked one the selected
    /// style, then an empty update follows (as the official server sends).
    fn pick_respawn_point(&self, id: i32, rows: usize, index: i32) {
        {
            let mut g = self.inner.lock().unwrap();
            let Some(e) = g.players.get_mut(&id) else {
                return;
            };
            if let Some(Active::Bed {
                page: BedPage::Pick { picked, .. },
                ..
            }) = e.pages.active_mut()
            {
                *picked = index;
            }
        }
        let style = |name: &str| {
            format!(
                "{{\"$Document\": \"Pages/OverrideRespawnPointButton.ui\", \"@Value\": \"{name}\"}}"
            )
        };
        let mut p = Page::default();
        for i in 0..rows {
            p.set(
                &format!("#RespawnPointList[{i}].Style"),
                style("DefaultRespawnButtonStyle"),
            );
        }
        p.set(
            &format!("#RespawnPointList[{index}].Style"),
            style("SelectedRespawnButtonStyle"),
        );
        self.update_page(id, &bed_page(p, false));
        self.update_page(id, &bed_page(Page::default(), false));
    }

    /// The bed page shows an error under the name.
    fn bed_page_error(&self, id: i32, m: Msg) {
        let mut p = Page::default();
        p.show("#Error.Visible", true);
        p.set("#Error.Text", msg_json(&m.into_inner()));
        self.update_page(id, &bed_page(p, false));
    }

    /// One tick of the players' world maps: each player in the world is
    /// sent the markers of its respawn points that are new or changed,
    /// and told of those that are gone.
    pub(super) fn map_step(&self, g: &mut Inner, dt: f32, out: &mut super::Outgoing) {
        for (pid, e) in g.players.iter_mut() {
            if !e.in_world {
                continue;
            }
            let now = crate::mapmarkers::respawn_markers(&e.respawn_points);
            if let Some(u) = e.map.update(dt, now)
                && let Ok(p) = packet(super::id::UPDATE_WORLD_MAP, &u)
            {
                out.to.push((*pid, p));
            }
        }
    }

    /// A claimed bed is gone: its owner (when here) loses the point.
    pub(super) fn bed_gone(&self, g: &mut Inner, at: Pos) {
        let Some(owner) = g.beds.remove(&at) else {
            return;
        };
        let bed = [at.0, at.1, at.2];
        if let Some(e) = g.players.values_mut().find(|e| e.uuid == owner) {
            e.respawn_points.retain(|p| p.block != bed);
        }
    }

    /// Whether a player may break a bed: not one another player claimed.
    pub(super) fn may_break_bed(&self, g: &Inner, pid: i32, at: Pos) -> bool {
        match (g.beds.get(&at), g.players.get(&pid)) {
            (Some(owner), Some(e)) => *owner == e.uuid,
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    /// Where a dead player comes back and which way it faces: the nearest
    /// of its beds with room for it (on the bed, else beside it), else
    /// the world's spawn. A bed without room is told of.
    pub(super) fn respawn_move(&self, id: i32) -> crate::teleport::Move {
        let spawn = world_spawn();
        let ground = self.ground.lock().unwrap();
        let mut g = self.inner.lock().unwrap();
        // The beds' columns may have left memory (spec 49).
        let cols: Vec<(i32, i32)> = g.players.get(&id).map_or(Vec::new(), |e| {
            e.respawn_points
                .iter()
                .map(|p| (p.block[0].div_euclid(32), p.block[2].div_euclid(32)))
                .collect()
        });
        for c in cols {
            self.ensure_column(&mut g, c);
        }
        let Some(e) = g.players.get(&id) else {
            return spawn;
        };
        if e.respawn_points.is_empty() {
            return spawn;
        }
        let from = e.position.as_ref().map_or([0.0; 3], |p| [p.x, p.y, p.z]);
        let hitbox = player_box(e);
        let mut blocked = Vec::new();
        let mut found = None;
        for p in respawn::by_distance(&e.respawn_points, from) {
            let spot = std::iter::once(p.at)
                .chain(respawn::around(p.block))
                .find(|&at| self.room_for(&g, &ground, hitbox, at));
            if let Some(at) = spot {
                found = Some(crate::teleport::Move::facing(
                    at,
                    [0.0, p.yaw.to_radians(), 0.0],
                ));
                break;
            }
            blocked.push(p.name);
        }
        drop(g);
        drop(ground);
        for name in blocked {
            self.tell_msg(
                id,
                Msg::key("server.general.respawnPointObstructed").text("respawnPointName", &name),
            );
        }
        found.unwrap_or_else(|| {
            self.tell_msg(id, Msg::key("server.general.allRespawnPointsObstructed"));
            crate::teleport::Move::facing(world_spawn().pos, [0.0; 3])
        })
    }

    /// Whether a box fits at a place: no solid block overlaps it.
    fn room_for(
        &self,
        g: &Inner,
        ground: &Ground,
        hitbox: crate::collision::Aabb,
        at: [f64; 3],
    ) -> bool {
        let air = super::environment::air(self, g, ground);
        let mut search = crate::collision::Search::new();
        search.validate(&air, None, hitbox, at, crate::collision::SOLID, &|_| true) != -1
    }
}

/// The world's spawn point, facing its way: the generator's first spawn
/// point, else the stand-in world's.
fn world_spawn() -> crate::teleport::Move {
    match crate::terrain::real() {
        Some(r) => crate::teleport::Move::facing(r.spawn.0, [0.0, r.spawn.1, 0.0]),
        None => crate::teleport::Move::facing(crate::teleport::SPAWN, crate::teleport::SPAWN_HEAD),
    }
}

/// A bed page's packet: the bed pages may also be closed by using the
/// bed again, in the first packet and in every update.
fn bed_page(p: Page, first: bool) -> proto::CustomPage {
    let mut page = p.finish(BED_PAGE, first);
    page.lifetime = proto::CustomPageLifetime::CAN_DISMISS_OR_CLOSE_THROUGH_INTERACTION;
    page
}

/// One of the player's points as a row of a bed page's list: its name,
/// how far it is from the bed used, and an arrow pointing to it from
/// where the player looks. `disabled`: the row cannot be picked.
fn point_row(p: &mut Page, i: usize, n: &Point, bed: [i32; 3], look: f64, disabled: bool) {
    let sel = format!("#RespawnPointList[{i}]");
    p.append(
        Some("#RespawnPointList"),
        "Pages/OverrideRespawnPointButton.ui",
    );
    if disabled {
        p.show(&format!("{sel}.Disabled"), true);
    }
    p.set_text(&format!("{sel} #Name.Text"), &n.name);
    let distance =
        Msg::key("server.customUI.respawnPointDistance").int("distance", n.across(bed) as i32);
    p.set(
        &format!("{sel} #Distance.Text"),
        msg_json(&distance.into_inner()),
    );
    let angle = ((n.block[2] - bed[2]) as f64)
        .atan2((n.block[0] - bed[0]) as f64)
        .to_degrees();
    p.set(
        &format!("{sel} #Icon.Angle"),
        format!("{:?}", angle + look + 90.0),
    );
}

/// The box around all of a block's boxes.
fn overall(list: &[crate::collision::Aabb]) -> crate::collision::Aabb {
    let mut o = [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN];
    for b in list {
        for i in 0..3 {
            o[i] = o[i].min(b[i]);
            o[i + 3] = o[i + 3].max(b[i + 3]);
        }
    }
    o
}

/// A player's hitbox, from its model.
fn player_box(e: &super::Entry) -> crate::collision::Aabb {
    e.view
        .as_ref()
        .and_then(|v| {
            v.updates.iter().flatten().find_map(|c| match c {
                proto::ComponentUpdate::ModelUpdate(m) => m.model.as_ref()?.hitbox.as_ref(),
                _ => None,
            })
        })
        .map_or([-0.3, 0.0, -0.3, 0.3, 1.8, 0.3], |h| {
            [
                h.min_x as f64,
                h.min_y as f64,
                h.min_z as f64,
                h.max_x as f64,
                h.max_y as f64,
                h.max_z as f64,
            ]
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{Block, Rules};
    use aerie_protocol::wire::Wire;

    const BED: i32 = 2;
    /// The four beds, each more than 500 blocks from the others.
    const BEDS: [Pos; 4] = [(0, 64, 0), (600, 64, 0), (1200, 64, 0), (1800, 64, 0)];

    /// A hub with four beds and a player who claimed the first three.
    fn hub() -> (Hub, i32, tokio::sync::mpsc::UnboundedReceiver<Packet>) {
        let mut bed = Block::default();
        bed.key = "Bed".into();
        let mut list = vec![None; 3];
        list[BED as usize] = Some(bed);
        let hub = Hub::new(std::collections::HashMap::new()).with_rules(Rules::of_blocks(list));
        hub.set_ground(vec![0, 0, 0], None);
        for (x, y, z) in BEDS {
            hub.set_block(x, y, z, BED).unwrap();
        }
        let (a, rx) = hub.join("Ana", uuid::Uuid::from_u128(1));
        let view = proto::EntityUpdate {
            network_id: a,
            removed: None,
            updates: Some(Vec::new()),
        };
        hub.enter_world(a, view).unwrap();
        {
            let mut g = hub.inner.lock().unwrap();
            for (at, name) in BEDS.iter().zip(["One", "Two", "Three"]) {
                g.beds.insert(*at, uuid::Uuid::from_u128(1));
                let p = Point::on([at.0, at.1, at.2], crate::collision::UNIT, name);
                g.players.get_mut(&a).unwrap().respawn_points.push(p);
            }
        }
        (hub, a, rx)
    }

    fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Packet>) -> Vec<Packet> {
        let mut v = Vec::new();
        while let Ok(p) = rx.try_recv() {
            v.push(p);
        }
        v
    }

    fn page_of(p: &Packet) -> proto::CustomPage {
        assert_eq!(p.0, super::super::id::CUSTOM_PAGE);
        proto::CustomPage::decode(&p.1, 0).unwrap().0
    }

    /// The selector and data of each command.
    fn cmds(page: &proto::CustomPage) -> Vec<(String, String)> {
        page.commands
            .iter()
            .flatten()
            .map(|c| {
                (
                    c.selector.clone().unwrap_or_default(),
                    c.data.clone().or(c.text.clone()).unwrap_or_default(),
                )
            })
            .collect()
    }

    fn active(hub: &Hub, pid: i32) -> Option<Active> {
        let mut g = hub.inner.lock().unwrap();
        g.players.get_mut(&pid)?.pages.active_mut().cloned()
    }

    fn send(hub: &Hub, pid: i32, data: &str) {
        let Some(Active::Bed { at, page }) = active(hub, pid) else {
            panic!("no bed page");
        };
        hub.bed_page_event(pid, at, page, data);
    }

    fn markers(hub: &Hub) -> Vec<proto::UpdateWorldMap> {
        let mut out = super::super::Outgoing::default();
        let mut g = hub.inner.lock().unwrap();
        hub.map_step(&mut g, 0.05, &mut out);
        out.to
            .iter()
            .map(|(_, p)| {
                assert_eq!(p.0, super::super::id::UPDATE_WORLD_MAP);
                proto::UpdateWorldMap::decode(&p.1, 0).unwrap().0
            })
            .collect()
    }

    fn ids(u: &proto::UpdateWorldMap) -> Vec<String> {
        u.added_markers
            .iter()
            .flatten()
            .map(|m| m.id.clone())
            .collect()
    }

    #[test]
    fn a_fourth_far_bed_asks_which_point_to_give_up() {
        let (hub, a, mut rx) = hub();
        let mut to = Vec::new();
        {
            let ground = hub.ground.lock().unwrap();
            let mut g = hub.inner.lock().unwrap();
            hub.use_bed(&mut g, &ground, a, BEDS[3], BEDS[3], &mut to);
        }
        assert_eq!(to.len(), 1, "{to:?}");
        let page = page_of(&to[0].1);
        assert!(page.is_initial && page.clear);
        assert_eq!(
            page.lifetime,
            proto::CustomPageLifetime::CAN_DISMISS_OR_CLOSE_THROUGH_INTERACTION
        );
        let c = cmds(&page);
        assert_eq!(c[0].1, "Pages/SelectOverrideRespawnPointPage.ui");
        assert_eq!(c[1].0, "#RespawnPointList");
        assert_eq!(c[2].1, "Pages/OverrideRespawnPointButton.ui");
        assert_eq!(
            c[3],
            (
                "#RespawnPointList[0] #Name.Text".into(),
                "{\"0\": \"One\"}".into()
            )
        );
        assert!(c[4].1.contains("server.customUI.respawnPointDistance"));
        assert!(c[4].1.contains("1800"), "{:?}", c[4]);
        // No row is greyed out, and three rows of four commands.
        assert!(c.iter().all(|(s, _)| !s.ends_with(".Disabled")));
        assert_eq!(c.len(), 2 + 3 * 4 + 1);
        assert_eq!(c[14].0, "#NameInput.Value");
        assert!(c[14].1.contains("server.customUI.defaultRespawnPointName"));
        let b: Vec<(String, String, bool)> = page
            .event_bindings
            .iter()
            .flatten()
            .map(|b| {
                (
                    b.selector.clone().unwrap(),
                    b.data.clone().unwrap(),
                    b.locks_interface,
                )
            })
            .collect();
        assert_eq!(
            b[1],
            (
                "#RespawnPointList[1]".into(),
                "{\"Index\": \"1\"}".into(),
                false
            )
        );
        assert_eq!(b[3].0, "#ConfirmButton");
        assert!(b[3].2);
        assert_eq!(b[4].0, "#CancelButton");
        assert_eq!(b.len(), 5);
        // The player's points as the page listed them, none picked yet.
        {
            let mut g = hub.inner.lock().unwrap();
            g.players.get_mut(&a).unwrap().pages.open(Active::Bed {
                at: BEDS[3],
                page: BedPage::Pick {
                    points: BEDS[..3].iter().map(|b| [b.0, b.1, b.2]).collect(),
                    picked: -1,
                },
            });
        }
        drain(&mut rx);

        // A name before a pick: the error, and nothing changes.
        send(&hub, a, "{\"@RespawnPointName\": \"Four\"}");
        let got = drain(&mut rx);
        assert_eq!(got.len(), 1);
        let err = page_of(&got[0]);
        assert!(!err.is_initial);
        assert!(
            cmds(&err)[1]
                .1
                .contains("server.customUI.needToSelectRespawnPoint")
        );
        assert_eq!(
            err.lifetime,
            proto::CustomPageLifetime::CAN_DISMISS_OR_CLOSE_THROUGH_INTERACTION
        );

        // Picking the second: every row's style, then the picked one's,
        // then an empty update.
        send(&hub, a, "{\"Index\": \"1\"}");
        let got = drain(&mut rx);
        assert_eq!(got.len(), 2);
        let styles = cmds(&page_of(&got[0]));
        assert_eq!(styles.len(), 4);
        assert_eq!(styles[0].0, "#RespawnPointList[0].Style");
        assert_eq!(
            styles[3],
            (
                "#RespawnPointList[1].Style".into(),
                "{\"0\": {\"$Document\": \"Pages/OverrideRespawnPointButton.ui\", \"@Value\": \"SelectedRespawnButtonStyle\"}}".into()
            )
        );
        assert!(cmds(&page_of(&got[1])).is_empty());
        assert!(matches!(
            active(&hub, a),
            Some(Active::Bed {
                page: BedPage::Pick { picked: 1, .. },
                ..
            })
        ));

        // The markers of the three points, before the change.
        let before = markers(&hub);
        assert_eq!(ids(&before[0]), ["One0", "Two1", "Three2"]);

        // Setting it: the second point goes, its bed is free again.
        send(&hub, a, "{\"@RespawnPointName\": \"Four\"}");
        {
            let g = hub.inner.lock().unwrap();
            let names: Vec<&str> = g.players[&a]
                .respawn_points
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            assert_eq!(names, ["One", "Three", "Four"]);
            assert!(!g.beds.contains_key(&BEDS[1]));
            assert!(g.beds.contains_key(&BEDS[3]));
        }
        let got = drain(&mut rx);
        assert!(got.iter().any(|p| p.0 == super::super::id::SERVER_MESSAGE));
        assert_eq!(got.last().unwrap().0, super::super::id::SET_PAGE);

        // The map follows: the moved and new points come, the old go.
        let after = markers(&hub);
        assert_eq!(ids(&after[0]), ["Three1", "Four2"]);
        assert_eq!(
            after[0].removed_markers.clone().unwrap(),
            ["Three2", "Two1"]
        );
        assert!(markers(&hub).is_empty());
    }

    #[test]
    fn a_pick_off_the_list_sets_nothing() {
        let (hub, a, mut rx) = hub();
        {
            let mut g = hub.inner.lock().unwrap();
            g.players.get_mut(&a).unwrap().pages.open(Active::Bed {
                at: BEDS[3],
                page: BedPage::Pick {
                    points: BEDS[..3].iter().map(|b| [b.0, b.1, b.2]).collect(),
                    picked: -1,
                },
            });
        }
        drain(&mut rx);
        // Not text: the event is dropped.
        send(&hub, a, "{\"Index\": 1}");
        assert!(drain(&mut rx).is_empty());
        send(&hub, a, "{\"Index\": \"7\"}");
        assert_eq!(drain(&mut rx).len(), 2);
        send(&hub, a, "{\"@RespawnPointName\": \"Four\"}");
        assert!(drain(&mut rx).is_empty());
        assert_eq!(
            hub.inner.lock().unwrap().players[&a].respawn_points.len(),
            3
        );
    }
}
