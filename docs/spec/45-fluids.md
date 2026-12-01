# 45. Fluids

Water, lava and the other fluids flow: a source spreads around it level
by level, falls down drops, and what is cut off from its source dries up.
A cell of the world holds a block and, separately, a fluid id and a level
(4 bits). The generator puts fluids in (spec 40); this spec is what
happens to them afterwards.

## Fluid kinds

Each fluid is a definition in `Server/Item/Block/Fluids` (following
`Parent`; a child keeps every field of its parent's `Ticker` it does not
set). What the flow uses:

| field | meaning | default |
|---|---|---|
| `MaxFluidLevel` | levels of the fluid | 8 |
| `Ticker.Type` | `Default` flows as below; `Finite` and `Fire` are other kinds | `Default` |
| `Ticker.FlowRate` | seconds between two looks at a cell | 0.5 |
| `Ticker.CanDemote` | dries up a level when nothing feeds it | true |
| `Ticker.SupportedBy` | the fluid that feeds it | none |
| `Ticker.SpreadFluid` | the fluid it spreads as | itself |
| `Ticker.Collisions` | by the fluid flowed into: `BlockToPlace`, `SoundEvent`, `PlaceFluid` (false) | none |

With the game's assets: `Water_Source` and `Lava_Source` have one level,
never dry up and spread as `Water` and `Lava` (eight levels, fed by their
source, inheriting the rest). Water looks at a cell every 0.5 s (15 ticks
at 30 a second), lava every 2 s (60 ticks). Water flowing into `Lava`
makes `Rock_Stone_Cobble`, into `Lava_Source` `Rock_Magma_Cooled`; lava
flowing into `Water` makes `Rock_Stone_Cobble`, into `Water_Source`
`Rock_Stone`; each plays `SFX_Flame_Break`.

A block, for fluids, is **solid** when drawn as a cube (`Cube` or
`CubeWithModel`) and **fully solid** when it is also of the `Solid`
material. A block **stops fluid across a face** when it is of the `Solid`
material and either fully solid or, from its hitbox turned by its
rotation: it is taller than 0.9 and
- a thin wall (narrower than 0.6 one way, wider than 0.9 the other) on
  that face (within 0.1 of it);
- otherwise, with several boxes, the boxes touching that face cover more
  than 0.9 of it; with one, the box touches it and covers more than 0.9.

A part of a bigger block (or a hitbox reaching out of its cell) counts the
boxes within that part's cell: it stops fluid when one of them covers more
than 0.9 of the cross section. A hitbox the server does not know stops
fluid.

## Marks and turns

Cells are looked at only when marked, with the same marks block support
checks use (spec 10): the area around every block a player or physics
changes, `/block setticking`, and the marks fluids set themselves. A
marked cell holding a fluid:

1. holds a fully solid block: the fluid goes at once and the 3×3×3 around
   is marked;
