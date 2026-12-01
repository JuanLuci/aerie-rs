# 05 · Setup contents and joining the world

Observed on server build 0.7.7 with Aerie's probe (`aerie-server probe`), a
minimal client that goes through setup and joins.

## What setup sends

After `RequestAssets`, the server sends 52 registry packets (ids 40–94) and
`UpdateTranslations` (64), then `WorldLoadProgress` and `WorldLoadFinished`.
In one capture they add up to about 18 MB; the largest are block types
(5.9 MB), items (2.7 MB), particle spawners, interactions, item player
animations, translations, root interactions and sound events.
`UpdateInteractions` (66) is sent twice.

`WorldSettings` (20) lists every common asset the world needs (path and
SHA-256), about 3.5 MB. The client requests only the ones it lacks.

**Checked:** the release client given exactly these registries finishes
loading, sends `ViewRadius` and `SetupFinalize`, and waits for the world. So
the registries are all that setup needs.

## Joining

The order and timing below are what the official server does from the
moment the client's `SetupFinalize` arrives (observed with the probe, and
read in the server's join code).

```
client                                  server
  ViewRadius (32), SetupFinalize (33) ─▶
          ◀── CommandTreeSync, ServerTags, AddToServerPlayerList, VoiceConfig,
              UpdateClientRuleVolumes
          ◀── JoinWorld (104)                       (about 10 ms after setup)
          ◀── server opens two unidirectional streams: Chunks, then WorldMap
  ClientReady (105) ready for chunks ──▶            (the client's own pace)
          ◀── ViewRadius (Chunks stream), then on the game stream the world
              settings and the player (below), chunks on the Chunks stream,
              map on the WorldMap stream
  ClientReady (105) ready for gameplay ▶            (the client's own pace)
          ◀── ClientTeleport (spawn), list update (spec 27)
```

- **Before `JoinWorld`** the game stream carries: the command tree, the
  client tags, the first player-list packet (spec 27), the voice settings
  (voice on, Opus, 48 kHz, one channel, hearing distance 32, reference
  distance 4, 60 packets a second) and an empty list of client rule
  volumes. Two threads write the tags and the list, so on some joins the
  list comes first.
- **`JoinWorld`** follows at once: nothing waits for the world to be loaded.
  On the first join it asks the client neither to clear the world nor to
  fade, and gives the section range 0 to 9 (a world of ten sections).
- **After `ClientReady` for chunks**, and not before (up to 30 s), the server
  sends, in this order: `ViewRadius` (on the Chunks stream), `SetEntitySeed`,
  `SetClientId`, time dilation, features, sun settings, post-processing
  settings, gameplay configuration, update rate; then, as the player enters
  the world: movement states, its own entity, game mode, the builder tools'
  sound set, the inventory, the three active slots, the block placement
  override (off), the spawn particles, the memories feature (locked) and
  count (0), movement settings (the game mode's: fly disabled in adventure,
  as `/gamemode` sends them, spec 30), visible HUD components, known recipes, time
  settings and the time; then the join message (to everyone), `ClearWorldMap`
  (WorldMap stream), `ArgCacheInvalidation` for the player argument type (also
  to every other player), the world map settings twice, and a network tick.
  The tick after brings the tools section of the inventory once more (spec
  14), then the player's own entity again, and the pings (spec 27). Chunks
  follow on their own stream.
- **The spawn teleport** is not part of that: the server sends the first
  `ClientTeleport` only when the client says it is ready for gameplay (the
  probe sends it 1.5 s after `JoinWorld`), in the same tick the second
  player-list packets go out. A gameplay-ready that arrives earlier is
  remembered until the player is in the world. The movement a client sends
  before that is ignored.
- **Facing at the start.** A player with saved facing (spec 35) keeps it. A
  player without one faces the way the world's spawn point does: the yaw the
  generator gives the spawn point (spec 40), with pitch and roll 0, for both
  the body and the look, in the player's entity and in the spawn teleport
  (3π/2 for the default world, as on the official server).
