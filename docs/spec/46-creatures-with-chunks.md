# 46 · Creatures kept with their chunk

How the official server (build 0.7.7) keeps creatures (spec 37) when no
player is near them: it takes them out of the world section by section, saves
them with their column, and brings the same ones back. Written from reading
it and from probe runs on both servers; no code.

## Hot, cold, gone

Each player decides, for every section and column, one of three states:

- a **section** is *hot* when it is in the player's view (the ball of spec
  43) and its squared distance in sections from the player's section, on
  all three axes, is at most 64 (8 sections); in view but farther, it is
  *cold*; outside the view, *gone*;
- a **column** is *hot* within 8 columns (squared distance at most 64) and
  *cold* elsewhere in the player's circle, which is at least 2 columns wide
  whatever the view radius; outside it, *gone*.

A section or column takes the best state any player gives it.

The server looks twice a second. A section that is hot has its timer set to
15 looks; one that is not hot counts down, and when its timer runs out it
stops being ticked: its creatures **freeze**. A column nobody has hot or
cold also counts down 15 looks (7.5 seconds), and then it is unloaded and
saved (it waits while a save is still to be written).

## Freezing

A section that stops being ticked takes its creatures out of the world, all
at once: clients see them removed (about 7.5 seconds after the player left
the hot radius; measured 7.5 s official, 7.3 s Aerie, a sheep 300 blocks
away in a view of 12 sections). The creatures are kept whole in memory with
the section: nothing about them changes while frozen (no thinking, no
regeneration, no effect running down).

When the section is hot again they come back at once (within the tick the
player arrives), each with a **new network id** taken from the server's
counter, and without the new-spawn marker. Their health, position, model,
equipment and the rest are as they left; a damaged cow comes back damaged
and starts regenerating 15 seconds after it was last hit, as if it had never
gone.

## What is saved

A column that is unloaded writes its sections' creatures. Per creature, the
components that have a save form are kept: its role and the role it was
spawned as, position and rotation (body and head), model (asset, scale and
the random attachments it got), stats (value and modifiers), active
effects, inventory (what it holds and wears), whether it is frozen by
`/npc spawn --frozen`, its leash point and rotation (where it wanders
around), the environment and world spawn rule that placed it, the time it
was made, and its flock membership (the flock's id, whether it leads it,
and on the leader the flock's size limit and allowed roles). What its
behaviour was doing (its state, targets, timers) is not kept; a loaded
creature starts its behaviour again from the role's first state.

Each column also keeps, per environment, the creatures counted against it
by world spawning (spec 42, "Counting").

The official server writes a section's creatures only when the section was
marked for saving: a creature added to it, one removed or crossing into or
out of it, a flock change. Health lost or steps taken inside the section
since that last save are not written: a cow hit down to 83 of 103 health
and left alone came back with 103 after its column was unloaded (but with
83 when only frozen), and wandering skeletons came back a few blocks from
where they were last seen.

A dead creature is not kept.

## Coming back

A column is read again when a player needs it; its creatures go into the
world with their section when it is hot. Network ids follow the rule above:
new ones, from the counter (after a restart the counter starts again, at
101 on the official server). The flock members find each other again by the
flock's id; the first to come back leads until the leader does.

## World spawning

A creature that freezes or is unloaded stops counting for its environment
and role (the world's counts); one that comes back counts again. The
chunks' own counts do not change: they leave memory with their column and
come back with it. So the expected and counted creatures stay right: after
90 seconds in one place, leaving for 25 seconds and coming back, the
official server counted 40, then 27 (the new place), then 42; Aerie 82,
82 and 85 (it places creatures faster there). Nothing is placed twice.

A creature read back from the save gets its first despawn check 1 to 5
seconds later, like a new one; a thawed one keeps its timer.

## `/npc spawn` options

`--count=N` makes N creatures (1 by default; each with its own random
scale, attachments and rotation); with more than one, each is moved by a
random amount up to `--radius` (8 by default) on x and on z, and lifted 5
to 7 blocks (dropped) unless `--spawnOnGround` (0.1, as a single one). The
command needs the permission `hytale.command.npc.spawn`.

## In Aerie

`world/persist.rs`: once a tick, columns near players are read back and
frozen creatures of hot sections come back; twice a second, creatures of
sections that stayed cold freeze and columns nobody stayed near are
unloaded. A frozen creature is kept whole in memory (`Npc`); an unloaded
column is kept as its text, in `creatures.txt` next to `blocks.txt`:

```text
@ -250 -250                      column
count Env_Zone1_Plains 0.40104   world spawning's count, by environment
npc Sheep -7996.5 200 -7999.5    role and position (feet)
turn 1.5 0 0                     body (and head, when it differs): yaw pitch roll
model 1.0035 0,2                 scale and the attachment picks (- for none)
stats Health=81                  only what differs from a new creature
hold Weapon_Club_Scrap Empty -   right hand, left hand, armor (- for none)
effect …                         as the player data has it (spec 35)
leash -7996.5 200 -7999.5 0 1.5  leash point, pitch, yaw
frozen                           made with --frozen
spawn Env_Zone1_Plains Zone1_Plains_Day sheep    environment, rule, role
flock 27fc210b4dad63a1 1 - Sheep,Ram             key, leads, size limit, roles
```

Lines that would say what a new creature has anyway are left out; numbers
are written to a hundred-thousandth. A world-spawned creature takes about
150 bytes; the test area (127 creatures, 269 columns, most only a count)
took 47 kB before the counts were shortened.

The file is written whole (to a temporary file, then renamed) at the
periodic save when a column was unloaded since, and at shutdown with every
creature as it is. A loaded column keeps the text it was read from until it
is unloaded again, so a server stopped without warning brings back the
creatures as they were when their column was last unloaded. Aerie writes a
creature's latest state, where the official server writes the state of the
section's last save (see `docs/differences.md`).

Flocks get a lasting key (random, 64 bits) the first time a member leaves
the world; members that come back join the flock with that key, or make it
again when none of its members is in the world.

Memory: the saved text of every column ever unloaded stays in memory with
the file (about 50 bytes a column holding only a count, 150 a creature);
frozen creatures are whole creatures, as many as were in the cold sections
of loaded columns.
