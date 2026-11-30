# 39 - Damage, death and respawn

How a living entity (a player or a creature) takes a hit, dies and, for a
player, comes back. What the official server does, then what Aerie does
the same way. In prose: the reference was read, nothing is copied from it.

## What the official server does

### A hit

A hit has a **source** (nothing in particular, a command and who typed it,
or an entity: the attacker, or the shooter of a projectile), a **cause**
(an asset of `Entity/Damage`: `Physical`, `Fall`, `Command`, …) and an
**amount**. A cause may inherit from another (`Inherits`, eight levels at
most) and says whether it wears armor and tools (`DurabilityLoss`), costs
stamina when blocked, ignores resistances (`BypassResistances`), the colour
of the number shown over the target, the hurt and death animations
(`Hurt` and `Death` unless named) and the death screen's line
(`DeathMessageKey`, the only field a child takes from its parent).

A hit goes through three stages, all at once, while the world runs:

1. **Filters**, any of which stops it: the target is dead, invulnerable
   (creative players, an invulnerable effect, the invulnerable or
   intangible markers), a player within 3 s of spawning or respawning (or
   whose client is not ready yet), a player hit by another player when the
   world does not allow fights between players, a creature when the combat
   settings turn off damage to creatures (or the creature's role does not
   let that attacker hurt it). A blocking (wielding) target scales the hit
   by its wielding modifiers, by direction for angled ones, and may start
   the wielding's blocked chain. Armor and effects reduce it per cause
   unless the cause ignores resistances: the flat amounts of every piece
   (and its base resistance) are taken off, then the percentages, then the
   same for the cause's parent; a broken piece counts less. The attacker's
   effects can raise or lower what it deals.
2. **Applying**: the amount is rounded half up to a whole number and taken
   from health (an add of minus the amount, not predicted). Health at or
   below its minimum adds death (below), after this stage.
3. **What it shows**, for a hit that took more than nothing: the target's
   model plays the cause's hurt animation (`HurtSwim` / `HurtFly` first
   when swimming or flying, then the cause's own, then `Hurt`) in its
   status slot, sent to everyone who sees it, itself included, as a
   `PlayAnimation` at once. A player gets a camera shake when the
   gameplay configuration names one for the cause (`Fall` gives
   `Damage_Fall`): its intensity is the hit's share of the health range,
   through the effect's points. The time of the hit is kept (health
   regeneration waits for "no damage taken"). With an entity as source,
   see "Hit effects" below.

### Hit effects

What a melee hit (a damage entity step of a chain, a player's or a
creature's) does besides the health it takes, as the official server sends
it. The step's `DamageEffects` (inherited field by field from its parent
step; its `Knockback` is taken whole, its fields never inherit) carry the
world particles and model particles, a world sound, a sound for the player
hit, a view distance (75 unless set), a knockback and a camera effect. The
local sound is the client's own.

Before the hits, the attacker's armor adds to the damage: per piece, the
`DamageEnhancement` of each of the step's causes and the
`DamageClassEnhancement` of the step's class (the calculator's `Class`)
add a flat amount (additive) or to a factor that starts at 1 (the rest);
each hit becomes `(amount + added) × factor` (never below 0). A player's
broken weapon deals `1 − Weapon` broken penalty of its physical damage.
The knockback is worked out once, from where both stand:

- `Directional` (the default type): the unit vector from the target to the
  attacker (along the attacker's look when they stand within 10⁻⁴ of each
  other), plus `(RelativeX, 0, RelativeZ)` turned by the attacker's head
  yaw; times `Force` across, `VelocityY` up.
- `Point`: from a point offset from the attacker (`OffsetX`, `OffsetZ`,
  whole blocks, turned by its yaw) to the target, as a unit vector, turned
  by `RotateY` degrees; times `Force` across, `VelocityY` up.
- `Force`: `Direction` (unit length) turned by the attacker's yaw, times
  `Force`.

It is multiplied by the target's active effects' `KnockbackMultiplier`
(their product) and by 1 plus the attacker's armor `KnockbackEnhancements`
of the step's causes; each hit that lands then takes the target's armor
`KnockbackResistances` of its cause off it (`× max(0, 1 − sum)`). A hit
refused by spawn protection or because players may not fight each other
cancels the knockback; one refused because the target is invulnerable
does not.

