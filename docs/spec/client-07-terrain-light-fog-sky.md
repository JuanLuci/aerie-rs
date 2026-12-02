# Client 07 · Terrain lighting, AO, fog and sky

What the official client's terrain shading does with the light the
server sends (spec 38), plus fog and sky. Written from studying the
official client; no code.

## Per-vertex light

The mesher stores, per vertex, a block light colour (red, green, blue,
0–255) and a sunlight value (0–255), taken from the section light of
spec 38 (block channels and sky channel scaled to 0–255). In the
shader, with all four values divided by 255:

- **Face exposure** e (standard shading): e = 0.6 + max(0.4 × max(ny, 0),
  0.2 × |nz|), with n the face normal. Top faces 1.0, ±Z faces 0.8,
  ±X faces 0.6, bottom faces 0.6. Flat and full-bright shading use
  e = 1.
- **Light** = max(sun colour × sun intensity × sunlight × e,
  block light × e × 2), per channel. Block light counts double; the
  brighter of sun and block light wins (no addition).
- Full-bright blocks get light 1 everywhere.
- The final colour is texture × tint × light (then shadows, fog).

The sun colour and intensity come from the time of day and weather
(spec 36): the server's sky light alone does not darken at night, the
shader's sun term does.

## Ambient occlusion

There is no per-vertex corner AO term in the terrain vertex light that
we could find; AO comes from a screen-space pass (SSAO) applied in the
deferred lighting step when the setting is on. It skips surfaces
flagged "no AO" (grass, foliage, water and other effect blocks) and is
weaker on bright surfaces. With the setting off there is no AO at all.
(If our client wants smooth lighting, averaging the four cells around
each corner is our own choice, not the official look.)

## Other terrain effects

- **Wind:** foliage blocks with wind effects sway; near the camera
  they bend away from players walking through them.
- **Foliage fading:** tall foliage sinks into the ground with distance
  (0.075 × distance × wind strength, at most 1 block).
- **Far terrain** (level of detail): some foliage becomes camera-facing
  cards beyond the LOD distance − 20.
- **Sun shadows** (cascaded shadow maps) when the setting is on.
- **Reflective shading:** blocks with reflective shading get a fake
  shininess highlight near the camera.

## Fog

Two fogs, the result is the stronger:

- **Distance fog** on the horizontal distance d from the camera, with a
  start S and end E: f = clamp((E − d) / (E − S), 0, 1), fog amount =
  clamp(exp(−(4f)²) × 1.02, 0, 1). Nothing before S (amount ≈ 0),
  full at E. Off when E = 0.
- **Depth fog** on the 3D distance with a start D and a falloff p:
  amount = clamp(distance / D, 0, 1) ^ p. Off when D = 0.

**Colour:** from three colours (top, front = towards the sun, back =
away). Bottom colour = mix(back, front, (view · sun) × 0.5 + 0.5); then
mix(bottom, top, clamp(view direction y × 1.25, 0, 1)).

**Mood fog** (height fog) is added on top when the environment sets a
density: an exponential height fog (density × noise variation, height
falloff), at least 1 % thick, scaled by scene brightness.

Its parameters, from the weather sample (falloff F, default 1.5, and
density D, default 0) and the camera:

- height falloff f = F × 0.01;
- global density = e^((F − 1.5) × D) − 1, and 0 under water or with the
  mood fog off;
- density at the viewer: the weather's `fogHeightCameraFixed` when it
  sets one, else e^(−f × max(H, 0)) with
  H = `fogHeightCameraOffset` + (−ln 0.2) / max(f, 0.0001) + camera y.

Along the ray from the camera to a point at offset p (CryTek's falloff
fog): amount = |p| × density at the viewer, times (1 − e^(−t)) / t with
t = f × p.y when |p.y| > 0.01; thickness = clamp(1 − e^(−global density
× amount), 0.01, 1). Its colour is the fog colour with the back colour
as top (back below, front towards the sun). The fog's colour is mixed
towards it by the thickness, and the fog amount is the larger of the two.

The fog parameters come from the current environment and weather.

## Sky

- A sky dome with a background/sunset colour gradient from the weather.
- **Stars** when the sun is below the horizon: night level =
  clamp(−sun y × 1.5, 0, 1); star visibility = night level ×
  star opacity × star texel alpha × height factor (none at the horizon,
  growing upward).
- **Sun glow** and **moon glow** (moon opposite the sun): a glow colour
  mixed in near their direction, radius = scale × 0.4; the sun glow
  fades out at night.
- Clouds are drawn after the sky; mood fog is applied to the sky too.

## How to check

1. **Exposure.** Top face 1.0, north face 0.8, east face 0.6, bottom
   0.6 under standard shading.
2. **Light max.** Sunlight 1, sun colour white, block light 0.3: a top
   face gets light 1.0 (sun wins); sunlight 0, block light 0.3: light
   0.6 (doubled).
3. **Full bright.** A full-bright block has light 1 in a dark cave.
4. **Distance fog curve.** S = 50, E = 100: amount ≈ 0 at d = 50
   (exp(−16) × 1.02), 0.02 × 1.02 at 75 (exp(−4)), 1 at 100.
5. **Depth fog.** D = 100, p = 2: amount 0.25 at distance 50.
6. **Fog colour.** Looking straight at the sun horizontally: front
   colour; straight away: back colour; looking up 45°+ (y ≥ 0.8): top.
7. **Stars.** No stars when the sun's y ≥ 0.
