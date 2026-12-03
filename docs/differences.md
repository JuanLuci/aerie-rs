# Known differences from the official server

Everything here was seen in a comparison with the official server (or is
known to be missing) and is not fixed yet. Each entry says what differs,
how it was seen, and where it belongs. A pull request that leaves a
difference adds it here, and the one that fixes it removes it.

Kinds: **timing** (same packets, another tick or order), **missing** (the
official server does something Aerie does not), **value** (a number
differs), **uncompared** (built but never checked against the official
server).

## World generation and terrain (#30)

- **timing — generated fluids at the edge of view.** Fluids that settled
  against a column nobody had flow once a player gets that column; the
  official server loads columns on its own schedule, so near the edge of
  view a few cells differ for a while (9 cells in 4 of 1198 fresh
  sections, joining the official world of seed 1796049298795 at x 8100,
  z 8500; 5124 cells in 94 sections before fluids flowed).
- **timing — loot of block spawners' chests.** It is drawn the first
  time the chest is opened or broken, not when its column loads (spec
  21); nothing visible differs. A prefab's own containers (one asset) are
  still empty.
- **missing — `ServerSetBlock` after a spawner's chunk.** For 29 of 141
  spawner cells the official server sends the same block and rotation
  again shortly after the chunk; Aerie does not. Nothing visible changes.
- **missing — block spawners placed by players.** Only those from world
  generation resolve.
- **uncompared — the Random rotation mode of spawner entries** (no asset
  uses it), cave prefab displacement and prefab biome masks (no asset uses
  them), environments on prefab entries.
- **value — memory.** With a join's area made, the server sits around
  0.9 GB (one worldgen thread) to 1.0 GB (three), against 339 MB without
  the generator. That is the generator itself (about 155 MB), the bounded
  terrain caches, and what the allocator keeps after the generation work.
  The server's own setup (registries) is most of the 339 MB.
- **value — block registry order.** In one official run, 11 pairs of
  adjacent block ids (for example `Rock_Stone_Brick_Ornate`) were in the
  other order from Aerie's. Earlier official captures disagree with each
  other on it, so it may vary between official runs. Compare blocks by
  name, not by id.

## Fluids (#29, spec 45)

- **missing — buckets and fluid items.** `PlaceFluid` (the `Fluid_*`
  items, a filled bucket) and `RefillContainer` (an empty bucket, mugs,
  watering cans) are not run: fluids are placed with `/fluid` only.
- **missing — `Finite` and `Fire` fluids** (`Water_Finite`, `Fire`) do not
  tick.
- **missing — fluid light on the server.** Lava gives no light in the
  light the server works out (spec 38: what it sends, what spawning
  checks), and a fluid change does not recalculate the section's light.
  The client works out its own light, in which a fluid that gives light
  lights its cell and spreads from it as block light does.
- **missing — plants and blocks that need a fluid.** Support rules that
  require a fluid (spec 10) never hold.
- **timing — order inside a tick.** Where two fluids meet, the order of a
  tick's packets can differ (the official server's sections are ticked in
  its storage order, Aerie's by position); the end state is the same.
- **uncompared — breaking by a player.** A wall broken with `/block set`
  does not start a flow on either server (the command marks nothing);
  breaking it by hand marks its area on both, but the probe cannot break
  blocks yet.

## The living world (#29, spec 50)

- **timing — random ticks are random.** Which cell a random tick picks
  cannot match between two servers; the rate does. 144 grass blocks
  covered with stone, 300 s: the official server turned 96 into dirt
  (quartiles 85 / 146 / 235 s), Aerie 97 (73 / 150 / 213 s); the rule
  gives 98.
- **value — light for grass and crops.** Aerie takes the sky light as
  full above a column's highest opaque block and none below, and the
  block light as none: grass under an overhang or a lamp, and crops lit
  by lamps, differ.
- **approximate — rain on crops.** The water growth modifier sees rain
  when the weather over the crop is one of its `Weathers` and nothing
  opaque is above the crop (the official heightmap is not kept).
- **missing — saved forced weather and per-player overrides.**
  `/weather set|get|reset` force a weather on the world, but it is not
  saved (Aerie has no per-world configuration), and entities cannot
  override one player's weather (spec 36).
- **value — water for crops.** Water placed beside the soil of a
  growing wheat did not speed it up on the official server (it grew like
  a dry one: `Stage1` 292 s, `Stage2` 597 s); on Aerie it does from the
  crop's next check (`Stage2` at 292 s, grown at 576 s). The dry crop
  matches within 0.2 s.
