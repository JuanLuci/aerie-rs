# 14 — Inventory moves

Behaviour of the official server, written from reading it and checked
with captures; no code.

## Sections and filters

The player's sections (spec 05 ids): hotbar, storage, armor (4), utility
(4), tools, backpack, abilities (6), rune bag. An open structural bench
window adds its own section under the window id: slot 0 the input, 1–64
the options.

What a slot takes (adding):

- armor slot *i*: only armor whose armor slot is *i* (head, chest, hands,
  legs);
- utility: only usable utility items;
- rune bag: only items with an ability;
- abilities, in lines of three: the first of a line takes a core ability
  not already in another line's first slot; the others take a support
  ability that suits the line's core (its required-any, required-all and
  excluded keywords against the core's keywords) and is not already on the
  line;
- window input: only an item some option can be made from; window options
  take and give nothing.

## Moving a stack onto a slot (`MoveItemStack`)

The quantity comes off the slot, all of it or nothing (more than the slot
holds: nothing; a quantity of 0 is a protocol error for the official
server). If the target refuses it, it goes back. Onto an empty slot it is
set; onto a stack it stacks with (same item, durability, max) they add up
to the item's max stack, the rest back on the source; onto anything else
the two swap when the whole source left and the source slot takes the
other stack, else nothing moves. Moving a slot onto itself therefore ends
as it was. Moving into the utility section from another section makes the
target slot the active utility slot, and the client gets `SetActiveSlot`.

## Adding into several sections

Adding a stack into an ordered list of sections fills stacks it stacks with
first (in order, each up to the max, through the filters), then empty
slots. Moving a stack from a slot into such a list takes the quantity off
(all or nothing) and puts back what did not fit.

## `SmartMoveItemStack`

- 0, equip or merge (double click): armor goes onto its armor slot
  (whatever is there); otherwise stacks it stacks with are pulled into the
  slot, first from the open window's slots, then from armor, hotbar,
  utility, storage, backpack in that order: smallest stacks first (then by
  place), until the slot is full.
- 1, put in the hotbar or the window (shift click): from a window slot,
  into the player's pickup sections; else into the open window's slots
  first (done if any of it went in); then armor onto its armor slot if
  that is empty; then storage → hotbar, hotbar → storage, other sections →
  the pickup sections.
- 2, put in the hotbar or the backpack: from the backpack into the pickup
  sections, else into backpack, storage, hotbar.

The pickup sections come from the player's `SyncPlayerPreferences`, per
kind of item (armor; weapons and tools; usable items; items that place a
solid block; the rest): hotbar → hotbar, storage, backpack; storage →
storage, hotbar, backpack; backpack → backpack, storage, hotbar (hotbar by
default). Picked-up items go there too.

## Other packets

`DropItemStack` drops the quantity only if the slot holds that many.
`SetActiveSlot` sets the utility or tools slot in use. The official server
disconnects a client asking for the hotbar (`hotbarChangeWithoutInteraction`),
an unknown section (`invalidInventorySection`, with the section), a slot
out of range (`hotbarSlotOutOfRange`, with the section) or the slot already
active (`hotbarSlotAlreadySelected`). Aerie does the same, with the same
disconnect packets. With Aerie's safety net on (spec 25) the client is kept:
it is told its slot again (hotbar, out of range) or the request is dropped
(unknown section, already active), with a warning in the log, and only a
client refused more than 20 times within 10 seconds is disconnected, with
the official reason.

## What clients receive

A section's stacks are listed in the order of the official server's map
(the open addressing table of spec 10's sets, made for 16 entries and
filled in ascending slot order: slots 0–5 come as 0, 2, 4, 1, 3, 5).
Inventory packets from client moves go out before the window's update.

Every section a successful move set is sent at the end of the tick, even
when its content did not change (a slot moved onto itself, a stack that
went back where it was).

## Inventory actions (`InventoryAction`)