The first hit of the step carries its effects. For each hit that lands, in
this order:

1. Its world particles, at the hit location (the target's position when
   the step has none): each turned to face the attacker (the yaw of the
   attacker's position seen from the hit, from the game's table arctangent),
   moved by its position offset turned the same way, turned further by its
   rotation offset (degrees), its scale and colour; no rotation is sent
   when all three angles are 0. They go to every player within the view
   distance of the hit, except the attacker (whose client shows its own).
   Then its model particles, on the target, to the same players.
2. Its world sound, at the hit location, in the SFX category, to the
   players within the sound's range except the attacker, and except a
   player hit that has a sound of its own; that one gets its sound as a
   local player sound (with the world sound as its world part).
3. The hurt animation (above), sent at once, a creature's too.
4. With a cause that wears things, one of the target player's armor pieces
   that is not broken, at random, loses its `DurabilityLossOnHit`. The
   armor section goes out to the player at the start of the next tick
   (its stat modifiers are put again then), and its equipment to those who
   see it the tick after, as for any armor change, though only the
   durability changed.
5. The attacker player's held weapon loses its `DurabilityLossOnHit` (only
   a weapon), once per hit with a cause that wears things; the hotbar goes
   out to the player at the start of the next tick.
6. A target player gets a `DamageInfo`: where the attacker stands, the
   amount, the cause (its id and own text colour).
7. An attacking player gets a reticle event (`OnHit`, or `OnKill` when the
   hit killed) and, for a hit that took more than nothing, the number
   over the target: a combat text update of the target only that player
   gets, the whole part of the amount, the cause's text colour (its own or
   the nearest parent's), the angle of the hit seen from the attacker's
   yaw (degrees, from the hit location; 0 without one).
8. The target player's camera shake: the step's camera effect, else its
   cause's.
9. Death, when health ran out. A creature's death animation plays once
   the tick's chains ran (after the attacker's chain states), and its
   effects end then, each its own way (a red flash put on by the killing
   hit is listed, then taken away the same tick, then gone the next).

