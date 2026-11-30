# 38 · Light

What the official server (build 0.7.7) sends as light in chunk packets,
how it works it out and when. Written from reading it and from captures
of a scene built on both servers; no code.

## What is sent

`SetChunk` has two light fields. Only `localLight` is ever filled:
`globalLight` is switched off in the official server (a debug command
turns each on), so it is always null.

`localLight` is a byte array:

- one zero byte: the section has no light data (never lit, or lit and
  dark everywhere);
- a one, then a tree of light values (below);
- null (field absent): the section's light is out of date at the moment
  the packet is made (a block changed and the light was not worked out
  again yet).

A cell's light is a `u16` of four 4-bit channels: red in bits 0 to 3,
green 4 to 7, blue 8 to 11 and sky 12 to 15 (each 0 to 15). Red, green
and blue are block light; sky is sunlight before the time of day is
applied.

**The tree.** A node is a mask byte followed by eight children; bit `i`
of the mask says that child `i` is itself a node (written in place),
otherwise the child is a `u16` value, little endian. The section's cells
are indexed `y << 10 | z << 5 | x` (15 bits), and a node splits its range
on three bits at a time, from the top: the root's children are the eight
ranges that share the top three bits (`y >> 2`), the next level splits
the next three bits, and so on for five levels; the last level's
children are single cells. A range whose cells all hold one value is a
leaf holding it, at the highest level it can be (an uneven range is
split further). The root is always a node, even when its eight children
are the same value. Written this way the tree is the same however the
server built it, which is how it was checked: re-encoding what the
official server sent gives the same bytes.

## When a section has light

A section is sent as one zero byte until something makes the server work
out its light. Fresh terrain, with everything the world generator puts in
it, is never lit: every section of a new world carries the zero byte.

The light is worked out for a section when a block (or its rotation or
filler) changes in it, and for the sections of the same column that the
change can reach, which are those from the lowest to the highest of:

- the section of the block;
- the section of the column's highest opaque block before the change;
- the section of the highest opaque block after it;

(upper bound exclusive: the section after the highest). When the column
had no opaque block before the change or has none after it, the range
reaches down to the lowest section of the column (section 0). Sections
outside the column's loaded range are not lit (a column has 10 sections).
The neighbouring columns are asked to redo their global light, which is
not sent, so they keep what they had.

The work is done in the background right away. A section is sent with
light when a player joins or a chunk streams in later, so what a client
sees is the light as of the last change, however many changes made it.
Clients that are already in the world are not told: light is never
pushed after a single block change (only the block change is). One path
sends a section again: 1024 or more changes of one section in one tick
are sent as a whole `SetChunk`, with whatever light the section has at
that moment.

## How a section's light is worked out

From the section's own blocks and its column's heightmap only; the
neighbouring sections are not looked at (so light stops at a section's
border; the border is a visible edge in the data).

1. Every cell at or above the column's height (y of the highest opaque
   block; opaque is any opacity but transparent) gets sky 15, including
   the top block itself. A column with no opaque block is all sky.
2. Every cell gets the colour of its block's light, if it has one (the
   registry's `light`: colour channels 0 to 15; fluids also have one).
3. All cells that now have any light spread it: a cell that is not a
   solid block and has a channel of 2 or more gives each of its six
   neighbours inside the section that channel minus one, minus one more
   when the giving cell is cutout or semitransparent, minus one more when
   the receiving cell is cutout; a channel is raised only when the new
   value is higher than the one already there. Each channel spreads on
   its own. A solid block receives light but gives none on.

An all-air section takes a shortcut that gives the same kind of result in
two dimensions: the columns above the ground are full sky on all 32
layers; the other columns get 15 minus the number of steps (sideways, in
the section) to the nearest full column, down to 1, again on all layers.

Opacity values: solid 0, semitransparent 1, cutout 2, transparent 3.

## The sun

The factor that scales the sky light by the time of day (used by creature
spawn rules and plant growth), and the direction of the sunlight:

- Sunlight factor: the sine (the 4096-entry table sine) of a full turn
  times the fraction of the day since the sun rose (the second of the day
  minus half the night part, over 86400), plus 0.2, clamped to 0 to 1.
- Sun direction: the sun's angle runs a full turn per "day part
  doubled" over the day part and a full turn per "night part doubled"
  over each half of the night part, wrapped to (-pi, pi]; its position
  is (cos, 2 sin, sin), normalised; by day (height above -0.2) the vector
  is reversed so it points from the sun; then each component moves 35 %
  of the way to straight down (0, -1, 0), so the result is slightly
  shorter than a unit vector.

## In Aerie

- `light.rs`: the light of a section (`section_light`), the wire tree
  (`encode`, `decode`), and `Lit`, the set of sections with light, filled
  from the block change path of `world.rs` with the heights before and
  after the change. `join.rs` sends the light of a lit section with its
  `SetChunk`; every other section carries the zero byte.
- `support.rs` keeps each block's opacity and light colour from the
  registry.
- `worldtime.rs`: `sunlight_factor` and `sun_direction`.
- `tools/diff/light.py` prints the light of the cells around an origin
  or one line per section, to diff two captures.
- A test (`official_light`, ignored) re-computes the light of every lit
  section of a capture from the capture's own blocks, heights and
  registry, and compares the bytes.

## Not done yet

- Fluids: Aerie has none, and a fluid's own light (lava) is part of the
  official light. In a capture of the official world, 135 of 144 lit
  sections matched byte for byte; the other 9 are all lava caves.
- Terrain from the world generator is never lit in either server, but
  the official generator does leave some sections lit (generated cave
  fluids); Aerie's generator has no such thing.
- Whether a section is "loaded" is taken as always (all 10 sections of
  every column exist).
- The light of a section when a whole-section update goes out (1024 or
  more changes) is not measured on the official server (it depends on how
  far its background work got); Aerie keeps sending the empty form there.
- Global light (what spawning rules read) is not made; it is the local
  light spread across section borders.
- Block changes by `/fill`-style commands, fluid changes and loading a
  saved world do not light sections (Aerie saves no world).
- The sun direction is not compared with the official server (nothing on
  the wire shows it); the sunlight factor neither. Both are written from
  reading.

## Checked against the official server

Scene (the same coordinates on both servers, around the corner where
sections (128, 5..6, 7..8) meet, y 190 to 200): a 3 by 3 stone roof at
y 200 across the borders at x 4128 and z 256, a torch at the corner cell
(4127, 191, 255), a stone wall and a cutout leaf next to it, a torch
under the roof; then roof blocks and the first torch removed, a torch and
a stone block added; a second probe joined after each step and its
chunks were compared (`tools/diff/light.py CAPTURE 4128,192,256 14`,
cells of the sections from y 160 up): the lit cells and values are the
same (24389 lit cells both times, no difference) and the section sizes are
the same.