- **missing — coops and capture crates, `ChangeFarmingStage`, areas
  that stop random ticks.** Saplings grow into trees (`Prefab` stages,
  spec 50), without the particles the official stage shows; mushrooms
  spread (`Spread` stages), checked against the support rules only.

## Terrain by view radius (#18)

Compared with `tools/diff/terrain.py` on a walk at radius 4 far from the
spawn and on radius changes and a climb (spec 43). The columns, sections and
unloads after arriving are the same on both servers.

- **timing — sections come faster.** The official server averages about
  600 sections a second on the probe's loopback (100 ms windows of up to
  120); Aerie sends 40 every tick (up to 1200 a second) when the columns are
  made. The official server's section loads finish on other threads, and
  those still under way count against the next tick; Aerie makes each
  section in the tick.
- **timing — `SetColumn` order among columns that finish together.** Both
  send a column when it is made; which one finishes first depends on each
  server's generator, so the column order (and the sections' order across
  columns) differs on new ground.
- **timing — new ground.** Aerie's generator made the 49 columns of a
  radius 4 area in about 3 s against about 2 s for the official server.
- **missing — a full chunk stream does not pause the terrain.** The
  official server skips a player's terrain tick while the client's chunk
  stream cannot take more; Aerie's write waits instead.
- **missing — hot radius.** The official server ticks only sections within
  8 of a player; Aerie freezes the creatures beyond it as the official
  server does (spec 47) but has no other section ticking to limit (no
  packets change).
- **uncompared — LAN and remote rates** (1280 and 360 sections a second):
  the probe only connects over loopback. A radius beyond the server's limit
  was checked on Aerie only (`--max-view-radius 3`): the official test
  server keeps its limit at 32.

## Doors (#9)

- **timing — the first opening of a generated door.** The official server
  sends the door's sound, then the chain update, then the block batch, all
  in the same tick. Aerie sends the block batch one tick before the sound
  and the chain update (a second toggle is in the same tick, but still
  batch first). Seen on the spawn room's door, seed 1796049298795.
- **uncompared — breaking a block bigger than one cell that the generator
  placed.** The probe has no step to break blocks.

## Blocks that change when used (#9, spec 22)

- **missing — crops do not grow.** A harvested berry bush (or any crop)
  goes back to its bare state and stays so: farming stages, their
  durations, growth modifiers and the regrowth after a harvest are not
  run. Only a first stage that sets an interaction state is followed after
  a harvest (block and prefab stages are not).
- **missing — the change state step's "update block state" setting** is
  not read (it only matters for blocks with block entities).
- **timing — a crop's state after a harvest.** The official server
  changes the cell in a world task run after the step; Aerie changes it
  at once. Not seen in a comparison (the sound and the block change travel
  on different streams, so their order is not compared).
- **uncompared — change block, block condition.** Both run on the server
  (a hoe tilling soil; a crystal recolouring a lantern), but the probe's
  secondary step does not aim at a block, so they were not run against
  the official server.

## Chain step types (#1, spec 18)

- **uncompared — first click, apply force, cooldown steps.** They run on
  the server as the official server runs them, driven by the client's
  states (first click, apply force) or by the cooldowns (trigger, reset,
  condition, increment; a unit test covers trigger and condition), but no
  probe step makes a client send those states, so they were not compared.
- **missing — ability cooldowns.** A trigger cooldown step that asks for
  its ability's cooldown uses its own (abilities are not run).
- **missing — apply force for creatures.** The push, and the ground and
  collision checks a creature's own step makes, are not run: the step
  ends by its run time.

## Creatures (#24, #27)

- **timing — Wolf_Black backs away 5 ticks later** (official tick 75 after
  spawn, Aerie 80) in the live comparison on a flat world; the rest of
  the backing away, strafing and chasing follows the same pattern (the
  strafe side is random).
- **timing — the Eval test role reaches the wall one tick later** than the
  official server; the blocked alternation after it is the same.
- **missing — roles with `UseFixedKnockback`** (five in the assets) move
  differently under knockback.
- **uncompared — the killing blow's push on a dead body**, `SetStat` and
  the Self sensor's `Stat` filter live (unit tested), `PickupDropOnDeath`,
  nested drop lists and drop conditions, creature-on-creature hits.
