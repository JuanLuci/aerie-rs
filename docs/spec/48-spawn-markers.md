# 48 · Spawn markers

How the official server (build 0.7.7) keeps creatures at fixed places of
the generated world: dungeon skeletons, goblin camps, Feran villages,
cave toads. A prefab carries **spawn markers** among its entities; each
marker places a creature (or a flock) of a role it picks, keeps track of
it, puts it away while no player is near, and places a new one some time
after it is gone. Written from reading it and from probe runs of both
servers on the same seed; no code. World spawning around players is spec
42; the creature itself is spec 37; creatures leaving the world with
their chunk are spec 47.

## Where markers come from

A prefab file lists its entities next to its blocks. An entity whose
components hold a `SpawnMarkerComponent` is a marker: its `SpawnMarker`
field names the marker asset, its `Transform` gives its position and yaw
(radians). An entity with a `SpawnSuppression` component is a spawn
suppressor (its field names a suppression asset). Prefabs also hold patrol
path markers, trigger volumes, encounter managers and, in a few files,
creatures, beacons and props; only markers and suppressors are kept here.

An entity belongs to the prefab column it stands in: its position less the
anchor, rounded down on x and z. When world generation pastes a prefab
into a chunk (spec 40), the entities of the columns falling in that chunk
are placed with it, whatever happens to the blocks (a block mask does not
stop them):

- the position less the anchor is turned with the prefab about the middle
  of the anchor's cell (x and z less 0.5, turned by the prefab's quarter
  turns, plus 0.5), then the paste's origin is added: the anchor's place
  in the world, raised by the column's height offset when the prefab
  follows the ground;
- the yaw grows by a quarter turn (π/2) per quarter turn of the prefab;
- an entity below 0 or at 320 and above is dropped.

Prefabs spawned by other prefabs' blocks bring their entities the same way,
with their own origin and turn. Paste order is kept, and a chunk's markers
are numbered in that order: a marker is known by its chunk and its number.

In the seed 1796049298795 world, 225 chunks around the spawn hold 188
markers and suppressors; 1024 chunks at x 0..1023, z 1024..2047 hold 1168,
most underground (magma caves, scarak hives), some on the surface (Feran
camps, sand skeleton ruins). Every marker the official server sent to a
creative player in three places (6 at a Feran camp, 12 at a ruin, 10 in a
goblin cave) stood where Aerie's generator puts it, to the hundredth of a
block.

## The marker asset

`NPC/Spawn/Markers` (321 assets, inheriting fields from a parent):

| field | meaning | unset |
|---|---|---|
| `NPCs` | weighted choices: `Name` (a role; none: place nothing this time), `Weight`, `RealtimeRespawnTime` (seconds), `SpawnAfterGameTime` (an ISO-8601 duration of game time: `P1D`, `PT15M`), `Flock` (a flock asset by name, or written inline) | |
| `ExclusionRadius` | nothing is placed while a player is this close | 0 |
| `MaxDropHeight` | how far the ground may be below (or above) the marker | 2 |
| `MaxVerticalSpawnOffset` | how far up and down the search looks | the drop height |
| `RealtimeRespawn` | the wait is counted in real seconds, else in game time | false |
| `ManualTrigger` | only placed when triggered (objectives, interactions) | false |
| `DeactivationDistance` | creatures are put away while no player is this close (0: never) | 40 |
| `DeactivationTime` | seconds before that happens again after they came back | 5 |
| `ValidatePosition`, `BlockOverlapHeightCompensation` | the marker may sit at most this far into a block's top | true, 1 |
| `ValidateBelowPosition` | something must be below the marker | true |
| `RequireFitAtMarkerHeight` | the creature must fit in the gap holding the marker | false |
| `MaxHorizontalSpawnOffset`, `SpawnPositionSearch` | search along the marker's facing (`Line`) or around it (`Range`) | 0, `Line` |

In the build, 290 choices wait one game day, the others 1 second to 10
days; 29 markers count real time (toads, bears and foxes 420 s, test
markers 1 to 5 s); 37 are manual. Most leave a player 10 or 20 blocks of
room and put their creatures away beyond 150 blocks (40 for dungeon
creatures).

**Suppression assets** (`NPC/Spawn/Suppression`, 5): `SuppressionRadius`,
`SuppressedGroups` (NPC groups; none: every creature) and
`SuppressSpawnMarkers`. The start camp has one (45 blocks: aggressive,
passive and neutral creatures).

## When a marker works

A marker is an entity of its chunk: it works while its section is ticking
(spec 47's hot sections, and for 15 looks, 7.5 seconds, after its section
stopped being hot). So a marker whose exclusion radius held it while a
player stood there places its creature in the seconds after the player
left, and the player finds it there when coming back (measured on both
servers: a goblin lobber and thief 4 and 5.5 blocks from the player). Each
time it is loaded it is first checked:

1. with `ValidatePosition`: going up from the marker's cell at most
   ⌈compensation⌉ cells, the first open cell (whose block's material is
   empty) gives the surface: the top of the block below it (its hit box
   top), or, when the marker's own cell is open, the top of the block
   under it. No open cell within reach counts as reach + 1. When the
   surface is higher than the marker by more than the compensation, the
   check fails; when higher at all, the marker searches from that height;
2. with `ValidateBelowPosition`: the 192 cells under the marker must hold
   something (a block that is not empty, or a fluid).

A marker that fails is taken out of the world for good.

Then, every tick:

