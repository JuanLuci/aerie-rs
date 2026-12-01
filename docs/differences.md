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

- **missing — fluids do not flow.** The generated water and lava are
  equal, but the official world's fluids spread (levels 2 to 7 next to
  their sources) and Aerie's do not. Seen joining the official world of
  seed 1796049298795: 5124 cells in 94 of 1202 sections. Fluid ticking is
  #29.
- **missing — chests from block spawners are empty.** The picked block is
  right, but its block entity (a chest's container and loot list) is not
  made.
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
  8 of a player; Aerie has no section ticking to limit (no packets change).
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
  swing, the damage (13 an arrow, 23 an axe swing, 11–13 a club swing)
  and the kill after 8 arrows, 9 club hits or 5 axe swings are the same;
  arrows came every 1.74 s against 1.76 s on average. Strafing and
  wandering sides are random on both.
- **missing — Inventory actions on a player** (`UseTarget` on a player:
  milking, harvesting, giving) change nothing; a creature's own hotbar and
  off hand follow them (spec 46). A hotbar drop list entry is not rolled.
- **value — the goblin scrapper's overhead swing** hit 15 three times in
  Aerie against 16–17 on the official server (two runs); its damage is
  16 ± 10 %, drawn per hit on both.
- **missing — the creature sensors and actions not supported yet** that
  intelligent roles hold in idle states: `Animation`, `AdjustPosition`,
  `Block`, `BlockType`, `ApplyEntityEffect`, `EntityEffect` filters,
  `ResetBlockSensors`, `PlaySound`, `Notify`, `Beacon` (to a group),
  `MatchLook` body and `Observe` head motions. They never match or run;
  the combat states do not need them.
- **missing — world-spawned creatures are not saved with their chunk**
  (spec 42). Aerie removes one once its chunk is outside every player's
  view radius and places new ones when a player comes back; the official
  server saves them with the chunk and brings the same ones back.
- **timing — the first world-spawned creatures after a teleport come up
  to 10 seconds later** than on the official server (probe in creative,
  seed 1796049298795, three fresh places): Aerie's hot chunks only take
  part once their terrain is made. After that the numbers match: the 149
  hot chunks, every environment's segments and expected count (113.14 in
  all) are the same, the counted creatures 109 against 113 after 3
  minutes, and the creatures the probe sees settle at 64 against 65.
- **value — world-spawned creatures between the hot radius (8 chunks) and
  the view radius keep thinking**; the official server freezes them with
  their chunk.
- **value — the spawn light test** reads only the sky (full above the
  column's highest opaque block) and no block light. No rule that can
  place anything in the build tests light (the night "Void" rules weigh 0
  in every moon phase).
- **missing — the despawn animation** of a despawned world creature, the
  rejection counts of `/spawning stats`, spawn markers, spawn beacons,
  spawn suppression, `/spawning populate`.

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

## Items

- **value — the first height of a thrown item** is off by about 1.2e-7
  (65.18263497 against 65.18263509).
