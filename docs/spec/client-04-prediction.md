# Client 04 · Client-side prediction of breaking and placing

Whether the official client changes a block before the server answers,
and what it does when the server says no. Written from studying the
official client; no code. The server side is in specs 12 (breaking),
15 (placing) and 18 (interaction chains).

## The model

Block interactions run as interaction chains on both sides (spec 18).
The client runs its own copy of the chain as soon as the player clicks,
and each client step that changes a block:

1. remembers what was there (the block id and its rotation) in the
   step's state, before touching it;
2. changes its own copy of the world at once (the chunk is re-meshed
   like any block change);
3. sends the chain to the server as usual.

When the server later reports the chain (spec 18's sync), each step
either keeps the prediction, takes the server's result, or is rolled
back. Rolling back a block step puts back the remembered block id and
rotation; if the server's sync carries the step's own block result
(position, block id, rotation), that is applied instead. Everything
uses the normal block-set path, so re-meshing, light and connected
blocks update as for a server change.

A local change is skipped (no prediction, the chain still goes to the
server) when the client's own copy of the server's build rules says the
cell is protected (rule volumes the server sent; we did not map their
format).

## Breaking

When the break step runs on a targeted block:

- **Creative:** the block is set to empty at once (one hit breaks, as on
  the server).
- **Adventure, the held item can gather the block** — empty hand, or a
  tool whose `Tool.Specs` contains an entry for the block's
  `Gathering.Breaking.GatherType` (any quality; quality is the
  server's business). Weapons and builder tools never count:
  - for a block without `Gathering.Soft`, the hit effects play at
    once: the 0.25 s hit wobble on the block (spec client-02) and the
    block's `Hit` particles at the target cell's centre;
  - the health is **not** changed locally and no crack stage is
    predicted: cracks only follow the server's damage updates;
  - the block is removed locally only when it breaks in one hit anyway:
    a block with `Gathering.Soft` (for a weapon only if the soft entry
    says weapons may break it) or a harvest step (`Gathering.Harvest`).
    Everything else stays until the server's update says it is gone.
- **Adventure, the item cannot gather it:** no local effect at all.

The client never spawns `Break` particles itself: they arrive from the
server with the block change (spec client-02). A predicted removal
therefore shows the block vanish first and the break burst when the
server's message arrives (one round trip later).

## Placing

When the place step runs:

1. the target cell and rotation are worked out (spec 15);
2. the old block id and rotation are remembered;
3. if the client's rule check allows it, the block's `Build` sound (from
   its block sound set) plays at the cell centre and the block is set
   locally at once with its rotation; a 0.25 s timer starts in the
   interaction state (we believe it spaces out repeated placements);
4. the step's state records the cell and the rotation (as yaw, pitch,
   roll) for the server.

No `Build` particles are spawned locally; they come from the server.

## On refusal

If the server refuses or changes the chain:

- a predicted break is undone: the remembered block and rotation come
  back (the hit particles already shown are not taken back);
- a predicted place is undone: the remembered block (usually empty)
  comes back;
- if the server's sync says what the block really is, that is used.

## How to check

1. **Creative break.** Click a stone block in Creative: the client's own
   world copy holds empty at that cell before any server packet arrives
   (test with a server stub that never answers).
2. **Adventure no prediction.** Adventure, pickaxe on stone: after the
   click the cell still holds stone, one `Hit` particle system was
   spawned at the cell centre, the hit timer is 0.25 s, the health is
   still 1 until a damage update arrives.
3. **Soft prediction.** Adventure, empty hand on a soft block (a plant):
   the cell is empty locally at once and no `Hit` particles are spawned
   locally.
4. **Wrong tool.** Adventure, sword on stone: nothing changes locally,
   no particles.
5. **Rollback break.** Creative break, then the stub server refuses the
   chain: the cell holds the original block with its original rotation.
6. **Place.** Place a rotated block: the cell holds the block with that
   rotation locally before the server answers; on refusal it holds the
   old block again.
7. **Server wins.** If the sync reports a different block for the step,
   the cell ends with the server's block, not the remembered one.
8. **No local break particles.** A predicted break spawns no `Break`
   system; the server's block particle message does.