2. otherwise waits for its turn: the tick where `(h + tick) mod rate` is
   0, `rate` the flow rate in ticks (rounded) and `h` a 64-bit hash of the
   position (the position mixed with a fixed constant, then mixed again;
   Java's signed remainder). Until then it stays marked;
3. on its turn it is processed once, then sleeps until marked again.

## Processing a cell

**Fed?** A fluid that can dry up is fed when the cell above holds the
same fluid or its feeding fluid, or when a horizontal neighbour (west,
east, north, south) holds its feeding fluid, or the same fluid at a
higher level, with no face between them stopping fluid. A neighbour in a
column that is not loaded makes it wait (it is looked at again once that
column is loaded). Not fed: level 1 empties, any other level drops by one;
the 3×3×3 around is marked.

**Fed, over a drop.** When the block below is not solid and the fluid
below is neither this one nor a different one: if the fluid below has a
collision, the collision runs there (when it keeps the fluid out the cell
is looked at again next tick); then, when the cell below is empty, or
holds the spread fluid below its full level, it becomes the spread fluid
at its full level and is marked.

**Fed, on the ground** (a solid block below, or the same fluid below):
nothing more when the spread fluid is below, or the level is 1 (and the
fluid has more than one level). Otherwise the fluid looks along each side
for the nearest drop within four cells: the walk stops at a cell holding
a solid block, or another fluid (for a fluid without a feeding fluid: any
fluid), and finds a drop where the block below is not solid. It spreads
towards the sides with the nearest drop, or all four sides when none has
one. Into each such side, unless a face between stops fluid:
- a different fluid with a collision: the collision's block goes in when
  the cell is empty or a soft block, the cell's fluid goes, the area is
  marked, the sound plays; the fluid then stays out unless the collision
  says `PlaceFluid`; a different fluid without one: nothing;
- the side becomes the spread fluid at the child level (this level less
  one; for a fluid spreading as another, that one's full level less one)
  when it holds another fluid or a lower level, and is marked (a child
  level of 0 empties it).

A source on flat ground therefore makes a diamond of seven rings, levels
7 down to 1.

## New terrain

Before a newly made column is first used its fluids settle:
1. fluids in solid blocks go; every flowing fluid is marked, and every
   source with room beside it (a different fluid and no solid block) or
   below it, or on the column's edge;
2. up to 100 rounds, every marked cell is processed (no turns), with
   cells outside the column read as not loaded;
3. the cells still marked or waiting for a neighbour stay marked: they
   flow once the world has the columns around (Aerie: when a player is
   first sent the column).

## What clients are sent

Fluid changes are kept per section and sent at the end of the tick, to
the players who have the section, after the tick's block changes:
- one change: `ServerSetFluid` (position, fluid, level);
- several: `ServerSetFluids` (the section, then index, fluid, level per
  cell, in the order of the same hashed set block changes use, spec 10);
- 1024 or more: the whole section's `SetFluids`.

Sections streamed later carry the changed fluids in their `SetFluids`.

## Commands

`/fluid set <fluid> <level> [--offset x y z]`, `/fluid get [--offset ...]`
and `/fluid setradius <radius> <fluid> <level> [--offset ...]`: the cell is
the first block the player looks at within 8 blocks (from the eyes),
moved by `--offset` (`~` relative to that block, plain numbers absolute).
`set` clamps the level to the fluid's levels (and says so), sets the cell
and marks it, and answers `server.commands.set.success`; `get` answers
`server.commands.get.success` with the fluid's key and level;
`setradius` fills the cube from `pos - radius` to `pos + radius - 1` and
says nothing. Not looking at a block:
`server.commands.errors.playerNotLookingAtBlock`.

## In Aerie

- `fluids.rs` holds the rules and the step over any set of cells;
  `world/fluid.rs` the live world: the cells changed from the generated
  terrain, the turns, the packets, the command and the save.
- A marked cell is put on the tick of its turn instead of being looked
  at every tick; at most 2048 cells are processed in a tick, the rest the
  next tick (bounded work for worlds hosted on phones). Generated
  sections read for fluids are kept decoded, at most 192.
- A column counts as loaded while some player has it.
- Changed fluids are kept with their column in the chunk store (spec
  49): the cells changed from the generated fluids, and the cells still
  marked. A world saved before it had them in `fluids.txt` (`x y z fluid
  level`, `Empty 0` for an emptied cell, `mark x y z`), moved into the
  store at the first start.
- The settled columns are kept in the world's terrain files with the
  cells left marked.
- `tools/diff/fluids.py` lists the fluid changes of a probe capture
  around a point, or with `--final` the last fluid of every changed cell.

## Not done yet

- Buckets and fluid items (`PlaceFluid`, `RefillContainer`), `Finite` and
  `Fire` fluids, fluid light, support rules that need a fluid, and the
  random tick that turns grass under a fluid into dirt
  (`docs/differences.md`, "Fluids").

## Checked against the official server

The probe, on the official server and on Aerie (same seed, fresh world),
at the same places (ground at y 120 to 122, z 8100):

```text
goto 8100.5 121 8095.5
sleep 25
look 0 -1.5
cmd /fluid set Water_Source 1 --offset 8100 121 8100
sleep 12
cmd /fluid set Lava_Source 1 --offset 8140 121 8100
sleep 30
# a source walled in on stone at 8180 124 8100, then the east wall set
# to Empty; a lava source at 8220 123 8100 and a water source four cells
# east of it eight seconds later
```

`tools/diff/fluids.py RUN X,121,8100 12` for each place:
- water on the ground: the same 54 packets in the same order (single
  cells and batches alike), the same 101 cells at the end, spreading over
  3.4 s on both;
- lava on the ground: the same 39 packets, the same 61 cells, a step
  every 2 s, 14.5 s in all on both;
- the walled source: nothing flows on either server once the wall is
  set to `Empty` with the command;
- lava meeting water: the same 138 cells at the end and the same cobble
  blocks; a few packets come in another order (the tick each fluid's turn
  falls on).

The fluids of every section both servers sent (`SetFluids` and the
changes after it) agree but for 9 cells in 4 of 1198 sections at the
edge of view.
