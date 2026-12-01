# 42 · World spawning

How the official server (build 0.7.7) fills the world around players with
creatures on its own, and takes them away again. Written from reading it
and from runs of both servers on the same seed; no code. The creature that
is made is the one of spec 37; what it does once made is spec 41. Spawn
markers placed by prefabs, spawn beacons and spawn suppression are other
mechanisms (see "Not done yet").

## The rules

**World spawn rules** are the assets of the NPC spawn folder's `World`
part (one rule per file, 98 in the build). A rule names:

- `Environments`: the environments it covers;
- `NPCs`: the roles it places, each with `Id`, `Weight` (relative to the
  rule's other roles and to the other rules of the environment),
  optionally `SpawnBlockSet` (the block set the creature must stand on),
  `SpawnFluidTag` (the fluid tag the water above the ground must carry),
  `Flock` (a flock definition by name, or written inline as
  `{"Size": [min, max]}`), `MovementModes` (weights per way of moving,
  none in the build's rules) and `EnableSafeSpawning` (true unless set);
- `DayTimeRange`: hours (0 to 24, read as fractions of the day) when its
  roles may be placed; a range whose start is after its end wraps over
  midnight; none means always. With `ScaleDayTimeRange` (true unless set)
  the hours are measured on the scaled clock of spec 36 (6 is sunrise, 18
  sunset), else on the plain one;
- `MoonPhaseRange`: moon phases when it may place (wrapping too);
- `LightRanges`: per kind of light (`Light`, `SkyLight`, `Sunlight`,
  `RedLight`, `GreenLight`, `BlueLight`) a range in percent, turned into
  levels by rounding percent × 0.15; a range covering 0 to 15 is not
  tested;
- `MoonPhaseWeightModifiers`: a factor on the weights per moon phase (a
  phase past the end of the list: 0). The ten "Void" rules give 0 for
  every phase, so they never place anything;
- `Despawn`: a day range and moon range when the creatures it placed go.

**Environments** carry a `SpawnDensity` (inherited from the parent
environment): how many creatures 1024 segments of the environment hold.

**Flock definitions** give a flock's starting size: either `MinSize` and
`SizeWeights` (size `MinSize` + i with the weight of entry i), or `Size`
[a, b] (any size from a to b). The smallest size a role can start with is
`MinSize` or a.

## Which chunks take part

Each player keeps the chunks within its view radius loaded, and the ones
within `min(8, view radius)` chunks "hot" (chunk distance squared at most
the radius squared). Only hot chunks take part in spawning.

When a chunk becomes hot, each of its columns is cut into **segments**:
the maximal runs of one environment from the bottom to the top of the
column (a run going on across sections is one). Per environment the chunk
keeps how many segments it has, which columns have one, and its share of
creatures: density × segments / 1024. The world adds the segments of all
hot chunks per environment; an environment's **expected** count is
density × segments / 1024, shared between its roles by weight (times the
moon factor). A role named by several rules of one environment uses the
first rule that names it. When a chunk stops being hot its segments are
taken back and its running job ends; its creatures stay.

## Starting jobs

Every tick, when spawning is on, some player is in the world, the world's
counted creatures are fewer than 500 and not more than expected, jobs are
started while fewer than 20 run and the counted creatures are fewer than
the expected count rounded down. A job:

1. picks an environment, by how many creatures it misses (expected −
   counted, at least 0), each environment once per attempt;
2. picks one of its roles by how many it misses; a role weighs nothing
   outside its rule's day and moon ranges, when it was found unplaceable,
   when the role cannot be made, or when the number it misses rounded up
   is below its flock's smallest size. An environment whose roles all
   weigh nothing passes to the next;
3. needs at least one free slot (the number missing, rounded up);
4. picks a chunk of the environment among those where the role was not
   found unplaceable: by how many creatures the chunk misses (its share
   minus what it holds), or evenly when the environment was full at the
   last look; a chunk with a running job, or that got a creature in the
   last second, weighs nothing. With no such chunk at all the role is
   unplaceable in the environment; with chunks that all weigh nothing no
   job starts;
5. picks the flock size (at most the free slots) and counts it at once,
   until the job ends.

## A job's work

A job runs every tick until it places its creature or fails. It ends at
once when the world holds more than expected, when every role of its
environment was found unplaceable in its chunk, or when the chunk is full
(unless the environment was full when the job started). Each tick:

- the way it moves is picked by weight: the rule's movement modes, or 1
  for each default mode of the role's motion controllers (walking: walk
  for air breathers, walking under water for water-only breathers; flying:
  fly; diving: dive); a mode no controller supports weighs 0, and with
  safe spawning so does a mode it cannot breathe in (walk, wade and fly
  need air, the other two water);
- the creature's model is made at a random scale (once per job);
- it has a budget of 64: each column costs 3 and each gap tried 1.

**Columns.** The chunk walks its columns of the environment in a fixed
order: a `java.util.Random` seeded with (cx × 151 + cz) × 131 picks a
column, and the walk moves inside the stretch of not yet visited columns
it falls in, avoiding the stretch's two ends when it is longer than three
(when the column picked was visited, the nearest stretch is used). After
every column was visited the walk starts again with the same seed. A job
remembers how many columns were left when it started; when the walk comes
back to that number it has seen them all.

**Gaps.** In a column, for each run of the environment, the open gaps are
listed: the runs of cells whose block does not stop movement (its
material is not solid), each from the first open cell above solid ground
(found below the run when the gap starts at its bottom; a gap with no
ground at all is dropped) up to the top of the run. A gap must be taller
than (model height + 0.2 − 2) cells, rounded down; at most eight are kept,
picked at random among all of the column's. Then each gap's room is its
ground block's top (the hit box top) up to the bottom of the block above
it, and gaps lower than the model's height + 0.2 are dropped.

**Trying a gap**, picked at random among those left:

1. the light at the ground cell must be within the rule's ranges (the
   brighter of block light and sky light × the sunlight factor of spec 36
   for `Light`);
