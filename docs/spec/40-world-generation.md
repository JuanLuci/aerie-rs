# 40 — World generation

The official server generates new chunks from data in the assets. Aerie
must generate the same world for the same seed: the same blocks in every
chunk, then the same tints, environments and spawn point. This spec
describes the generator in our own words, in the order it is rebuilt
(issue #30): numbers and noises first, then terrain height, then each layer
on top, each one compared block for block with the official server before
the next starts.

## Which generator

A world's `config.json` names its generator. The default world has
`"WorldGen": {"Type": "Hytale", "Name": "Default"}`: the zone-and-biome
generator whose data is the folder `Server/World/Default/` of `Assets.zip`
(about 12,000 JSON files). The other folders there (`Flat`, `Void`,
instance worlds) are other worlds; the node-graph generator of
`Server/HytaleGenerator/` is a separate system that the default world does
not use.

The world seed is a 64-bit number in `config.json`; the generator only uses
its low 32 bits.

What drives the default world:

| file | what it holds |
|---|---|
| `World.json` | which climate mask to use (`Mask.json`) and where prefabs come from |
| `Mask.json`, `Mask/` | the climate map: continent, temperature and intensity noises, the climate types and their colours, unique zones (the spawn) |
| `Zones.json` | mask colour → zone (several zones per colour are spread by a grid) |
| `Zones/<zone>/Zone.json` | the zone's biome grid, unique prefabs |
| `Zones/<zone>/Tile.*.json` | tile biomes: weight, height noise and threshold curve, layers, covers, prefabs, tint, environment, water |
| `Zones/<zone>/Custom.*.json` | custom biomes (rivers, mountains): the same plus the noise mask that places them over tile biomes |
| `Zones/<zone>/Cave/` | the zone's caves |
| `Zones/Noise`, `Zones/Layers`, `Zones/Masks`, `PrefabPatterns`, `Ores/` | shared definitions the others reference |

Files reference each other with `{"File": "A.B.C"}` (the file `A/B/C.json`
of the world folder); such an object stands for the whole file. Files may
hold `//` comments.

## Numbers

Everything is 32-bit wrapping integer arithmetic and 64-bit floating point,
in a fixed order of operations: a different order changes the last bit and,
sooner or later, a block.

- **Seeds of noises.** Every noise gets its seed offset from the path of
  definitions that led to it: each level of loading appends a fixed salt
  (and names: zone, biome, array index) to a text, and the offset is the
  text's polynomial hash (base 31, as strings hash on the official server)
  times 114512143. A definition's own `Seed` value replaces everything after
  the path's start. Aerie never needs the texts themselves, only their hash
  and length (a hash of `a + b` follows from both), so the salts are stored
  that way. Coordinate distortions move the path's start (`.X-Noise#0`
  and so on) before the rest.
- **Hashes.** A 64-bit mixing function (the splitmix finaliser) of one to
  four numbers; "random" values take its low 32 bits over 2³² − 1.
- **Random generator.** The classic 48-bit linear congruential generator,
  seeded from a hash (spawn search, block population).
- **Trigonometry.** Rotations use the 4096-entry sine table also used for
  player movement; gradient angles use a 100001-entry arctangent table.

## Noise

A noise *function* maps a seed offset and a position (2D or 3D) to about
−1..1; a *property* turns it into 0..1 and combines.

Functions:

- **Simplex**: simplex noise on a skewed grid with gradients picked by a
  small integer hash of each corner (the FastNoise scheme), ×50 in 2D,
  ×32 in 3D.
- **Old simplex**: the public-domain OpenSimplex algorithm, with the same
  corner hash picking among its 8 (2D) or 24 (3D) gradients.
- **Cell**: one point per grid cell (square, or hexagonal), offset inside
  the cell by one of 256 fixed vectors chosen by the cell's hash, scaled by
  the jitter; the nearest point gives a random value, the distance, or a
  noise looked up at the point. Points may be skipped (checkerboard or grid
  pattern), dropped by density, or their distance stretched per cell.
- **Distance**: the two nearest points combined (difference, sum, ratio...),
  or the distance to the border between the nearest cell and its
  neighbours.
- **Point**: −1 within an inner radius of a position, 1 beyond an outer
  one, a ramp on squared distance between.
- **Grid**: lines along a unit grid; **Constant**.

The 256 cell vectors (2D and 3D) are not in the assets. `tools/gen.py`
(or `tools/worldgen_tables.py` alone) finds them in your own copy of the
server and writes `gen/worldgen.tsv`; the server is built with them. Without
them the generator says so and is not used.

Properties: octaves (fractal sums: standard, billow, ridged, "old school"
doubling frequencies averaged by weight, minimum, maximum), sum with
factors, minimum and maximum (with early exits near 0 and 1), product,
scale, offset, normalise to a range, invert, formulas (squared, square
root, ridged...), a power curve, rotation by pitch and yaw, distortion of
the position by other noises, blends along an alpha noise, and the
gradient (magnitude or angle) of a noise. Keys that modify a definition
(`Formula`, `Curve`, `Scale`, `Normalize`, `Offset`, `Pitch`/`Yaw`,
`Gradient`) apply in that order on top of it.

## Climate and zones

