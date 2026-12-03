# Client 03 · Particles

How the official client turns a particle system's settings into
pictures, and how many systems it keeps alive. Written from studying the
official client; no code. Names in backticks are the asset / protocol
fields (`Server/Particles/**.particlesystem`, `.particlespawner`), which
our server already sends.

## Structure

A particle system is a list of spawner groups (`Spawners`), each naming
a spawner with a `PositionOffset`, `RotationOffset`, `FixedRotation`,
`StartDelay` and optional overrides. A spawner emits particles of one
`Particle` definition (texture, frame size, animation frames, UV option,
soft particles, fades). Block particle sets (spec client-02) and the
server's spawn messages create systems; every system can carry one tint
colour, a scale and a rotation given by whoever spawned it.

## How many systems live

- At most **300** particle systems are alive at once.
- Each frame every requested system is ranked by its distance to the
  camera (systems marked `IsImportant` rank as distance 0). Only the
  nearest 300 get live simulation and drawing; the rest wait, keeping
  their position and rotation updated, and start when they rank again.
- A system farther from the camera than its `CullDistance` + 125 blocks
  is not started (and a live one beyond that is dropped).
- Inside a system the caps are the asset's own: `TotalParticles` per
  spawner (a range, picked once), `MaxConcurrentParticles` per spawner,
  `MaxConcurrent` / `TotalSpawners` per group, `SpawnRate`, `SpawnBurst`
  (all at once), `WaveDelay`, `LifeSpan` of the spawner and
  `ParticleLifeSpan` of each particle. The client adds no global
  particle count limit beyond the 300 systems. A negative
  `TotalParticles` (the assets write `-1`, 140 spawners) means no total:
  the spawner keeps spawning at its rate.

## Effects blocks keep running

- A block type's `Particles` (a list of model particles: `SystemId`,
  `TargetNodeName`, `PositionOffset`, `Scale`, `Color`) run for as long as
  the block is there: a torch's flame (`Torch_Fire` on its model's `Flame`
  node), a candle's, a campfire's.
- Each is placed at its target node's centre in the block model's rest
  pose (the model's origin without one; a cube's centre for a block
  without a model), then where the mesh places the model in the cell:
  its scale, the block's rotation and its random turn. `PositionOffset`
  is in blocks, in the model's turned frame. `Scale` scales the effect.
- Aerie starts them for the 32 nearest such blocks within 28 blocks of
  the camera, looked at twice a second, and stops them (what flies lives
  out its life) when the block goes out of that set, changes or rotates.
  The official reach and count were not traced.
