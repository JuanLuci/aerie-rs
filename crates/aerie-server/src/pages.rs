//! Custom pages (spec 33): the interface pages a command opens for one
//! player, built from commands and event bindings, and the little state
//! the server keeps to answer what the client sends back.

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;

/// A string as JSON text (what the interface language takes in a `Set`).
pub fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// A page being built: the interface commands and the event bindings.
#[derive(Default)]
pub struct Page {
    pub cmds: Vec<proto::CustomUICommand>,
    pub binds: Vec<proto::CustomUIEventBinding>,
}

impl Page {
    pub fn cmd(
        &mut self,
        t: proto::CustomUICommandType,
        sel: Option<&str>,
        data: Option<String>,
        text: Option<&str>,
    ) {
        self.cmds.push(proto::CustomUICommand {
            r#type: t,
            selector: sel.map(str::to_owned),
            data,
            text: text.map(str::to_owned),
        });
    }
    /// Sets a property to a JSON value (wrapped the way the client reads it).
    pub fn set(&mut self, sel: &str, json: String) {
        self.cmd(
            proto::CustomUICommandType::SET,
            Some(sel),
            Some(format!("{{\"0\": {json}}}")),
            None,
        );
    }
    /// Sets a text property.
    pub fn set_text(&mut self, sel: &str, text: &str) {
        self.set(sel, js(text));
    }
    pub fn show(&mut self, sel: &str, on: bool) {
        self.set(sel, on.to_string());
    }
    pub fn clear(&mut self, sel: &str) {
        self.cmd(proto::CustomUICommandType::CLEAR, Some(sel), None, None);
    }
    /// Adds a document (a file of the client's assets) at `sel`, or at the
    /// top level.
    pub fn append(&mut self, sel: Option<&str>, file: &str) {
        self.cmd(proto::CustomUICommandType::APPEND, sel, None, Some(file));
    }
    /// Adds a piece of interface text written right here.
    pub fn append_inline(&mut self, sel: &str, doc: &str) {
        self.cmd(
            proto::CustomUICommandType::APPEND_INLINE,
            Some(sel),
            None,
            Some(doc),
        );
    }
    pub fn bind(
        &mut self,
        t: proto::CustomUIEventBindingType,
        sel: &str,
        data: String,
        locks: bool,
    ) {
        self.binds.push(proto::CustomUIEventBinding {
            r#type: t,
            selector: Some(sel.to_owned()),
            data: Some(data),
            locks_interface: locks,
        });
    }
    /// A click that sends `{key: value}` back and locks the interface until
    /// the server answers.
    pub fn click(&mut self, sel: &str, key: &str, value: &str) {
        self.bind(
            proto::CustomUIEventBindingType::ACTIVATING,
            sel,
            format!("{{{}: {}}}", js(key), js(value)),
            true,
        );
    }

    /// The finished page. `first` opens it (and clears what was there);
    /// otherwise it changes the open page.
    pub fn finish(self, key: &str, first: bool) -> proto::CustomPage {
        proto::CustomPage {
            key: Some(key.to_owned()),
            is_initial: first,
            clear: first,
            lifetime: proto::CustomPageLifetime::CAN_DISMISS,
            commands: Some(self.cmds),
            event_bindings: Some(self.binds),
        }
    }
}

/// Which page a player has open: what an event from the client means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Active {
    /// `/help`: the client's events are not answered yet.
    Help,
    /// `/warp list`.
    Warps,
    /// The death screen (spec 39).
    Respawn,
    /// Naming a bed as a respawn point (spec 39).
    Bed { at: (i32, i32, i32), page: BedPage },
}

/// Which of the bed pages is open (spec 39).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BedPage {
    /// A new point, or a new name for one of the player's own beds.
    Name,
    /// The player's points near the bed go when this one is set.
    Nearby,
    /// The player has all its points, far apart: it picks the one to give
    /// up. `points`: their beds, as the page lists them; `picked`: the
    /// index the player last picked (-1: none yet).
    Pick { points: Vec<[i32; 3]>, picked: i32 },
}

/// What the client sent about a page.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// The client has applied a page packet.
    Ack,
    /// A bound control fired: its data, as JSON text.
    Data(String),
    /// The client closed the page.
    Dismiss,
}

impl Event {
    /// Reads a `CustomPageEvent` payload.
    pub fn parse(payload: &[u8]) -> Option<Event> {
        let (m, _) = proto::CustomPageEvent::decode(payload, 0).ok()?;
        Some(match m.r#type {
            proto::CustomPageEventType::ACKNOWLEDGE => Event::Ack,
            proto::CustomPageEventType::DATA => Event::Data(m.data?),
            proto::CustomPageEventType::DISMISS => Event::Dismiss,
            _ => return None,
        })
    }
}

/// One player's page state.
#[derive(Debug, Default)]
pub struct Pages {
    /// Page packets sent that the client has not acknowledged yet. Data
    /// from the client is ignored meanwhile: it describes an older page.
    waiting: u32,
    active: Option<Active>,
}

impl Pages {
    /// A page opens (replacing any other).
    pub fn open(&mut self, a: Active) {
        self.waiting += 1;
        self.active = Some(a);
    }

    /// The open page, to keep what the player chose on it.
    pub fn active_mut(&mut self) -> Option<&mut Active> {
        self.active.as_mut()
    }

    /// The open page is changed in place.
    pub fn update(&mut self) {
        self.waiting += 1;
    }

    /// Something replaces or closes the page (another window, a `SetPage`):
    /// the client will acknowledge that too.
    pub fn replaced(&mut self) {
        if self.active.take().is_some() {
            self.waiting += 1;
        }
    }

    /// Takes what the client sent. A data event for the open page comes
    /// back for the page's own code to answer.
    pub fn event(&mut self, e: Event) -> Option<(Active, String)> {
        match e {
            Event::Dismiss => {
                self.active = None;
                None
            }
            Event::Ack => {
                // An acknowledgement nobody waits for is ignored.
                self.waiting = self.waiting.saturating_sub(1);
                None
            }
            Event::Data(d) if self.waiting == 0 => Some((self.active.clone()?, d)),
            Event::Data(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_waits_for_the_acknowledgements() {
        let mut p = Pages::default();
        p.open(Active::Warps);
        assert_eq!(p.event(Event::Data("{}".into())), None);
        p.event(Event::Ack);
        assert_eq!(
            p.event(Event::Data("{}".into())),
            Some((Active::Warps, "{}".into()))
        );
        p.update();
        assert_eq!(p.event(Event::Data("{}".into())), None);
    }

    #[test]
    fn replacing_a_page_owes_an_acknowledgement() {
        let mut p = Pages::default();
        p.replaced();
        assert_eq!(p.waiting, 0);
        p.open(Active::Help);
        p.event(Event::Ack);
        p.replaced();
        assert_eq!(p.waiting, 1);
        assert_eq!(p.active, None);
        // An acknowledgement nobody waits for changes nothing.
        p.event(Event::Ack);
        p.event(Event::Ack);
        assert_eq!(p.waiting, 0);
    }

    #[test]
    fn dismissing_forgets_the_page() {
        let mut p = Pages::default();
        p.open(Active::Warps);
        p.event(Event::Ack);
        p.event(Event::Dismiss);
        assert_eq!(p.event(Event::Data("{}".into())), None);
    }
}
