# 50. The living world: random block ticks and farming

Blocks that change on their own over time: grass that spreads over dirt
and dies when covered, crops that grow on tilled soil, soil that dries
out when nothing grows on it. What a block does comes from its block type
in the assets; the server only runs it.

## Random block ticks

Every world tick, every section (32 × 32 × 32) of the columns players
have that holds a block, looks at four of its cells:

- one **in turn**: over 32 768 ticks every cell of the section is looked
  at exactly once, in an order of the section's own (a step and an offset
  picked from a hash of the tick's 32 768-tick period and the section's
  position; the step is odd, so the walk visits every cell);
- three **at random**.

So a cell is looked at about 4 times every 32 768 ticks: once every
8 192 ticks on average, 4.6 minutes at 30 ticks a second. The time to the
first look follows `1 − (1 − t/32768)·e^(−3t/32768)` (t in ticks): a
quarter of the cells within about 75 s, half within about 3 minutes.

A cell whose block has a `RandomTickProcedure` runs it. Three kinds:

### `SpreadTo` (grass)

| field | meaning | default |
|---|---|---|
| `SpreadDirections` | offsets (x, z) it spreads to | required |
| `MinY`, `MaxY` | heights around its own it spreads to | 0, 0 |
| `AllowedTag` | it spreads over blocks carrying this tag | required |
| `RequireEmptyAboveTarget` | the cell above the target must be of material `Empty` | true |
| `AllowedAboveFluids` | fluids it may lie under (none set: any) | any |
| `RequiredLightLevel` | light it needs to spread | 6 |
| `RevertBlock` | what it turns into when covered | none |

In order:

1. With a `RevertBlock`: when the block above is a solid cube (material
   `Solid`, opacity `Solid`, drawn `Cube` or `CubeWithModel`), or holds a
   fluid not in `AllowedAboveFluids`, the block turns into its
   `RevertBlock` and nothing else happens.