- **It has creatures out** (its count is above 0):
  - with a deactivation distance, when no player is that close (a ball
    around the marker): once its timer runs out it starts putting its
    creatures away (the timer starts at 0, so the first time is at once;
    a creature playing a despawn animation makes it wait for it; a dead
    or busy one restarts the timer), and on the next tick takes them out of
    the world, keeping them whole. When a player comes within the
    distance again they come back, all at the marker's last spawn spot,
    facing the marker's way, under new ids, and the timer is set to
    `DeactivationTime`;
  - while its creatures are in the world they keep telling it so; when
    none has for 35 seconds (they were lost) it places new ones, if
    creatures may be placed in the world at all.
- **It has none**, creatures may be placed (`/spawning`), markers are on,
  it is not manual and no suppressor holds it: a real time marker counts
  its wait down and places when it reaches 0; a game time marker places
  as soon as the game time is past its "spawn after" time (none: at once).

## Placing

1. A choice by weight. A real time marker sets its wait to the choice's
   time now (it only counts down while the marker has no creature, so the
   creature comes back that long after the last one is gone); a game time
   marker clears its "spawn after" time and remembers the choice's
   duration. A choice without a role places nothing: the marker counts as
   having placed (with nothing out, a game time marker tries again the next
   tick).
2. An unknown or unusable role is a failed attempt.
3. A player within the exclusion radius (a ball): nothing happens this
   time, and it is not a failure.
4. The spot (line search with no horizontal reach, which almost every
   marker uses): the marker's column, cut into open gaps between
   floor(y − reach) and ceil(y + reach + the creature's height + 0.2)
   as world spawning does (spec 42, "Gaps"); the gap holding the marker's
   height, else (unless it must fit there) the nearest one; the way of
   moving is the first of walk, wade, walk under water, dive and fly that
   the role's controllers offer by default and it can breathe in; then the
   creature must fit there as in spec 42 ("Trying a gap"). It stands at
   the middle of the cell, on the ground for a walker. A walker whose feet
   end up more than `MaxDropHeight` from the marker's height is refused.
   Any refusal is a failed attempt.
5. The creature is made at that spot facing the marker's way; with a flock
   asset, a flock size is picked and the others are made around it as world
   spawning does. The marker counts them all and remembers the spot.

The fifth failed attempt since the marker was loaded (they are not
counted down by a success) takes it out of the world. A failed attempt
otherwise just waits for the next turn (a game time marker tries again on
the next tick).

## When its creatures go

A creature of the marker that dies (when it dies, not when its body goes)
or is removed (`/npc clean`) lowers the count. At 0, a game time marker
sets "spawn after" to the game time now plus the remembered duration (or,
without one, now).

A creature that leaves the world with its section (spec 47) is not gone:
the marker still counts it, and finds it again when it comes back. When
its column is saved, the creature's lines say which marker placed it.

## Suppression

A suppressor is known from the moment its chunk is read and stays known.
A marker within its radius (a ball) is held when the suppressor stops
markers and one of the marker's roles is in one of its groups (or it
names no group). A held marker places nothing; creatures it already has
out stay.

## Saving

A marker's state is saved with the world: its count, its real time wait,
its game time "spawn after" time and remembered duration, and whether it
was taken out. Its creatures are saved with their columns (spec 47).

## Measured

Probe in creative, seed 1796049298795, a fresh world on both servers:

- **Placing**: at a Feran camp (x 349–380, z 1494–1510, 5 markers), a
  sand skeleton ruin (x 559–592, z 1540–1572, 12 markers) and a goblin
  cave (x 541–613, z −92 to −34, 10 markers), every creature stood at the
  same spot on both servers (e.g. 348.5 117 1506.5 for a marker at
  348.63 118.45 1506.37). The ruin's 12 creatures had the same roles; the
  camp's roles differ by the random choice. They appeared within the
  same second as the chunk arrived (3.3–9.8 s after the teleport on the
  official server, 5.3–7.5 s on Aerie, terrain speed).
- **Killed** (`/npc clean --confirm` at noon, then `/time set midnight`
  and `/time set noon`): the camp's creatures (one game day) came back
  95 s after the kill on both (159.0 s and 158.3 s into the run, the game
  time passing the kill plus 24 hours); the two magma toads below (420 s,
  real time) came back 420.0 s and 419.9 s after the kill.
- **Put away**: leaving the camp (225 blocks away, chunks still loaded)
  and coming back 30 s later, the creatures were back at once at their
  spawn spots, on both. Dungeon skeletons (40 blocks) put away just after
  they were placed: 0.8 to 0.9 s on the official server (their despawn
  animation), the next tick on Aerie.

## In Aerie

- `worldgen/prefabs.rs` keeps each prefab's markers and suppressors
  (`Prefab::entities`) and places them with the paste; `worldgen`'s
  `Generated::entities` lists a chunk's in paste order, and
  `worldgen markers CAPTURE CX0 CZ0 CX1 CZ1` prints them. The blocks are
  unchanged: `worldgen bench` gives the same hash before and after
  (ed2182da9ec88313 for 225 chunks). The kept columns hold the entities
  too (file version 5).
- `markers.rs`: the assets (the marker and suppression lines of the world
  spawning table), the check and the search for the spot.
- `world/markers.rs`: the markers of the chunks read so far, their turn
  every tick, the creatures they track (by network id; `world/persist.rs`
  tells them when one leaves or comes back), and `spawn-markers.txt` next
  to `blocks.txt`, one line per marker read (written whole when it
  changed, at the periodic save and at shutdown):

  ```text
  11 47 2 Feran_T2 0 0 -62135489854.2 - 0
  chunk x, chunk z, number in the chunk, asset, count, real time wait,
  "spawn after" (game seconds, - for none), remembered duration, taken out
  ```

- `/npc clean --confirm` removes every creature of the world.
