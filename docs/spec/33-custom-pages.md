# 33 - Custom pages

Interface pages the server builds for one player, as `/help` and
`/warp list` open them. What the official server does, and what Aerie does
the same way. In prose: the reference was read, nothing is copied from it.

## What the official server does

**A page is a list of changes to the client's interface.** The server sends
one `CustomPage` packet: a key naming the page, whether it is the first
packet of a page (`is_initial`), whether the client should wipe what the
page had (`clear`), a lifetime, a list of interface commands and a list of
event bindings. The page itself (layout, styles) is a document in the
client's assets; the server only names documents and fills them.

**Interface commands.** `Append` adds a document (to the page's top, or
inside a selector), `AppendInline` adds a piece of interface text written in
the packet, `Clear` empties a selector's children, `Remove`, `InsertBefore`
and `Set` (a property of a selector, sent as a one-key JSON object `{"0":
value}` whose value is a string, number, boolean or message). Selectors
name a control by `#Id`, a child by `[index]`, and a property after a dot:
`#WarpList[2] #Name.Text`.

**Event bindings.** A control and an event kind (activating, value changed,
...) are tied to a small JSON object of text values. When the event fires
the client sends it back with the control's current value where the binding
wrote a selector as the value (`"#SearchInput.Value"`). A binding may lock
the interface until the server answers; the search box binding does, the
list buttons do not.

**Opening, changing, closing.**
- Opening a page replaces whatever page was open (the old one is told it was
  dismissed), builds the page and sends it as initial and clearing, with the
  lifetime "can dismiss" (the player may close it with the escape key).
- A page changes by sending another `CustomPage` that is not initial and
  does not clear: its commands apply on top of what is there. Rebuilding a
  list is `Clear` of the list followed by every entry again.
- A page closes by a `SetPage` for "no page" (not closable through
  interaction). Opening a block window also sends a `SetPage`, which
  dismisses an open custom page.

**What the client sends back** (`CustomPageEvent`): an acknowledgement for
each page packet it applied, the data of a bound control, or a dismissal
when the player closed the page. The server counts the page packets it has
sent that are not acknowledged (every `CustomPage`, and a `SetPage` that
replaces an open custom page, count one) and ignores data events while that
number is not zero, because they describe an older version of the page. An
acknowledgement when nothing is owed is an error that is logged and
otherwise ignored. A dismissal forgets the page. The count starts at zero
each time the player enters the world.

**Data events** go to the open page, which decodes the text object; keys it
does not know are ignored, a text that is not JSON is an error that is
logged. Events run in the world's tick, like commands.

## `/warp list` without a page

For a player, with no `--page`, `/warp list` opens the warp page even when
there are no warps (with `--page` it prints the text list of spec 31). The
page has the key of its own class (Aerie uses its own key, see below).

Opening packet, in this order:
1. `Append` of the page document, at the top.
2. `Clear` of `#WarpList`.
3. With no warps at all: `AppendInline` into `#WarpList` of a centred label
   whose text is the message `server.customUI.warpListPage.noWarps`.
   Otherwise, for each warp: `Append` of the entry document into
   `#WarpList`, then `Set` `#WarpList[i] #Name.Text` and
   `#WarpList[i] #World.Text` to the warp's name and its world name.
Bindings, in order: value changed on `#SearchInput` sending
`{"@SearchQuery": "#SearchInput.Value"}` (locking), then one activating
binding per entry on `#WarpList[i]` sending `{"Warp": name}` (not locking).

The names shown are the lower-cased keys of the warp map, sorted as Java
sorts text (by UTF-16 code units, so lower-case letters and digits as the
byte order). The world is the world's name (`default`).

**Search.** A data event `{"@SearchQuery": text}` trims and lower-cases the
text, keeps it, and sends a changing `CustomPage` (not initial, no clear)
that clears the list and adds the entries whose name contains the text, with
only the entries' activating bindings. The "no warps" label depends on the
whole warp map, not on the filtered list: an empty result is just an empty
list. The search text is the page's own, so each opening starts with none.

**Picking a warp.** A data event `{"Warp": name}` closes the page (a
`SetPage` for no page) and then runs the warp (spec 31) as if the player had
typed `/warp go name`, if the player has the permission for it: the same
history entry, teleport and "warped to" line, with the name as the button
sent it. A name that is no longer a warp answers with the "unknown warp"
line.

## In Aerie

`pages.rs` holds the page builder (commands and bindings, `finish` makes the
packet), the per-player state (the unacknowledged count and which page is
open) and the event reader. `world.rs` keeps the state in each player, opens
(`open_page`), changes (`update_page`) and closes (`close_page`) pages, takes
`CustomPageEvent` packets and answers them with the commands at the next
tick, and counts the `SetPage` that opens a bench, container or processing
window as replacing a page. `teleport.rs` builds the warp page and answers
its events; `commands.rs` builds the `/help` page with the same builder.

## Not done yet

- The page key: the official server sends the name of the class that built
  the page; Aerie sends `WarpListPage` (and `CommandListPage` for `/help`).
  The client has not shown any use for it.
- The permission check on picking a warp: Aerie has no permissions yet, so
  every player may pick.
- A page open when the player walks away or leaves: Aerie forgets it only
  on dismissal, replacement by a window, or leaving (the state goes with
  the player).
- Events of the `/help` page (selecting a command, search, sending to
  chat): ignored.
- Pages other commands open (item repair, choices, confirmations): none of
  those commands exist in Aerie yet.

## Checked against the official server

Probe scripts on both servers, one player, decoded packets and `state`
labels diffed:

- `/warp list` with three warps (set in the same script, mixed case), the
  client's acknowledgement, a search with spaces and capitals, an empty
  search, picking a warp, then `/warp list` again and a dismissal. Every
  `CustomPage` (commands, selectors, JSON data, bindings and their locking,
  `is_initial`, `clear`, lifetime) and the `SetPage` are the same on both,
  and so are the chat lines, the teleport and the history entry, apart from
  the page key (above).
- The same with no warps (the "no warps" label): same packet.
- Events that must be ignored: data before the page was acknowledged, data
  while a search update is unacknowledged, data after a dismissal, an
  unknown key, text that is not JSON. Same on both (no packet, no move).
- A picked name that is no warp: the page closes and the "unknown warp"
  line follows, on both.
- Replacing the page with a chest window: with one acknowledgement sent the
  next data event is ignored and with two it is answered, on both servers.
