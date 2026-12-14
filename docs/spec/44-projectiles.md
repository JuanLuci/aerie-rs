# 44. Projectiles

Arrows from bows, thrown spears and rubble, bombs and creature shots are
entities the server launches and flies. There are two kinds:

- the **newer kind**, a *projectile config* (the registry clients are
  sent, spec 07): a model, a launch speed, a spawn offset and turn, a
  physics block and the root interactions to run on a hit, a miss and a
  bounce. Bows and bombs use it, through a *projectile* step.
- the **older kind**, a *projectile asset* (`Projectiles` folder, never
  sent to clients): a look (a model), launch numbers, flight numbers,
  and what it does on its own when it hits (damage, particles, sounds).
  Thrown spears, rubble and most creature shots use it, through a
  *launch projectile* step.

## Launching

### Newer kind (a projectile step)

The step names a config, may ignore the shooter's pitch, yaw or roll (set
to zero) and may give a lifetime in seconds.

1. **Where from.** The shooter's eyes (its position plus its model's eye
   height) and its look. A player's client sends its own launch point and
   look with the step; they are used when the point is within
   √(0.5 · 1.25) blocks of the server's.
2. **Turn.** The look is turned into a direction (table sine and cosine),
   and that direction back into a heading and a pitch; the config's turn
   (pitch, yaw and roll, written in degrees) is added.
3. **Offset.** The config's spawn offset, turned by the pitch (about x)
   and then by the yaw (about y), each only if the config says so (both by
   default), is added to the eye point.
4. **Speed.** The direction of the turned heading and pitch (single
   precision products) times the launch force. It is the speed the
   projectile takes at the start of its first tick.
5. It is given the config's model at scale 1, the model's hit box as its
   box, and lasts its lifetime (5 minutes without one).
6. The config's launch world sound plays at the spawn point for every
   player in range but the shooter (its client plays its own).

When the client names its own copy of the projectile (an id in the step's
state), the projectile is **predicted**: the client flies its own copy
and reports what it hits (below). Otherwise the server reports the hits
itself.

### Older kind (a launch projectile step)

The step names a projectile asset, may ignore the look's pitch, yaw or
roll and adds a fixed turn (in degrees). The start is the shooter's eyes
plus an offset: `DepthShot` blocks along the look (level unless
`PitchAdjustShot`), `HorizontalCenterShot` to the right, and
`VerticalCenterShot` down. The speed is the look's direction made
`MuzzleVelocity` long. A launch by a player wears the held weapon by its
loss per hit (not in creative). It lasts 60 seconds at most.

## Flight

Every tick (a fixed 1/30 second), in this order:

1. A projectile **stopped in an entity** stays where it is.
2. A projectile **resting** against a block stays until a force acts on
   it or that block changes; then it flies again.
3. **Speed.** The launch speed replaces the speed on the first tick.
4. **Forces**, one symplectic Euler step: air drag along the speed
   (coefficient × the area the box shows along the speed × speed),
   never more than would stop it in the tick, and gravity (mass × gravity)
   unless on the ground. Mass is the box's volume times the density.
   Components under 10⁻⁶ become zero. The drag coefficient and gravity
   take effect from the second tick: the first tick flies straight.
5. **Entities.** The box is swept along the move against every entity
   within the move's length plus 8 blocks (not the projectile itself, its
   shooter, other projectiles, intangible or dead entities). The newer
   kind tests an entity's named detail boxes when it has any. The nearest
   entity met cuts the move there.
6. **Blocks.** The box is swept against the solid blocks over that move.
   Only a face met head on counts (one it only touches or moves away from
   does not). Where one is met, the step is worked out again for that
   part of the tick.
7. **Outcome.** The newer kind checks the entity first, the older kind
   the block first:
   - an **entity** met: the projectile stops at the touching point
     (*hit*);
   - a **block** met: it moves to the touching point and bounces (its
     speed mirrored on the face and times its bounciness). When too slow
     to go on (newer: below its bounce limit per tick or past its bounce
     count; older: under 0.4 blocks per tick) it stops; if it sticks
     vertically or the face is a top face, it *lands* and rests there;
   - otherwise it moves the whole step.
8. **Turning.** Facing along the speed: the yaw from the horizontal
   speed; the pitch from the speed (*Velocity*) or, for *VelocityDamped*,
   turned towards it at most |speed|² × tick × rotation speed factor per
   tick, the difference pushing back on the speed in the next tick.

Drag comes from the terminal speeds in air and water: the coefficient at
each that makes mass × gravity balance the drag at that speed, on a line
over density, read at air's density (1.2). The older kind works its
coefficient out with a body density of 700 before its own density (2000
by default) is set; its bounciness is reduced by its impact slowdown.

Projectiles do not yet float, sink or slow down in fluids (below).

## Hits, misses and bounces

### Newer kind

A hit (entity), a miss (landing) or a bounce runs the config's root for
that interaction type on the **shooter's** chains, for the projectile:
its steps act for the projectile (a *remove entity* step on the user
removes it), the target entity, hit location and target block are the
ones met. For a player shooter the chain is sent to its client (a server
chain, negative id) and its steps run as their type says, without
waiting for the client where the type does not.

A predicted projectile reports nothing on the server: it stops where it
meets something, and the client sends the hit or miss chain itself,
naming the projectile by its id (and the target entity, hit location or
block). The server runs that root for the projectile it launched for
that client.

A damage step for a projectile hits as a melee hit does (spec 39), with
the projectile standing for the attacker: the knockback comes from where
it is and the yaw it was launched with, it wears no armor and no broken
weapon penalty applies. The shooter's held weapon still wears.

The bow's chains, for instance: the hit root deals the charge's damage,
plays the impact sound and removes the arrow; the miss root breaks a
soft block in adventure mode, plays the miss sound, waits 5 seconds and
removes the arrow.

