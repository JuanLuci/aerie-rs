# 43 · Terrain by view radius

How the official server decides which terrain a player gets, in what order,
how fast, and what it tells the client to forget. Learned from the
reference, then checked with the probe on build 0.7.7: a walk of 16 steps
east and back at radius 4, radius changes (4 → 1 → 0 → 3, 7 → 4, 4 → 2 →
6) and a climb from y 100 to y 400 (`tools/diff/terrain.py`).

The section is the unit, not the column: a column (32 × 32 × 320) is ten
sections of 32 × 32 × 32, and a client gets each section on its own.

## The radius

- The client asks for a view radius in blocks (`ViewRadius`, during setup
  and any time later). The server turns it into sections, rounding up
  (`ceil(blocks / 32)`); until a client asks, it uses 6.
- What applies is that number between 0 and the server's `MaxViewRadius`
  (spec 25; 32 by default, itself kept between 1 and 32). A client asking
  for 1000 blocks on a server with a limit of 3 gets radius 3. When the
  player enters the world the server tells it the limit in blocks
  (`ViewRadius` = `MaxViewRadius × 32`, spec 05).
- Radius 0 is allowed: the player gets only the section it stands in.

## Which sections

- The centre is the section the player stands in: its block position
  divided by 32, rounded down, on all three axes (y included).
- A section is in view when its squared distance from the centre, in
  sections (`dx² + dy² + dz²`), is at most the radius squared: a ball, not a
  square. Sections outside the world (y below 0 or above 9) are skipped.
  At y 100 (section 3) with radius 4, sections 0 to 7 of the player's
  column and fewer further out are sent; sections 8 and 9 are not. A
  player above the world (y 400, section 12) with radius 3 has a single
  section, (x, 9, z) right below it.
- A column is in view while its squared distance in columns (`dx² + dz²`)
  is at most the radius squared: a circle.

## Order

- The offsets in the ball are walked nearest first. Offsets at the same
  distance go by y, then x, then z, each from the lowest. Around the centre:
  itself, then (0, −1, 0), (−1, 0, 0), (0, 0, −1), (0, 0, 1), (1, 0, 0),
  (0, 1, 0), then distance 2, and so on.
- The first time the walk meets a column, the server starts loading it
  (generating it if need be) in the background. Its sections wait.
- When the column is loaded, its `SetColumn` goes out (spec 08). Columns
  that finish together go in the order they finish, which is not always
  the order they were asked for: on the official server the player's own
  column sometimes comes after its neighbours'.
- The column's sections follow from the next tick on, walk order, each as
  `SetChunk`, `SetChunkEnvironments`, `SetFluids` (then, for a section with
  damaged blocks, its `UpdateBlockDamages`). No section ever comes before
  its column's `SetColumn`.
- Each tick the walk starts again from the last distance up to which
  everything was sent, skipping what was sent, so nearer sections that
  became ready late are sent before farther ones.

## Rate

The tracker runs every world tick (30 a second).

- A time budget fills with the tick's length. The sections allowed this
  tick are the budget times the connection's rate, at most 40. Each
  section sent takes one rate-th of a second out of the budget.
- The rate is set when the player connects, by its address: 2560 a second
  on the same machine (loopback), 1280 on the local network (private,
  link-local and multicast addresses), 360 anywhere else. With 40 a tick
  at most, a local or LAN client gets at most 1200 a second; a remote one
  12 a tick.
- Marking a section of a column still loading costs one from the tick's
  allowance the first time (not the time budget). Sections whose loads
  are still under way also count against the next tick's allowance.
- When everything in view is sent, the budget is emptied: a player that
  stood still does not get a burst when it moves.
- Nothing is sent while the client's chunk stream is full, and nothing at
  all before the player is in the world (the client said it is ready for
  chunks).
- Seen on the probe (loopback): about 600 sections a second on average on
  ground already made, with 100 ms windows of up to 120 (40 a tick); new
  ground goes as fast as the world generator makes it.

## When there is work

- The server remembers up to which squared distance everything was sent.
  When the player moves to another section, that distance shrinks by the
  number of sections moved (rounded up, all three axes): a step east makes
  the outer shell incomplete, and the walk continues from there.
- When the radius shrinks below it, the work runs at once; when it grows,
  the new shell is sent.