Before its effects, the step's first hit counts among the hits of the
select step it was forked from (each entity the swing reached): from the
second entity on, its amount (resistances taken) is multiplied by
`max(1 − SequentialModifierStep × earlier hits, SequentialModifierMinimum)`.
A first hit that takes more than nothing gives the attacker its
`EntityStatsOnHit`: each stat's amount times the multiplier for the number
of entities hit so far (`MultipliersPerEntitiesHit`, then
`MultiplierPerExtraEntityHit` past the list), predicted by the attacker's
client (a sword's hit: +1 signature energy). The damage number goes ahead
of the target's stat changes in its entity update.

A player's own select step (spec 18) names what it hit: the server forks
the hit on each entity the client names, at the hit location the client
gives, and works out the knockback from where the client saw the two.

The knockback is applied at the end of the tick's systems: a player gets a
`ChangeVelocity` (add or set, the step's velocity configuration). Without
a velocity configuration its horizontal part is first scaled by 25 (what
clients expect of the old knockback). A knockback with a duration is sent
again each tick (scaled again each time) until its time is up. A creature
takes it as a velocity instruction of its motion.

The step's on-hit chain then runs; the usual one (`DamageEntityParent`)
puts `Red_Flash` (0.2 s, extended by a new hit) on the target and clears
the health and stamina regeneration potions from it: effect steps that
name the `Target` act on the chain's target entity, a player or a
creature. The effect goes out with the target's stats of the tick, in the
same entity update (stats first), and leaves six ticks later.

Resistances (filter stage): a piece adds, for each cause it names, its
flat amounts, its percentages and its base resistance; a broken piece (when
item penalties apply: not for creative players) keeps `1 − Weapon` broken
penalty of what its cause gathered so far. The target's effects'
`DamageResistance` add their flat and percent amounts. The hit's cause
takes `max(0, amount − flat) × max(0, 1 − percent)`, then its parent's
entry likewise, as long as there is one. The attacker's effects'
`OutgoingDamage` for the cause or a parent then give
`max(0, (amount + flat) × (1 + percent))`.

### Knockback on creatures

The knockback reaches a creature's body at the tick's damage stage, the
same vector a player is sent (its horizontal part ×25 without a velocity
configuration). The body multiplies it by the role's `KnockbackScale`
(default 1) and, without a configuration, its horizontal part by
0.18 × 0.242 (the default movement settings' velocity resistance); it is
added to the body's applied velocities (a `Set` replaces them), each with
its configuration's resistances or the default ones (0.82 on the ground;
0.995 in the air, down to 0.96 below speed 10, linearly).

While any applied velocity (or external velocity) runs, the creature is
pushed, not walked: it cannot steer (body motions that need it wait), its
move is the sum of the applied velocities plus the external one over the
tick, a velocity that has gone or is going down loses its vertical part on
the ground, and the external velocity falls towards the body's terminal
speed (from the model's mass and drag coefficient, scaled with the model,
and its box's footprint). The move is a plain physics move: blocks stop
it, the ground catches it, nothing is climbed. After the move each applied
velocity decays across by its resistance (ground or air, by where the body
is after the move) to the power 60/30, and goes once its squared length
is below 0.001; the external velocity is damped across (0.82 on the
ground, the air drag in the air, squared) and its parts under 0.1 are
dropped.

A dead creature keeps its body: it no longer thinks, but it falls and is
pushed the same way (when not pushed, it stops on the ground and falls
with its last velocity in the air).

Roles with `UseFixedKnockback` (five in the assets) move differently;
that is not done.

### Blocking

A player holding a guard (the secondary interaction of a sword or a
shield: a wielding step, held as long as the button is) guards against
hits from entities. The guard counts while its step runs (from its first
tick until it ends or fails); on the official server a guard fails when
the `Stamina_Broken` effect comes on (stamina run out, the stat's minimum
value effects), and does not start while it is on.

For each hit from an entity, before resistances:

- a guard with damage modifiers multiplies the hit by its cause's (1 for
  a cause it does not name) and blocks it;
- its angled guard (`AngledWielding`: an angle and a distance either side,
  in degrees from where the player's body faces) does the same with its
  own modifiers when the attacker stands within it (the angle of the
  attacker seen from the player, from the game's table arctangent, turned
  by π and the body's yaw) and names the hit's cause;
- the knockback is multiplied by the guard's knockback modifier for the
  cause, and the angled one's when the attacker is within it (both
  whether or not the hit is blocked).

A blocked hit shows the guard's `BlockedEffects` where they set something
(a sword: the `Shield_Block` particles, its guard hit sound) in place of
the step's, costs the player stamina (the hit's first amount, before
armor enhancements, over what a stamina point is worth: `StaminaCost`
`Damage`, or a share of the maximum health, 0.04 by default; times the
step's `StaminaDrainMultiplier`), and sends the attacker's damage step to
its blocked branch (a creature's bite then skips its on-hit steps: no red
flash). Blocked to nothing, the hit plays no hurt animation; the player
still gets a `DamageInfo` of 0. Stamina does not regenerate while a guard
is held (the stat's `Wielding` condition). The guard step's last step puts
the regeneration delay at most −0.5 (a `Min` operation).

A player's death clears its effects once the tick's chains ran (an effect
the killing hit put on is listed, then taken away the same tick).

### Causes the server starts itself

- **Falls.** Each tick, before it applies what a client reported, the
  server looks at the movement states the client sent: each report that
  says the player is on the ground, after a fall of more than nothing, is
  a landing. A landing at more than 21 blocks a second (the movement
  configuration's least speed to roll), out of fluid, deals
  `floor(max health / 100 × ((0.58 × (speed − 21))² + 10))`; rolling takes
  it all up to 25 blocks a second and a third of it up to 31. The speed is
  the last velocity the client reported before that report. The fall
  distance only grows while the player moves down without being on the
  ground, climbing, flying, gliding or in fluid, and is cleared at a
  landing. The same rule holds for creatures, with their own velocity.
- **The void**: below height 0, 50 every second; below −32 death at once.
- **Breathing**: out of air, 10 a second drowning in fluid, 20 suffocating
  in blocks.

### Commands

- `/damage [--amount=N] [--silent]` (alias `/hurt`), or with a player
  name first: a hit of cause `Command` (1 by default) from a command
  source named after the sender. The reply, unless silent, is
  `server.commands.damage.dealt.self` (or `.dealt` with the victim) with
  the asked amount written with one decimal. The words are matched as
  usual: `/damage 5` names a player called `5`.
- `/kill [player]`: death at once, without a hit (so no hurt animation),
  then `server.commands.kill.success.self` (or `.other`).
- `/player respawn [player]`: a dead player respawns; a living one is left
  alone. Either way the reply is `server.commands.player.respawn.success.self`
  (or `.other`).

### Death

Dying, in this order of what clients see:

1. Health is set to 0 (a set, sent with the tick's entity updates); the
   entity's running interaction chains and its effects end.
2. A player not in creative loses durability on everything it carries
   that has some: the gameplay configuration's percentage of each piece's
   maximum (10 by default), except items marked to keep it. Then, by the
   configuration's mode: nothing more (`None`), everything dropped (`All`),
   or (`Configured`, the default configuration) the given part of each
   stack whose item is marked to drop on death (50 % in the default
   configuration, at least one): those stacks fall around the player one
   block up, as dropped items do.
3. The death animation (the cause's, as for hurt) in the status slot, as a
   `PlayAnimation`, to everyone who sees it.
4. The kill feed, to every player of the world: the killer (a player's
   name, a creature's name when it killed a player) and the dead player's
   name as raw text. A creature's death is not in the kill feed. A player
   killed by a player's physical or projectile hit tells the killer
   `server.general.killedEntity`.
5. For a player, the death screen: a custom page that cannot be closed,
   built from the respawn page document: the death line (a command:
   `server.general.killedByCommand` with the sender and the command name;
   an entity: `server.general.killedByEntity` with its name; otherwise the
   cause's death message, else `server.general.deathCause.unknown`), and
   unless in creative what was lost: the durability line
   (`server.general.itemsDurabilityLoss` with the percentage, at most two
   decimals, or `server.general.itemsLossPrevented` in the `None` mode)
   and the lost stacks (merged per item for items that stack) or, when
   none, the lost-items part hidden. One binding: activating the respawn
   button sends `{"Action": "Confirm"}`, locking the interface.
6. The player's voice settings are sent again (it is silenced).

A creature's role says how long its corpse stays (`DeathAnimationTime`,
1.5 s by default, after its death interaction has finished); then it is
removed and its death particles (`DeathParticles`, `Effect_Death` by
default, none when empty) are shown where it was. Its drop list
(`DropList`) is rolled in that same tick, just before it goes (or once the
tick's chains ran in the tick it died, with `DropDeathItemsInstantly`): the
list's container is filled (spec 10, "Drop lists": a `Multiple` draws its
count, then a chance per child; a `Choice` its rolls, then a weighted pick
per roll; a `Droplist` follows another list once), then each item draws its
quantity, and the stacks with more than nothing are thrown as any drop of
several stacks is (one straight up at 3.25, several spread on a circle of
speed 3 from a random angle) from one block above where the creature lay.
The item entities appear in the next tick's updates.

### Respawn

From the death screen's button (the page is first changed to disable the
button) or `/player respawn`: the player is moved to its respawn point
(its home or the world's spawn), then death ends: the page closes (a
`SetPage` for no page), the voice settings are sent again, every stat is
reset (each to its maximum or its initial value, sent as resets), effects
are cleared, chains end, the 3 s spawn protection starts again, and a
player who still carries a broken item is told
`server.general.repair.itemBrokenOnRespawn` in red.

## In Aerie

- `damage.rs`: causes, the death rules and the camera shakes from the
  stats table (`C`, `L` and `K` lines written by aerie-assets), the death
  line, the fall rule and a player's fall tracker, the death screen page,
  the item loss helpers.
- `world/hurt.rs`: `/damage`, `/kill`, `/player respawn`, the death
  screen's button, a hit on a player or a creature, a player's death and
  respawn, the tick's damage step (falls, spawn protection, time since the
  last hit, corpses) and the hit of a damage entity step of a player's
  interaction chain.
- Items that drop on death or keep their durability come from `DEATH`
  lines of the item lifetime table.
- **The hook for creature behaviour**: every hit a creature takes is kept
  in `Npc::last_damage` (`damage::Hurt`: the attacker's network id when an
  entity hit it, the cause, the health it took, the world tick). A dead
  creature (`Npc::corpse` set) no longer thinks.
- Hits from interaction chains: a damage entity step of a player's chain
  (the client's fork for the entity it hit) or a creature's deals its
  calculator's base damage per cause (times the run time for a per-second
  calculator, give or take its random part) to the chain's target entity.
- `world/hit.rs`: what a melee hit does besides the health (above, "Hit
  effects"): particles, sounds, the hit indicator, reticle events, combat
  text, armor and weapon wear, the knockback (`Inner::pushes`, sent at the
  tick's damage stage), effects put on, tested on and cleared from another
  entity (a creature's effects tick and go out with its stats), the
  resistances. `damage::HitEffects` reads a step's `DamageEffects`,
  `damage::Knockback` works out the velocity. Tables: the effects table
  carries `KnockbackMultiplier`, `DamageResistance` and `OutgoingDamage`;
  the gathering table `A` lines (armor wear and knockback resistances and
  enhancements) and `X weapon`; the stats table `E` lines (camera effects'
  shakes) and `T` lines (the reticle events' tag indexes).

## Not done yet

- A guard broken by stamina running out (the stamina stat's minimum
  value effects, `Stamina_Broken`, are not run by the server), a guard's
  `BlockedInteractions` (creatures' guards); angled and targeted damage
  (their own calculators, effects and branches), elemental conversion and damage
  attributes; the forks of the blocks a player's swing sweeps.
- `UseFixedKnockback` roles' knockback; armor of creatures wears,
  invisibly, on the official server, not here.
- The void, drowning, suffocation; creatures' falls.
- A creature's death interaction; the items it picked up (dropped on
  death with `PickupDropOnDeath`); the role's rule on who may hurt it; the
  combat settings that turn damage off.
- Chains and effects ended by death are not cancelled on the client;
  death markers on the map; hardcore lives and game mode types on death;
  homes as respawn points.
- The death screen's page key is Aerie's own.
- Creatures' stats are sent only when they change, to those who see them.

## Checked against the official server

Creature knockback: an iron sword hit on a walking Pig on a flat world
(the probe's `approach` and `attack` steps): the pig's move per tick after
the hit (0.07028, 0.06848, 0.03826, 0.01136, 0.00158, then walking again)
and its 0.01406 rise match the official server to the tick, within the
official tick-length jitter (about 1e-6). The killing blow's push on a
dead body is not compared.

The probe script `tools/diff/damage.txt` (a hit by command, a fall, a
killing blow by command, a respawn) and `tools/diff/damage.py`, which lists
the messages, animations, camera shakes, kill feed, death screen, page
closes, voice settings, teleports and the probe's own stat updates of a
run, in order.

Runs on both servers (`damage.txt` at x 5300.5, z 254.5, one probe at a
time), `damage.py` outputs identical:

- `/damage --amount=7.4`: the hurt animation, the reply, health −7.
- The fall (10 blocks at 25 blocks a second, then a landing): the hurt
  animation, the `Damage_Fall` camera shake at 0.15, health −15.
- `/kill`: the death animation, the kill feed, the death screen (commands
  and binding), the voice settings, the reply, health set to 0; a
  `/damage` while dead only replies.
- `/player respawn`: the reply, the teleport, the page closed, the voice
  settings, health reset.
- A death carrying 9 bread and a hatchet: 4 bread dropped and listed on
  the death screen, 5 kept, the hatchet worn from 200 to 180; the same
  inventory after the respawn.

Left: the page key (Aerie's own) and where the respawn teleport goes and
faces (each world's spawn).

Hit effects: a black wolf (`/npc spawn Wolf_Black` where the probe stands,
then the probe 1.5 blocks further +z) biting the probe, in adventure mode,
bare and wearing an iron chest piece, two to three bites, on both servers.
Per bite, same packets in the same order within the tick: the impact
particles at the hit location (turned towards the wolf), the impact sound
there, the hurt animation, the `DamageInfo` (the wolf's position, the
amount, `Physical`), the on-hit chain's steps, the `ChangeVelocity` (add,
no configuration, `(0, 0, −25)` with the wolf straight −z), then one
entity update with the health change and `Red_Flash` (0.2 s), which
leaves six ticks later. Armored: the amount reduced by the armor's 9 %,
the chest piece worn from 100 to 99.5 and sent at the start of the next
tick with the armor stat modifier put again, the equipment the tick after.
Differing only where the creatures differ: the hit locations come from the
selector sweep, and the official wolf moves between bites.

Player hits (the probe's `attack` step, docs/probe.md): a frozen pig
(`/npc spawn Pig --frozen`, the probe 1.5 blocks +z of it), one bare-handed
attack then `Weapon_Sword_Iron` attacks until it dies, a second probe
watching from 4 blocks away, on both servers. Same for the attacker, per
hit and in the same ticks: the pig's hurt animation, the reticle event
(hit, then kill on the fifth hit), the attacker's chain states, one entity
update with the damage number (`1` bare-handed, `10` with the sword, no
colour, the angle from where the hit landed), the pig's health change and
(sword) `Red_Flash`, the attacker's +1 signature energy (sword); the sword
worn 0.13 a hit (250 → 249.48), sent at the start of the next tick; on the
kill the death animation after the chain states and the flash taken away
in the same update. The watcher gets the impact particles (`Impact_Unarmed`;
`Impact_Sword_Basic_New` at scale 0.7) and sounds at the hit location,
turned towards the attacker, the hurt and death animations, the steps'
plays. Left: the reticle events' tag indexes (each server numbers tags its
own way, its item reticles alike), the pig's random model scale, and when
the watcher hears of the attacker's steps (the client's packets reach the
two servers at different ticks).

Blocking: a `Wolf_Black` biting the probe (the probe 1.5 blocks from where
it spawned, facing it), the probe holding its guard 8 s (`block 8`) with
`Weapon_Sword_Iron`, then with `Weapon_Shield_Copper` held in the hotbar,
then not guarding, on both servers. Same per bite: unguarded, the impact
particles and sound, the hurt animation, the hit indicator, a 25 knockback,
the health change and red flash; guarded, the `Shield_Block` particles and
the guard's hit sound (the sword's, the shield's own), no hurt animation, a
hit indicator of 0, a knockback of a quarter (6.25), stamina −(first amount
/ 10) with the sword, / 12 with the shield, no red flash, the bite's chain
ending at its blocked branch (its plays alike); the guard's start (stamina
−0.5), no stamina regeneration while guarding, its end (the regeneration
delay's `Min` −0.5, then the same regeneration ticks); on the killing bite
the red flash listed and taken away in the same update. Left: which bites
fall inside the guard (the wolf's timing), the random amounts.

Not compared: creatures hit by creatures; knockback types other than
`Directional`, camera effects named by a step, player sounds, model
particles; a player hitting a player (players may not fight).
Creature drops: the same frozen-pig setup, killed with the sword three
times, a frozen `Wolf_Black` once (12 swings), on both servers. Same on
both: the corpse goes 59 ticks after the killing blow (the wolf: 44), its
`Effect_Death` particles where it lay, and in the next tick the drops:
`Food_Pork_Raw` (1 or 2) and `Ingredient_Hide_Light` (1) for a pig,
`Food_Wildmeat_Raw` (1) and `Ingredient_Hide_Medium` (1, of 1 to 2) for the
wolf, first seen one block above the corpse after one tick of flight
(y +1.0726), 0.1 apart from it on opposite sides of a random direction;
the probe standing there picks them up the same way. Left: the random
amounts and directions, and the first height off by 1.2e-7 (the item
flight, spec 11).

The test at y 120 first went through blocks on the official world, where
breathing (not done in Aerie) took oxygen: the script falls from y 200.