- An item held with no model of its own uses its block's particles
  (the item's `Particles` and `FirstPersonParticles` apply only when it
  has a `Model`). An item with a model runs its `Particles` (in first
  person its `FirstPersonParticles` when it has some) at the target node
  of the item's model, `PositionOffset` in that node's frame (a flame
  sword's `Handle` node runs along the blade: X 1 puts the fire on it).
  Each runs while the item is in the hand, carried with it, scaled with
  the item's drawn size, and stops when it is put away.
- When an effect hanging on something moves, the particles already out
  move with it, lagging by the spawner's `TrailSpawnerPositionMultiplier`
  share of the move (0, the default: carried along; a torch's flames:
  0.2, so they trail a little behind a moving hand; 1: left where they
  were let go). Our reading of the name: the official use of the
  multiplier was not traced, only its loading.
  `TrailSpawnerRotationMultiplier` (the same for turns) is not used yet.

## Drawing a particle

Each particle is a quad. `ParticleRotationInfluence` picks its
orientation:

| value | quad |
|---|---|
| `None` (default) | oriented by the particle's own rotation in the spawner's space |
| `Billboard` | always faces the camera |
| `BillboardY` | faces the camera but stays upright (rotates about world Y) |
| `BillboardVelocity` | faces the camera, long axis along the velocity |
| `Velocity` | lies along the velocity |

`VelocityStretchMultiplier` lengthens velocity-aligned quads with speed.
`CameraOffset` moves the quad that many blocks along the view ray (positive
pushes it away from the camera), used to keep effects in front of
surfaces.

**Texture and UVs.** All particle textures live in one atlas. The
quad's texture coordinates come from the current animation frame
(`FrameSize` cells of `Texture`, chosen from `InitialAnimationFrame` /
`Animation`). `UVOption`: `FlipU`, `FlipV`, `FlipUV` mirror always;
`RandomFlipU/V/UV` mirror per particle with 50 % chance; `None` never.
With `UseSpriteBlending`, the previous and the next frame are cross-faded
(a fully transparent texel takes the other frame's colour first, so edges
do not darken). `LinearFiltering` false = nearest texels; true = linear,
with a custom bilinear filter near frame edges so neighbours in the atlas
do not bleed in. `UVMotion` adds a scrolling flow texture that distorts
the UVs (speed, scale, strength and a strength-over-life curve: constant,
linear in/out, quartic in/out/in-out).

**Colour.** texel × particle colour (the spawner's colour/opacity
keyframes over life, times the system tint). Fragments with alpha below
0.01 are discarded.

**Light.** `LightInfluence` 0 = full bright: the particle is not lit (and,
in erosion mode, it glows into bloom). Above 0 the particle colour is
multiplied by the sun light colour and by the nearby point lights, scaled
by the influence.

**Camera fades.** `CameraNearFadeStartDistance`/`EndDistance` and
`CameraFarFade...` fade alpha linearly with distance to the camera
(near: transparent at the end distance, opaque from the start distance;
far: the reverse).

**Soft particles.** When the particle's soft flag is on and
`SoftParticlesFadeFactor` > 0, alpha is multiplied by
clamp((scene depth − particle depth) × factor, 0, 1), both in view-space
blocks: a particle touching geometry fades to nothing at the contact line
and is fully visible `1 / factor` blocks in front of it. `SoftParticles`:
`Disable` never; `Enable` (default) and `Require` turn it on (we did not
find whether a graphics setting can turn `Enable` off). Erosion particles
are never soft.

**Intersection highlight.** With `IntersectionHighlight` (threshold t,
colour c), where the particle is near the scene depth its colour moves
towards c: z = particle depth − scene depth, fade = clamp(1 −
clamp(z × (1.1 − t) × 20, 0, 1), 0.05, 1); rgb = mix(rgb, c, fade),
alpha = max(alpha, fade).

**Fog.** Particles take the same distance/height fog as terrain
(spec client-07).

## Blending (`RenderMode`)

| mode | result |
|---|---|
| `BlendLinear` (default) | premultiplied alpha: rgb × a over the scene with (one, one − src alpha) |
| `BlendAdd` | same setup with the output alpha forced to 0: pure additive rgb × a |
| `Erosion` | opaque cut-out: a fragment is kept only where texel alpha ≥ 1 − particle alpha, so fading the particle's opacity eats the shape away from its thin parts; written like opaque geometry |
| `Distortion` | not visible colour: offsets the scene behind it (heat haze) |

Transparent particles are composited with order-independent
transparency when the graphics setting enables it, otherwise blended in
draw order.

## Collision

`ParticleCollision` (`BlockType` None / Air / Solid / All, `Action`
Expire / LastFrame / Linger) is tested on the client against the block
grid: each update the particle's world position is floored to a cell and
that cell's block decides whether it collided (Solid: a block with
collision; Air: an empty cell; All: either). On collision: `Expire`
removes the particle; `LastFrame` switches to `CollisionAnimationFrame`
and keeps it; `Linger` stops it in place until its life ends. (The
per-action details come from the field names and the collision frame
field; the cell test is what we saw in the client.)

## How to check

1. **System cap.** Request 400 systems at increasing distances: exactly
   the nearest 300 are simulated; mark one far system important and it
   is among the live ones.
2. **Cull distance.** A system with `CullDistance` 50 at 180 blocks is
   not started; at 170 it is.
3. **Counts.** Spawning `Block_Hit_Stone` yields 30 particles over its
   life (bursts of 10 and 20); `Block_Break_Stone` yields 102.
4. **UV option.** With `FlipU` every quad's U runs 1→0; with
   `RandomFlipU` over 1000 particles between 400 and 600 are flipped.
5. **Billboard.** For `Billboard`, every quad normal points to the
   camera; for `BillboardY` every quad's up vector is world +Y.
6. **Soft fade.** Factor 2, particle 0.25 blocks in front of a wall:
   alpha × 0.5; 1 block in front: unchanged; `Disable`: unchanged.
7. **Erosion.** Texel alpha 0.6, particle alpha 0.3: discarded
   (0.6 < 0.7); particle alpha 0.5: kept and opaque.
8. **Additive.** A `BlendAdd` particle's output alpha is 0 and its rgb is
   premultiplied.
9. **Light influence 0** gives the same colour at noon and at midnight.
10. **Collision.** A particle with Solid/Expire falling onto stone is
    removed in the update where its position enters the stone cell.