- Between `WorldLoadFinished` and `JoinWorld` the official server needs
  about 10 to 30 ms (the command tree is the largest part); from `JoinWorld`
  to the player packets, about 10 to 25 ms with the probe, which answers
  `JoinWorld` at once.

### Streams

- **Stream order.** Aerie opens Chunks first, then WorldMap. QUIC numbers
  streams in opening order, and Aerie's probe accepts them in that order
  whichever carries data first; that the release client tells them apart the
  same way is not checked yet.
- **The streams carry no header.** The server opens them right before
  `JoinWorld`; each packet already names its channel in the packet table.
- Without `ClientReady` the server gives up on the join and disconnects with
  "Exception when adding player to world".
- `ClientReady` is one byte of flags: bit 0 ready for chunks, bit 1 ready for
  gameplay. The client sends the chunk flag first and the gameplay flag later,
  in separate packets.

### First 20 seconds in the world (one capture)

| Stream | Packets |
| --- | --- |
| Chunks | `SetChunk` ×61 (2.9 MB), `SetFluids` ×60, `SetChunkEnvironments` ×60, `SetColumn` ×17, `SetChunkHeightmap` ×16, `ViewRadius`, `ServerSetBlock`, `ServerSetBlocks` |
| WorldMap | `ClearWorldMap`, `UpdateWorldMap` ×3 |
| Game | `SetClientId`, `SetGameMode`, `SetMovementStates`, `UpdateMovementSettings`, `UpdatePlayerInventory` ×2, `SetActiveSlot` ×3, `EntityUpdates` ×5, `SetEntitySeed` ×4, time, weather, sun, post-processing, update rate, time dilation, features, known recipes, memories, HUD, builder tools, `ServerMessage`, `SpawnParticleSystem`, `NetworkTick`, `Ping` |

The server pings once a second (spec 27); the probe answers with a `Pong` (4) copying
the ping's id and time.

## Client features and tags

Four built-in movement abilities (crouch slide, mantling, safety roll and
sprint force) have no settings of their own to send. Each one only switches
on a client feature when the server starts. Three of them (crouch slide,
mantling, safety roll) also register the client tag `Allows=Movement`;
sprint force registers no tag. Registering the same tag again changes
nothing.

- **Features.** The world keeps one on/off flag per client feature, all on
  from the start: the five features are split velocity, mantling, sprint
  force, crouch slide and safety roll, numbered 0 to 4. Every join gets
  `UpdateFeatures` (31) listing all five as on, in number order. It comes
  right after `SetTimeDilation` and before `UpdateSunSettings`, after
  `SetClientId`.
- **Tags.** Before `JoinWorld`, after the player list and `VoiceConfig` and
  before `UpdateClientRuleVolumes`, the server sends `ServerTags` (34) with
  every client tag it knows. There is exactly one, `Allows=Movement`, with
  index 0 (the first tag registered, before any asset tag).
- A feature or tag registered while players are online is sent to them at
  once (a new `UpdateFeatures`, or `ServerTags` with the full list). Nothing
  does that after start-up, so a normal join never sees it.

### In Aerie

Aerie sends `UpdateFeatures` at the same place, and `ServerTags` before
`JoinWorld`. When setup is replayed from a capture, the capture's own
packets are used instead.

The join (`join.rs`) follows the order above. The first player-list packet
is written right after the tags, `VoiceConfig` and the empty rule volumes
after it, then `JoinWorld`, all within a few milliseconds of
`WorldLoadFinished`. Nothing else is made before the client answers: the
player's packets (about a hundredth of a second of work) are built while
waiting for `ClientReady`, and sent as soon as it says it is ready for
chunks, in the official order. The join message is sent there (it used to
be sent when the connection was accepted). Terrain is made and sent last,
column by column, nearest first, while the connection keeps answering the
client: making the 225 columns takes about 1.2 s of work (a `fast` build; it
was the 800 ms Aerie used to spend before `JoinWorld`), so the first chunks
arrive after the in-world packets and the last about a second and a half
later. The official server's chunks also stream over time.