One packet: a section id, an action (take all, put all, quick stack,
sort) and a data byte the official server ignores. Only section ids of 0
or more (an open window's id; 0 is the storage, and only for sort) or the
backpack are looked at; the others do nothing. A window action does
nothing unless that window is open and holds items (a container, a
processing bench or a structural bench).

- **Take all**: every stack of the section, slot by slot from the first,
  goes to the pickup sections of its kind (hotbar, storage, backpack in the
  order the player's preferences give), as a move of the whole quantity:
  onto stacks it stacks with first, then empty slots; what does not fit
  stays where it was. A processing bench only gives its output slots (not
  fuel or input); other windows give every slot that may give.
- **Put all**: every stack of the storage (not the hotbar), slot by slot,
  goes into the section, with the section's filters; what does not fit
  stays.
- **Quick stack**: every stack of the hotbar, then of the storage, slot by
  slot, goes into the section, but only a stack of a kind the section
  already holds (the check is made slot by slot, as the section fills);
  it goes onto stacks it stacks with first, then into empty slots of the
  section.
- **Sort** (storage, backpack or an open window's section): stacks of the
  same kind are first merged, in slot order, each up to its max stack
  (items with a max of 1 never merge); the stacks are then ordered by
  kind (weapon, armor, tool, plain item, builder tool), then by the item's
  name key compared as text (character code units); stacks tied keep
  their order. They are laid out from the first slot; slots that cannot
  give their stack, or cannot take the next one, are skipped. Any
  non-empty section is sent afterwards, even when the order did not
  change.

The answers are the ones of a move: the sections of
`UpdatePlayerInventory` that report a change at the end of the tick, then
the window's update when the window's container changed. Which sections
report a change is not only which slots changed:

- **Take all**: a stack that goes into an empty slot of the pickup
  sections reports a change of all of them (the hotbar and the storage,
  even when only the hotbar changed); a stack that only joins existing
  stacks reports the sections it changed.
- **Put all** (a single source, the storage): the storage reports a
  change when it had no stack to try or any move worked, so a put all
  with an empty storage still sends the storage (with no window update:
  the window's container did not change); not when stacks were there but
  none fitted.
- **Quick stack** (the hotbar and storage as one source): only the
  sections a stack was taken from report a change; with nothing to move
  nothing is sent.
- **Sort**: the storage and an open window's section are sent even when
  empty.

## The tools section (-8)

A player joins with the editor tools in the tools section. Nothing about
the player decides it: not the game mode, not permissions, not a world or
server setting. The section has 23 slots; on every join the server empties
it and fills it from slot 0 with one of each item named by the tools menu
assets (`Item/PlayerToolsMenuConfig`, field `BuilderToolItems`), asset by
asset and in list order. The stock assets list six: the paint, sculpt,
selection, paste, line and layers tools, so slots 0 to 5 hold them with
quantity 1 and no durability. A saved tools section never survives a join:
it is replaced. Changing the game mode or permissions does not touch it
and sends no inventory.

The join sends the whole inventory first (tools included), then, in the
next tick, the tools section alone once more: the server fills it after
the section's change tracking started, so the change is reported. That
second packet lists the slots in the usual map order (0, 2, 4, 1, 3, 5
for six). The active tools slot is not named at join (only the hotbar and
utility slots are): it stays -1 until the client sets it, as before.
`/clear` empties this section too, and nothing refills it until the next
join. The editor tools' own interactions are not part of this.

In Aerie: `aerie-assets` writes the item names as `BT item` lines of a
server table; the hub fills the section on join and marks it changed so
the next tick sends it.

## Not done yet

If several tools menu assets exist, the official order between assets is
its hash map order; Aerie sorts by asset name (the stock game has one).

A stack's metadata (display name,
stored block state) and quality override are not kept, stacked on or sent
(the quality is always sent as -1, no metadata): this is its own issue.
Nothing else is known to differ.

## Core abilities leaving their slot

Before a move touches a core slot of the abilities section (slots 0 and 3,
the first of each line of three) the server checks the supports on that
line. For a move into a core slot (from another section, or from a
support slot's swap) the incoming stack must be a core that is not the
core of another line, else the check ends there and the normal move rules
refuse or allow it. For a move out of a core slot, the stack that would
come back (if any) must be such a core as well. The supports of the line
that do not fit the new core (all of them when the slot ends up empty)
are then sent, one by one, to the rune bag, the storage and the hotbar
in that order, each container taking what it can through its filters.
The move only goes on if the empty slots of those three sections are at
least as many as the supports to send (counted as empty slots only); if
not, nothing moves and the sections involved and the abilities are sent
again unchanged.

The same check runs before a drop and before a smart move that is not the
double-click kind, with the slot as a plain removal (every support leaves).
A swap of two core slots of the abilities section only leaves the line
alone when they are the same slot.

In Aerie: `Inventory::prepare_core_change`, called from the world's
inventory packet handler before the move, drop or smart move.

## Checked against the official server

The same moves sent to both servers (stacks split into storage, moved onto
themselves, double clicks, shift clicks both ways, a move to the backpack)
give the same inventories and the same inventory packets.

Inventory actions without a window, on both servers with the same items
and the same packets: sorting the storage (merging, kinds, name order,
an empty storage, a storage whose order does not change: the packet is
sent each time), and the backpack, and the ignored cases (a window that is
not open, the hotbar or storage as the section of a take, put or stack,
other action types) give the same
inventory packets. With a small chest open (window 1) the same
actions give the same inventory packets and window updates on both
servers, in the same order: quick stack, sort, take all, put all (empty
storage and moving items), quick stack with nothing matching, take all
joining stacks and filling empty slots, and sorting an empty chest.

Core abilities (`tools/diff/abilities.txt`, `tools/diff/inventory.py`): a core
with its support in the abilities section, then another core swapped onto
the first one's slot: the support goes to the rune bag and the first core
to the hotbar slot the new one came from. Inventory packets and final
inventories are the same on both servers. Without room for the supports
(refused move) is covered by a unit test only.

Joining, on both servers: the join inventory packet is byte for byte the
same (six tools in slots 0 to 5, capacity 23), the following tools-only
packet has the same slots in the same order, the active slots are the
same, and after `/gamemode creative` and `/gamemode adventure` the tools
section is unchanged and no inventory is sent on either.

## Kept between sessions

A player's inventory is kept with the world, and with it the active
hotbar, utility and tools slots: a player who comes back holds what was
held when leaving, and the server names those slots right after the
inventory at join. Aerie writes both when the player leaves and, when
they changed, with the periodic save (every 150 ticks), so a server that
stops without warning loses a few seconds at most.