At a column, the position is first distorted by the mask's randomizer.
Then:

1. Unique zones: their centres are found once per seed by walking rings
   (from a minimum to a maximum distance, 100 blocks apart, starting at a
   random angle) around their origin (the parent's centre, else (0, 0)),
   scoring continent, temperature, intensity and fade against the zone's
   rule; the first ring with a score of 0.75 or more ends the search. A
   column within a unique zone's radius takes its colour.
2. Otherwise the continent noise decides the ground kind (land, shore,
   shallow ocean, ocean, island and its shore) from four thresholds, and
   temperature and intensity index a 512 × 512 chart. In the chart each
   climate type owns the pixels nearest its points (distance squared over
   the point's modifier); children split their parent's region. Each pixel
   also has a fade: its distance to the region's edge (8-neighbour steps,
   diagonals √2), over the fade radius, capped at 1. The pixel's type and
   the ground kind give the colour; the fade times the fade distance is the
   column's distance to the zone border.
3. The colour names one zone, or several: then a grid of jittered points
   (scaled and distorted) picks one by the nearest point's hash, and the
   distance to that point is the border distance.

Zones get ids in the order of their folder names (only those the mapping
or unique zones name); biomes get ids across zones in that order, tile
biomes before custom ones, each sorted by file name. Names starting with
`!` are disabled.

## Biomes and height

In a zone, a grid of jittered points (scaled, distorted) assigns each cell
a tile biome, by weight, from the nearest point's hash. Then the custom
biomes, highest `Priority` first, are tried: one replaces the tile biome
where its parent list allows it and its noise mask is within its threshold
(a threshold narrowed near the zone border when the biome fades there).
(`SizeModifier` has no effect in this version.)

Each biome has a height noise (`HeightmapNoise`) and a threshold curve
(`TerrainHeightThreshold`): values at given heights, linear in between in
single precision, for 320 rows; a curve can also blend several curves
along a noise (`Keys`, `Thresholds`). Near the zone border the height noise
may fade to a fixed value (`Fade`).

The height of a column averages over the biomes within 5 columns
(distance squared at most 25): for each biome met, its count and a running
value of its height noise (the update is `v − v/n + x/n` with `n` the count
so far, so the second column replaces the first). The column's noise is the
count-weighted mean; its threshold at a row is the count-weighted mean of
the biomes' curves (each curve with the noise value of the first column
where that biome was met). The ground is the highest row whose threshold is
above the noise, or exactly 1.

## Block columns

Within a chunk (32 x 32 columns, rows 0..319), each column is built from
its own biome and the averaging above:

1. **Filling.** From the highest row any biome around could reach
   (largest top of their curves) down to the lowest row any could leave
   open, a row is solid where the averaged threshold is above the averaged
   noise (or full). Solid rows get the biome's `Layers.Default` block. The
   top of each run of solid rows is a *surface* (an overhang gives two);
   when the lowest row checked is open, the row below it counts as a
   surface too. Everything below is filled.
2. **Static layers** (`Layers.Static`, in order): a layer applies where its
   noise mask passes, with the first entry whose own mask passes. From the
   entry's `Max` row (a range picked along `MaxNoise`) downwards, its blocks
   repaint solid cells, each block repeated its count (`Repeat`, along
   `RepeatNoise`); the last block continues down to `Min`. Reaching `Min`
   inside the list ends all static layers of the column.
3. **Dynamic layers** (`Layers.Dynamic`), for each surface: starting at the
   surface (moved by the layer's `Offset`), the active entry's blocks are
   painted downwards, each its count of times; meeting an open cell at or
   below the surface stops all dynamic layers for that surface. A positive
   offset raises the surface.
4. **Covers**, one row above each surface: for each cover in order, its
   parent blocks (the block and fluid below), then a random draw against
   its `Density` and its noise mask, then its `HeightThreshold` curve (a
   value between 0 and 1 is compared with another random draw), then a
   weighted random pick among its `Type` blocks (no draw when there is one),
   placed at its `Offset`. Covers marked `OnWater` are tried first, on top
   of each water level of the biome. One random sequence serves the whole
   chunk, seeded from a hash of the world seed and the chunk position, and
   columns go x by x, z by z, so every draw must happen exactly as on the
   official server.

A range without its noise takes its middle (a missing noise reads 0.5).
Writes carry a priority (filling, layers, covers; later stages use more):
a cell keeps the higher one. Block keys may carry a rotation
(`|Yaw=90|Pitch=...|Roll=...`, quarter turns) or name a fluid
(`fluid#NAME`, or `{"Block": ..., "Fluid": ...}`).

## Water, tints and environments

**Water** comes last, after caves and prefabs. For each column, each of
its biome's water entries whose noise mask takes the column fills its
rows from its lowest level (`Min`, 0 for the one-entry form) to its
highest (`Max` or `Height`, along its noise), both rounded down. A row
is filled only where the cell was last written at cover priority or
below (filling, layers, covers) or by a submerged prefab. An entry with a
`Block` first puts that block there (only at cover priority or below);
then the entry's fluid (none for a block entry, which empties the cell)
goes into the cell unless the block there is a full cube (drawn as a
cube, with or without a model). Water entries do not set environments.

**Fluid levels.** A fluid is put at its full level, the `MaxFluidLevel`
of its definition (`Server/Item/Block/Fluids`, following `Parent`, 8 when
nothing says): 1 for the source fluids (`Water_Source`, `Lava_Source`),
8 for flowing ones. Prefab fluids keep the level the file lists. Levels
keep 4 bits; a level of 0 empties the cell, and an empty cell has level 0.

**Fillers.** A prefab cell may carry a filler: the offset from that cell
to the cell holding the block it is part of, packed as x, z, y in 5 bits
each (signed). Pasted with a quarter turn, the offset turns like a
position. Other writes put no filler.

**Bare sections.** A chunk is stored as ten sections of 32 rows. Until a
block is put in a section, writing nothing there (air with a rotation or a
filler, as some prefabs do) leaves the section bare: the rotation and
filler are dropped. This makes the order of writes matter: a prefab's
cells are pasted column by column, in the order of the columns' table
(the one that also orders its spawners), each column upwards.

**Environments.** Every cell has an environment. Before the blocks, each
column takes its biome's `Environment`: the first entry (`Entries`, each
with a `NoiseMask`) whose mask takes the column, else the default (the
`Default` of an object, or the value itself); each is one name or
`Names` with optional `Weights`, picked along its `Noise` when there are
several (the value, at most 0.99999, times the total weight, minus each
weight in turn until within 1e-5 of zero). Without one, the environment
is `Unknown`. Then writes that land set the cell's environment when their
source has one:

- the filling, with the `Environment` of `Layers` (above the lowest row
  any biome could leave open only; the rows below are filled without it);
- static and dynamic layers, with the layer's `Environment`; a static
  layer whose entry has no blocks sets its environment on every row from
  its `Max` (at most 320) down to its `Min` (at least 0), whatever is
  there;
- cave filling and cave covers, with the node type's `Environment`, else
  the cave type's;
- prefabs: on every cell the paste reaches (whether or not the write
  lands): a surface prefab with its prefab entry's `Environment`, a unique
  prefab with its configuration's, a prefab-shaped cave node with the node
  type's (else the cave type's), a prefab inside a cave with the cave
  type's.

Covers, the caves' hanging-cover fix and water set none. The seed path of
a biome's environments is the biome's own (entries `-i`), each entry
followed by one suffix.

**Tints.** Each column gets a colour from its biome's `Tint`, read like
environments but with `Colors` (hex, `#` or `0x`, 24 bits), red
(`0xFF0000`) when there is none, and its own seed suffixes. The tint the
chunk gets is, per channel, the integer average of these colours over the
columns within a disc of radius 4 (x² + z² ≤ 16, 49 columns, reaching
into the neighbouring chunks), with an opaque alpha: `0xFFRRGGBB`.

## Caves

Each zone's `Cave/Caves.json` lists cave types (ore veins are cave types
too, from `Ores/`). Per chunk, every zone's types are visited in order
(zones in id order, types in file order); for each, the entry points of its
grid (`EntryPoints`, every cell's point, without the grid's distortion)
within `MaximumSize` blocks of the chunk (or the grid spacing when absent)
are tried: the point's column must be in that zone, pass the type's noise
mask, and pass its `HeightThreshold` at the ground height (a curve value
against a hash of the cell).

A cave grows once per entry point, with a random generator seeded from a
hash of the world seed and the entry cell (x, ground height, z): the start
row (the ground, or `FixedEntryHeight`), then depth, yaw and pitch, then
the entry node. Each node's children are tried in order (shuffled when the
node limits its child count), each `Repeat` times with its `Chance`: pick a
node type, check its height rule at the start, turn (`YawAdd`/`YawSet`,
`PitchAdd`/`PitchSet`), make the shape, check the rule at its end, then
grow its own children with one less depth (or `ChildrenLimit`). Shapes:

- an empty line (moves the next node, carves nothing);
- a pipe or a cylinder: a segment of a length along the direction, with a
  radius at each end and in the middle (a child inherits its parent's end
  radius unless told not to); pipes have round ends, cylinders flat ones;
- an ellipsoid of three radii;
- a prefab (`PREFAB`: rooms and corridors of dungeons, mineshafts,
  shallow and deep caves), described below.

The radius is scaled at each height by the type's `HeightRadiusFactor`.
A range that is a single value takes no random draw; a picked list with one
entry neither.

Carving a chunk goes node by node (by node `Priority`, then growth order),
each with a random generator seeded from the world seed and the node. In
each column the node covers, from its bottom to its top (to the column's
height, the topmost block light does not pass through, when the type is
`SurfaceLimited`, the default; then only blocks, not air, are replaced),
every cell inside the shape takes the node's `Filling` (air by default;
below the type's `FluidLevel` that fluid instead) where the type's
`BlockMask` lets it (a name is that exact block: the state variants of a
block, `*NAME_State_Definitions_...`, are other blocks to a mask; `!`
keeps, `*` matches anything). The same holds for the block masks of
prefabs, on both sides: what is there and what is put. Then the node's covers: one row under the
lowest cell carved (floor) or over the highest (ceiling), when that was the
end of the shape, with density, height, noise and parent rules. Finally a
surface cover left hanging above or below the carved cells is replaced by
the filling.