- Otherwise (everything sent, the player in the same section), a tick does
  nothing: unloads happen only on a move to another section or a change of
  radius.

## Unloads

- On such a tick, before anything is sent: every section the client has
  that is now outside the ball is dropped, and every column outside the
  circle that has no section left is dropped. A column inside the circle
  stays even with no section (the climb to y 400 at radius 3 keeps 29
  columns for one section).
- What was dropped goes in `UnloadChunks` (182, Chunks stream): first the
  sections, as one flat list `x, y, z, x, y, z, …` (at most 4096 sections a
  packet), then, in other packets, the columns as `x, z, x, z, …` (at most
  4096 a packet). A packet carries either list, never both. A column
  dropped in the same tick as its sections is in both. Nothing is sent
  when nothing was dropped.
- The single forms (`UnloadChunk` 135, `UnloadSection` 137) are not used.
- A column still loading when it leaves view is forgotten without a packet;
  its `SetColumn` is not sent when it finishes.
- Seen: each step east at radius 4 (y 100) unloads 48 sections and 9
  columns and sends 9 columns and 48 sections; radius 7 → 4 at the spawn
  unloads 946 sections and 100 columns.

## Absent sections

`SetAbsentChunks` (181) tells the client that sections of a column do not
exist, in packets of at most 128 y values. Only a world that can store
sections apart from columns has missing sections; the official world (and
Aerie's) always has all ten, and the probe never saw it.

## Hot radius

Sections within 8 sections of the player (or its radius, if smaller) are
"hot": the server ticks them (block updates, fluids). Farther sections are
sent but not ticked. For terrain this changes no packet; the creatures of
sections that stay out of it are taken out of the world (spec 47). A column stays loaded on the
server while some player has it within its radius (at least 2).

## In Aerie

`streaming.rs` holds the rules; the play loop (`join.rs`) ticks a tracker
for each player 30 times a second and writes what it returns.

- The same radius, clamp, ball, walk order, rate (by the client's address),
  budget, unload rules and batching as above. Sections are sent one by one
  as `SetChunk`, `SetChunkEnvironments`, `SetFluids` and the damage of the
  section; a generated section nobody changed or lit is sent as the bytes
  the generator's cache keeps, without decoding them.
- Columns of the game's generator are made on its threads. The tracker asks
  for a column the first time the walk meets it and only looks, each tick,
  whether it is made: the stream never waits for one. A column dropped
  from memory before its sections went is asked for again.
- A player waits on 64 columns at most (Aerie's own bound): beyond it, the
  walk goes on without asking for more, so a large radius does not queue
  thousands of columns in the generator, more than its cache keeps.
- Sections are made and written in the tick, so there are no loads still
  under way to count against the next tick: Aerie sends up to 40 every tick
  where the official server averages fewer (see `docs/differences.md`).
- Streaming starts as soon as the client is ready for chunks, from where
  the player starts, before the spawn teleport.
- The spawn area (the columns within 7 of the spawn's) is still made at
  start-up so the first joins find it made.

### Memory

- Per player: one entry per column it has or waits on (the column, three
  16-bit masks and a flag; about 20 bytes with the map's overhead) and the
  list of columns waited on (at most 64). Radius 7 is about 160 columns,
  3 kB; radius 32 about 3300, 70 kB. The world keeps the set of columns
  each client has (8 bytes a column); both shrink on unload.
- One table of offsets for the whole server, built for `MaxViewRadius`
  (4 bytes an offset: about 550 kB at 32, 7 kB at 7).
- When a column is unloaded and no player has it any more, its sections and
  extras leave the terrain cache at once (not only when the cache is full,
  `--terrain-cache`), except the spawn area. The generator reads it back
  from the world's files when someone comes back.
- The players' changes in such a column are written to the chunk store
  and leave memory too (spec 49); they are read back before the column's
  `SetColumn` when someone comes back.

## Comparing

`tools/diff/terrain.py CAPTURE` checks the order rules above and lists the
unloads; `--rate MS` gives columns, sections and unloads per time slice;
`--events --origin X,Y,Z` lists sections as offsets from a block's section,
for diffing two servers walking the same path. The probe's `view BLOCKS`
step and `--view BLOCKS` option set the radius, and `index.tsv` carries
each packet's arrival time (`docs/probe.md`).
