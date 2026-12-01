//! Beds as respawn points (spec 39): using a bed nobody claimed opens a
//! page to name it; once named it is the player's, and a dead player
//! comes back at the nearest of its beds that is free. A child of `world`
//! so it can reach the hub's state.

use aerie_protocol::proto;

use super::{Ground, Hub, Inner, Packet, Pos, packet};
use crate::damage::msg_json;
use crate::messages::Msg;
use crate::pages::{Active, Page};
use crate::respawn::{self, Point};

/// The page key Aerie gives the bed pages.
const BED_PAGE: &str = "aerie.respawn_point";

impl Hub {
    /// A player used a bed (`Bed` interaction): its own bed (sleeping is
    /// not done yet), another's (it is told so), or a free one (the page
    /// that names it: replacing the player's points near it, or a new
    /// one). Packets go to `to`.
    pub(super) fn use_bed(&self, g: &mut Inner, pid: i32, at: Pos, to: &mut Vec<(i32, Packet)>) {
        let Some(e) = g.players.get(&pid) else {
            return;
        };
        match g.beds.get(&at) {
            Some(owner) if *owner == e.uuid => return,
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
        if near.is_empty() && e.respawn_points.len() >= respawn::MAX_POINTS {
            // Choosing which point to give up is not done yet.
            tracing::debug!(
                "{} has {} respawn points already",
                e.name,
                e.respawn_points.len()
            );
            return;
        }
        let default_name =
            Msg::key("server.customUI.defaultRespawnPointName").text("name", &e.name);
        let mut p = Page::default();
        let replaces = !near.is_empty();
        if replaces {
            p.append(None, "Pages/OverrideNearbyRespawnPointPage.ui");
            let label = Msg::key("server.customUI.overrideNearbyRespawnPoint.label")
                .int("respawnPointCount", near.len() as i32)
                .int("minDistance", respawn::RADIUS);
            p.set("#DescriptionLabel.Text", msg_json(&label.into_inner()));
            let look = (e.look.as_ref().map_or(0.0, |d| d.yaw) as f64).to_degrees();
            for (i, n) in near.iter().enumerate() {
                let sel = format!("#RespawnPointList[{i}]");
                p.append(
                    Some("#RespawnPointList"),
                    "Pages/OverrideRespawnPointButton.ui",
                );
                p.show(&format!("{sel}.Disabled"), true);
                p.set_text(&format!("{sel} #Name.Text"), &n.name);
                let distance = Msg::key("server.customUI.respawnPointDistance")
                    .int("distance", n.across(block) as i32);
                p.set(
                    &format!("{sel} #Distance.Text"),
                    msg_json(&distance.into_inner()),
                );
                let angle = ((n.block[2] - block[2]) as f64)
                    .atan2((n.block[0] - block[0]) as f64)
                    .to_degrees();
                p.set(
                    &format!("{sel} #Icon.Angle"),
                    format!("{:?}", angle + look + 90.0),
                );
            }
        } else {
            p.append(None, "Pages/NameRespawnPointPage.ui");
        }
        let name = e
            .respawn_points
            .iter()
            .find(|q| q.block == block)
            .map(|q| q.name.clone());
        match name.filter(|_| !replaces) {
            Some(n) => p.set_text("#NameInput.Value", &n),
            None => p.set("#NameInput.Value", msg_json(&default_name.into_inner())),
        }
        let button = if replaces {
            "#ConfirmButton"
        } else {
            "#SetButton"
        };
        p.bind(
            proto::CustomUIEventBindingType::ACTIVATING,
            button,
            "{\"@RespawnPointName\": \"#NameInput.Value\"}".into(),
            true,
        );
        p.click("#CancelButton", "Action", "Cancel");
        let mut page = p.finish(BED_PAGE, true);
        page.lifetime = proto::CustomPageLifetime::CAN_DISMISS_OR_CLOSE_THROUGH_INTERACTION;
        if let Some(e) = g.players.get_mut(&pid) {
            e.pages.open(Active::Bed { at, replaces });
        }
        if let Ok(pk) = packet(super::id::CUSTOM_PAGE, &page) {
            to.push((pid, pk));
        }
    }

    /// What the bed page sent: a name to set (or a cancel).
    pub(super) fn bed_page_event(&self, id: i32, at: Pos, replaces: bool, data: &str) {
        let v: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
        let Some(typed) = v.get("@RespawnPointName").and_then(|n| n.as_str()) else {
            if v.get("Action").and_then(|a| a.as_str()) == Some("Cancel") {
                self.close_page(id);
            }
            return;
        };
        let name = match respawn::checked_name(typed) {
            Ok(n) => n,
            Err(m) => {
                let mut p = Page::default();
                p.show("#Error.Visible", true);
                p.set("#Error.Text", msg_json(&m.into_inner()));
                self.update_page(id, &p.finish(BED_PAGE, false));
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
        let mut gone = Vec::new();
        if replaces {
            let near = respawn::nearby(&e.respawn_points, bed, respawn::RADIUS);
            e.respawn_points.retain(|p| {
                let drop = near.iter().any(|n| n.block == p.block);
                if drop {
                    gone.push((p.block[0], p.block[1], p.block[2]));
                }
                !drop
            });
        }
        let renamed = !replaces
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
