# Client 10 · World rendering: targets, G-buffer and chunk draws

How the official client draws the 3D world each frame. The frame-level
order is in client-08; terrain shading, light, fog and sky are in
client-07. Written from studying the official client and its shipped
shaders; no code.

## Overview

The world is drawn with a **deferred** renderer for opaque geometry and a
forward pass for everything blended:

1. opaque terrain and entities write a G-buffer;
2. screen-space passes compute linear depth, edges, the sun shadow and
   ambient occlusion;
3. point lights are accumulated from a clustered light grid;
4. the G-buffer is lit into the scene colour;
5. particles, sky, blended terrain and transparent objects are drawn
   forward on top, transparents with order-independent transparency;
6. post-processing (client-08).

## Render targets

All sized from the window unless stated. "Half", "quarter" and so on
are the window divided by 2, 4, 8, 16, 32, rounded down.

| target | size | attachments |
|---|---|---|
| hardware depth | full, half, quarter, eighth | depth 24 + stencil 8 |
| linear depth | full and half | R16F |
| edges | full | R8 |
| **G-buffer** | full | 0: RGBA8, 1: RGB10_A2, 2: RGB10; shares the full-res depth |
| scene colour (ping, pong) | full | RGBA16F, mipmapped |
| final scene colour (ping, pong) | full | RGBA8 |
| scene colour half | half | RGBA8 |
| light buffer | full and half | RGBA8 |
| transparency | full (also half and quarter variants) | 0: RGBA16F accumulation, 1: RGBA8 |
| transparency emissive | depends on the OIT mode | RGBA8 |
| moments capture | OIT mode only | RGBA32F + R32F |
| distortion | half | RG16F |
| shadow map | from the shadow setting | depth 32F, compare mode on, clamp to border |
| deferred shadow | SSAO size | R8 |
| SSAO ping, pong, blur temp, blur | SSAO size | RGBA8 |
| depth of field (blur x/y and variants, CoC, downsample, near CoC max and blur, near/far field, fill) | half or full | RGBA8, RG8 or R8 |
| bloom blur chain | half down to 1/32 | RGB8 |
| sun, sun shafts | full, quarter | RGB8 |
| sun occlusion | 512×256, history 512×1 | R8 |

### G-buffer contents

- **0 (RGBA8):** albedo in RGB; alpha holds two flags as a small integer
  divided by 255: bit 0 "receives SSAO", bit 1 "blooms".
- **1 (RGB10_A2):** the normal packed into two channels as spherical
  angles (atan2(x, y)/π and z, both mapped from [-1, 1] to [0, 1]);
  blue the baked ambient occlusion; alpha 1 when the surface wants the
  clean back-face shadow test.
- **2 (RGB10):** the baked light (block light and sky light already
  combined, client-07).

All three are cleared to zero at the start of the frame.

## Shared per-frame data

Before drawing, one uniform buffer with the scene data (matrices, sun,
fog, time and so on) is bound to the scene-data block of every world
program, so each program reads the same values.

## Order of the world draw

1. Depth test on, depth function less-or-equal, depth writes on.
2. Bind the shared textures: the block texture atlas, the entity atlas,
   the shadow map and the noise and lookup textures the terrain needs.
3. Build the shadow map (when sun shadows are on).
4. Bind the G-buffer, set the viewport, clear.
5. **First-person mask.** When the player is in first person, the held
   item and arms are drawn into the stencil buffer only (colour writes
   off, stencil set to 1 where they cover). The world is then drawn
   with stencil "not equal 1", so no world pixels are shaded behind the
   first-person model.
6. **World near**: opaque near chunks; then animated blocks (when there
   are any) with their own program and the animation textures; then
   alpha-tested near chunks, with the positions of nearby entities (for
   vegetation bending) and the camera position as uniforms.
7. **World far**: opaque far chunks, then alpha-tested far chunks, with
   cheaper programs.
8. Beams, then **entities**.
9. Screen-space passes, lights, deferred lighting, then the forward
   passes listed in client-08.

## Chunk draws

Each visible chunk section that has geometry carries a draw record:

- the vertex array object,
- the index count and offset (32-bit indices, triangles),
- the model matrix (the section's world position, relative to the
  camera).

Visible sections are gathered and sorted front to back each frame. The
first part of the sorted list is drawn with the near programs and the
rest with the far programs. Each draw sets the model matrix uniform,
binds the vertex array and issues one indexed draw. The draw counter
and triangle counter (shown in the debug overlay) are updated per draw.

### Vertex format

32 bytes per vertex, three integer attributes (no floats):

| bytes | attribute | contents |
|---|---|---|
| 0–5 | 3 × int16 | position in the section, fixed point (value / 512 = blocks) |
| 6–7 | int16 | the block's cell in the section (x, y, z in 5 bits each, bits 0–14); the sign bit marks a double-sided face |
| 8–11 | 2 × uint16 | main texture coordinate (atlas position plus a small bias, both packed) |
| 12–15 | 2 × uint16 | mask texture coordinate, same packing |
| 16–19 | uint32 | normal, with the model node id in the top 8 bits |
| 20–23 | uint32 | tint colour (RGB, 8 bits each) and a byte with the effect id (low 6 bits) and shading mode (next 2 bits) |
| 24–27 | uint32 | glow (block light) colour RGB and sunlight, 8 bits each |
| 28–31 | uint32 | flags: bit 0 billboard level of detail, bit 1 wind sway, bits 2–5 and 6–9 the atlas pages of the two textures |

Water, lava and the other surface effects are selected by the effect
id; the cell index lets the shader find the block for wind and
per-block lookups.

## What our client needs

- Separate opaque and blended terrain: opaque and alpha-tested blocks
  into a G-buffer (or a forward pass that reproduces its result),
  blended blocks and water afterwards.
- Draw the world front to back with depth less-or-equal and mask out
  the first-person model with the stencil.
- Use a near and far set of programs; the far set can drop the
  expensive per-pixel effects.
- Keep a single shared scene-data buffer per frame.
