# Client 01 · Block selection outline

What the official client draws around the block the player is looking
at. Written from studying the official client; no code. Field names in
backticks are asset or protocol fields (the data our server already
sends), not names from the client.

## When it is drawn

Every frame, after the targeting step (spec client-05) has picked a
target. The outline is drawn only when all of these hold:

- the current target is a block (not an entity, not nothing);
- the game is in its normal in-world view (no full-screen menu taking
  over the scene);
- one of:
  - the player is in Creative;
  - the held item's interaction configuration has `DisplayOutlines`
    true (the server's default is true; the default for weapons is
    false);
  - the held item is itself a placeable block.

So in Adventure, a sword shows no outline, a pickaxe or a block does.
With an empty hand there is no held item and no configuration: we read
this as "no outline", but could not confirm it in a running client.

## Shape

One box, never a union of boxes.

1. Take the block that owns the targeted cell. For a multi-cell block
   (a door, a bed, a large chest) the targeted cell may be a filler
   cell; the owner is the cell minus the filler offset (spec 23 and the
   chunk specs: three signed 5-bit offsets, x in bits 0–4, z in 5–9,
   y in 10–14). All drawing happens at the owner's cell.
2. Take the block type's hitbox (`HitboxType`, the collision one, not
   `InteractionHitboxType`) in the block's rotation. Rotation is applied to
   each box of the hitbox in quarter turns about the cell centre
   (0.5, 0.5, 0.5).
3. The outline box is the axis-aligned bounds of all the rotated boxes:
   the minimum of their minimums and the maximum of their maximums.
   For a stair this is the full cube; for a slab it is the slab; for a
   door it spans both cells.
4. The box is placed at the owner cell's integer corner.

The model's visual bounds are never used. If the block is currently
playing its short hit wobble (spec client-02) or another block
animation, the box is moved with the same animated transform as the
block.

## Geometry

The outline is not drawn as GL lines. It is a fixed mesh of thin flat
strips on the surface of a unit cube, scaled to the box:

- each of the 6 faces carries 4 strips, one along each edge of the
  face, lying in the face's plane (24 strips, 48 triangles, 32
  vertices);
- a strip is 1 % of the box size wide, measured inward from the edge
  (0.01 of a unit cube before scaling);
- the strips are scaled with the box, so a full block gets strips
  0.01 blocks wide and a half slab gets strips 0.005 blocks wide in its
  short direction. The width is not constant on screen.

To avoid flickering against the block faces, the whole box is shifted
by 0.005 blocks towards the camera on each axis on which the camera is
outside the owner cell's slab: on x, −0.005 if the camera's x is below
the cell's x, +0.005 if it is above x + 1, unchanged if it lies between
(same for y and z). The test uses the cell (one block), not the hitbox
size.

## Look

- Colour: pure black (0, 0, 0). If the held item's interaction
  configuration has `DebugOutlines` true, pure blue (0, 0, 1) instead.
- Opacity: 0.12. It is a faint dark line, not a white or bright one.
- Untextured (a white texture is bound; texture coordinates are all
  zero) and unlit; no fog.
- Blended with standard alpha blending (source alpha, one minus source
  alpha), in the pass that draws transparent overlays, with colour
  writes on for RGB only (destination alpha untouched).
- Depth tested, depth function "less or equal", depth writes off.
  Strips behind other blocks are hidden; the 0.005 shift is what keeps
  the visible faces from z-fighting. The outline cannot be seen through
  blocks.

## How to check

Automated tests our client can run:

1. **Box = bounds of rotated hitbox.** For every block type and every
   rotation index, the outline box equals the axis-aligned bounds of
   the block's `HitboxType` boxes after rotation; for a full cube it is
   (0,0,0)–(1,1,1); for a block with two boxes it is their bounding box,
   not two outlines.
2. **Multi-cell.** Aim at the upper cell of a two-cell door: the outline
   is drawn at the door's base cell and its box covers both cells
   (height 2 for a 1×2 door hitbox).
3. **Mesh.** The outline mesh of a unit box has 48 triangles; every
   vertex lies on the cube surface; every strip is 0.01 wide; no
   triangle crosses the cube's interior.
4. **Scaling.** For a box of size (1, 0.5, 1) the strips on the side
   faces are 0.005 high where they run horizontally.
5. **Camera nudge.** Camera at (10.5, 70, −3) looking at cell
   (10, 64, 0): the box is shifted by (0, +0.005, −0.005). Camera inside
   the cell's x and z slabs: shift only on y.
6. **Colour and opacity.** The draw call uses colour (0,0,0) and
   opacity 0.12; with `DebugOutlines` set on the held item it uses
   (0,0,1).
7. **State.** The outline draw has depth test on with less-or-equal,
   depth writes off, blending on. Render test: a block outlined from
   behind another block shows no outline pixels through the front
   block.
8. **Visibility rules.** Adventure + sword (`DisplayOutlines` false):
   no outline; Adventure + pickaxe: outline; Creative + sword: outline;
   target is an entity: no block outline.