2. the ground block must be in the role's block set, and when there is
   water in the gap and the role names a fluid tag, the water's top cell
   must carry that tag. Otherwise the gap is *blocked*;
3. the creature must fit, by its way of moving:
   - walking: on the ground block's top (or on the top of a solid block
     in the cell above, which then stands for the ground), inside the
     gap's room, with no water in the gap, and its box touching no solid
     block's box, fluid or damaging block;
   - wading / walking under water: the same, with water in the gap and
     the creature able to breathe there (its eyes above the water for
     wading, below the air for walking under water);
   - flying: no water in the gap, the creature's feet at the lowest free
     cell plus the controller's minimum height over ground (1 unless set),
     kept under the room's top, its box touching no solid, fluid or
     damaging cell;
   - diving: water deep enough for the controller's swim depth, the body
     that deep under the water's top, its box touching no solid or
     damaging cell.

   A gap where it does not fit is blocked too.

A column where every gap tried was blocked counts as blocked. When the
walk has seen every column and every one was blocked, the role is
unplaceable in that chunk for that environment; when every role is, the
chunk's segments stop counting for the environment.

**Placing.** The creature is made at the column's centre, its feet at the
height found, turned to a random yaw, with the new-spawn marker of spec 37.
Its flock: the other members are made at the same place give or take half
a block on x and z, with their feet on the same ground, turned within 45°
of the first; their roles are the first's, or the first's flock spawn
types (at random or in turn). They form one flock, led by the first member
that can lead.

## Counting

Each creature placed counts for its environment and role, and is also
counted against chunks: its whole one goes to its chunk, up to the chunk's
share, and what does not fit spills to the chunks around it (a spiral out
to three chunks), then to any chunk of the environment. A creature that
goes (killed, removed) is taken off its environment and role, and off the
chunks around where it stands the same way.

## Going away

A creature placed this way is checked 1 to 5 seconds after it is made and
then every 30 seconds. It goes when its role is overpopulated in its
environment (counted > expected × 1.25 + 4) or, with spawning on, when the
clock is in its rule's despawn ranges. Otherwise it stays: day animals stay
through the night. The overpopulation check is what clears creatures out
when players move on, as the expected count drops with the chunks that
stop being hot. Creatures are saved with their chunk and come back with it.

`/spawning disable` and `/spawning enable` stop and restart new jobs (and
the despawn ranges). `/spawning stats --environments` writes to the
server log, per environment with an expected count, the expected and
counted creatures, the segments and the sum of the chunks' shares, then
per role the same, then the totals.

## In Aerie

`aerie-assets` `registries/world_spawns.rs` writes the server table
`world_spawns`: environments (index, key, density), the rules as written,
the flock definitions, the block sets and the fluids by tag. In the server,
`crate::spawning` reads it (`Book`) and holds the search: the environment
runs from the generator's environment data, the column walk, the gaps, the
placement by way of moving, the counts. `world/spawns.rs` runs it each tick
before the creatures think: the hot chunks (from the players' positions and
view radius, the columns whose terrain is made), the jobs, making the
creatures and their flocks (`make_npc`, shared with `/npc spawn`), the
counting, the despawn checks and `/spawning`. It reads blocks as they are
now and fluids and heights from the generated terrain; it keeps up to 32
decoded sections between ticks for the jobs (about 4 MB at most, dropped
when no job runs). `--no-npc-spawning` starts the server with spawning off.

Checked against the official server on seed 1796049298795 with the probe
in creative mode at three fresh places (two by day, one at midnight):
the hot chunks (149), every environment's segments and expected count
(e.g. 8,984 segments and 26.32 creatures of goblin caves, 113.14 in all)
are the same; the roles that appear, their numbers, distances (median
about 100 blocks, none beyond the hot radius) and heights match within the
randomness. See `docs/differences.md` for what is left.

## Not done yet

- Creatures are not saved with their chunk: a creature whose chunk is no
  longer within any player's view radius is removed, and new ones are
  placed when players come back.
- Creatures between the hot radius and the view radius keep thinking
  (the official server freezes them with their chunk).
- The light test uses the sky only (full above the column's highest
  opaque block, none below) and no block light; no rule that can place
  anything in the build depends on it.
- No despawn animation; the rejection statistics of `/spawning stats`.
- Spawn markers, spawn beacons, spawn suppression, `/spawning populate`.
