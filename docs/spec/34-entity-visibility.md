# 34 - Which entities each player is sent

How the official server decides which entities a player's client is told
about, when they are added and removed as players move or change their view
radius, and what Aerie does the same way. In prose: the reference was read,
nothing is copied from it.

## What the official server does

**Every player has a view radius, in blocks.** A client asks for one in
chunks of 32 blocks (the `ViewRadius` packet, in blocks, which the server
rounds up to whole chunks) during setup and whenever the player changes the
setting; until it asks, 6 chunks apply. The server keeps the asked value
(never below zero) and uses it clamped between zero and its own limit
(`MaxViewRadius`, 32 chunks unless configured, 1 to 32). After the join the
server sends the client its limit in blocks. The radius an entity-view uses
is that clamped value times 32, set when the player joins and each time a
`ViewRadius` packet arrives.

**Who is in view.** Once per tick, for each player, the server collects the
entities whose position is strictly inside a sphere of the view radius
around the player (an entity exactly on the radius is out), then drops the
ones too small for their distance: an entity with a hitbox whose largest
side is smaller than 0.000035 times its squared distance is not sent (a
player model, 1.8 blocks, is left out beyond about 226.8 blocks; a dropped
item, 0.5, beyond about 119.5; a falling block of one block, beyond about
169). The ratio can be changed with `/entity lod`. The set includes the
player's own entity (at distance zero), so a radius of zero removes even
that.

**The set is worked out a tick behind the movement.** The positions the
search uses, for the viewer and for everything else, are the ones from
before the tick's movement was applied: a player that walks across the
edge is sent its last transform update in the tick it moved and removed one
tick later, and a player that walks in is sent in full one tick after the
move. A viewer that changes its own radius is the exception: the new
radius counts at once.

**What is sent.** The server remembers, for each player, which entities its
client has. When an entity is in the set and the client does not have it, it
is sent in full (every component the entity has, with its current values);
when the client has it and it is no longer in the set, its id goes in the
`removed` list of that tick's entity-updates packet; when both, it gets its
ordinary updates. An entity that left the world is removed in the same way.
Everything for one player in one tick is one entity-updates packet.

A player seen by another is sent as: model, name plate, hitbox collision,
equipment, UI components, movement states, stats (the shared ones),
effects, transform, in that order (a skin only when the player has one). A
player that comes back into its own view (only a view radius of zero does
that) gets the same without the movement states. Items are sent as the stack,
intangible, and the transform; falling blocks as the block, the hitbox
collision config and the transform.

**Commands.** `/player viewradius get [player]` tells the player's radius in
chunks (clamped), the radius the client asked for, and the radius in blocks
in use. `/player viewradius set <radius|default> [--blocks] [--bypass]`
sets the asked radius (`default` is 32 chunks, `--blocks` rounds a block
count up to chunks), refuses more than the server limit unless `--bypass` is
given (which uses the number as it is, with the radius in blocks not clamped),
and sends the client a `ViewRadius` packet with the new radius in blocks.
`/maxviewradius [radius|reset]` changes the server limit and recomputes
every player's radius.

## In Aerie

`visibility.rs` holds the pure rules (radius arithmetic, the strict sphere
and the size rule, the set difference). `world.rs` supplies the entities
(`Hub::subjects`: players in the world, announced items, falling blocks,
items flying to a player) and works out the viewers' packets in the tick
(`items_step`), after the tick's changes: for each player in the world, the
ids it was sent (`Entry::tracked`), the set in view, the removed ids and the
full entities for the new ones, placed where their first change would have
been. A position snapshot (`Inner::snap`) taken at the end of every tick
gives the one-tick lag; entities made in the tick use their position at
once, so items are announced in the tick they appear, as before.