Cave writes have their own priorities: fillings replace everything but
cave prefabs, cave covers replace cave fillings.

### Biome masks of cave types

A cave type's `BiomeMask` limits it by the biome under its nodes:
`Generate` and `Populate` are lists of biome rules (`Zone.Name#Type`,
each part optional, as for unique prefabs; `*` is every biome of that
zone only; a missing or empty list allows every biome), and `Terminate`
(false). A biome gives three bits: grow (in `Generate`), carve (in
`Populate`) and go on (unless `Terminate`). Without a mask every bit is
set and no biome is looked up.

The bits are read for the biome under the floored x and z of the entry
point (before any draw), and of the end of every node once its shape is
made (after its height rule). The cave does not start where the entry
point may not grow; the entry node is dropped (and nothing grows from it)
where its end may not grow. A child whose end may not grow is dropped
and, unless it may go on, ends the repeats of its child entry (the next
entry is still tried). A node that may grow but not carve (for the entry
node: at its start or its end) is neither carved nor given prefabs, but
its children still grow from it.

### Prefab-shaped nodes

A `PREFAB` node names prefab keys (`Prefab`, a key or a list: their files
in order, all equally likely) and a block `Mask`. Making the shape draws
the file (always a draw). The entry node then draws its turn among the
four. A child takes the turn its entry gives (`Rotation`: a quarter turn
as `ROTATION_90` or `90`, or a list to draw from; one value takes no
draw; none means unturned) plus its parent's turn when the parent is a
prefab too. The node stands at its origin, and its end is its origin.

A prefab parent changes how its children start:

- a child's `Offset` turns with the parent's turn (for every shape);
- a child's `Anchor` turns around the middle of a cell (0.5, 0.5, 0.5)
  with the parent's turn, then picks the point at those fractions of the
  parent's box, each coordinate floored plus 0.5;
- a child's yaw starts from the parent's yaw (`YawMode` `NODE`, the
  default), that plus the turn's yaw (`SUM`) or the turn's yaw alone
  (`PREFAB`), the turns' yaws being 0, −90°, −180° and −270°; `YawAdd`
  and `YawSet` apply after.

The node's box: horizontally the prefab's with everything it may spawn,
both corners turned, moved by the origin (floored low, rounded up high);
vertically the prefab's own lowest and highest rows over the origin.
Carving pastes the prefab at the origin floored: priority 8, the node's
mask, no ground following, its spawners' random sequence seeded by a
hash of the bits of the origin's x and z. A prefab node fills nothing,
places no covers and takes no cell for its children's prefab checks. For
prefabs placed inside it, its floor and ceiling in a column are the
lowest and highest rows of the prefab column found by turning the
column's offset from the origin (truncated) by the node's turn, relative
to the prefab's anchor (not to the world).

### Prefabs inside caves

A node type may list prefabs to scatter inside it (`Prefabs.Entries`:
stalactites, roots, rocks): each entry names prefab keys with weights
(`Prefab`, `Weight`, a listed weight shared by the files a key names) and
a `Config`: `Iterations` (5), `Placement` (`CEILING`, `FLOOR`, or the
default: the middle height of the node's box), `Rotations` (all four),
`Displacement` (a range picked by a hash of the world seed, the column
and the node), `NoiseMask`, `HeightThreshold` and `Mask` (a block mask
as surface prefabs use). `BiomeMask` is not built yet: a type using it
is skipped.

Only children get prefabs, never the entry node, and only when their
shape has a box (an empty line has none). Right after a child's shape is
made, before it joins the cave, it draws from its own random sequence
(seeded from the world seed plus the node's seed offset, so the growth
draws are untouched), entry by entry: the number of tries (always a
draw), then per try a column at random within the node's box (no draw
along an axis where the box is one block wide). That box grows with each
prefab placed, so later tries reach further. A try keeps its prefab when
the column passes the noise mask; the height is found (the floor: the row
under the lowest cell the shape takes in that column, searching from the
bottom of its box, or below the centre for an ellipsoid; the ceiling: the
row over the highest, searching down from the top of the box, or down to
the centre; none means no prefab), plus the displacement, truncated; the
height rule passes there (drawing when between 0 and 1); and the parent's
shape does not take that cell. Then the weighted pick of the file (always
a draw) and the turn (always a draw, even among one).

A node's box with its prefabs decides which chunks the node reaches.
When a cave is carved into a chunk, all its nodes there are carved first;
then, node by node in the same order, each prefab whose turned box
reaches the chunk is pasted: priority 7 (39 when the cave type has
`Submerge`), the entry's block mask, no ground following, and the random
sequence of its spawners seeded by a hash of its column. A prefab's box
here is the prefab alone, without what it may spawn.

## Prefabs

Prefabs are block structures in `Server/Prefabs/**.prefab.json`
(`World.json` names the assets as the prefab store). A file holds an anchor
and a list of blocks (position, name, optional rotation, filler, support
and components) and of fluids (position, name, level); positions are
taken relative to the anchor. Block names are first migrated: starting
from the file's `blockIdVersion`, each block migration table of the assets
(`Server/Item/Block/Migrations/N.json`) with that number and the following
ones renames what it lists. A cell with only a fluid pastes air too.

