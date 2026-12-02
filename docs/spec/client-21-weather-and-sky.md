# Client 21 · Weather and sky

How the official client turns the world's weather and time of day into the sky,
sun, moon, clouds, fog and underwater look. These notes come from studying the
official client and contain no code. Field names are the protocol's (`Weather`,
`Cloud`, `FluidFX`, `WorldEnvironment`, `UpdateTimeSettings`).

The weather module updates once per frame, inside the "Modules Update" step of
client-08, under the profiler measure "Weather". The sky, sun, moon and clouds
are drawn in the "Weather" render pass. That pass comes after the deferred
lighting and the opaque particles, and before the alpha-blended world.

## Time inputs

- `UpdateTimeSettings` carries:
  - `daytimeDurationSeconds` D and `nighttimeDurationSeconds` N;
  - `totalMoonPhases`, which defaults to 6 until the packet arrives;
  - `timePaused`.

  Every time the packet arrives, the module derives:

  | Value | Formula |
  |---|---|
  | day length in hours | `dayLen = 24 × D / (D + N)` |
  | night length in hours | `nightLen = 24 − dayLen` |
  | day rate | `dayRate = 1 / (2 × dayLen)` |
  | night rate | `nightRate = 1 / (2 × nightLen)` |

- The hour of day `h` (0–24, fractional) comes from the time module.
- The game date (day of year) comes from the world's game clock.

## Sun angle

The sun angle `a` is in radians, wrapped to (−π, π]. Angle 0 is sunrise, π/2 is
the top of the day arc, and π is sunset.

| Hour range | Sun angle |
|---|---|
| `h < nightLen/2` | `a = (h − nightLen/2) × nightRate × 2π` |
| `h > 24 − nightLen/2` | `a = (h − (nightLen/2 + 24)) × nightRate × 2π` |
| otherwise | `a = (h − (12 − dayLen/2)) × dayRate × 2π` |

With equal day and night, the sun rises at 6:00 and sets at 18:00. Day and
night each sweep half a turn at their own speed.

### Sun direction

1. Start from the vector `(cos a, 2 × sin a, sin a)`.
2. Rotate it by the sky orientation quaternion (identity by default).
3. Normalize it.

The factor 2 on Y lifts the arc. The Z term tilts it, so at midday the sun
stands high but a little off the zenith.

### Sunlight strength

```
s = clamp((sin a × 2 + 0.2) × W, 0.125, W)
```

`W` is the current `sunlightDampingMultiplier`, sampled as described under
"Sampling by hour". `W` is never allowed below 0.125. Night never goes darker
than 0.125.

## Moon phase

The phase is the game date's day-of-year (0-based) modulo `totalMoonPhases`.
Before 12:00 the previous phase is used, wrapping from 0 to the last phase. So
the phase changes at noon, while the moon is not up.

When the phase changes, the moon texture is re-picked from the weather's `moons`
map, indexed by phase. If a weather transition is running, the map used is the
one of the weather being faded to.

## Weather assets on the client

Each `Weather` is turned into a client weather. Each time-keyed map becomes a
list of `(hour, value)` keys sorted by hour. A missing or empty map becomes one
key with the default shown below.

| Field | Kind | Default |
|---|---|---|
| `sunlightDampingMultiplier` | float | 1 |
| `sunlightColors` | RGB | white |
| `skyTopColors`, `skyBottomColors`, `skySunsetColors` | RGBA | white |
| `sunColors` | RGB | white |
| `sunGlowColors` | RGBA | white, alpha 0 |
| `sunScales` | float | 1 |
| `moonColors` | RGBA | white |
| `moonGlowColors` | RGBA | white, alpha 0 |
| `moonScales` | float | 1 |
| `fogColors` | RGB | white |
| `fogHeightFalloffs` | float | 1.5 |
| `fogDensities` | float | 0 |
| `screenEffectColors` | RGBA | white |
| `colorFilters` | RGB | white |
| `waterTints` | RGB | the sky-top keys, if missing |

- `clouds` always becomes exactly **4 layers**. A missing layer is an empty
  `Cloud`. Each layer has a `texture`, `colors` (RGBA by hour) and `speeds`
  (float by hour).
