# Client 06 · Water and fluids

How the official client draws fluid surfaces. Written from studying the
official client; no code. Some parts (noted) could not be recovered.

## Which blocks get fluid shading

A block or fluid whose shader effect is `Water` (and two internal
variants used where water meets a biome's water colour), `Lava` or
`Slime` is drawn in the transparent pass with the fluid treatment below.
`Ice` is drawn transparent but without waves or scrolling.

## Surface motion

Done per vertex, only within 64 blocks of the camera (16 when the
transparency setting uses order-independent transparency, 8 when the
camera is under water), fading linearly to nothing at that distance:

- Only vertices flagged as a fluid **top surface** move. Their height is
  lowered by 0.08 and then offset by a wave:
  0.04 × (cos((x + z) × π/2 + 1.2 t) + sin(z × π/2 + 1.5 t)),
  with x, z the vertex position inside its chunk section and t the time
  in seconds. So a top surface sits between 0.16 and 0 below its
  meshed height.
- Texture scrolling: on faces pointing up (normal y > 0.9) the texture
  wobbles by cos(x + z + t) / 1280 in V; on other faces (falling sides)
  it scrolls down at 0.005 texture units per second for water, 0.001 for
  lava and slime.
- Every transparent surface is pushed 0.01 blocks towards the camera
  to avoid fighting with what lies behind.

**Colour.** Water's vertex tint is moved 80 % of the way towards
tint × the world's water tint colour (the biome / environment water
colour); the transition variant moves 80 % towards the water tint
colour itself.

## Surface shading (water quality ≥ 1)

For water only (lava and slime are plain blended surfaces):

- **Fresnel** with refractive index 1.5 (R0 = 0.04), Schlick's
  approximation; computed for the real view angle and for a bent normal
  from small animated waves.
- **Refraction:** the scene behind the surface is sampled with a screen
  offset from the small-wave normal, strength 75 / (view depth) × 3,
  capped at 75 pixels, scaled by the water thickness (clamped to 1
  block). Samples that would land in front of the surface fall back to
  the straight-through sample. The sample is blurred more with depth.
- **Depth tint:** thickness factor = clamp(water depth × 0.075, 0, 1).
  Under-water colour = water colour × mix(1, 0.75, factor), red channel
  × mix(0.1, 1, factor); mixed over the refracted scene by
  mix(0.7, 0.99, factor) (0.05 less when the camera is under water). So
  shallow water is clear, ~13 blocks deep is nearly opaque.
- **Caustics** (quality ≥ 2, camera above water, within 64 blocks) on
  the refracted bottom: projected texture animated with time, × 1.35,
  fading with distance and darkened by sun shadow.
- **Sky reflection:** surface colour moves towards the sky/fog colour by
  fresnel × the vertex's sunlight.
- **Sun specular** along the reflected sun direction.
- **Screen-space reflections** (quality ≥ 2, when fresnel > 0.5; > 0.1
  at the highest quality), at most 80 % strength.
- **Shoreline:** where the water is very thin the colour brightens
  towards white.
- Final: mix(under-water colour, surface colour, fresnel terms) on
  horizontal faces; the fragment is written with alpha 1 (the blend is
  done in the shader).

## Under water

When the camera is in water the scene gets caustics projected on lit
surfaces instead of cloud shadows, waves are limited to 8 blocks, and
the fog uses the environment's under-water fog settings (spec
client-07). We did not recover the exact under-water fog colours.

## Fluid level to height

**Not recovered.** The level is turned into a top height when the chunk
is meshed, before the shader; we did not find that step in the client.
The server's levels run from 1 to the fluid's `MaxFluidLevel`. Until it
is measured, a reasonable reading is height = level / max level for a
cell with no fluid above, full height when the cell above holds the same
fluid, and corners averaged between neighbours; this must be checked
against screenshots of the official client.

## How to check

1. **Wave bounds.** For any time and position, a top-surface vertex
   within 1 block of the camera moves between −0.16 and 0 from its
   meshed height; a vertex 70 blocks away does not move.
2. **Wave formula.** At x = z = 0, t = 0: offset = −0.08 + 0.04 × 1 =
   −0.04.
3. **Side scroll.** A water side face's V coordinate decreases by 0.05
   over 10 s; lava's by 0.01.
4. **Tint.** Water tint (1,1,1) with water colour (0.2, 0.4, 0.8)
   becomes (0.36, 0.52, 0.84).
5. **Depth factor.** Water 6.67 blocks thick has factor 0.5;
   under-water mix 0.845.
6. **Fresnel.** Looking straight down: 0.04; at grazing angle: → 1.
7. **Push.** Every transparent vertex is 0.01 closer to the camera than
   its world position.

## Inside a fluid: FluidFX

When the camera's cell holds a fluid, the client looks up that fluid's
FluidFX index and uses that entry of the server's FluidFX assets
(`UpdateFluidFX`). An index out of range is logged and ignored. The
effect comes from the asset, not from constants in the client:

- **Fog:** `fogMode`, `fogColor`, `fogDistance` (near, far),
  `fogDepthStart` and `fogDepthFalloff` replace the world fog. They use
  the same distance and depth fog formulas as above ground (client-07).
- **Colour:** in post-processing, the scene colour becomes
  mix(grey, colour, `colorSaturation`) × `colorFilter`; bloom is also
  multiplied by `colorFilter`. Grey is the colour's brightness,
  0.299 r + 0.587 g + 0.114 b.
- **Distortion:** when `distortionAmplitude` > 0, the screen texture
  coordinates are offset by (cos(u × f × π + time), sin(v × f × π +
  time)) × pixel size × amplitude, with f = `distortionFrequency`, and
  clamped to the screen.
- **Particles and movement:** `particle` spawns the fluid's ambient
  particles, and `movementSettings` adjust movement while in the fluid.

This is where the under-water fog colours come from; they differ per
fluid (water, lava and so on).