The generated sections are kept for the server's lifetime, keyed by the
seed and the section's position, in a compact form (one id for a uniform
section, else its few distinct ids and one byte per block; with the game's
generator, the section's `SetChunk.data`). A generated column that no player
changed or lit is sent from those bytes and the column's heightmap, worked
out once when the column is made or read back, without decoding a section;
a column with changes is decoded, changed and encoded again (its unchanged
sections still sent as kept). The packets are not kept as well: that held
the same terrain twice. The area around the spawn is made in the background
when the server starts; sending its 225 columns then takes about 50 ms.

The terrain comes from the game's world generator (spec 40) when the
server starts with `Assets.zip` (not `--flat`, not `--stand-in-terrain`):
the same world as the official server's for the seed (`--seed`, its low 32
bits). The generator runs on threads of its own (`--worldgen-threads`; by default
one fewer than the machine's cores, at least one) that share one copy of
it (about 150 MB): each thread keeps only the columns it is working out.
They make whole columns (32 × 32 × 320) into the caches, each
column once: per section its block data (blocks, fillers, rotations), its
fluids (`SetFluids.data`: the fluid ids paletted as block arrays are, then
whether levels follow and one nibble per block, even indices low) and its
environments (`SetChunkEnvironments.environments`: mode 0 and the id for a
section with one; else mode 1 and per column, z * 32 + x, the number of
runs less one, each run's top row but the last, then each run's id as a
varint), and per column its tints (`SetColumn.tintmap`: the colours, then
a 10-bit index per column, low bits first). Ids are the indices of the
registries the server sends. A made column is also kept with the world
(`terrain/v2-SEED-HASH/CX.CZ.bin`, the hash of the block, fluid and
environment registries: those bytes, compressed; about 16 KB a column), so
it is made once in the world's life; the version is raised when the
generator's output changes. A join and the start-up warm-up ask for their
whole area at once and the threads share it out. At most `--terrain-cache`
columns (512 by default) stay in memory, sections and extras together; the
least recently used go first and are read back from the world's files when
wanted again. The generator itself keeps at most about 2 million prefab cells and
2048 grown caves, the least recently used going first (read or grown again,
the same). Prefab files are read straight into the few fields used, not
into a JSON tree, so a large one no longer takes several times its size
while it is read. A new player appears at
the world's first spawn point (on the spawn room of the spawn zone). The world reads a
generated cell's rotation and filler from the generator (a door or any
block bigger than a cell in a prefab is whole), keeping the last 16 sections
it decoded per thread.

Compared with the official server's own world for seed 1796049298795 (a
join of each, the same spawn point to the bit): of the 1202 sections and
149 columns both sent, environments, heightmaps and tints are all equal;
blocks differ in 36 cells, each a block spawner the official server
resolves into its block (a chest) when the chunk comes in, which Aerie
does not do yet; fluids differ only where the official world's water and
lava had already flowed (levels 2 to 7 next to their sources), as Aerie
does not run fluids yet. On a fresh server the 225 columns of a join are
out in about 4.6 s with three threads on 4 cores (the client is ready for
gameplay after about 2 s); after a restart they are read back in about
10 ms.

The spawn teleport waits for the gameplay flag of `ClientReady`; the list
update of spec 27 comes with it, and right after it `BuilderToolsEnabledTools`
(an empty list), for every player.

**The builder tools' sound set** is sent to every joining player, adventure
ones included, right after the game mode packet: the index of the gameplay
configuration's creative play sound set in the sound set registry (0 when it
names none; 1 with the default configuration). `aerie-assets` builds the
packet per gameplay configuration (`creative_sound_set` in the server
tables), so a world switched to another configuration sends that one.