### Older kind

- **Hit**: the asset's hit particles (players within 75 blocks) and hit
  sound at the point; a living target takes `Damage` of cause
  *Projectile* from the shooter (the shooter's weapon wears once); it
  stays `DeadTime` seconds.
- **Miss**: the miss particles and sound; it stays `DeadTimeMiss`
  seconds (10 by default).
- **Bounce**: the bounce particles and sound, when at least √0.5 blocks
  from the last bounce.
- When its time is up: its explosion, if the asset has an
  `ExplosionConfig` (below); then the death particles and sound (only
  after a miss unless `DeathEffectsOnHit`), and it is removed.

## Explosions

An *explode* step (the lobber's bomb runs one from its hit, miss and
bounce roots) and an older projectile with an `ExplosionConfig` set off
an explosion. The step is server-only: clients see a plain step.

- **Where and from whom.** The step goes off at the chain's hit location,
  else where its entity stands. Run for a projectile, the damage is the
  shooter's (a projectile source) and the projectile is never a target;
  else it is the environment's (death message
  `server.general.deathCause.explosion`). An older projectile's goes off
  where it is, from its shooter (itself when it has none), leaving itself
  out.
- **Config** (defaults): hurts entities and blocks and sets off explosive
  blocks (yes, yes, yes), block radius 3 with falloff 1, block drop
  chance 1, entity radius 5, entity damage 50 of cause *Environment*
  with falloff 1, a knockback, an item tool, particles and a sound.
- **Nothing** happens when it hurts neither blocks nor entities.
- **Centre** is the middle of the cell it goes off in. Rays go from there
  to every cell of a ball (cells whose centres lie within the radius plus
  0.41) of the block radius, or of the entity radius when entities are
  hurt and that is larger.
- **Each ray** stops at the first block in its way: never air or the
  empty block; any other when blocks are hurt; else one that reacts to
  explosions, has no gathering settings or is not soft. Before it walks,
  a roll against the drop chance decides whether a block it breaks drops
  its items.
  - Reaching its cell freely, it reaches the entities (within the entity
    radius of the centre) whose boxes the line from the cell's centre to
    the centre touches.
  - Stopped by a block not met before, it reaches the entities on the
    line from that block's centre. If the world forbids breaking, the
    block is left alone from then on. A ray no longer than the block
    radius damages it with the explosion's item tool (the bare hand's
    spec for the block's gather type when it has none) times
    `1 − (d / radius)^falloff`, `d` the distance between the centres; a
    soft block takes 1. A block that took nothing, or any block when
    blocks are not hurt, is left alone from then on. Breaking it is
    silent and shows no particles.
- **Entities reached** each take `damage · (1 − d / radius)^falloff`, `d`
  their distance from where it went off (not from the centre), and its
  knockback from there (applied even when the damage did nothing). The
  knockback's yaw is the height of the direction from the explosion to
  the entity: the official code passes that where it takes a yaw.
- **Last**, its particles go to players within 75 blocks (each turned by
  its rotation offset) and its sound plays there.

## What clients see

A projectile is an entity sent like any other (spec 34), in the tick it
is launched, after its first flight step:

- newer kind: its model (entity scale 0), its interactions (type → root,
  in decreasing type order), the client's copy id (a prediction update)
  when predicted, its looping sound when it has one, and its transform:
  position, the body turned as it flies, the look it was launched with;
- older kind: its model, intangible, movement states (idle, flying), and
  its transform with a zero look.

Then a transform each tick it moves or turns. When the older kind hits or
lands its movement states (no longer flying) go with its last transform.
A removed projectile goes in the next tick's update.

## In Aerie

`crates/aerie-server/src/projectile.rs` holds the kinds and the flight;
`world/projectiles.rs` launches, flies and reports them; the projectile
step and the launch projectile step call the chain host's launch, the
remove entity step its removal, and a client chain naming a projectile
runs that projectile's root (`chains.rs`). The older assets and the model
boxes come from a start-up table (`projectile_server` in the assets
crate). Explosions: `explosion.rs` (the config, the ball, the ray and
falloff rules) and `world/explosions.rs` (the rays in the world, block and
entity damage, effects); an explode step's config comes with the
interaction table, an older projectile's with its asset.

## Not done yet

- Fluids: entering water (the impulse loss, the water drag), floating and
  swimming damping.
- Piercing, spectral and ground-following projectiles, directional hit
  boxes, impact modifiers (elemental conversion), hit exclusions.
- Moving out of a solid block, rolling.
- Explosions: blocks that react to them (set off explosive blocks,
  turn into another state), items as targets, a hit on a block's side
  setting the explode step's position, fragile blocks, and the order of
  the rays (the official server walks them in a hash set's order, Aerie
  in the ball's).
- Creature aim: ranged creatures arc their shots (spec 51) but do not
  lead a moving target.
- The projectile-spawn root of a config.

## Checked against the official server

The probe's `shoot` step (docs/probe.md) at a frozen pig 5 blocks away and
at a wall, with an iron shortbow drawn 1.3 s (full charge) and an iron
spear, from the same spot on both servers:

- bow, predicted and unpredicted: the arrow's spawn update (components,
  transform) and each position equal to the bit; the hit chain (type, ops,
  states), the pig's damage, combat text and red flash, the hurt
  animation, the reticle event, the bow's wear and the removal in the next
  tick are the same; the miss chain's first steps are the same;
- spear: spawn components, the hit's particle, sound, animation, reticle,
  damage 15 and the weapon's wear, the miss sound, and the removals (next
  tick after a hit, 10 s after a miss) are the same; positions agree
  within 2·10⁻⁷ (see the differences).
