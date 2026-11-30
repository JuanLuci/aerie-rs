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
   regeneration waits for "no damage taken"). With an entity as source:
   the world sound and particles of the hit, at the hit location; the
   attacker's held tool loses 1 durability when the cause wears things;
   a random armor piece of the target loses 3; a target player gets a
   `DamageInfo` (where the attacker is, the amount, the cause); an
   attacking player gets the number over the target (a combat text
   component update of the target, only for that player) and a reticle
   event (`OnHit`, or `OnKill` when the hit killed).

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

A creature's role says how long its corpse stays (1.5 s by default, after
its death interaction has finished); then it is removed and its death
particles (`Effect_Death` by default) are shown where it was. Its drop list
is rolled when the corpse goes (or at once when the role says so).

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
  (the client's fork for the entity it hit) deals its calculator's base
  damage per cause (times the run time for a per-second calculator, give
  or take its random part) to the chain's target entity.

## Not done yet

- Armor and effect resistances, wielding (blocking), the attacker's
  outgoing damage effects, knockback, armor wear on hit, sequential hit
  modifiers and stats on hit, the broken weapon penalty.
- Sounds, particles, the combat text, `DamageInfo` and reticle events of
  entity hits; creatures hitting players (no creature attacks yet).
- The void, drowning, suffocation; creatures' falls.
- A creature's own corpse time and death particles (the defaults are
  used), its death interaction, its drop list; the role's rule on who may
  hurt it; the combat settings that turn damage off.
- Chains and effects ended by death are not cancelled on the client;
  death markers on the map; hardcore lives and game mode types on death;
  homes as respawn points.
- The death screen's page key is Aerie's own.
- Creatures' stats are sent only when they change, to those who see them.

## Checked against the official server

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
faces (each world's spawn). Not compared: hits on creatures and melee (the
probe has no step that hits an entity and there is no recording of one).
The test at y 120 first went through blocks on the official world, where
breathing (not done in Aerie) took oxygen: the script falls from y 200.
