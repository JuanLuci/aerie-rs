# 34 - Saved player data

What a player gets back when it joins again with the same id, and what
the official server keeps for that. In prose: the reference and the
official server's own save files were read, nothing is copied.

## What the official server does

A player's save is one file per player id, written when the player leaves
and every so often while it is in the world. Besides the inventory (spec
14), recipes (spec 09) and stats (spec 17) it holds:

- **Game mode.** The last mode, written for every player (a new player
  gets the world's default assigned at its first join, and keeps it after
  the world's default changes). On join the saved mode is used; only a
  save without one takes the world's default.
- **Where it was and which way it faced.** The position, the body rotation
  (yaw; the save keeps pitch and roll too) and the head rotation. The
  spawn teleport of a join always carries both orientations: the body's
  and the head's, as saved.
- **Active effects**, each with its asset name, initial and remaining
  time, the time since its last cycle (the save calls it the time since
  the last damage), whether its first cycle ran, infinite, debuff, icon and
  invulnerability. Effects the assets no longer have are dropped.
- Things that do not show in packets compared here: discovered zones,
  saved hotbars, the block placement override, memories.

**Joining again.** Effects are put back with the time they had when the
player left. The player's first entity update lists them with that time;
the player is then ticked once before the entity is shown again, so the
second update has one tick less (about 0.033 s), and nothing else is sent
for them. From then on they run as usual (a regeneration cycle comes when
the time since the last cycle reaches the effect's cooldown: a player that
left 1 s into a 2 s cycle gets its next heal after about 1 s). Effects do
not run until the player is in the world, so the join itself costs a
player's effects no time.

## In Aerie

`playerdata.rs`: the text of `<world>/player/UUID.txt` (`mode`, `body`,
`look`, one `effect` line per active effect) and its parsing, without a
world. `effects.rs` gives a controller's effects out (`saved`) and takes
them back (`restore`); `world.rs` reads the file when a player connects
(game mode, rotations, effects), writes it, with the stats, when the
player leaves, at shutdown and with the periodic save (every 5 s, only
when something changed); `join.rs` sends the saved game mode, the
rotations in the entity update and the spawn teleport, and the effects in
the player's first update.

Effects only run for a player that is in the world (its entity update has
been sent). Stat regeneration still also runs during the join (not checked
against the official server).

## Not done yet

- The join of a creative player sends more on the official server than
  Aerie does (also for a world whose default mode is creative): the
  builder tools sound set, the empty list of enabled builder tools and the
  game mode swap chain with its later cancel. The builder tools sound set
  and tools list are sent to every player on the official server, not only
  creative ones.
- A creative player that rejoins below full health: the official server
  has it at exactly its normal maximum (100 for health) in its second
  entity update, Aerie adds the creative regeneration on top (140 with
  health 40). It looks like the same creative-join gap as above (the
  creative effect's maximum modifiers); not looked into further. Rejoining
  in adventure, or in creative with full health, matches.
- A new player's spawn rotation (the official one faces yaw 3 pi / 2) and
  the orientation in its spawn teleport (issue 75).
- Position is still appended to `players.txt` on leave only (not with the
  periodic save), and carries no rotation of its own.
- Discovered zones, saved hotbars, block placement override, memories,
  death state and the invulnerable component of the save are not kept.
- No command applies an effect to a player (`/player effect apply|clear`
  answers "not available"), so effects were compared by writing the same
  save by hand on both servers (below).

## Checked against the official server

`probe` with a fixed `--uuid`, the same script on both servers, two
visits each, `tools/diff/state.py` on the labelled states of the second
visit:

1. Visit 1: `/gamemode creative`, `/player stats set Health 40`, `/player
   stats set Stamina 4`, `look 2.0 -0.4`, a `goto`; leave. Visit 2 (and a
   second one after restarting Aerie): game mode, stats, body and look
   are the same on both (`same` at 1 s and at 4 s). The spawn teleport
   carries the same orientations.
2. An existing save with an active regeneration buff (30 s left, 0.5 s
   into its cycle), creative, a facing, health 40, written by hand as an
   official save file and as an Aerie file: the same game mode, health,
   rotations and effect on the second visit and 4 and 6 s later; the same
   two effect updates (30 and one tick less) in the same ticks. The
   official server's own save after the visit shows the remaining time
   going down as expected; Aerie's does too.
3. The join sequence of the second visit was compared: apart from the
   items listed under "Not done yet" (and the other things other specs
   already list as different) the same packets in the same order.