2. The light above it is the larger of the sky light (scaled by the time
   of day's sunlight, 0 to 1) and the block light. Below
   `RequiredLightLevel` nothing happens: grass does not spread at night.
3. Each target (every direction, at every height from `MinY` to `MaxY`)
   that carries the tag, with an `Empty`-material cell above it (when
   required) and no forbidden fluid there, becomes the spreading block
   itself, all in the same tick.

With the game's assets: the `Soil_Grass` family spreads to the 8 cells
around it, one up and one down, over `Spreadable=Grass` (`Soil_Dirt`,
`_Wet`, `_Lush`; the burnt, cold and dry kinds over their own tag), only
under no fluid; covered it turns into `Soil_Dirt` (each kind its own
dirt). `Soil_Leaves` has no directions: it only turns into `Soil_Dirt`
when covered.

The changes are plain block changes: no particles, no sounds, no block
physics.

### `ChangeIntoBlock`

The block turns into `TargetBlock`.

### `PlaceBlock`

`Placements` (one rule per state of the ticking block, `State` absent for
its default state; `Block`, or `Blocks` picked by `Weight`, default 1),
`Offset`, `RequireEmptyTarget` (default true): the first rule of the
block's current state puts its block at the offset, unless that cell
holds one of the rule's blocks already or (when required) is not of
material `Empty`. Only a test item uses it.

## Farming

### Tilled soil

A block whose block entity declares `TilledSoil` (`Soil_Dirt_Tilled`)
keeps: whether something is planted on it, fertilized, watered from
outside (water next to it, rain), watered by a can until when (game
time), and when it decays (game time). Its block shows `default`,
`Watered`, `Fertilized` or `Fertilized_Watered` (watered: from outside, or
a can's time not over yet).

Made, it decays after its `Farming.SoilConfig.Lifetime` (a random number
of game seconds within the range; 103 680 to 129 600, 1.2 to 1.5 game
days, for `Soil_Dirt_Tilled`). At its tick:

- nothing grows on it and nothing was planted: once the decay time is
  past, it turns into `SoilConfig.TargetBlock` (`Soil_Mud_Dry`);
- it was planted and the crop is gone: the decay clock starts again;
- a crop grows on it: no decay;
- its block is set to the state it should show.

It ticks at its decay time, when a can's water ends, and when something
touches it (fertilizer, a watering can, the water modifier finding the
water changed, the block above it changing).

### Crops

A block whose block entity declares `FarmingBlock` grows by its
`Farming`:

| field | meaning |
|---|---|
| `Stages` | named stage sets, each a list of stages |
| `StartingStageSet` | the set a new crop starts in |
| `StageSetAfterHarvest` | the set it starts again in once harvested |
| `ActiveGrowthModifiers` | the growth modifiers that apply |

A stage has a `Duration` (game seconds, a range; the last stage has
none) and shows either a state of the crop's block (`BlockState`, `State`)
or another block (`BlockType`, `Block`); entering it plays its
`SoundEventId`. A third kind, `Prefab`, grows a prefab around the crop
(saplings into trees; see below), and a fourth, `Spread`, puts copies
around the crop (mushrooms; see below).

A crop keeps its stage set, its progress (stage index plus the part of
the stage done), the game time of its last check, and a generation
(counts stages entered; it seeds the durations).

Placed, it starts in its starting set at the stage that shows its current
block (the first stage applied when none does) and is checked at once.
At each check, the game seconds since the last one move it on: the
current stage's duration is `min + (max − min)·r` (`r` a stable random
value from the generation and the position), divided by the product of
the modifiers' factors; while the time covers the rest of the stage, the
crop enters the next stage (its block changes, its sound plays) and the
leftover time goes on. Entering the last stage the crop has grown: it
keeps no growth state any more. Otherwise its next check is when the
stage would end at the pace of this check: a modifier that starts or
stops holding counts only from the next check (or when the crop is
tended). A sunlit crop's first check uses ×1.2 for light, so its first
stage ends at that pace even if the full ×2 applied from the start.

With the game's assets a wheat crop takes 10 500, then three times 25 300
game seconds (86 400, one game day): 48 real minutes unhelped.

### Spread stages (mushrooms)

A `Spread` stage has `Executions` and `SpreadDecayPercent` (integer
ranges, `[min, max]`; a range's value for a factor f in [0, 1) is
`min + floor((max - min + 1)·f)`, at most `max`) and `GrowthBehaviours`.
A crop keeps a spread rate (1, unless a spread put it) and how many times
its current stage has run (0 on entering a stage).

- Entering the stage, and again each time its duration passes while it
  is the last stage (the crop stays in it instead of having grown), it
  runs once if the rate is above 0 and it has run fewer than
  `floor(Executions(r) × rate)` times (`r` the hash random of the cell and
  the generation): every behaviour runs, with the rate less
  `SpreadDecayPercent(r_i)/100` (`r_i` the hash random of
  `i | generation << 32`, x, y, z) for what it puts, then the count goes
  up.
- Checked before each stage's time: when the rate is 0 or below or the
  count has reached `Executions(r) × rate`, the crop stops.
- `Directional`: one of `GrowthBlockTypes` is drawn by weight, then up to
  100 tries: a place at a drawn angle and a radius drawn from
  `Horizontal` (none: the crop's column), its height moved by a value
  drawn from `Vertical` up, down or either (`VerticalDirection`), or
  without `Vertical` the cell above the column's top. The first place
  that is empty, meets every `LocationConditions` entry and holds the
  block gets it, with the new rate. These draws are not seeded.
- `NeighbourBlockTags`: the block below (`Below`), above (`Above`) or how
  many of the four beside it (`Sideways`, within `Support`, default 1 to
  4) match the tag pattern; never at y 0 or below.

### Prefab stages (saplings)

A `Prefab` stage names weighted `Prefabs` (each a `Path` under the prefab
folder and a `Weight`), `ReplaceMaskTags` (block tags it may build over,
besides empty blocks) and optionally `TolerateObstructionsBelowY` /
`TolerateObstructionsAboveY` (prefab rows at or below / at or above that
y are never checked for obstructions). With the game's assets a sapling
is a `BlockType` stage followed by four or five prefab stages (the tree
growing, `Soil` replaceable, rows below 0 tolerated), each 40 000 to
60 000 game seconds but the last.

- The prefab is picked with the official hash random of the crop's x, y,
  z and its generation (the generation after entering the stage), as a
  weighted pick (`min(r, 0.99999) × total`, each weight taken away until
  at most 1e-5 is left). It is turned by a quarter turn drawn from the
  cell (`randomInt(x, y, z, 4)`), the same for every stage of the crop.
- The first prefab stage (the stage before it is not a prefab): it plays
  the stage sound, and if no prefab block that is not empty would land on
  a block it may not replace (outside the tolerated rows), every prefab
  block that is not a filler is set where the world's block may be
  replaced. The crop's own block is usually replaced by the trunk; from
  then on the crop keeps following the farming settings of the block it
  was (the sapling).
- A later prefab stage plays no sound. It goes ahead only if the earlier
  stage's prefab (picked with the previous generation) is still whole:
  each of its blocks that is not empty, not a filler and not in a
  tolerated row still in the world with its rotation. Then the new prefab
  must not be obstructed, a world block equal to the old prefab's block
  at the same place never counting as an obstruction. Every cell of
  either prefab is then updated: a new block goes in (not over a block
  it may not replace, unless the old prefab had that same block there);
  where the new prefab has nothing and the old one's block is still
  there, it is removed.
- Entering a prefab stage drops the time left over from the check: the
  next stage counts from there.
- Obstructed or broken, the stage changes nothing, but the crop still
  goes on to the next stage.

### Growth modifiers

`Server/Farming/Modifiers`; each gives its `Modifier` factor while it
holds:

| type | holds when |
|---|---|
| `Fertilizer` | the soil under the crop is fertilized |
| `Water` | the soil under the crop has one of `Fluids` in one of its four side neighbours, or it rains there (the weather over the crop's cell, the world's forced one else its environment's, is one of `Weathers`, and the column's height is not above the crop), or a watering can's time is not over |
| `LightLevel` | the sky light at the crop times the sunlight is within `Sunlight`, or (`RequireBoth`: and) the block light's red, green and blue are each within `ArtificialLight` |

With the game's assets: fertilizer ×2, water ×2.5 (`Water_Source`,
`Water`; rain in `Zone1_Rain`, `Zone1_Rain_Light`, `Zone1_Storm`,
`Zone3_Rain`), daylight ×2 (sunlight 5 to 15; ×1.2 at the first check of
a crop lit only by the sun). A watered, lit crop grows 5 times as fast.

### Harvesting and tending

- **Harvest** (`HarvestCrop`, spec 22): the drops go to the player; a
  crop with `StageSetAfterHarvest` stays, shows that set's first stage
  and its growth starts again in that set (wheat goes back to `Stage1`).
- **Hoe** (`ChangeBlock`, spec 22): dirt and grass kinds become
  `Soil_Dirt_Tilled`, which starts its soil state.
- **Fertilizer** (`FertilizeSoil`) on soil, or on a crop (the soil under
  it): the soil is fertilized.
- **Watering can** (`UseWateringCan`) on soil or a crop: the soil is
  watered for `Duration` game seconds (86 400).

### What is kept

Crop and soil state live with their block's column (spec 49, the column
data `living`), so they survive a column leaving memory and a restart. A
column out of memory does not tick; when it comes back the game time
since a crop's last check is caught up at its next check.

