# 36 - Creatures made from NPC roles

How the official server makes a creature from an NPC role in the assets
and what players are told about it, as far as a creature that stands still
goes. In prose: the reference was read, nothing is copied from it. How a
creature behaves (its instructions, its movement, natural spawning) is not
here; see "Not done yet".

## What the official server does

**The command.** `/npc spawn ROLE` makes one creature where the player
stands. A role is an asset in the NPC role folder; the command takes the
name of a role that can be spawned (a template that only other roles refer
to cannot). Options Aerie knows: `--frozen` (the creature gets no ticks of
its own: it never moves or changes), `--scale=N` (the model's scale, kept
within the model's own range unless `--bypassScaleLimits`; without it the
scale is a random value in that range), `--position="x,y,z"` (a place; a
list in a command line is separated by commas, so it is written as one quoted
word), `--posOffset`, `--bodyRotation`, `--headRotation` (which also freezes
the creature), `--facingRotation`, `--randomRotation`. A creature is made
at the player's feet (its hit box's lowest point on the player's
height, 0.01 above) and then lifted 0.1; with `--position` the given point
is where its hit box starts, then the same 0.1. It looks the way the player
looks (body and head alike, level), or turned half a circle with
`--facingRotation`. An unknown role answers `server.commands.notfound` for
the type `NPC Role` and a "did you mean" list; the command logs "ROLE
created with id UUID at position x/y/z".

**Roles are templates.** A *variant* role names a parent (`Reference`), gives
values to the parent's parameters (`Modify`: each value a literal or an
expression over the variant's own `Parameters`), and the parent reads them
(`{"Compute": "Name"}`); a variant may name another variant. What clients
can see of a creature comes from a few attributes: `Appearance` (the model
asset), `MaxHealth`, `HotbarItems`, `OffHandItems` with `DefaultOffHandSlot`,
`Armor`, `HiddenUIComponents`, `SpawnLockTime` (1.5 seconds unless set),
`Invulnerable`, `DeathInteraction`, `DisplayNames`.

**What a creature is.** Its model is the model asset at the scale, with the
hit box, eye height and the sitting/crouching/sleeping offsets multiplied by
the scale (the hit box and the detail boxes in double precision, the rest in
single), the camera offset, particles and trails scaled the same way, and one
entry of each random attachment set added to the default attachments. Its
stats are the stat types' own values with the maximum of Health moved to the
role's `MaxHealth` by a modifier named `NPC_Max` (amount: the role's value
minus the type's maximum) and the value set to full. It uses the
`*UseNPC` root interaction (and its role's death interaction, if any). It shows
every interface component except the hidden ones.

**What players are told.** Through the entity tracker (spec 34): a creature
that comes into view is sent in full: model, active animations (six empty
slots), a "new spawn" marker (only while its spawn lock lasts), equipment
(armor by slot, right hand, left hand), interactions, interface components,
movement states, stats (the shared ones, with the modifier), effects (none)
and transform (position, body and head orientation), in that order. Right
after being made a frozen creature's movement states are all false and stay
so. A creature that holds an item gets its equipment sent once more in the
tick after it was made. A frozen creature that is full health gets no other
updates.

## In Aerie

`aerie-assets` `registries/npc_roles.rs` follows the variants and writes the
server table `npc` (`X use N`, `R role json`, `M model json`) and the unit
scale models packed in `npc_models`; `crate::npc` reads them (`Book`), makes
the scaled model, holds a creature (`Npc`) and builds its full update, and
reads the words of the command. `world/npcs.rs` holds the creatures in the
hub (`Inner::npcs`, ids from the same counter as dropped items), runs
`/npc spawn`, adds them to the entity tracker's subjects (their hit box
decides the size rule of spec 34) and sends them in full when they enter a
player's view. Their equipment is sent again one tick after they were made.

## Not done yet

- Everything a creature does: instructions, movement, physics (gravity,
  collision), animation updates, health regeneration, damage and death,
  flocks, natural spawning and spawn markers (issue 24 and others). A
  creature made without `--frozen` stands still too.
- Creatures are not saved with the world.
- The other `/npc` forms (`role`, `appearance`, `attack`, `freeze`, `thaw`,
  `clean`, …) and `/npc spawn` with `--count`, `--radius`, `--flock`,
  `--speed`, `--test`, `--randomModel`, `--spawnOnGround`; the permission
  check of the command; the interface page of `/npc spawn` without a role.
- Held items that are drawn from a drop list (`Droplist:NAME` in the hotbar)
  and random display names (`DisplayNames`, which give a creature a name
  plate): the creature is made without them.
- The order of the random attachments added to a model (the official order
  comes from a Java hash map) and the random choices themselves.
- The "did you mean" list of an unknown role is ordered by Aerie's fuzzy
  rule, not the official asset order.
- Invulnerable creatures: the marker clients get is not sent.
- Creatures are announced at the tick they are made and removed only when
  the server stops; nothing removes a creature.

## Checked against the official server

`tools/diff/npc-script.py` writes the probe script (stone block under each
creature, `/npc spawn ROLE --frozen --scale=1 --position=...`, then waiting);
`tools/diff/npc.py` lists every update a probe got about the creatures near
the origin, whole, with ids numbered, positions relative to the origin and
the time in ticks since the creature first showed up. Eight roles (Pig, Cow,
Bear_Grizzly, Duck, Bat, Skeleton_Fighter, Trork_Warrior, Kweebec_Razorleaf)
spawned one after another on each server, the probe 3 to 24 blocks away:

- Same on both: the components and their order, the model (every field,
  at scale 1 and at the scale a range clamps 1 to), the stats with the
  `NPC_Max` modifier (health 38, 25, 15, 124 ...), interactions, interface
  components, equipment, movement states, effects, transform (including the
  position 0.1 above the given point), the new-spawn marker, the tick the
  creature first shows up in relative to the command, and the second
  equipment update one tick later for the creatures that hold something.
- Differences left: the random attachment of a Kweebec's eyes (random on
  both); the Skeleton_Fighter's weapon, which the official server draws from
  a drop list (a club here), with the stat modifier and effect that the weapon
  brings.
- The model's animation sets were not complete in Aerie for models that
  inherit from a parent (they now add up down the parent chain, as in the
  official server).

The official world has creatures of its own (and my own earlier ones in
the area, frozen): the comparison lists only creatures sent with the
new-spawn marker.
