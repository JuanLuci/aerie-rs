//! Server-management commands (spec 25): `/kick`, `/maxplayers`, `/stop`
//! and `/op`. A child of `world` so it can reach the hub's players; the
//! words were checked by `commands` before they get here.

use std::sync::atomic::Ordering;

use aerie_protocol::packets::*;
use aerie_protocol::types::Message;
use uuid::Uuid;

use super::Hub;
use crate::messages::Msg;
use crate::permissions::ADMIN;

/// The disconnect packet with a translation key as its reason.
pub fn disconnect_packet(key: &str) -> (u32, Vec<u8>) {
    let mut out = Vec::new();
    ServerDisconnect {
        reason: Some(Message::key(key)),
        kind: DisconnectType::Disconnect,
    }
    .encode(&mut out)
    .expect("a disconnect packet encodes");
    (ServerDisconnect::ID, out)
}

impl Hub {
    /// Whether the player may use a permission node (spec 25).
    pub(super) fn can(&self, id: i32, node: &str) -> bool {
        let Some(a) = self.access.get() else {
            return true;
        };
        match self.uuid_of(id) {
            Some(u) => a.can(u, node),
            None => false,
        }
    }

    fn uuid_of(&self, id: i32) -> Option<Uuid> {
        self.inner.lock().unwrap().players.get(&id).map(|e| e.uuid)
    }

    /// Changes a player's groups; one who is online gets the list of
    /// commands it may run again, as on the official server (spec 28).
    fn set_group(&self, uuid: Uuid, group: &str, add: bool) {
        let Some(a) = self.access.get() else { return };
        a.set_group(uuid, group, add);
        let online = {
            let g = self.inner.lock().unwrap();
            g.players
                .iter()
                .find(|(_, e)| e.uuid == uuid)
                .map(|(&id, _)| id)
        };
        if let Some(id) = online {
            self.send_command_tree(id);
        }
    }

    /// A player online by the word the command checked: a UUID or a name.
    fn online(&self, word: &str) -> Option<(i32, Uuid, String)> {
        let g = self.inner.lock().unwrap();
        let uuid = word.parse::<Uuid>().ok();
        g.players
            .iter()
            .find(|(_, e)| match uuid {
                Some(u) => e.uuid == u,
                None => e.name.eq_ignore_ascii_case(word),
            })
            .map(|(&i, e)| (i, e.uuid, e.name.clone()))
    }

    /// Runs one of the commands above for player `id`.
    pub(super) fn admin(&self, id: i32, name: &str, args: &[&str]) {
        match (name, args) {
            ("kick", [who]) => {
                let reply = match self.online(who) {
                    Some((target, _, user)) => {
                        self.send(
                            target,
                            disconnect_packet("server.general.disconnect.kick.reason"),
                        );
                        Msg::key("server.commands.kick.success").text("username", &user)
                    }
                    None => Msg::key("server.commands.errors.noSuchPlayer").text("username", who),
                };
                self.tell_msg(id, reply);
            }
            ("maxplayers", rest) => {
                // The amount is an option: `/maxplayers --amount=5`.
                let amount = rest
                    .iter()
                    .find_map(|a| a.strip_prefix("--amount="))
                    .and_then(|v| v.parse::<i32>().ok());
                if let Some(n) = amount {
                    self.max_players.store(n, Ordering::Relaxed);
                }
                let n = self.max_players.load(Ordering::Relaxed);
                let set = amount.is_some();
                self.tell_msg(
                    id,
                    match (set, n > 0) {
                        (true, true) => {
                            Msg::key("server.commands.maxplayers.set").int("maxPlayers", n)
                        }
                        (true, false) => Msg::key("server.commands.maxplayers.setInfinite"),
                        (false, true) => {
                            Msg::key("server.commands.maxplayers.get").int("maxPlayers", n)
                        }
                        (false, false) => Msg::key("server.commands.maxplayers.getInfinite"),
                    },
                );
            }
            ("stop", rest) => {
                self.tell_msg(id, Msg::key("server.commands.stop.success"));
                self.stop_crash
                    .store(rest.contains(&"--crash"), Ordering::Relaxed);
                self.stop.notify_one();
            }
            ("op", ["self"]) => self.op_self(id),
            ("op", [sub @ ("add" | "remove"), who]) => self.op_other(id, sub == &"add", who),
            _ => self.tell_msg(
                id,
                Msg::raw("That form of the command is not available in Aerie yet"),
            ),
        }
    }

    /// `/op self`: on a server started with `--allow-op` it flips the
    /// player's admin group; otherwise it only explains how to become one.
    fn op_self(&self, id: i32) {
        let (Some(a), Some(uuid)) = (self.access.get(), self.uuid_of(id)) else {
            return;
        };
        let is_op = a.groups_of(uuid).iter().any(|g| g == ADMIN);
        if !self.allow_op {
            self.tell_msg(
                id,
                Msg::key("server.commands.op.self.multiplayerTip")
                    .text("uuidCommand", "uuid")
                    .text("permissionFile", "permissions.json")
                    .text("launchArg", "--allow-op"),
            );
            if is_op {
                self.tell_msg(id, Msg::key("server.commands.op.self.currentlyOpNote"));
            }
        } else if is_op {
            self.set_group(uuid, ADMIN, false);
            self.tell_msg(id, Msg::key("server.commands.op.self.removed"));
        } else {
            self.set_group(uuid, ADMIN, true);
            self.tell_msg(id, Msg::key("server.commands.op.self.added"));
        }
    }

    /// `/op add` and `/op remove`.
    fn op_other(&self, id: i32, add: bool, who: &str) {
        let Some(a) = self.access.get() else { return };
        let (target, uuid, shown) = match self.online(who) {
            Some((t, u, n)) => (Some(t), u, n),
            None => match who.parse::<Uuid>() {
                Ok(u) => (None, u, u.to_string()),
                Err(_) => return,
            },
        };
        let name = Msg::raw(&shown).bold();
        let is_op = a.groups_of(uuid).iter().any(|g| g == ADMIN);
        let (reply, told) = match (add, is_op) {
            (true, true) => ("server.commands.op.already", None),
            (true, false) => (
                "server.commands.op.added",
                Some("server.commands.op.added.target"),
            ),
            (false, true) => (
                "server.commands.op.removed",
                Some("server.commands.op.removed.target"),
            ),
            (false, false) => ("server.commands.op.notOp", None),
        };
        if told.is_some() {
            self.set_group(uuid, ADMIN, add);
        }
        self.tell_msg(id, Msg::key(reply).msg("username", name));
        if let (Some(key), Some(t)) = (told, target) {
            self.tell_msg(t, Msg::key(key));
        }
    }
}