## Checked against the official server

Scripts set blocks with `/block set` at y = 180 near x = 0, z = 12 000,
after `/time set noon` (crops: `/time set 7`); `tools/diff/living.py`
lists the changes. Random ticks cannot match cell by cell: the counts and
times can.

| scenario | official | Aerie |
|---|---|---|
| 144 grass blocks under stone, 300 s: turned to dirt | 96 (quartiles 85 / 146 / 235 s) | 97 (73 / 150 / 213 s) |
| 10 grass blocks each in 8 dirt, 300 s: dirt turned to grass | 39 of 80 | 48 of 80 |
| a water source on 7 × 7 grass, 300 s: grass turned to dirt | 9 (median 85 s) | 9 (median 70 s) |
| wheat on tilled soil, sunlit: `Stage1`, `Stage2` | 292.1 s, 597.1 s | 291.9 s, 597.0 s |

## In Aerie

`living.rs` holds the rules read from the `living` table
(`aerie_assets::registries::living`: procedures, the blocks carrying each
spread tag, farming settings, block entity components, growth
modifiers); `world/living.rs` runs them in the world tick, after the
processing benches. Fertilizer and watering cans are the chain steps
`chains::Farm`.

## Not done yet

- The sky light is taken as full above the column's highest opaque block
  and none under it; block light is taken as none (no per-cell light is
  kept). Grass under an overhang and crops under lamps differ.
- Rain: the column is taken as open above the crop when nothing opaque
  is over it (the same stand-in as the sky light), not by the official
  heightmap.
- Multi-cell crops are not checked for room; a spread's place is
  checked against the support rules but not the placement rules; the
  column top a spread lands on is the highest opaque block; prefabs with blocks placed by chance cannot be
  grown (none of the trees has such blocks); the prefab blocks' block
  entities are not placed; a prefab stage's particles when blocks break
  or appear are not shown.
- Coops, capture crates, `ChangeFarmingStage`.
- Areas that stop random ticks (trigger volumes).
- Water placed next to the soil after the crop: on the official server
  it did not speed the crop up in our runs (the watered wheat grew like
  the dry one); Aerie counts it from the crop's next check (`Stage2` at
  292 s, grown at 576 s).