- **missing — friendly-fire avoidance and ballistic aiming** of an
  Attack action whose own instruction aims (`AvoidFriendlyFire`,
  `BallisticMode`: goblin lobbers and burners, elite skeletons). The
  skeleton scout, goblin scrapper and trork warrior do not use them (their
  aiming instruction is not their attack's), and match the official
  server: in the live comparison (night, probe 7 blocks from a scout, 5
  from a scrapper and a warrior, spec 46) the alert, the first shot or
  swing, the damage (13 an arrow, 23 an axe swing, 11–13 a club swing,
  15–17 the club combo's fourth, overhead swing) and the kill after 8
  arrows, 7–9 club hits or 5 axe swings are the same; arrows came every
  1.74 s against 1.76 s on average over one run, 2.02 s against 1.76 s
  over another (a strafing scout waits longer). Strafing and wandering
  sides are random on both.
- **missing — Inventory actions on a player** (`UseTarget` on a player:
  milking, harvesting, giving) change nothing; a creature's own hotbar and
  off hand follow them (spec 46). A hotbar drop list entry is not rolled.
- **missing — the creature sensors and actions not supported yet** that
  intelligent roles hold in idle states: `Animation`, `AdjustPosition`,
  `Block`, `BlockType`, `ApplyEntityEffect`, `EntityEffect` filters,
  `ResetBlockSensors`, `PlaySound`, `Notify`, `MatchLook` body and
  `Observe` head motions. They never match or run; the combat states do
  not need them. (`Beacon` to a group is done: without it a goblin with
  another goblin near stayed in its rally step and never fought.)
- **value — what an unloaded creature comes back with** (spec 47). The
  official server writes a section's creatures only when the section was
  marked for saving (a creature entering, leaving, added or removed), so a
  creature read back has the health and position of that moment: a cow hit
  from 103 to 83 came back with 103 after its column was unloaded, and
  wandering skeletons came back a few blocks off. Aerie writes the latest
  state (83). A creature only frozen comes back as it was on both.
- **value — a server stopped without warning** brings back, on Aerie, the
  creatures of a loaded column as they were when it was last unloaded (or
  none if it never was); the official server saves sections soon after
  they change.
- **missing — `/npc spawn --flock`**, and the time a creature was made and
  its behaviour's saved parameters, which the official save keeps.
- **timing — the first world-spawned creatures after a teleport come up
  to 10 seconds later** than on the official server (probe in creative,
  seed 1796049298795, three fresh places): Aerie's hot chunks only take
  part once their terrain is made. After that the numbers match: the 149
  hot chunks, every environment's segments and expected count (113.14 in
  all) are the same, the counted creatures 109 against 113 after 3
  minutes, and the creatures the probe sees settle at 64 against 65.
- **value — the spawn light test** reads only the sky (full above the
  column's highest opaque block) and no block light. No rule that can
  place anything in the build tests light (the night "Void" rules weigh 0
  in every moon phase).
- **missing — the despawn animation** of a despawned world creature, the
  rejection counts of `/spawning stats`, spawn beacons, spawn suppression
  of world spawning, `/spawning populate`.

### Spawn markers (spec 48)

Compared at a Feran camp, a sand skeleton ruin and a goblin cave (seed
1796049298795): marker and creature positions, roles of single-role
markers, first appearance, game time (one day) and real time (420 s)
respawn after a kill, and coming back after being put away all match.

- **missing — the marker entities themselves** are not sent: the official
  server shows creative players a marker model (`NPC_Spawn_Marker`) at
  each marker and each patrol path point (`NPC_Path_Marker`); Aerie sends
  neither, and keeps no patrol paths, trigger volumes, encounter managers,
  beacons or creatures that prefabs carry.
- **timing — the despawn animation**: a creature with a `Despawn`
  animation plays it before its marker puts it away (dungeon skeletons go
  0.8–0.9 s after they are placed when no player is within 40 blocks);
  Aerie takes it out on the next tick, without the animation.
- **missing — the line search along the marker's facing
  (`MaxHorizontalSpawnOffset` above 0) and the range search** (10 markers,
  test and validation markers): Aerie searches the marker's column only.
  The preferred heights inside a gap for a flyer or diver are not used
  either (Aerie places them as world spawning does).
- **missing — what a marker put away is not saved**: after a restart a
  marker whose creatures were put away places new ones 35 seconds after it
  works again (the official server keeps them with the marker). The marker
  state itself is in `spawn-markers.txt`, not in the chunk store.
- **missing — manual triggers** (objectives, the trigger interaction),
  `/spawning markers …`, the world setting that turns markers off, and the
  objectives that count marker kills.
- **uncompared — suppression of markers** (only the start camp's
  suppressor, and goblin portal ones, exist in generated prefabs), the
  35-second lost-creature timeout, five failed attempts removing a marker,
  and markers whose check fails.

### Creature aiming (spec 51)

Goblin lobbers compared on both servers (seed 1796049298795, flat plains,
the probe 10 blocks away): bombs leave at 13–27° on Aerie and 16–23° on
the official server, peak 0.3–1 block above the start, land 0.6–1 block in
front of the probe after 0.9–1.2 s on both.

- **missing — leading a moving target** (`Deflection`): the aim solves
  for a still target. Almost no game role leads (the dungeon spectator
  goblin does).
- **uncompared — holding fire live**: with a ring of frozen goblins around
  the probe, Aerie's lobber kept aiming and held fire for 40 s (5 throws
  before the ring, none after). The official runs were not clean (lobbers
  left from earlier runs, the probe killed by explosions, lobbers that
  never noticed the probe); in one, official lobbers threw 6 bombs after
  the ring was complete. The ring boxes may have been lower on the
  official server (the line from eye to eye passes near their tops).
- **missing — explosions** (spec 44): a lobber's bomb does not hurt on
  Aerie, so the probe lives through what kills it on the official server.

## Combat and damage (#26)

- **value — reticle tag indexes.** Official 1/2, Aerie 67/68: each server
  numbers tags its own way and its reticle registry uses the same numbers,
  so the client behaves the same.
- **timing — entity order inside one entity update packet**, and the
  watcher's step plays of a melee hit land in other ticks.
- **value — hit locations and particle yaws** differ slightly (the
  selector sweep and the creature's random model scale).
- **uncompared — a guard broken by running out of stamina.** The
  stamina's minimum chain runs and puts `Stamina_Broken` on (spec 17), and
  a hit is not blocked while it is on, but the guard step is not failed
  in the chain states the client is sent (the official server fails it).
  In the probe's run (`block 25` against a black wolf) the official
  player's stamina went below zero and its guard broke; Aerie's player
  died before its stamina ran out, so only the maximum's chain (both
  servers: one step, finished) was compared.
- **value — older projectiles (thrown spears) drift by up to 2·10⁻⁷ of a
  block** from the official path: the official server flies them with the
  measured tick length, Aerie with a fixed 1/30 s (a miss 3.5 blocks away
  landed 3·10⁻⁵ lower). Bow arrows (the newer kind) match to the bit.
- **timing — a predicted arrow's spawn and hit** go out in the ticks the
  client's packets arrive; the official server sent both in one tick once,
  Aerie one tick apart. The probe's timing, not a rule.
- **timing — the weapon's wear after a thrown spear's hit** goes out one
  tick later than on the official server (with the next player update).
- **missing — projectiles in fluids** (water impulse loss and drag,
  floating), piercing, spectral and ground-following projectiles,
  directional hit boxes, impact modifiers, the older kind's explosions,
  and a config's projectile-spawn root (spec 44).
- **missing — ballistic aiming** of ranged creatures whose attack aims
  (see Creatures). A skeleton scout's arrows spawn 2.47 blocks in front of
  it at the same height on both servers and kill the probe in 8 hits.
- **uncompared — the end of a miss chain** (the arrow's removal 5 s after
  it lands): neither server removed it within the probe's 7 s, the probe's
  miss chain is still running then.
- **uncompared — player against player, multi-target hits, attacker
  armor enhancements, charged sword branches, a shield in the utility
  slot, attacks from behind** (the angle rule is unit tested).

## Breathing, the void and beds (#25)

- **timing — an oxygen tick between a respawn and the next breathing
  check.** What a player breathes is looked at once a second on a world
  clock; a player respawned after drowning or suffocating may lose 3
  oxygen (once or twice) before that check on either server, depending on
  the clocks' phase. Seen on both, not always in the same run.
- **timing — the first oxygen tick under water** came 1.5 s later on
  Aerie in one run (the checks' phase); each later step lines up.
- **missing — sleeping**: using one's own bed lies the player down on the
  official server (sleep state, mount, animation); Aerie does nothing.
- **missing — the page that picks which respawn point to give up** once a
  player has three far apart (more than 500 blocks), and respawn markers
  on the world map.
- **missing — creatures' breathing** (their roles say what they breathe);
  a creature below −32 takes a killing hit instead of dying without one.
- **value — the bed pages' key** is Aerie's own, like the death screen's
  (`damage.py` leaves keys out).
- **uncompared — breathing in a fluid that is not full** (flowing water's
  lower levels), and a bed's point when another player claimed the bed
  meanwhile.

## Commands (#16)

- **missing — the command list for completion** lists only the commands
  Aerie runs (18 of the official 182 for an admin); what it lists is the
  same entry for entry (spec 28).
- **value — values for blocks and items**: with an empty text, and among
  equal fuzzy scores, the order is the official asset map's, which Aerie
  does not reproduce (seen with the probe: `ston`, `plnks` and an empty text
  for items; prefix and contain matches are the same).

## Benches and containers (#10, #11)

- **timing — progress updates of a craft, an upgrade or a processing
  bench** follow the official rule but the tick lengths differ: 17 against
  18 upgrade updates for the furnace's 3 s, 19 against 20 for a 2 s craft,
  values differing in the last digits.
- **value — containers at the same distance from a bench** are used and
  listed in Aerie's order (x, then y, then z), not in the official spatial
  tree's (spec 09). Only matters with two containers at the same distance
  holding the same material.
- **missing — loot of prefab containers**: the one prefab whose chest has
  its own drop list leaves it empty (block spawners' chests are filled).
- **missing — the roles' action that turns health regeneration off** (a
  few bosses): creatures always regenerate (spec 17).
- **timing — a creature's first health regeneration** came 448 ticks after
  the hit on Aerie, 461 on the official server (sheep hit once; both are
  the first 0.5 s check past 15 s, the checks fall elsewhere in the half
  second).
- **value — items dropped by a removed chest are picked up later on Aerie**:
  the official server picked one of three stacks up 14 ticks after the drop
  with the probe 2 blocks away; Aerie had picked none up 3 s later (item
  pickup, spec 11).
- **uncompared — two small chests joined into a large one** (spec 21): the
  probe cannot place blocks the way a player does.
- **uncompared — a processing bench upgraded with materials from a
  container** (the crafting benches' path, compared at the workbench and
  farming bench).

## Items

- **value — the first height of a thrown item** is off by about 1.2e-7
  (65.18263497 against 65.18263509).

## The client (#191, specs client-08 to client-12, client-17)

- **missing — chain rules between running chains**: the client's chain
  runner runs one chain at a time, so any running chain refuses a new one
  (spec 18's `rules` are not checked on the client), and the root's
  cooldown is left to the runner (a fresh click on cooldown does not flash
  the binding).
- **missing — the passive types and abilities**: `Held`, `HeldOffhand`,
  `Equipped`, Ability1 to 4 and Dodge are not polled by the interaction
  tick (spec client-09); the utility slot is sent as -1.
- **missing — `hitLocation` and `hitDetail`** in the chain data; the
  targeted entity is always -1 (no entity targeting, spec client-05).
- **missing — the auto-jump step sound** (`StepWalk`, `StepRun`,
  `StepSprint`, `StepCrouchWalk`): the client plays no sound yet;
  `autoJumpDisableJumping` and the block types that opt out of auto-jump
  are not applied (spec client-12 leaves both open).
- **value — the movement packet's position**: changes are found on 32-bit
  floats as the official client does, but the position sent is the exact
  one (spec client-17 says it is sent from the 32-bit value).
- **uncompared — entity interpolation** still eases toward the last
  position each frame, not on spec client-16's snapshots and tick clock.

### Players' look

- **ours — a made-up look without a skin**: the server relays no
  `PlayerSkin`, so a player without one gets a look made from its name
  (a natural skin tone and hair colour, a haircut, shirt, trousers and
  shoes, sometimes a jacket; nothing that needs an entitlement). The same
  name looks the same on every Aerie client; the official clients show
  the plain default model.
- **approximate — the hand an item is held in**: an item whose animation
  set is an off-handed one (a shield, a torch) is held in the left hand,
  the rest in the right; the official choice (with the utility slot) was
  not traced.
- **approximate — held block models** (food, torches) are held at half
  their world size times the item's scale, centred on what the model
  fills; cubes at half a block. The official sizes were not traced.
- **approximate — first-person sway**: the arms lag behind a turn (a
  damped follow, at most 0.12 rad); the official wiggle weights and
  pullback were not traced.
- **approximate — heads** turn by the look orientation within 1.2 rad of
  yaw and 0.9 of pitch from the body; the official limits were not
  traced.
- **ours — the character preview** in the inventory is lit evenly (no
  sun shadow, fog or weather filter) and framed on the body.
- **ours — hit flush**: a model is tinted red while its hurt animation
  plays.

### World look (specs client-07, client-21)

- **stand-in — ambient occlusion**: the official client darkens creases
  with screen-space ambient occlusion in its deferred lighting step; the
  client darkens cube corners by how many of their three neighbours are
  solid instead (cheap on phones). `AERIE_NO_AO` turns it off.
- **stand-in — cell light reach**: the client works light out over a
  section and 8 cells around it, so light that would come from farther
  than 8 cells across a section border is missing there.
- **approximate — sun shadows**: one shadow map (2048 texels, 1024 on
  phones) covering 80 blocks around the eye, four-tap filtered, taking up
  to 60 % of the sunlight; the official renderer uses cascades and a
  deferred, blurred shadow with its own intensity. At night the moon,
  opposite the sun, casts them, and they fade out around sunrise and
  sunset while the light swaps sides (ours: the official night shadow
  was not traced). `AERIE_NO_SHADOWS` turns them off.
- **stand-in — the water surface**: water mirrors the sky's gradient by a
  Fresnel term, with small procedural ripples on top and the sun's glint;
  the official water uses normal maps, screen-space reflections,
  refraction and caustics.
- **approximate — bloom**: full-bright blocks and glowing fluids (lava),
  the sun and the moon glow, picked out by a mask in the scene's alpha
  with the official power (8) and intensity (0.3), blurred down a chain
  of halved textures (a dual filter, ours); the official chain's blur,
  the emissive texture and the power-of-colour select were not
  reproduced. `AERIE_NO_BLOOM` turns it off, with the sunshafts.
- **approximate — anti-aliasing**: FXAA in the bloom's composite, off
  unless `AERIE_FXAA=1` (it softens the pixel-art textures; the official
  one is followed by a sharpen, not done here).
- **approximate — sunshafts**: the scene's light near the sun on screen,
  weighted by its brightness, smeared towards the sun at a quarter of
  the resolution and added (official intensity 0.3) where brighter than
  the bloom; the official glow-mask picture, sample spacing and its depth
  test were not traced.
- **approximate — moving lights**: what the player holds, if it gives
  light (a torch: its block's light), and entities the server gives a
  dynamic light (glowing dropped items) light the world around them as
  block light does, one level less a block, the 8 nearest the eye, but
  through walls; the official clustered point lights (their shape, the
  held item's place, lights of particles and model effects) were not
  traced. Others' held lights come from what their equipment shows in
  either hand.
- **approximate — reflective blocks** (crystals, `CubeShadingMode`
  `Reflective`): the sky mirrored at grazing angles (Fresnel) and the
  sun's highlight, ours; the official renderer's reflections were not
  traced.
- **ours — fog start with a short view**: when the view distance cuts a
  weather's fog end, its start moves in by the same ratio (official:
  only the end is cut). Weathers' ranges such as [-256, 1024] are made for
  far views; with the short views of phones the official rule leaves the
  fog thick at the player's feet. With the view at the fog's end or
  beyond, the two are the same.
- **approximate — mood fog**: the official height fog (client-07) on
  the terrain, entities and fluids, without its noise variation (the
  fog noise picture and speed), its dithering and the scene-brightness
  scaling, and not on the sky or the clouds.
- **approximate — the wind**: foliage uses the official attached-wind
  motion, but the per-corner strength is ours (height in the cell, or a
  small constant for attached parts); the official mesher's values were
  not traced. The fractal wind and the bending around players are not
  done.
- **approximate — weather particles** (rain, snow, fireflies): the
  weather's effect runs around the camera and follows it, tinted and
  scaled as the weather says; "over ground only" is taken as nothing
  solid in the 64 cells above the eye, and the position offset
  multiplier is not used.
- **approximate — clouds and stars**: placed with our own sphere
  coordinates; the official sky mesh's texture coordinates were not
  traced.
- **approximate — first person**: the own player model is drawn posed by
  the held item's first-person animation for the movement (or the empty
  hand's `Default` set), only the arms and the held item shown, the eye
  placed at the model's 1.6-block eye height and turned with the look,
  through its own projection (70° vertical, the world's default, a guess: the official
  first-person projection's values were not traced). With the eye there
  a held item shows at the bottom of the view and empty arms hang mostly
  below it, as the animations pose them. `AERIE_FIRST_PERSON=0` turns it
  off. The items' camera pullback and the wiggle are not done.
