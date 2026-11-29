# 32 - Player movement as other players see it

How the official server turns a client's movement reports into the
updates other players receive, and what Aerie does the same way. In prose:
the reference was read, nothing is copied from it.

## What the official server does

**Reports are queued, not forwarded.** A client sends a movement packet
many times a second: absolute or relative position, body and head
rotation, movement states (running, jumping, on ground...), a velocity.
The server does not act on it in the connection's thread; it puts what the
packet says in a per-player queue, and the world applies the queue once at
the start of each tick, in order. Several reports in one tick end as the
last value of each field. (While a teleport is unconfirmed, only the
movement states go through; see spec 31.)

**Viewers are told once per tick, from a comparison.** Every tracked entity
remembers the transform (position, body rotation, head rotation) and the
movement states that were last sent to its viewers. Once per tick, after
the world applied its input, each entity's current values are compared with
the remembered ones, exactly (no threshold, no rounding):

- if the position or either rotation differs, one transform update with the
  three values goes to every viewer except the entity itself, and the
  remembered transform becomes the current one;
- if the movement states differ, one movement-states update goes out and
  the remembered states are replaced;
- if nothing differs, nothing is sent.

A viewer's updates for one tick go in one entity-updates packet, with one
entry per entity, so an entity that changed its transform and its states
in the same tick has both in one entry. A report that repeats the same
position and rotation (the client does this when standing still) therefore
costs nothing, and a client that reports twice per tick costs one update.

**Any change of the transform is announced the same way**, a teleport
included: the teleport changes the position, and the next comparison sends
it. There is no separate "teleported" update to viewers.

## In Aerie

`movement.rs` holds what viewers were last told of a player (`Sent`) and
the comparison (`Sent::changes`); the hub keeps one per player in the
world, set from the entity that was shown to the others when the player
entered the world. `Hub::movement` only stores what the client reports (as
before, including the hold while teleports are unconfirmed). `Hub::tick`
calls `movement_step` before the item updates: it collects each player's
changes, and the tick's entity-updates packet for each viewer carries the
entries of every other player. The teleport command no longer sends the
transform itself; the tick does.

## Not done yet

- The entity of a joining player (spawn position and rotation shown to
  others, and when) differs; see below.
- The order of the two components of one entry (transform before movement
  states) is a guess: the official order depends on how its tracker systems
  are scheduled, and the probe cannot send movement states yet to compare.
- The order of the entries inside one packet (players, items, falling
  blocks, stat updates) is not compared with the official server when
  several kinds change in one tick.
- Aerie applies a report as soon as it arrives, not at the start of the
  next tick; what viewers get is the same, since they are told at the end
  of the tick, but an action that reads the position in between sees the
  newer one.
- Movement that the server itself causes (knockback, mounts, falling) does
  not exist in Aerie.

## Checked against the official server

One probe moved while a second probe watched, on both servers, with the
same script (absolute moves 0.3 s apart that change the height, then x,
then z, so each should be one update). The watcher received the same
updates in the same order with the same contents on both: one transform
per step. A faster script (moves in the same tick, a repeated position, a
repeated rotation, two turns in a row) gave the coalescing described above
on both: moves inside one tick arrive as one update with the last values,
repeats arrive as none. The official server's tick timing varies under
load, so the fast script's counts vary slightly from run to run.

Difference left: the first transform the watcher receives. Aerie shows the
entity at the spawn with no rotation as soon as the player joins and then
sends the player's first move; the official server shows the entity first
when the tracker adds it, already at the moved position and rotation. That
belongs to the join (spec 05), not to the movement echo.
