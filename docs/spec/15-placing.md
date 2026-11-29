# 15 — Placing blocks

Behaviour of the official server, written from reading it and checked
with captures; no code.

## What the client reports

A placement is an operation of an interaction chain whose client data has
a block position, a block rotation and a placed block id. The server acts
on each operation once (the client repeats chain data in later updates).
The held stack is the one in the chain's active hotbar slot.

## Checks

- No held stack: nothing happens.
- Reach: the block's centre is within the held item's use distance plus 2
  of the player's eyes (`InteractionConfig.UseDistance`: 5 in adventure,
  6 in creative by default, 1 for a mode an item's map leaves out; in
  creative at least the player's creative interaction distance, 10 by
  default, at most 128). Too far: nothing happens.
- The held item must place a block. The block placed is the client's if it
  is that block or one of its placement overrides (wall, floor, ceiling);
  otherwise the item's own block. An unknown client block id fails.
- In adventure the held slot loses one item first; if the slot no longer
  holds that stack the player gets `server.modules.interaction.failedCheck`
  and nothing is placed. A missing, empty or unknown block then gets
  `failedCheckBlock`, `failedCheckEmpty` or `failedCheckUnknown` (the item
  stays used up).
- Every cell the block fills (spec 10, fillers) must be air, a non-solid
  block, or an unknown filler (not checked with creative no-physics).

## Placing

Each non-solid block in those cells breaks first: its break sound, its
cell emptied with the physics particle, its area marked for support
checks, and its soft drop (or its own item) dropped. Then the block is set
with its rotation (fillers, particles, support marking as spec 10). A block
that can be placed as decoration (ignores support when placed, or drops
its default item when placed) is marked decoration, as is everything in
creative no-physics.

A placement that fails at the cells, or sets nothing new, gives the item
back (to its slot, else anywhere in the hotbar; if neither,
`failedAddBackAfterFailedPlace`) and sends the client the block the
position really holds.

## When the world forbids it

The world's gameplay configuration (an asset the world names; the default
one unless the world is set to another) has a flag that forbids placing
blocks altogether. The check comes after the held block was validated (the
failure messages above still come first) and after the item was taken in
adventure mode, in every game mode. When the flag is off the placement
fails like one that found no free cells: the item goes back, the position
is resent, and no message is sent. The chain is not failed by it; it
answers with the block the position holds.

A second rule, for adventure players only, looks at the environment of the
section the block would go into: an environment can forbid changing blocks,
and then the player is told `server.modules.interaction.buildForbidden` and
the placement fails the same way. No environment shipped with the game
forbids changes, and every chunk Aerie sends has the same environment, so
this rule has no effect yet.

## Switching the configuration while the world runs

`/world settings gameplayconfig set NAME` (spec 28) stores the name in the
world's settings; nothing else is checked, so a name that is no asset is
accepted and read back as typed. The configuration in effect is the asset
of that name (any letter case), or, when there is none, the built-in
configuration (the schema's defaults: everything allowed, normal time).
What follows:

- The building rules are read from the configuration in effect each time
  they are needed, so they change at once, for every player.
- Players already in the world are not sent the gameplay packet or the
  movement settings again. The only thing they are sent is the time
  settings packet, and only when the settings in effect now differ from the
  ones sent last (each tick compares them): a switch between two
  configurations with the same day and night lengths sends nothing. The
  packet comes right after the command's reply, to everyone in the world.
  A configuration that sets its own `World` section starts from the
  schema's defaults rather than from its parent's day and night lengths
  (1151 s of night, not 1152), so switching between such a configuration
  and one that inherits them sends the packet.
- Players who join later are sent the gameplay, time and movement packets
  of the configuration in effect then.
- A game mode change after the switch sends the movement settings of the
  configuration in effect then.

## What clients receive

The block change goes out with the tick's changes; the placement's
particles go out after the block changes and before the height changes;
the hotbar after that.

## Not done yet

The built-in configuration's movement settings (a name that is no asset):
the official server uses its own built-in movement values, which differ
from the default asset's in about ten fields; Aerie sends the default
asset's. A game mode change after the switch is expected to follow the
new configuration (read, not compared: no shipped configuration changes
the movement settings).

The server's own chain updates back to the client (the official server
answers each chain with its state); the gameplay config's
environments that forbid changes (described above; no shipped environment
forbids them, so it could not be compared); prefab lists; connected blocks
(stairs, fences); a block entity carried in the item's metadata.

## In Aerie

`gameplay.rs` holds the world's configuration name and what each
configuration gives (the packets built at start-up as `KIND:NAME` lines of
the server table, plus a built-in one under the name `*`). The world reads
the building rules through it, sends the time settings change from the
start of a tick, and the join takes its packets from it.

The server table has a `W` line per gameplay configuration with its three
building flags and its break bypass tag. The world uses the configuration
named by `--gameplay NAME` (`Default` otherwise), and players are sent that
configuration's packets when they join. `place_in` refuses when the
placement flag is off, as above.

## Checked against the official server

A player in the world, then `/world settings gameplayconfig set` to each
shipped configuration, to a name that is no asset, to the default's name in
lower case, and `reset`, one second apart: the same replies and the same
time settings packets (sent only on the switches that change them, in the
same places) on both servers. A second player joining after a switch to
the forbidding configuration, to a non-asset name and back to the default
is sent the same gameplay and time packets. A recorded placement chain
replayed after `set CreativeHub` is refused the same way on both (the
block is not placed, the item is given back, the position resent), and
after `set Default` it places the same way.

With the world set to a configuration that forbids placing (a recorded
placement chain replayed on a free cell, dirt in hand, adventure): both
servers answer the chain the same, the block is not placed, the stack is
back to 5 and the position is resent (the same block change). The official
world was set with its settings command for the run and put back after it.

A recorded placement chain moved to the same kind of spot on both servers
(its root interaction ids translated by name: the two servers number root
interactions differently): the same block, particle, height and hotbar,
in the same order; onto a solid block, the same resent block and hotbar
with the item given back.