- `fog` gives a near/far pair.
- `fogOptions` gives:
  - `ignoreFogLimits`;
  - an optional camera height override for fog (`fogHeightCameraOverriden`,
    `fogHeightCameraFixed`);
  - `fogHeightCameraOffset`;
  - `effectiveViewDistanceMultiplier`, default 1.

## Sampling by hour

For a key list `k` at hour `h`:

1. Choose `i`, the last key whose hour ≤ `h`. If there is none, use the last
   key; the list wraps around midnight.
2. Set `j = (i + 1) mod count`.
3. Compute `t = (h − hᵢ) / (hⱼ − hᵢ)`. If `hⱼ < hᵢ`, add 24 to `hⱼ`, and also
   add 24 to `h` when `h < hᵢ`.
4. Interpolate:
   - Floats: `vᵢ × (1 − t) + vⱼ × t`.
   - Colours: convert both keys from sRGB to linear (the standard curve:
     threshold 0.04045, divisor 12.92, exponent 2.4). Interpolate per channel,
     alpha included, in linear space. Convert back to sRGB, round to bytes,
     then divide by 255.

   A single key is returned as is.

Cloud speeds are not interpolated. Each layer takes the value of the last key
whose hour is strictly below `h`, truncated to a whole number. A layer with no
such key gets 0.

A sample of a weather at hour `h` holds every value above. The fog distances
use the view distance `v`:

```
far  = min(fog.far, max(48, v))
near = min(fog.near, far)
```

## Weather transitions

- The module keeps:
  - the **current** weather;
  - an optional **next** weather;
  - an editor **override** weather, which bypasses transitions;
  - a transition timer.
- Progress is `p = 1 − timer / duration`, or 1 when the duration is 0.

Starting a transition to weather `w` over `d` seconds:

- If another transition is already running, `d` is scaled by that transition's
  current progress.
- The timer and duration are set to `d`, and the module decides which elements
  must fade instead of blend. An element fades when it differs between the two
  weathers:
  - any of the 4 cloud layer textures;
  - the moon texture for the current phase (including one weather having a moon
    and the other not);
  - the stars texture;
  - the screen effect texture.
- The current sample is copied into the "from" sample.

When there is no current weather yet, `w` is applied at once: its clouds, moon,
stars and screen effect are loaded with no transition.

### Each frame while a transition runs

1. The timer decreases by `dt` and stops at 0.
2. The "to" sample is taken from the next weather at the current hour.
3. The blended sample is set to the "from" sample, then interpolated towards
   "to" by `p`:
   - plain linear interpolation for every value;
   - the fog flags and camera offset are copied from "to".
4. A fade factor `f` is computed:
   - `f = 1 − p / 0.45` while `p < 0.45`;
   - `f = 0` between 0.45 and 0.55;
   - `f = (p − 0.55) / 0.45` once `p > 0.55`.
5. Each element marked to fade has its opacity set to `f`. Unmarked elements
   stay at 1. So a changing texture fades out, swaps while invisible, then fades
   in.
6. When `p` first reaches 0.5:
   - the next weather's textures are loaded;
   - its screen effect is set;
   - if the clouds fade, the cloud scroll offsets reset to the first layer's
     offset.
7. When `p ≥ 1`, the next weather becomes current and the transition ends.

### Without a transition

The blended sample is just the current (or override) weather sampled at the
current hour.

## Cloud scrolling

Each of the 4 layers has a scroll offset in [0, 1). The module keeps a cloud
clock `c` in [0, 1):

- **Time running:** `c = h mod 1`.
- **Time paused** (and no editor time override): the clouds keep drifting at
  real speed. Each frame, `c = (c + dt × (D + N) / 86400) mod 1`.

With `δ = (c − c_prev) mod 1`, each layer's offset becomes
`(offset + speed × δ) mod 1`. The speed is taken from:

- the transition's "from" sample while `p < 0.5`;
- the "to" sample once `p ≥ 0.5`, when the cloud layers fade;
- otherwise the blended sample.

The four offsets go to the sky renderer each frame.

## Environment, fluid and underwater

Every frame the module looks at the block column under the camera and the block
at the player's feet:

- **Environment.** The environment id of the player's column is looked up. An id
  outside the known environments is logged ("Ignoring out of range environment
  … environment count: …") and treated as 0. The environment selects the
  per-fluid particle systems (`fluidParticles`, keyed by fluid FX id) and the
  water tint.

- **Fluid FX at the camera.** The fluid at the camera block gives a fluid FX id.
  An out-of-range id is logged ("Ignoring out of range fluid FX …") and treated
  as none.
  - **On entering a fluid**, the module walks up from the camera's block until
    it finds a block with no fluid. That height is the **water surface Y**.
  - **While inside a fluid** (id ≠ 0):
    - **Light.** The block light at the camera is smoothed every frame as
      `light = 0.99 × light + 0.01 × blockLight`, with each channel held at 0.4
      or more.
    - **Fog colour**, by the FX `fogMode`:
      - 0: the FX `fogColor`;
      - 1: `fogColor × light`;
      - 2: the weather's water tint × `light`;
      - any other value keeps the previous colour.
    - **Fog distances.** Fog depth start and falloff come from
      `fogDepthStart` and `fogDepthFalloff`. Near and far come from the FX
      `fogDistance`.
    - **Particles.** The FX `particle` system is spawned at the camera, tinted
      with its colour (alpha forced to 255) and scaled. The environment's
      particle for this fluid FX id is spawned the same way.
    - **Shader parameters.** The surface Y and the fog far distance are passed
      to the underwater shader parameters.
  - **Outside fluids:**
    - the fog colour is the blended weather fog colour;
    - fog depth falloff is 0;
    - fog near and far are the weather's;
    - both fluid particle systems are stopped.

- **Weather particle.** The weather's `particle` system follows the camera. Its
  position moves ahead of the camera by the camera's movement since the last
  frame, times the particle's `positionOffsetMultiplier`.

## Scene lighting

Each frame the client turns the blended sample, the sun direction and the
fluid state into the values the world and sky shaders read (client-07). Let
**h** be the horizon factor `(1 − |sun.y|)^2.5`, where `sun` is the sun
direction: h is 1 when the sun is on the horizon and 0 straight up or down.

Sun and fog:

| Value | Out of fluid | Inside a fluid |
|---|---|---|
| Sunlight colour | `sunlightColors` sample | same |
| Sunlight strength | the sunlight strength above | same |
| Sun colour (sun picture tint) | `sunColors` sample | same |
| Fog top | `skyTopColors` sample | the fluid fog colour |
| Fog back (away from the sun) | the fog colour (`fogColors` sample) | the fluid fog colour |
| Fog front (towards the sun) | mix(fog colour, `skySunsetColors`, h) | the fluid fog colour |
| Fog distances | the sample's fog near and far, no depth fog | the fluid's (client-06) |

Sky ambient:

| Value | Formula |
|---|---|
| Ambient front | mix(sky top, fog front, h) |
| Ambient back | mix(sky top, fog back, h) |
| Ambient intensity | 0.12 × h while the sun is up; 0.12 at night |

So the sky ambient fades out towards noon, and the shaders' sunlight does
the lighting then.

Under the fog state "off", the fog far distance is 0.

## The sky's uniforms

The sky pass reads:

- the sky top colour as the gradient's top;
- fog front and back as the gradient's bottom, so the horizon meets the
  fog;
- the sunset colour;
- the sun and moon glow colours;
- the sun and moon scales;
- the star opacity: the transition fade (the stars draw only at night,
  client-07);
- the moon opacity: the moon colour's alpha (0 by day in the shipped
  weathers) times its transition fade.

The sun and moon pictures are squares facing the eye along the sun
direction and its opposite, **102 × scale** units across each way at the sky
sphere's size. The sun picture is `Sky/Sun.png`. The moon picture is the
weather's `moons` entry for the phase.

Clouds are up to 4 layers. Each layer is sampled at the sphere's texture
coordinates × (8, 4), plus the layer's scroll offset, and tinted by the
layer's colour. The layers are composited over one another by alpha. The
cloud sphere is lowered by half its radius, and the clouds fade in from
where its normalised height is 0.5, which is the horizon.

## Not covered here

- The sky mesh's texture coordinates.
- The weather forecast logic on the server (spec 36).
- Screen effects beyond their texture and colour.
