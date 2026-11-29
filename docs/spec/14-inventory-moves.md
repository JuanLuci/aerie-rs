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

Stacks that come from a client
packet (`SetCreativeItem`, `DropCreativeItem`, `SmartGiveCreativeItem`) are
still rebuilt from the item name and quantity alone: whatever quality or
metadata the packet carries is dropped. Stacks saved inside containers and
benches (not in a player's inventory) keep no quality override and no
metadata. The metadata reader and writer do not cover: the other extended and shell
forms (binary, regular expression, timestamp, decimal, min and max key,
symbol, code, `Date(…)`, `UUID(…)` and so on: they fail with a message that
is not the official one), characters the writer should escape because they are
unassigned in the Unicode version of the official runtime (only the ones
listed are escaped), and unpaired surrogate escapes (they become the
replacement character). `/give --durability` is not read. Nothing else is
known to differ.

## Quality and metadata of a stack

A stack carries, besides its item, quantity and durability:

- a **quality override**: the index of an item quality set on the stack
  itself. Without one the stack counts as its item's own quality (the
  item's `Quality`, index 0 when it names none);
- a **metadata document**: a BSON document (display name, stored block
  state, anything a feature writes). It can be absent, which differs from
  an empty document.

Stacking (every place that merges: moves, adding, double click, sort,
take/put/quick stack, item entities merging on the ground) requires the
same item, durability, max durability, effective quality (the override or
else the item's own: an override equal to the item's own quality still
merges) and equal metadata. Documents are equal when they hold the same
names with equal values in any order; values of different kinds differ
(the integer 1, the long 1 and the double 1.0 are three different values),
NaN equals NaN, 0.0 differs from -0.0, and absent differs from empty.
Joining an existing stack keeps that stack's own document and quality.

On the wire (`ItemWithAllMetadata`) the quality is the override, or -1 when
there is none (even if the item's own quality is not 0), and the metadata is
the document as one line of relaxed extended JSON, or absent. The writer
prints names in the order they were first written, `": "` after a name and
`", "` between entries and array elements; integers as plain numbers, doubles
as Java prints them (`1.0`, `1.0E-7`, `1.23456785E7`), NaN and infinities as
`{"$numberDouble": "NaN"}`, dates as `{"$date": "…Z"}` ISO text when between
the years 1970 and 9999 (milliseconds only when not zero, trailing zeros
trimmed) and as `{"$date": {"$numberLong": "…"}}` otherwise, object ids
as `{"$oid": "…"}`, `undefined` as `{"$undefined": true}`. Strings escape
`"`, `\`, backspace, form feed, newline, carriage return and tab by letter,
and control, format, line and paragraph separator, private use, unassigned and
surrogate code units as `\u` plus four lowercase hex digits (so a character
beyond the basic plane comes as two escapes); other characters, spaces of any
width included, are written as they are.

### Reading a document (`/give --metadata`)

Written from probes of the official command only (about 280 texts). The
text is read left to right, once, skipping white space (any Unicode space
or control white space) between items.

**Items.** A *word* is a letter, `$` or `_` followed by letters, digits,
`_` or `$`. A *string* is wrapped in `"` or `'` (the same one closes it).
A *number* starts with `-` or a digit. The other characters that stand
alone are `{ } [ ] ( ) : ,`. Any other character where an item must begin
fails with `Invalid JSON input. Position: P. Character: 'C'.`, P being the
1-based place of the character in UTF-16 units (so `{a.b:1}` fails at 3).

**Strings.** Escapes: `\'`, `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t` and
`\u` plus four characters read as hexadecimal (a sign is tolerated). Any
other escaped character fails with `Invalid escape sequence in JSON string
'\q'.` (the character after the backslash). Four characters that are not
hexadecimal fail with `For input string: "12zz" under radix 16` (the four
characters, whatever they are); fewer than four left in the text fail with
`Trying to read past EOF.`. A string that is not closed fails with `End of
file in JSON string.`. (A backslash that ends the text was not probed.)

**Numbers.** `-`? then digits (leading zeros are fine: `01` is 1, `-0` is
0), then optionally `.` and digits, then optionally `e` or `E`, an optional
sign and digits. `-Infinity` is also a number. The number must be followed
by `,` `}` `]` `)`, white space or the end of the text. Anything else
(`1.`, `1e`, `1e+`, `1a`, `1d`, `0x10`, `-`, `-x`, `-Inf`, `-Infinityx`,
`1.5.5`) fails with `Invalid JSON number`. Without a point or exponent the
number is an integer: 32 bit when it fits, else 64 bit, else it fails with
`For input string: "TEXT"`. With a point or exponent it is a double
(overflow gives infinity: `1E400` is Infinity).

**Words as values.** `NaN` and `Infinity` (doubles), `true`, `false`,
`null`, `undefined`; the case matters. Any other word fails with
`JSON reader was expecting a value but found 'WORD'.`; the same message,
with the character, comes for `)`, `(`, `:`, `,`, `]`, `}` where a value
should be, and with the next item's text (its characters, a string's
content, a number's value) for what else cannot start a value.

**Document.** `{`, then members, then `}`. A member is a name (a word or a
string; a number there fails as a number), `:` and a value. A comma may
come between members, once, and only after a member (never first, never
doubled); it may also be missing. A comma after the last member is fine.
Failures: no name where one is due `JSON reader was expecting a name but
found 'X'.` (X is `<eof>` at the end of the text, which is also what an
unclosed document gives); no colon after a name `JSON reader was expecting
':' but found 'X'.` (so `{a:1,b}` and `{'a'}` give `}`). A name repeated
keeps its first place and the last value. Text after the closing `}` is
ignored.

**Array.** `[`, values, `]`; at most one comma
before each value, and one before the closing `]` (`[,1]` and `[,]` are
fine, `[1,,2]` fails with the value message at the second comma).

**What the whole text must be.** A document. Otherwise it fails with
`readStartDocument can only be called when CurrentBSONType is DOCUMENT, not
when CurrentBSONType is K.`, K being the kind of the first item: `STRING`,
`INT32`, `INT64`, `DOUBLE` (also `NaN`, `Infinity`, `-Infinity`),
`BOOLEAN`, `NULL`, `UNDEFINED`, `ARRAY`, `END_OF_DOCUMENT` (empty or only
white space), and for a document that is an extended form
(below) its kind: `INT32`, `INT64`, `DOUBLE`, `DATE_TIME`, `OBJECT_ID`,
`UNDEFINED`. (The extended form is read first, so its own failures win.)

**Extended forms.** A document whose first name is one of `$numberInt`,
`$numberLong`, `$numberDouble`, `$date`, `$oid`, `$undefined` (as a word or a
string) is not a document but one value, and it has no other member (a
second one fails with `JSON reader expected token type 'END_OBJECT' but
found ','.`). After the name a missing colon fails with `JSON reader
expected token type 'COLON' but found 'X'.`.
- `$numberInt`, `$numberLong`, `$numberDouble`: a string (else `JSON
  reader expected a string but found 'X'.`) converted the way Java parses
  numbers: an optional `+` or `-` and digits for the integers, nothing
  else around them; for the double, white space around it is dropped,
  `NaN`, `Infinity`, a sign, decimal digits with a point and exponent, and
  one trailing `f`, `F`, `d` or `D` are accepted. A bad text fails with
  `Exception converting value 'TEXT' to type java.lang.Integer` (`Long`,
  `Double`).
- `$oid`: a string of 24 hexadecimal digits (any case, kept lower case);
  another length fails with `state should be: hexString has 24
  characters`, a bad digit with `invalid hexadecimal character: [g]`.
- `$date`: an integer (32 or 64 bit: milliseconds since 1970), a string
  (a date, below; failure `Failed to parse string as a date`), or a
  document `{"$numberLong": "MS"}`; anything else fails with `JSON reader
  expected an integer or string but found 'X'.`.
- `$undefined`: the word `true`, else `JSON reader requires $undefined to
  have the value of true but found 'X'.`.
A document whose first name is another `$` name is an ordinary document.

**Dates in text.** `YYYY-MM-DD`, optionally followed by `T`, `HH:MM`,
optionally `:SS`, optionally `.` and digits (cut to milliseconds), and then
`Z` or `+HH:MM` / `-HH:MM` (the zone is required when a time is there;
`+HHMM` fails). Date alone means midnight UTC. Months, days (leap years
included), hours, minutes and seconds out of range fail.

**Shell forms** (as a value): `NumberInt(`, `NumberLong(`, `ISODate(`,
`ObjectId(` then an argument then `)`. A missing `(` fails with `JSON
reader expected token type 'LEFT_PAREN' but found 'X'.`, a missing `)`
with `... 'RIGHT_PAREN' but found 'X'.`.
- `NumberInt(n)`: a 32 bit integer or a string; `NumberLong(n)`: a 32 or 64
  bit integer or a string; anything else (a double, a bigger integer for
  `NumberInt`, a word, `)`) fails with `JSON reader expected an integer or
  a string but found 'X'.`; a string that does not parse (the Java integer
  rules above) fails with `For input string: "TEXT"`.
- `ISODate("text")`: a date as above, failing with `Failed to parse string
  as a date: TEXT`; no argument gives the current time; any other argument
  fails with `JSON reader expected a string but found 'X'.`.
- `ObjectId("hex")`: as `$oid`; a non-string fails as above.

Not covered: other shell and extended forms, hexadecimal floating point
texts in `$numberDouble`, a backslash that ends the text, and signs inside
`\u` escapes beyond being accepted.

In Aerie: `meta.rs` (reader, writer, equality), the stack's fields in
`inventory.rs`, the item's quality index and the quality names from the
registries in `crafting.rs`'s book. A saved inventory line ends with the
quality (`-` when none) and the document in an exact text form (every number
tagged with its kind), as hex.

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

Quality and metadata (`/give` with `--quality` and `--metadata` followed by
moves, merges, sorts and a chest's quick stack, take all, put all and sort,
`the decoded inventory packets compared section by section and slot by slot):
the same sections, slots, quantities, qualities and metadata text, in the same
order, on both servers. The
documents compared: names and order, merging in any key order, integers of all
three kinds, doubles, NaN and infinities, dates before 1970 and after 9999,
object ids, unquoted names, single quotes, shell forms, escapes of the
characters listed above; and every failure message above.

## Kept between sessions

A player's inventory is kept with the world, and with it the active
hotbar, utility and tools slots: a player who comes back holds what was
held when leaving, and the server names those slots right after the
inventory at join. Aerie writes both when the player leaves and, when
they changed, with the periodic save (every 150 ticks), so a server that
stops without warning loses a few seconds at most.