**A creative player's entity.** Whatever the way it came to be creative (the
saved mode, or the world's default), the invulnerable marker is part of its
entity: first in its own first update, and between the name plate and the
hitbox collision in the second update and in what other players are shown.
A player that has been here before (its saved data exists) also has its name
plate first in its own first update, before the model (after the marker), in
every game mode. Before its second update the player's stats are ticked
once, as its effects are: a creative player's health regeneration fires on
that tick, so a creative player that left below full health shows its full
health in the second update.

The official server sends no game mode swap chain when a player joins, in
any mode: the interactions on enter run only when the mode changes later
(spec 30).

### Not done yet

- `CommandTreeSync` (the command tree, about 250 KB) and the spawn
  particles (from the gameplay configuration's spawn settings) are not sent.
- `BuilderToolsEnabledTools` is always sent empty. The official server fills
  it with the builder tool items the player's permissions allow in survival;
  the assets have none that qualify, so the list is empty here too, but a
  permission change later does not resend it.
- The world map settings, post-processing settings, voice settings and
  memories are Aerie's constants (the default values), not read from a
  world configuration.
- `ArgCacheInvalidation` is also sent by the official server when a player
  leaves; Aerie does not.
- The official server makes a client that never sent `ClientReady` ready
  after 10 s (spec 27); Aerie waits 30 s for the chunk flag and then sends the
  world, and never makes the client ready.
- A player that joins sees the other players' entities after its own;
  the official server sends them in one update in tracker order.
- The change to `JoinWorld` (no clear, no fade, sections 0 to 9) is the
  official server's, and has not been tried with the release client.

### Checked against the official server

Two probes (`Prober2`, then `Prober2b` 4 s later, each waiting 10 s in the
world, ready for chunks at once and for gameplay 1.5 s after `JoinWorld`) on
both servers; the game stream from `WorldLoadFinished` to the first
`ClientTeleport` compared packet by packet (pings, network ticks and the
official world's animals and periodic time packets left out).

- Same order: tags, list, `JoinWorld`, then every packet listed above with
  the same ids in the same places, from `SetEntitySeed` to the second
  `UpdatePlayerInventory` and the entity update, then `ClientTeleport` and
  the second list packets. The second player's list packets and join message
  (`tools/diff/playerlist.py`) are in the same ticks as the official ones.
- Timing: `WorldLoadFinished` to `JoinWorld` 1 ms (official 8 to 32 ms),
  `JoinWorld` to the player packets 1 to 4 ms (official 10 to 25 ms), first
  `ClientTeleport` 1.50 s after `JoinWorld` (official 1.52 s). Before, Aerie
  needed 0.8 to 1.1 s before `JoinWorld`.
- Different: `CommandTreeSync` and the spawn particles are missing (above);
  `JoinWorld` carries Aerie's world id.

Creative joins (issue 95): the same script on both servers, one visit in
adventure (new player), one with `/gamemode creative` and a second visit of
the same player (saved mode), and a hand-written save in creative with
health 40 (written as an official save and as an Aerie one), each visit
listening 4 s. From `SetGameMode` to the first entity updates: the same
packets in the same order (`BuilderToolsSetSoundSet` after the mode,
`BuilderToolsEnabledTools` after the teleport and the list), the same
components in the player's first and second entity updates (marker, name
plate, order), health 40 in the first update and 100 in the second in creative, and in
adventure (hand-written save, health 40 and stamina 4) 40 and 40 with
stamina 4.0 then 4.3, the same on both. A second probe watching the player's join sees
the same entity (marker after the name plate). A world whose default mode
is creative could only be run on Aerie (the official server is shared and
not restarted): the same packets as the saved-mode join, except that the
first update has no name plate (a new player).

`ServerTags` and `UpdateFeatures` are byte-identical on both servers.
Live registration of features after start-up is not done and not compared.
