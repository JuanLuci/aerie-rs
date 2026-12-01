# Client 02 · Block breaking visuals

What the official client shows while a block is being mined: the crack
overlay, the short hit wobble, and the hit and break particles. Written
from studying the official client; no code. Names in backticks are asset
or protocol fields. The server side of breaking is spec 12; particles in
general are spec client-03.

## Inputs

- The server's block damage update (spec 12: position, health, delta)
  is the only source of crack stages. The client keeps, per chunk
  section, a list of damaged cells: cell index, health (1 = whole),
  and a hit timer in seconds.
- The block type's `BlockBreakingDecalId` names a breaking decal; a
  missing id means the decal called `Unknown`.
- A breaking decal (`Item/Block/BreakingDecals/*.json`) is a list
  `StageTextures` of N textures, first = lightest crack. The shipped
  decals (rock, soil, wood, unknown) have 7 stages each, 32×32 pixels,
  RGBA. All stage textures are packed into one overlay atlas on load,
  in 32-pixel tiles.

## Receiving a damage update

For a damage update (cell, health h, delta d):

1. If the block type is one of the "fluid-like" ones — it carries an
   `Ice`, `Water`, `Lava` or `Slime` shader effect — nothing is stored.
   (A second per-type flag also gates storing; we could not identify
   it, but ordinary solid blocks pass.)
2. If d = 0 and h ≥ 1, nothing is stored.
3. Otherwise the cell's health becomes h and its hit timer becomes
   0.25 s when d ≤ 0 (a hit), 0 when d > 0 (healing). The chunk is
   marked for a visual rebuild.
4. If d < 0, hit particles are spawned (below).

Health goes back to 1 (and the entry stops mattering) when the server
says so; the client does not heal blocks on its own.

## The crack overlay

**Which stage.** Only when h < 1. With N stages:
`k = floor(N × h)`, stage = `N − 1 − k`, clamped to 0…N−1. With 7
stages: h = 0.99 → stage 0, h = 0.5 → stage 3, h = 0.14 → stage 6,
h = 1 → no overlay.

**How it is drawn.** A damaged block is taken out of its chunk's static
mesh and drawn on its own, with the block's normal geometry, textures,
light and tint (the same path that draws animated blocks). While that
block is drawn the overlay is on at full strength; it is switched off
again for the next block. There is no separate decal quad and no depth
offset: the crack is part of the block's own surface.

**Per pixel.** For each fragment of the damaged block:

- the block texture coordinate is turned into a position inside its own
  32-pixel tile (the fractional part of the coordinate in tile units),
  so the crack is stretched over each face texture tile exactly once,
  following that face's UV orientation;
- that position picks the texel in the stage's tile of the overlay
  atlas;
- the surface colour (texture × tint, before lighting) is blended with
  the crack colour using the "overlay" blend mode: per channel, if the
  base is below 0.5 the result is 2 × base × crack, otherwise
  1 − 2 × (1 − base) × (1 − crack); the result replaces the base with
  opacity = crack alpha (× fade, which is 1 while damaged).

So cracks darken dark surfaces and lighten light ones; where the crack
texture is transparent the block is unchanged. Lighting, fog and shadows
apply afterwards as for any block.

## Hit wobble

While a cell's hit timer is above zero (0.25 s after each hit) the block
plays a short hit animation as a separately drawn block; the selection
outline follows the same transform (spec client-01). The timer is set by
the damage update and also, for the player's own hits, immediately by the
client (spec client-04). We did not recover the exact shape of the wobble.

## Hit particles (each blow)

Spawned by the client itself:

- on every damage update with d < 0, for any player's hit;
- on the local player's own hit, at once, before the server answers
  (spec client-04), when the held item can gather the block.

What: the block's particle set (`BlockParticleSetId`), its entry for the
`Hit` event. If the cell also holds a fluid that has its own particle
set, the fluid-aware variant is used instead.

Where: the cell's integer position + (0.5, 0.5, 0.5) (the centre of the
targeted cell; for multi-cell blocks the owner cell), plus the particle
set's `PositionOffset`, with the set's `RotationOffset` and `Scale`.

How many: whatever the particle system says; the client adds no count
of its own. Example: stone's `Hit` is `Block_Hit_Stone` = one burst of
10 fragments + one burst of 20 sparks.

## Break particles (end)

Not spawned by the client from damage. When a block is removed, the
server sends a block particle message (`Break` event, the old block id,
position = cell centre, spec 12); the client spawns that block's
particle set entry for the event at exactly the sent position plus the
set's `PositionOffset`. Placing sends `Build` the same way; a block
replaced by another gets `Break` for the old and `Build` for the new.
Example: stone's `Break` is `Block_Break_Stone` = 2 dust puffs + 80
fragments + 20 sparks.

## Particle colour (hit and break alike)

The spawned system gets one tint colour, computed from the block type:

1. If the block has biome tinting on its top face (`BiomeTintUp`, or
   `BiomeTint` for all faces: strength s in percent, s/100 > 0): take
   the block's top tint colour (`TintUp` / `Tint`) and the biome tint colour of the cell's column, and mix
   them: tint + (biome − tint) × s per channel. If the block also has a
   `ParticleColor` and s < 1, multiply the result by `ParticleColor`
   (per channel, /255).
2. Otherwise, the block's `ParticleColor` if it has one (non-zero).
3. Otherwise, the particle set's own `Color`.

Alpha is always 255. So grass fragments are biome green; stone fragments
use stone's particle colour; the texture of the block is not sampled.

## How to check

1. **Stage formula.** With N = 7: health 1 → no overlay; 0.999 → stage
   0; 0.5 → 3; 0.3 → 4; 0.01 → 6; 0 → 6. With N = 8, health 0.5 →
   stage 3.
2. **Decal choice.** A block whose `BlockBreakingDecalId` is the soil
   decal uses the soil stage textures; a block with none uses
   `Unknown`.
3. **No overlay for fluids and ice.** A damage update on a block with a
   water/lava/slime/ice shader effect stores nothing and draws no crack.
4. **Overlay blend.** Unit test of the blend: base 0.25, crack 0.5,
   alpha 1 → 0.25; base 0.75, crack 0.5, alpha 1 → 0.75; base 0.25,
   crack 0, alpha 0.5 → 0.125. Fully transparent crack texel → base
   unchanged.
5. **Tile mapping.** A face whose UV covers one 32-pixel tile shows the
   whole crack texture once; texture coordinate at the tile's centre
   samples the crack tile's centre.
6. **Render test.** Damage a stone block to health 0.5: a screenshot of
   the face differs from the undamaged one only where stage 3's texture
   is opaque, and the outline still sits on the block.
7. **Hit FX.** One damage update with delta < 0 spawns exactly one
   instance of the block's `Hit` particle system at cell + 0.5 + set
   offset, tinted per the colour rule; for stone it emits 30 particles
   (10 + 20). A damage update with delta > 0 spawns nothing.
8. **Break FX.** A server block particle message `Break` for stone
   spawns `Block_Break_Stone` (102 particles) at the sent position; the
   client spawns no break particles from damage alone.
9. **Tint.** A grass block with `BiomeTintUp` 100 spawns
   particles tinted with the column's biome colour; stone (no biome
   tint, has `ParticleColor`) uses its `ParticleColor`; a block with
   neither uses the set's `Color`.
10. **Hit timer.** After a hit the cell's timer is 0.25 s and counts
    down to 0; a healing update sets it to 0.