A dotted key names one file, or with `.*` every file under a folder, in
the official listing order: within a folder, the reverse of the order its
entries first appear in `Assets.zip`, subfolders walked depth first. The
order matters because weighted lists of prefabs are built from it.

Pasting at an anchor position with a quarter turn ((x, z) becomes (z, −x)
for 90°, (−x, −z) for 180°, (−z, x) for 270°; each block's yaw turns with
it) writes every cell of the prefab that falls in the chunk and within
rows 0..319, with the paste's priority, unless the block mask refuses it.
When the prefab follows the ground, the anchor row is the ground height
there and each column moves by the ground height under it minus that at
the anchor.

A block holding a prefab spawner (`components.Components.PrefabSpawner`:
`PrefabPath`, `FitHeightmap`, `InheritHeightCondition`, `PrefabWeights`)
spawns another prefab where it stands, after the whole prefab is pasted:
the spawner block becomes air, the spawned prefab turns by the parent's
turn plus the block's own yaw, and moves with the ground when the parent
follows it. When the key names several files, a random draw picks one
(weighted by name when weights are given, else evenly), from a generator
seeded once per top-level paste, so the order of the spawners matters.
That order is the order in which the official server's prefab reader
stores its columns: an open-addressing integer hash table (golden-ratio
mixing, linear probing, load 0.75, doubled when full, iterated from the
last slot down) filled with the block columns in the order of a first such
table, then the columns holding only entities; within a column, upwards.
Spawning goes at most 10 deep.

### Block spawners

A prefab cell can also name a table of blocks (its components give a
table id; the cell's block is the spawner block). The generator keeps the
table with the cell when it writes it; any later write to that cell
(another prefab, caves, water, a spawned prefab's air) drops it, while a
write the cell's priority refuses leaves it. The world replaces such a
cell as soon as it takes the chunk, before any player sees it.

The tables are in the assets' block spawner folder, one file per id: a
list of entries, each a block name (`Empty` for nothing), a weight, a
turning mode (none, random, or kept from the spawner, the default) and
optionally the block entity the block brings (a chest's loot list). For
the cell at world position (x, y, z), with the world's full 64-bit seed:

- One entry: that one. Several: a value in 0..1 from the four-number
  mixing hash of x, y, z and the seed plus a fixed offset (in the code),
  capped just under 1 and scaled by the sum of the weights, picks the
  entry by taking the weights off in file order.
- Turn: none when the mode says so or when the block cannot turn. Kept:
  the spawner cell's yaw (the prefab's turn included). Random: a quarter
  turn from the low 16 bits of the same position hash. The yaw then fits
  the block's variants: any yaw for blocks that face four ways, 0 or 90°
  for wall-like ones, none for those that only flip.
- The block goes in whole, no filler offset, with the entry's block
  entity (or the block type's own). Every block the assets' tables name
  is one cell, so no filler parts are needed.

An unknown table or block leaves the spawner block.

### Surface prefabs

A biome's `Prefabs.Entries` (an array there gives an empty list) each
name prefab keys (`Prefab`, a key or a list, with `Weight`s shared evenly
by the files a key names; one file is taken without a draw) and a
`Pattern`: a grid of jittered points (`GridGenerator`; an offset moves the
points), `NoiseMask`, `HeightThreshold`, `Parent` blocks, `Rotations`,
`Displacement` (a range picked by a hash of the column), `FitHeightmap`,
`OnWater`, `DeepSearch`, `Submerge`, `MaxSize` (5), `ExclusionRadius`,
`BaseChecks`, `Mask` (a block mask as caves use) and `Category` (a
priority from `PrefabCategories.json`; the assets have none, so every
pattern has the lowest).

Per chunk, after the caves:

1. The biomes that may reach it: those of the columns within 5 of the
   chunk, plus, on a sweep every 8 blocks further out (by the largest
   `MaxSize` of all zones), the tile biome found there and the custom
   biomes that may replace it, when the point is within that zone's own
   largest `MaxSize` of the chunk. Biomes with a `Prefabs` list only, in
   id order.
2. Per biome, per entry (numbered from 1), a seed hashed from the world
   seed, the biome id and the entry number; the pattern's points over the
   chunk widened by the largest side of the entry's prefabs (their
   spawned prefabs included).
3. Per point (floored), a random sequence seeded by a hash of that seed and
   the point; in order: the noise mask; the exclusion around unique
   prefabs of a higher category; the biome at the point must be this one;
   the weighted prefab draw; the turn (a draw among `Rotations`, or the
   four turns, always); the height: the ground, or with `DeepSearch` the
   highest solid row the pattern's curve allows, or on water the highest
   water level (with `DeepSearch`, the first water entry whose level
   passes the height rule, drawing), plus the displacement; the height rule
   at that row (drawing when between 0 and 1); the parent blocks: the
   biome's covers are drawn as block population would (density, mask,
   height rule, part), and the first part sunk into the ground (offset
   −1) must be a parent, then the top block of the first active dynamic
   layer (else the filling) must be one; the base checks (the first one
   whose size the prefab reaches: the ground at four points around the
   middle of the turned base, at the base scale, must not be lower than
   the prefab's bottom minus the tolerance; a half side of 3 or less is
   not checked).
4. A candidate of a category above the lowest present removes the lower
   ones whose turned boxes it overlaps.
5. The others are pasted in order, when the horizontal bounds of the
   prefab and everything it may spawn, turned, reach the chunk: priority 9
   (41 when `Submerge`), the pattern's mask and ground following, the
   random sequence seeded by a hash of the position, and spawners that
   inherit the height condition spawn only where the pattern's height
   rule passes there.

A prefab's horizontal bounds count the columns that hold only entities
too.

### Unique prefabs and the spawn point

A zone's `UniquePrefabs.Entries` are prefabs placed once per world (the
spawn's room and ruins, the temple): `Name`, `Prefab` with `Weights`, an
optional `Category` (else the highest priority) and a `Config`:
`Anchor`, `MaxDistance` (100), `MaxAttempts` (5000), `ExclusionRadius`
(50), `BorderExclusion` (25), `NoiseMask`, `BiomeMask` (rules
`Zone.Biome#Type`, each part optional), `HeightThreshold`, `Parent`,
`OnWater`, `Rotations`, `Mask`, `FitHeightmap`, `Submerge`, `IsSpawn` and
`SpawnOffset` (0, −5000, 0).

They are found once per seed, zone by zone: first the unique zones, in
the order they were placed, then the other zones in id order. Each zone
has one random sequence (seeded from the world seed and the zone's path),
and per entry, in order:

1. The position. In a unique zone, its centre, moved eight times by half
   the offset the climate mask's distortion gives there (rounded towards
   zero), so that the distorted point falls near the centre. Elsewhere, up
   to `MaxAttempts` + 1 tries of a random distance and angle (the sine
   table) around the anchor; a try fails within the exclusion radius of
   the zone's earlier unique prefabs (theirs or its own), outside the noise
   mask, zone or biome mask, closer than `BorderExclusion` to the zone
   border, on the height rule, or on the ground block (the covers drawn as
   for surface prefabs, always); if all fail, the anchor. The row is the
   ground, or the highest water level for `OnWater`.
2. A weighted draw of the prefab file (none for one).
3. The turn: a draw among `Rotations`, or none (unturned).

Per chunk, after the surface prefabs, those whose bounds (with what they
spawn, turned) reach it are pasted like them (priority 9, or 41 when
`Submerge`), with no height condition. A surface pattern with an
`ExclusionRadius` places nothing within that distance (horizontal,
squared) of a unique prefab of a higher category.

The spawn points are those of the unique prefabs with `IsSpawn`: the
position plus the `SpawnOffset` turned with the prefab, plus 0.5 on x and
z, facing the opposite of the prefab's turn; then shuffled with a random
sequence seeded from the seed (one point gives no draw). Without any, the
point is (16.5, −2147483648, 16.5).

## In Aerie

`crates/aerie-server/src/worldgen/`:

- `java.rs`: integer and floating point helpers, hashes, the random
  generator, the arctangent table; `simplex.rs`: both gradient noises.
- `load.rs`: the assets' world folder, lenient JSON, `File` references,
  seed paths.
- `noise.rs`: functions, properties, cells, distortions.
- `climate.rs`: the chart, its fade, ground kinds, unique zone search.
- `zones.rs`: zones, biomes, custom biomes, height curves, the averaging
  and the height.
- `blocks.rs`: block and fluid names, layers, covers, water levels and the
  population of a chunk's columns.
- `caves.rs`: cave types and nodes, growing caves, carving them.
- `prefabs.rs`: the prefab store (key resolution, files, block
  migrations), quarter turns and pasting.
- `placement.rs`: the biomes' surface prefabs (patterns, candidates,
  pasting).