Entering and leaving: `enter_world` sends the new player's entity to the
players whose view it is in, and sends it the players, falling blocks and
dropped items in its view, instead of everything; the creatures and
projectiles in its view are sent by the next tick, as entities that came
into view. Only what was sent counts as known: a creature counted as known
without being sent would get updates the client cannot place, and never
its full entity. `leave` removes it only for the players that were sent
it.
`login.rs` reads the radius a client asks for in setup and `join.rs` passes
it to the hub, and the `ViewRadius` packet during play is handled by
`Hub::set_view_radius`. `MaxViewRadius` from the config is the limit
(`Hub::with_max_view_radius`).

Players are sent to each other in the official order of components, without
a skin that was never set; this also changes what the join sends.

The commands `/player viewradius get` and `set` are done, with the same
replies, the same `ViewRadius` packets and the same permission as the other
two-level player commands.

## Not done yet

- `/maxviewradius` (its tree and the live change of the limit), `/entity
  lod`, `/entity resend`, `/entity tracker`, hiding players (`/hide`):
  the limit can only be set in the config file or `--max-view-radius`.
- A player's hitbox size comes from its model's hitbox; the model scale is
  not applied. Dropped items and items in flight are given a hitbox of half
  a block (the official default when the item has no model bounds); an item
  that has its own model bounds would be sent at other distances.
- The player a viewer is first shown at join: where the entity is placed
  (spawn position), and that the joining client gets the others in the same
  packet as its own entity, still differ from the official join; see spec
  32.
- A player's equipment and effects that changed after it joined are not in
  the entity a late viewer is sent (stats, movement states and transform
  are).
- The order of the entries inside one packet, and of the ids in the removed
  list, is not compared (the official order depends on hash order).
- Players that have a skin: Aerie never knows one.

## Checked against the official server

`tools/diff/entities.py` lists what one probe was told about entities, per
packet, with entity ids numbered by first appearance and positions relative
to the test origin. Two probes at once on each server, the same scripts
(sleeps and `goto`, `send` for the `ViewRadius` packet), the lists compared
with `diff`:

- Walk away and back: one probe stays, the other goes to 100, 224.4, 224.5
  and 224.6 blocks (distances 99.5 to 224.1), to 300 and back to the start,
  each step 0.7 s apart. Both servers: the watcher gets transform updates up
  to the one at 224.5 (distance 224.0), is told the player is removed one
  tick later, gets nothing at 224.6, gets the player in full when it comes
  back to 100.5, a transform update and a removal at 300.5, and the full
  entity again at the start. The walker's own list of the watcher is the same.
- View radius changes and the size rule: the walker asks for 1024 blocks and
  goes to 200, 225.5 and 227 away from the watcher (a player, 1.8 blocks,
  is still sent at 225.5 and left out at 227), then asks for 64, 96 and 97
  blocks at 100 away, goes to 96.0 away (out, the edge) and 95.9 away (in),
  asks for zero (the watcher and the walker itself are removed from its
  view) and for 224 again (both come back; the walker's own entity without
  movement states). Same on both servers.
- Items: one probe drops an item (straight down) and a second walks to 119.0
  away (in) and 120.0 away (out), asks for 64 blocks (out at 119, in at 61,
  out at 65, nothing at exactly 64.0, in at 63.9), and goes away. Same
  spawns and removals on both servers.
- Falling blocks: blocks placed in the air above a floor 150 to 180 blocks
  from a probe, ticked to fall. Both servers send the falling block to the
  probe up to 169.5 blocks away and not at 170.5 or 180.5.
- Commands: `/player viewradius get`, `set 40` (over the limit), `set 3`,
  `set 100 --bypass`, `set abc`, `set 65 --blocks`, `set default`, a
  `ViewRadius` packet asking for 2000 blocks and for zero: the same replies
  (the asked radius 63 chunks, the clamped radius 32, 3200 blocks with the
  bypass) and the same `ViewRadius` packets to the client on both servers.

Differences left in the lists: the spawn position of a joining player, and
the creatures, items and stats updates the official world has of its own.
