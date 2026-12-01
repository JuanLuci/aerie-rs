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
- **missing — friendly-fire avoidance, ballistic aiming, aim claiming.**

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
  and a config's projectile-spawn root (spec 42).
- **missing — ballistic aiming** of ranged creatures. Creature launches
  work through the same steps (a creature's chain launches from its eyes
  along its look), but intelligent roles (skeleton scouts, goblins) do not
  reach their attack in Aerie yet, so creature shots are uncompared: on the
  official server a skeleton scout shot an arrow at the probe every 4 s.
- **uncompared — the end of a miss chain** (the arrow's removal 5 s after
  it lands): neither server removed it within the probe's 7 s, the probe's
  miss chain is still running then.
- **uncompared — player against player, multi-target hits, attacker
  armor enhancements, charged sword branches, a shield in the utility
  slot, attacks from behind** (the angle rule is unit tested).

## Items

- **value — the first height of a thrown item** is off by about 1.2e-7
  (65.18263497 against 65.18263509).