- `uniques.rs`: unique prefabs, their placement and the spawn points.
- `finish.rs`: water, tints, environment containers, fluid levels.
- `capture.rs`: reads the terrain of a probe capture, for comparisons,
  and the block properties the generator needs (from a capture or from
  the block registry the server sends).

`crates/aerie-server/src/block_spawners.rs` reads the tables and resolves
a spawner cell; `terrain.rs` does it for every cell `Generated.spawners`
lists when it makes a column (the kept columns' file version went to 3,
so worlds made before remake theirs).

The whole chunk: `World::generate(cx, cz, info)` returns a `Generated`
with `cells` (block, rotation, filler, fluid and level of every cell, at
index `(y * 32 + z) * 32 + x`, y 0..319; names through
`blocks::block_name` and `blocks::fluid_name`), `env` (the environment of
every cell, same index, names through `blocks::env_name`), `tints`
(per column, at `z * 32 + x`, `0xAARRGGBB`) and `spawners` (the cells
left with a block-spawner table: index and table id, in index order) and
`entities` (the spawn markers and suppressors of the prefabs pasted into
the chunk, spec 48; the kept columns' file version went to 5). `info` is a
`capture::CapturedInfo`, made from the block registry with
`CapturedInfo::from_registry`.

The generator is not yet used for the world players see (spec 08's terrain
stays until the block layers are done). It can be queried:

```text
aerie-server worldgen --assets Assets.zip --seed SEED cols X0 Z0 X1 Z1 [STEP]
aerie-server worldgen --assets Assets.zip --seed SEED heights CAPTURE
aerie-server worldgen --assets Assets.zip --seed SEED blocks CX CZ
aerie-server worldgen --assets Assets.zip --seed SEED caves CAPTURE CX CZ
aerie-server worldgen --assets Assets.zip --seed SEED compare CAPTURE
aerie-server worldgen --assets Assets.zip prefabs KEY...
aerie-server worldgen --assets Assets.zip --seed SEED paste CX CZ 'KEY,TURN,X,Y,Z,FIT;...'
aerie-server worldgen --assets Assets.zip --seed SEED surface CAPTURE CX,CZ... [TYPES]
aerie-server worldgen --assets Assets.zip --seed SEED full CAPTURE CX,CZ...
aerie-server worldgen --assets Assets.zip --seed SEED uniques
aerie-server worldgen --assets Assets.zip --seed SEED spawners CAPTURE CX0 CZ0 CX1 CZ1
aerie-server worldgen --assets Assets.zip --seed SEED markers CAPTURE CX0 CZ0 CX1 CZ1
aerie-server worldgen --assets Assets.zip --seed SEED caveprefabs ZONE#I X0 Z0 X1 Z1
aerie-server worldgen --assets Assets.zip captured CAPTURE CX CZ
aerie-server worldgen noise < lines      # noise KIND SEED X Y [Z] per line
```

`cols` prints `x z zone biome noise border height` per column (the two
numbers as the bits of the floating point value); `heights` prints, for
every column of a capture's chunks, the height and the official blocks at
and above it. `blocks` prints a chunk after block population, one line per
column as runs `from-to=Block[@rotation][+Fluid]`; `caves` prints it
with the caves carved too (the capture gives block properties: what light
passes through, what needs support); `surface` prints chunks after the
caves (only the listed `zone#index` types, if given), the biomes'
surface prefabs and the unique prefabs; `uniques` lists the unique
prefabs and the spawn points; `markers` lists the spawn markers and
suppressors of the chunks in a rectangle as `marker|suppression KEY x y z
yaw`; `spawners` lists the block-spawner cells
of the chunks in a rectangle as `x y z rotation table`; `full` prints whole chunks as the world
gets them, per column `x z tint=AARRGGBB:` then runs over every row as
`Block[@rotation][^filler][+Fluid~level]/Environment`; `caveprefabs` lists the caves of one type
whose entry points fall in a rectangle, with how many nodes they carve
and the prefabs their nodes place; `captured` prints a captured chunk the
same way; `compare` counts equal and different cells
over every complete chunk of a capture and lists the most frequent
differences.

## Not done yet

In the order they will be done, each compared block for block:

1. The rest of the caves: biome masks on cave prefabs and distorted
   shapes (no asset uses either; a type with the first is skipped).
2. Prefab placement: blocks placed by chance (no prefab uses them yet);
   the prefab-piece caves.
3. Using it for the world (replacing the placeholder terrain), with the
   chunk storage of #18.

Known detail: inside a unique zone the official server reports, as border
distance, whatever it measured last on that thread; it only matters for a
biome that fades at its border, and the spawn's biomes do not.

## Checked against the official server

Seeds −4084405 (the low half of 1795292245323) and 12345, against the
values the official generator gives for the same columns:

- 1200 noise values (simplex and old simplex, 2D and 3D, random seeds and
  positions): all equal to the bit.
- Unique zone centres: equal to those the official server logs.
- 76,212 columns (every column of 256 × 256 around the spawn, plus grids of
  16,000 and 12,000 blocks across with steps 211 and 173, covering all 26
  zones): zone, biome, height noise (bits) and height equal in all of them;
  border distance equal outside unique zones (see above).
- A probe capture of the official server around a fresh world's spawn
  (seed 1796049298795, 45 chunks): `heights` shows the official ground
  block (soil or rock) at the computed height and no ground block above it
  in 45,055 of 46,080 columns. In the other 1,025 a prefab (tree trunks,
  boulders, the spawn's quartzite ruins) stands on or replaces the ground,
  or the column is open (caves and prefabs are not done yet).

Block population (seeds −4084405 and 12345): 126 chunks (6 chosen, 120
at random positions within 8,000 blocks of the origin, all zones), built
by the official generator's block population alone: every cell equal,
block, rotation and fluid (186 different blocks, water and lava among the
fluids).

The capture above, after block population: 13,902,243 of 14,745,600 cells
(94.3%) equal. The official server's full generation of two of its chunks
equals the capture, so the rest is what caves and prefabs add: open cave
cells, ores, cave floors and stalactites, trees and the spawn's ruins.

Caves (same seeds): the 135 cave types Aerie builds (every ore vein, the
mountain, plateau, surface and caldera caves) over the 126 chunks above,
against the official generator's block population followed by those same
cave types (cave prefabs left out on both sides): every cell equal. The
caves changed 63,290 of the 122,880 columns of the random chunks. On the
capture, with these caves: 14,010,437 cells (95.0%) equal; the ores are
all in place, and what is left is the prefab caves, cave prefabs and the
surface prefabs.

Prefabs: the files named by seven keys (2,601 files, single files and
whole folders, nested ones included) come in the official order. 120
pastes (30 chunks of seed −4084405 after block population, 4 prefabs each
picked at random among 378 that spawn no other prefab, random positions
around and across the chunk edges, all four turns, following the ground or
not) give every cell equal to the official paste.

Prefabs that spawn prefabs: 60 pastes (30 chunks of seed −4084405, 2
each, picked at random among prefabs holding spawner blocks: cave nodes,
dungeon rooms, ruins; random positions, turns, ground following) give
every cell equal to the official paste; they changed up to all 1,024
columns of a chunk.

Surface prefabs: 676 chunks at random positions at least 1,500 blocks
from the unique zones (seeds −4084405, 12345 and 752969067, within
8,000 to 16,000 blocks of the origin, all zones), plus the 72 chunks
around eight shipwrecks (submerged prefabs, seed −4084405), each after
block population and the 135 cave types above, then the official prefab
placement: every cell equal in 747 of the 748 chunks; the other differs
in one cell left by the caves (a cave cover), not by prefabs. The
prefabs changed 100,008 columns. Over 200 of those chunks, the prefabs
pasted came from patterns with block masks (1,244), parent blocks (1,049,
and 524 candidates refused by them), deep searches (477), displacements
(447), water levels (218), ground following (41), fixed rotations (24)
and spawners (14). No pattern of the assets has base checks or a
category.

Unique prefabs (seeds −4084405, 12345, 752969067): name, position,
turn, prefab file and bounds of both (the spawn room, the temple) and the
spawn point (position and yaw, to the bit) equal to the official
generator's. 360 chunks (all those the two prefabs reach, the rest at
random within 700 blocks of them), with block population, caves, surface
prefabs and unique prefabs: every cell equal. The exclusion matters
there: without it, 5 of the 49 chunks around an excluded point differ
(seeds 12345 and 752969067). The assets place unique prefabs only in
unique zones, so the random search away from a zone centre is not
compared.

A block that needs support on a face says so for its unturned form;
turned (a moss hanging from a cave ceiling), the requirements that turn
with it move to the turned face. The caves' removal of covers left
hanging uses the turned faces: with the unturned ones, 4 of the chunks
above differed by one to two cells.

Prefabs inside caves (seeds -4084405, 12345, 752969067): the 13 cave
types of the comparisons above that place prefabs (mountain, plateau and
surface caves, the geyser cave). Among 4,500 random chunks within 12,000
blocks, the 51 where the official cave prefabs changed something (869
columns), each after block population, the 135 cave types with their
prefabs and the surface and unique prefabs: every cell equal; 12 more
random chunks too. The plateau and geyser caves place no prefab on the
official server either (450 and 526 chunks around 50 and 60 such caves:
no change), and none in Aerie over 24,000 and 32,000 blocks across.

Prefab-shaped nodes (same seeds): with them, child turns and yaw modes,
223 of the 229 cave types are built (the 88 more: dungeon, mineshaft,
shallow, deep and volcanic caves, the goblin lairs). 230 chunks at
random (110 within 12,000 blocks of the origin, 120 within 16,000, about
a third per seed), each after block population, the 223 cave types with
their prefabs and the surface and unique prefabs: every cell equal. In
200 of them the new types changed 95,366 columns of 116 chunks, and
prefabs inside caves 16,218 columns.

Biome masks (seed 12345): with them all 229 cave types are built. 138
chunks around 48 caves of the six sewer types that use one (6 grown and
2 stopped by the mask per type, at random among those within 16,000
blocks), each after block population and all 229 types with their
prefabs: every cell equal; the six types changed 80,166 columns of 106
of these chunks. After the surface and unique prefabs too, 136 chunks
are equal; the other two differ in 2 and 3 cells where the official
server has a wooden block of a surface prefab that Aerie does not place
(also with no caves at all: a surface prefab matter, not a cave one).

With all 229 cave types: 90 more chunks at random within 16,000 blocks
(30 per seed, three seeds), with block population, caves, cave prefabs,
surface and unique prefabs: every cell equal.

Water, fluid levels, fillers, tints and environments (`worldgen full`
against the official generator's whole chunk, every cell: block,
rotation, filler, fluid, fluid level, environment, and every column's
tint): seeds −4084405, 12345 and 752969067, 100 chunks at random within
16,000 blocks of the origin and 60 around the unique prefabs per seed
(480 chunks): every cell and tint equal. They hold 229,000 columns with
fluids (water, lava, tar, partial levels from prefabs), 12,900 with
fillers and 16 to 60 environments per set. On the way: the block masks'
exact names (see Caves), which also settled the two chunks of the
surface prefab difference above, and the bare sections.

Block spawners, in the world players see (seed 1796049298795, probe joins
on the official server and on Aerie, at the spawn and after moving to
three more places, 4,796 sections in both): all 141 spawner cells there
hold the same block with the same rotation on both (11 tables: village,
dungeon, temple, lumberjack and ancient chests, all four yaws, and a
weighted table that gave nothing in one cell and a chest in another).
The other differences are the official world living on (crops growing,
grass spreading, lava meeting water, a mushroom exploding), not the
generator. The official server also sends, for some of these cells
shortly after the chunk, a block update with the same block and
rotation the chunk already holds; Aerie does not, which changes nothing
a player sees. Neither sends anything of the chests' block entities at
join.
