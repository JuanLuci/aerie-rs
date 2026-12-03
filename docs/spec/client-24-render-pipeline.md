# Client 24 · The world render pipeline, pass by pass

How the official client turns the scene into a frame: every pass in order,
what it reads and writes, the G-buffer, the lighting model, transparency,
the sky extras and the post chain, then what Aerie should build first on
phones. Written from studying the official client's shipped shaders, its
profiler measure names and its settings; no code. Targets and the chunk
vertex format are in client-10, terrain light, fog and sky basics in
client-07, weather values in client-21, the frame loop in client-08. This
spec only adds what those leave out.

"Uncertain" marks what we inferred rather than saw. All colour maths in the
official renderer is done on the texture values as stored (gamma-encoded
sRGB numbers treated as if linear); there is no linearisation anywhere,
and no tone mapping.

## 1. The frame

Profiler measure numbers from client-08 are given as [hex] so a pass can be
matched to a capture.

### 1.1 Before the world draw

| # | pass | reads | writes | notes |
|---|---|---|---|---|
| 1 | Occlusion fetch [2e] | last frame's occlusion results | visibility per chunk | GPU occlusion culling, see 1.4 |
| 2 | Analyze sun occlusion [2f] | G-buffer 1 blue (sky light) of the last frame, depth | 512×256 R8, then a 512×1 history | gives the **scene brightness** (1.5); skippable |
| 3 | Reflection mip build [30] | last frame's scene colour | its mip chain | read by water reflections (4.3) |
| 4 | Shadow map [31] | shadow casters (chunks, animated blocks, entities) | shadow atlas, depth 32F, compare mode | only with shadows on; cascades side by side (3.2) |

### 1.2 Opaque world into the G-buffer

All of these write the three G-buffer targets (section 2) plus the
full-resolution depth/stencil. Depth test less-or-equal, depth writes on.

| # | pass | notes |
|---|---|---|
| 5 | First-person mask [32] | arms and held item into stencil only (client-10), so the world behind them is not shaded |
| 6 | World near [33] | opaque near chunks, then animated blocks [34], then alpha-tested near chunks; alpha-tested near fragments closer than a fixed depth are discarded (screen-door near the eye) |
| 7 | World far [35] | opaque then alpha-tested far chunks, cheaper programs |
| 8 | Entities [36] | blocky models (players, creatures, items) into the same G-buffer |

### 1.3 Screen-space passes and lighting

| # | pass | reads | writes | resolution |
|---|---|---|---|---|
| 9 | Linear Z [37] | hardware depth | R16F linear depth, view depth ÷ far | full |
| 10 | Linear Z downsample [38], Z downsample [39] | linear depth / hardware depth | half (and smaller) linear depth and depth copies | half, quarter, eighth |
| 11 | Edge detection [3a] | depth (4-tap gather) | stencil bit 0x80 (via an R8 target) where the largest depth step to a neighbour exceeds 6.5 % of the pixel's own depth | full |
| 12 | Deferred shadow [3b] | depth, G-buffer 1 (normal, flags) | R8 cleared to 1, the sun shadow factor; lit pixels (≥ 0.99) are discarded, so only shadowed pixels cost a write | the "SSAO size" (uncertain: half or full by shading quality) |
| 13 | SSAO [3c] | linear depth, G-buffer 1 normals, deferred shadow, last frame's SSAO | RGBA8: R = AO, G+B = linear depth packed into two 8-bit channels, A = temporally filtered shadow | SSAO size |
| 14 | Blur AO + shadow [3d] | the SSAO target | same layout, blurred | SSAO size |
| 15 | Lights [3e] | depth, light grid, light list | the light buffer, blended | full [3f] or low [40], then mixed [41] |
| 16 | Apply deferred [42] | G-buffer 0/1/2, light buffer, SSAO, shadow, cloud/caustic texture, fog noise | scene colour (RGBA16F); sky pixels (depth = 1) discarded | full |

Passes 12–14 are skipped when their feature is off (shadows off skips 12;
SSAO off skips 13; the blur runs when either needs it). Pass 15 is skipped
when there are no point lights.

### 1.4 Forward passes over the lit scene

| # | pass | notes |
|---|---|---|
| 17 | Opaque particles [43] | erosion and opaque particles, forward, write depth |
| 18 | Weather [44] | sky dome, stars, sun, moon, clouds, precipitation; depth test so the sky only fills pixels the world left empty; standard alpha blending |
| 19 | World alpha-blended [45] | water, glass, other blended chunk faces; forward-shaded with clustered lights and per-vertex fog; uses the scene copy for refraction and the last frame for reflections (4.3) |
| 20 | Transparency [46] | OIT: prepass [47] (moments or k-buffer keys, depending on method), accumulate at quarter [48], half [49], full [4a], then composite [4b] over the scene (section 4) |
| 21 | World text [4c] | nameplates and such |
| 22 | Distortion [4d] | heat haze, model VFX: write RG16F screen offsets into a half-res distortion target |

**Occlusion culling** (1 and the "Occlusion setup" CPU measures): the last
frame's depth is reprojected into a small depth map, holes are filled, a
hierarchical (Hi-Z) min/max pyramid is built, and chunk bounding boxes are
tested against it on the GPU; results are read back one frame late.
This saves draw calls only; it has no visual effect.

### 1.5 Scene brightness

A temporally smoothed average of the sky-light value (G-buffer 1 blue,
"sun occlusion") over the screen. Pass 2 downsamples that channel to
512×256, folds it into a history texture, and a tiny draw reads the history's
smallest mip (one texel, the average) into the shared scene-data buffer,
all on the GPU. It is 1 in the open and near 0 deep in a cave. Only mood
fog uses it (5.2).

### 1.6 Post (PostFX [4e], then ScreenFX [54])

| # | pass | resolution |
|---|---|---|
| 23 | Depth of field [4f] (off by default) | half/full |
| 24 | Bloom [50]: select, downsample chain, upsample chain, sun shafts, composite | half to 1/32; shafts quarter |
| 25 | Combine + FXAA [51] | full, writes the final RGBA8 scene |
| 26 | TAA [52] (only with AA = TAA) | full, ping-pong |
| 27 | Blur [53] (menus behind UI, uncertain) | |
| 28 | Screen effects [54] (client-21) | |

Details in section 6.

## 2. G-buffer layout

Three colour targets, full resolution, all cleared to 0 each frame, sharing
the main depth/stencil (24 + 8).

| target | format | R | G | B | A |
|---|---|---|---|---|---|
| 0 | RGBA8 | albedo r | albedo g | albedo b | flag bits as an integer ÷ 255: bit 0 "receives SSAO", bit 1 "blooms" |
| 1 | RGB10_A2 | normal, angle part | normal, z part | **sky light** ("sun occlusion"), 0..1 | 1 = use the clean back-face shadow test |
| 2 | RGB10 (no alpha) | baked light r | baked light g | baked light b | – |

- **Albedo** = texture × tint (chunks: side mask texture replaces the main
  texture where the mask has alpha; entities: the model gradient is
  screen-blended with the texel, then averaged 50/50 with it). Clamped to
  [0, 1] before writing, in forward paths too, so both agree. Reflective
  blocks (near programs only) get a fake shininess added to albedo and a
  minimum light.
- **Normal** in world space, two channels: the azimuth atan2(x, y)/π and
  the z component, both mapped from [−1, 1] to [0, 1]. Decoding rebuilds
  x and y from sin/cos of the azimuth times √(1 − z²). Back faces of
  double-sided geometry flip the normal before writing.
- **Sky light** is the vertex sunlight value of client-07 (0..1), not the
  shadowed sun. It drives the sky ambient, the indoor shadow fade, cloud
  shadows, caustics and the SSAO strength.
- **Baked light** is the client-07 vertex light (max of sun colour ×
  strength × sky light × face exposure and 2 × block light × exposure;
  1 for full-bright). Entities write their own simple light: the entity's
  static light colour × (0.6 + max(0.4 × max(ny, 0), 0.2 × |nz|)), 1 for
  full-bright, the plain static colour for flat shading. 10-bit unorm, so
  stored light never exceeds 1.
- **Flags.** Chunks: receives SSAO when the block's effect id is above the
  wind effects (so grass, foliage, swaying plants get **no** AO) and the
  shading is not full-bright; blooms when full-bright; clean back-face
  test when the effect id is above the wind effects. Entities: SSAO unless
  full-bright, bloom when full-bright or highlighted, never the clean
  back-face test.

## 3. Lighting

### 3.1 Apply deferred: how the terms combine

Per pixel with depth < 1 (sky pixels are left for the weather pass):

1. L = light buffer (baked light, with point lights blended in, 3.4).
2. **Sky ambient** (when on): with n the normal and s the direction to the
   sun, k = (n·s) × 0.5 + 0.5, ambient = mix(back, front, k) × intensity ×
   skyLight, added to L. Front/back/intensity are client-21's ambient values
   (intensity 0.12 × horizon factor by day, 0.12 at night). Surfaces facing
   the sun get the warm "front" colour, others the "back" colour.
3. **Projected texture** (one of): underwater camera → caustics are added
   to L; otherwise cloud shadows scale L down (5.3). Bloom pixels get no
   cloud shadow.
4. **SSAO** (when on), with a the (upsampled) AO, b = min(0.5, luma(albedo))
   using the 0.299/0.587/0.114 weights: a' = a^((2.5 − skyLight) × (1 − b));
   a' = 1 where the pixel does not receive SSAO. L ×= a'. So AO is weaker on
   bright surfaces and stronger indoors (sky light 0 raises the exponent to
   2.5), deliberately darkening contact areas under entities in caves where
   shadow maps give nothing.
5. **Shadow** factor f from the deferred shadow (or the blurred copy in the
   SSAO alpha). Indoor fade (when on): f = clamp(mix(f, 1, 0.1 ÷ skyLight),
   0, 1), so where sky light ≤ 0.1 shadows vanish and caves are not doubly
   dark. Bloom pixels: f = 1.
6. colour = albedo × L × f. Note the shadow multiplies **all** light,
   including block light and ambient; the indoor fade is what keeps torch-lit
   caves bright.
7. **Fog** (when on): client-07's distance/depth fog and mood fog, mixed by
   the fog alpha; mood fog here also uses the noise texture and the scene
   brightness (5.2).
8. Alpha = the flag bits again, so the bloom select can find emissive pixels.

### 3.2 Sun shadows

- **Cascades.** Up to 4 (4 by default, 1–4 settable), orthographic, laid
  side by side in one depth atlas (each cascade gets 1/N of the width).
  Each cascade stores its split distance and a texel scale; cascades are
  cached and translated (a per-cascade cached offset), so distant cascades
  need not re-render every frame (uncertain how often; shadow quality
  "controls how often they are updated").
- **Direction.** The shadow direction may differ from the true sun: three
  modes exist (top-down, a fixed custom direction, the dynamic sun), and the
  dynamic mode snaps to "safe" angles near sunrise and sunset.
- **Picking a cascade.** The pixel's world position (relative to the
  camera) is pushed 0.1 blocks towards the sun and along the normal by
  clamp(0.0175 ÷ texelScale, 0.075, 0.35), then tested in cascade 0, 1,
  2, 3 in turn; the first whose box holds it (with a 0.999 inner margin to
  hide seams) wins; outside the last one the pixel is lit.
- **Filtering.** One hardware-compare tap (bilinear 2×2 PCF) offset by a
  per-pixel interleaved-gradient-noise jitter of ±0.00075 × texel scale.
  The noise is removed afterwards by the SSAO pass's temporal filter (decay
  0.8 for shadows) and the blur. A 4×4-tap fallback exists but is not the
  default.
- **Strength.** With I the scene's shadow intensity (the light left inside a
  shadow) and s the tap result: f = clamp(I + s ÷ (1 − I), 0, 1), so a full
  shadow leaves I, and the transition is short and hard. I's value is set by
  the CPU (uncertain; possibly 0.3).
- **Clean back faces.** For flagged surfaces facing away from the sun the
  result is forced to I (no acne on back faces; entities and foliage are
  excluded).
- **Fading.** In the last cascade, f is raised to at least r^20 where r is
  the distance from the cascade centre in its own box (a round fade at the
  edge). Everywhere, f ≥ (distance ÷ last split)^0.75 (^0.15 with ≤ 2
  cascades): shadows weaken steadily with distance and are gone at the last
  split.

### 3.3 SSAO

- **Input:** linear depth (at the SSAO size), normals from G-buffer 1.
- **Skipped** beyond 90 blocks (distance from the eye); near fade over the
  first ~3.3 blocks (weight clamp(0.3 × view depth)); far fade linear to 90.
- **Defaults:** radius 0.95 blocks, projected radius 500 × 0.95 pixels at
  1 unit depth (calibrated at 1920 wide), strength 2, maximum occlusion 0.2
  (so AO alone darkens at most 20 % before the exponent in 3.1), a CPU-set
  number of samples (up to 16).
- **Sampling:** a Vogel (golden-angle) disk spun by interleaved gradient
  noise per pixel plus a per-frame offset; the disk is squashed to 0.75 in
  x (vertical neighbours count more); screen radius = projected radius ÷
  view depth. Per tap, with v the vector to the tapped point and n the
  normal: 4 × max(1 − |v|² ÷ r², 0) × max(v·n − bias, 0), bias from 0.075
  (near) to 0.25 (at 90). AO = 1 − clamp(strength × mean, 0, max).
- **Temporal:** reproject to last frame, compare packed depth and screen
  motion; similarity = clamp(ratio⁴ − 0.1) × clamp(1 ÷ (250 × motion));
  blend towards history by 0.95 × similarity (AO) and 0.8 × similarity
  (shadow). Pixels beyond 90 still get the shadow temporal filter.
- **Cheap smoothing:** a 2×2 quad average via screen derivatives where the
  depth slope is small.
- **Blur:** separable Gaussian, depth-aware (weights ÷ (ε + |Δdepth|)), 5
  discrete taps per side.
- **Upsample** in apply: 2×2 neighbours weighted by 1 ÷ (0.0001 + |depth −
  tap depth|) using the depth packed in G/B.

### 3.4 Point lights (clustered)

- A 3D light grid over the view (x, y in screen tiles, z in log-spaced
  slices; the first slice covers everything nearer than a fixed distance).
  Each cell holds an offset and a count into a light list; lights carry
  position, radius and RGB.
- Per pixel, per light within radius: each channel c gives
  (max(0, 1 − 0.1 d ÷ c))^1.5 × c × 0.8, with d the distance in blocks (so a
  channel reaches 10 × c blocks); lights combine with **max** per channel,
  stopping early when every channel passes 1/3; the result is × 3.
- Blended into the light buffer with source-alpha/one, **additive** by
  default (a **max** blend mode exists). The light buffer is a normalised
  RGB10 target, so the sum of the baked light and the point lights holds
  at 1 per channel (a torch adds nothing to a surface already in full
  sunlight); the sky ambient is added after, in 3.1.
- **Resolution modes:** full resolution; low resolution then mixed in, with
  depth-edge pixels (stencil bit from pass 11) redone at full resolution;
  or low resolution everywhere. The mix pass copies low-res texels with
  non-zero alpha into the full light buffer. Which shading quality picks
  which mode is uncertain (likely High = full, Medium = low + edges, Low =
  low).
- Forward passes (blended chunks, particles) evaluate the same lights per
  fragment.

## 4. Transparency

### 4.1 Who goes where

| content | path |
|---|---|
| opaque and alpha-tested blocks, entities | G-buffer (deferred) |
| erosion/opaque particles | forward after apply (pass 17) |
| water, glass, blended blocks | forward "world alpha-blended" (pass 19); with OIT on they feed the OIT targets instead |
| particles (linear/additive), blended entities, model VFX | OIT (pass 20) |
| distortion particles and VFX | the distortion target (pass 22) |

Water is self-contained: its colour already contains the refracted scene,
so in OIT it writes full coverage. Other blocks use their texel alpha
(stained glass keeps per-block opacity). Blended chunk geometry is pushed
0.01 towards the camera.

### 4.2 OIT methods

Selected by a method switch; resolution by **transparency quality**
(inferred: Low = quarter, Medium = half, High = full; the composite can
merge all three sizes in one pass).

- **Weighted blended (WBOIT, the baseline).** Each fragment writes
  premultiplied colour × w into an RGBA16F accumulation target (additive
  blend) and its coverage into an RGBA8 "revealage" target (multiplicative
  blend). Coverage is reduced by the average of a transmission colour
  (linear blend: almost none; additive particles: 0.75, so they cover
  little). Weight w = clamp((8 × min(1, α) + 0.01)³ × 10⁸ × (1 −
  |z| ÷ far)³, 0.01, 300) with z the linear view depth. Composite:
  colour = accum.rgb ÷ max(accum.a, 10⁻⁵), alpha = 1 − revealage, over the
  scene; pixels with revealage 1 are discarded; infinities become white.
- **Extended WBOIT** adds an "additiveness" channel and amplifies the
  averaged colour (up to × 8, less when opaque layers mix in) so additive
  particles keep their punch; canonical depth uses a fixed 0.5–300 range.
- **Moment-based (MOIT):** two passes, first capturing trigonometric
  moments and total optical depth (RGBA32F + R32F), then weighting each
  fragment by reconstructed transmittance. Expensive; desktop only.
- **K-buffer:** per-pixel sorted slots (atomics on R32UI images), key pass
  then colour pass, overflow folded into WBOIT, resolved front-to-back;
  also picks the strongest emissive layer per pixel for bloom. Requires
  image load/store; not usable on GLES/wgpu-on-GLES.

Which method ships by default is uncertain; WBOIT is the one every
program supports and the one to copy.

### 4.3 Water surface (forward, pass 19)

Beyond client-06: Fresnel with n = 1.5 blends an under-water colour
(the refracted scene, sampled from the mip-mapped scene copy, offset by the
small-wave normal × a strength ∝ 1 ÷ depth, capped, and rejected where the
offset lands on something nearer) with a surface colour (sky reflection
coefficient = Fresnel × sky light, sun specular that can trigger bloom when
> 1, and at water quality ≥ Medium a screen-space reflection: 10 doubling
steps through the low-res depth, the hit sampled from last frame's scene
mips, reprojected, mixed with the current frame where motion is large,
blurrier with distance, very blurry when the ray missed). A shoreline foam
colour fades in where the water is shallow against the depth behind it.
Caustics are drawn on the seen-through bottom at quality ≥ Medium.
Water quality High lowers the Fresnel threshold for doing the reflection
ray from 0.5 to 0.1 (more reflective pixels). Top faces of water sample the
lowest texture mip so the block texture is hidden under the effects.

## 5. Sky, clouds, fog, sun shafts

### 5.1 Sky and clouds

As client-07/21, plus:
- the sky, clouds and stars are drawn **after** the opaque world (pass 18),
  only where depth is empty;
- clouds can be distorted by a flow texture (a UV motion scale and
  strength from the weather), each layer still scrolled as in client-21;
- mood fog is applied to sky and clouds too, and both can be dithered.

### 5.2 Fog additions

- **Density noise:** a tiling noise texture projected on the ground plane
  (scrolling with a fog speed) varies the mood-fog density by ±
  `densityVariationScale`.
- **Scene brightness:** mood-fog thickness × clamp(mix(−0.2, 1.2,
  brightness + 0.1), 0, 1): mood fog fades out when the screen is mostly
  indoors (1.5).
- **Smooth near colour** option: within 100 blocks horizontally the mood
  fog colour blends from the back colour.
- **Dithering** of the fog colour (8-bit strength) to break banding.
- Emissive (bloom) chunk pixels lose their bloom flag once fog covers ≥ 90 %.

### 5.3 Cloud shadows and caustics

One top-down texture, chosen per frame: the clouds texture (its alpha) when
the camera is above water, the caustics texture when under water.

- **Cloud shadows:** sample at world xz × scale + an animated offset that
  follows the clouds' drift, at a mip set by a blurriness value; p = alpha ×
  intensity × sky light; L ×= (1 − p). Moving soft shadows across the land.
- **Caustics:** two taps of the caustics texture moving in opposite
  directions (offset by world y as well), min of both × 1.5, × intensity,
  fading out at 0.015 per block of distance, × sky light, added to L.

### 5.4 Sun shafts ("radial glow")

1. The sun (and moon) are drawn into their own full-res RGB8 target (the
   glow mask), separately from the sky.
2. **Mask** (quarter res): scene colour × its own mean brightness
   (contrast boost) × the glow mask, and black where linear depth < 3
   blocks (so a held torch does not shaft).
3. **Radial blur:** N taps (2 × a compile-time half count) of the mask,
   each tap's coordinates scaled towards the sun's screen position by
   1 + √i × scale ÷ N, weights from 0.8 down by 1/N per tap; sum × 0.25.
4. In the bloom composite: shafts × shaft intensity, minus the bloom,
   clamped to [0, 1], then added (shafts only where brighter than the glow).

Only with the sun-shafts setting on.

## 6. Post-processing chain

### 6.1 Bloom

- **Select** (half res): sum of the enabled sources:
  emissive pixels (scene alpha flag "blooms") as colour^power;
  an emissive target (OIT k-buffer emissive) as colour^power × weight;
  optionally all pixels as colour^p2 × i2 (a "pow" mode);
  the sun/moon target × a sun/moon intensity. Optionally dithered (strength
  1000 in √-space).
- **Down chain:** half → 1/32, each halving a 13-tap filter (centre 2×2
  box weighted ½ plus four overlapping 2×2 boxes weighted ⅛ each) or a
  4-tap box (cheaper variant, uncertain which quality uses which); RGB8.
- **Up chain:** 3×3 tent (1-2-1) of the lower level × a level intensity,
  plus the current level × another.
- **Composite:** bloom × bloom intensity (+ shafts, 5.4).
- Bloom quality Off/Low/Medium/High changes quality, not intensity.

### 6.2 Combine + FXAA (one pass, writes the final RGBA8)

In order:
1. **Distortion:** offset the UV by the distortion target, only if the
   target is also non-zero at the offset place (stops background bleeding
   in); then the fluid's sine distortion (client-06 amplitude/frequency).
2. **Depth of field** (if on): blurred colour where outside the sharp
   range (near blurry 1, near sharp 2, far sharp 30, far blurry 70 blocks by
   default; off by default). FXAA skips blurred pixels.
3. **FXAA** (if on): console-quality preset 20, edge threshold 0.15 (high
   quality: preset 39, threshold 0.05), sub-pixel 0, then an optional
   5-tap sharpen ("FXAA sharpened"). Else a plain fetch.
4. **Saturation and colour filter:** mix(luma, colour, saturation) × filter
   (luma weights 0.299/0.587/0.114). Saturation and filter come from the
   fluid FX when the camera is in a fluid, else 1 and the weather's colour
   filter (client-06/21).
5. **Bloom** × colour filter, added.
6. **Brightness:** + b, clamped to [0, 1].
7. **Contrast:** (c − 0.5) × max(0, k) + 0.5.
8. Alpha 1.

Brightness and contrast are not player settings; only a debug command
changes them; neutral values (b = 0, k = 1) are assumed (uncertain, not
found in the binary).

There is **no tone mapping and no exposure**: scene colour is RGBA16F only
so blends and bloom have headroom; the clamp in step 6 is the only range
handling.

### 6.3 TAA

Only with AA = TAA. Output = 50/50 blend of this frame's combined colour
and the previous TAA output **at the same UV** (no motion reprojection in
the shader), optionally with the history clamped to the 3×3 min/max of the
current neighbourhood. Whether the projection is jittered is uncertain.
It is effectively a frame-blend smoother; cheap.

### 6.4 Dithering

Used by bloom select, fog, sky and clouds: convert to √ space, add a
triangular-distributed animated noise ÷ strength, square back.

## 7. Settings and quality levels

The graphics settings (presets Low, Medium, High, Epic, Custom):

| setting | values | what it switches (inferred where marked) |
|---|---|---|
| Render scale | % (+ automatic) | world resolution; post upscales |
| View distance | blocks | client-10 |
| World detail (LOD) | Lowest … Maximum | near/far split, billboard LOD of foliage |
| Anti-aliasing | Off, FXAA, (FXAA sharpened), TAA | 6.2, 6.3 |
| Shading quality | Low, Medium, High | "resolution used for lighting and shading": SSAO/deferred-shadow size and point-light mode (inferred) |
| Transparency quality | Low, Medium, High | OIT accumulation at quarter/half/full (inferred) |
| Bloom | Off, Low, Medium, High | bloom on and its filter quality |
| Sun shafts | on/off | 5.4 |
| Water | Low, Medium, High | Medium: SSR + caustics; High: wider SSR (4.3) |
| Foliage fading | on/off | client-07 |
| Shadow quality | Low, Medium, High | resolution, cascades, update rate (exact values not found) |
| Depth buffer | Low, High | 24-bit vs higher-precision depth (uncertain) |

The SSAO, sky ambient, indoor shadow fade, cloud shadows, caustics,
fog and dithering are compile-time switches of the apply program; the
shipped game appears to have them all on (SSAO's on/off follows shading
quality, uncertain).

## 8. Aerie today vs this, and what to build

### 8.1 Where Aerie stands

Aerie draws everything in one forward pass (`gfx.rs`, `shader.wgsl`) into
the sRGB surface or, with bloom, an RGBA16F scene (`bloom.rs`); lighting is
done in gamma space as the official client does.

| feature | official | Aerie |
|---|---|---|
| baked block/sun light, exposure, max rule | yes | yes |
| sky ambient | by normal vs sun (front/back), × sky light | one averaged colour, no normal |
| sun shadow | up to 4 cascades, jitter + temporal + blur, multiplies **all** light, floor I, indoor fade, clean back faces, distance fade | one 160-block map (1024² on Android), 4-tap PCF, takes 60 % off the sun term only |
| SSAO | yes, half/full res, temporal | none |
| cloud shadows on terrain | yes | none |
| caustics under water | yes | none |
| point lights | clustered, (1 − 0.1d/c)^1.5 × c × 0.8 × 3, additive | uniform array, one level per block, max with block light |
| water | refraction, Fresnel, SSR, shoreline | Fresnel sky + ripples + glint stand-in, back-to-front blend |
| transparency | WBOIT for particles and blended models | sorted alpha blend |
| fog | + density noise, scene brightness, dithering | no noise, no scene brightness, no dithering |
| bloom, shafts | yes | yes, close match |
| saturation, brightness/contrast | yes | colour filter only |
| FXAA / TAA | settings | FXAA opt-in, no TAA |
| entities | gradient screen-blend, simple light, into G-buffer (SSAO, shadow) | own forward shading |

The biggest visible gaps, in order: no AO (voxel corners and the ground
under entities look flat), the flat ambient (all faces in shade look the
same), the weak shadow model (shadows only dim the sun, no indoor fade),
no cloud shadows, plain water.

### 8.1a Done so far

- Step 1 (light combination: directional ambient, shadow over all the
  light with floor, indoor and distance fade, point-light falloff,
  dithering).
- Step 2, first part: SSAO without a G-buffer (`ssao.rs`). The world pass
  is split after the solid world; the occlusion is worked out at half
  resolution from the depth alone (normals rebuilt from neighbouring
  depths), 10 taps, a 4×4 edge-keeping blur that also removes the 4×4
  ordered rotation pattern (no temporal filter), and multiplied into the
  frame by blending, faded under fog. Without the G-buffer the official
  exponent (by sky light and albedo) is a fixed 1.5, and foliage is not
  skipped. Off with `AERIE_NO_SSAO` or the low-cost look.
- Step 3: cloud shadows (the clouds' alpha projected top-down, scale
  1/384, strength 0.25). Caustics on the refracted bottom in the water
  shader: ours are drawn procedurally (edges between moving cells, two
  layers, the smaller × 1.5 × 0.5, fading over 64 blocks, × the water's
  sun light) since the official texture is not in the assets.
- Step 4: two cascades (24 and 80 blocks), drawn in turn one a frame,
  each read with the place it was last drawn from.
- Step 5: water (`water.rs`): the solid scene copied at half resolution
  before the fluids, refraction, depth tint from the occlusion's packed
  distance, Fresnel sky, glint, shoreline. No SSR yet.
- Step 2, second part: the solid world writes a second target (RG8,
  `ssao::MASK_FORMAT`) when the occlusion follows: whether the pixel
  receives occlusion (not swaying plants, not full-bright) and the
  official exponent (2.5 − sky light) × (1 − min(0.5, luma(albedo)))
  over 2.5, which the apply pass uses in place of the fixed 1.5.
- Inside a fluid: its FluidFX fog, saturation, filter and wobble, and
  caustics on lit surfaces in place of the cloud shadows.

### 8.2 Build order for wgpu on phones

1. **Shader-only, no new passes** (biggest gain per cost):
   directional sky ambient (3.1 step 2); the official shadow model
   (multiply the whole light, floor I, indoor fade by sky light, clean back
   faces for non-foliage blocks, distance fade); the point-light falloff of
   3.4; fog dithering and scene-brightness-free mood fog noise; saturation
   and contrast in the composite. Point lights can stay a uniform loop while
   there are few.
2. **Normals + flags MRT and half-res SSAO.** Add a second colour target to
   the world pass (RGB10A2: normal in two channels, sky light, flags) and
   write the colour **before fog**. Then, at half resolution: linear depth
   (pack into two 8-bit channels as the official SSAO target does, avoiding
   float targets), SSAO with 6–8 taps, one depth-aware blur, temporal
   filter optional. A full-screen "apply" pass then multiplies AO (3.1
   step 4), applies cloud shadows (5.3) and fog from depth. This is a
   deferred-lite that reuses the existing forward lighting; it costs one
   extra full-res store (RGB10A2) and the depth store.
3. **Cloud shadows and caustics** in the apply pass (one texture tap each).
4. **Cascades:** two cascades on phones, the far one updated every few
   frames with the cached-translation trick; single jittered tap + the SSAO
   pass's temporal filter (both in one RGBA8, as the official does).
5. **Water:** copy the opaque scene (half res, a few mips) before fluids,
   refract and Fresnel-blend; SSR only on high-end phones.
6. **WBOIT** for particles and blended models at half res.
7. **TAA-lite** (50 % history + 3×3 clamp) when render scale < 100.
8. A full G-buffer and clustered lights only if per-pixel light counts grow.

### 8.3 Mobile concerns

- **Formats.** Always colour-renderable on GLES 3 and Vulkan: RGBA8, RGB10A2,
  RG8, R8. RGBA16F/R16F/RG16F render targets need EXT_color_buffer_half_float
  on GLES (most Android GPUs have it, but check `TextureFormatFeatures`);
  RG11B10 needs an optional wgpu feature; 32-bit float blending needs
  another. The official pipeline is LDR, so RGBA8 scene colour plus
  RGB10A2 is enough; keep RGBA16F only where the bloom/OIT already uses it
  and fall back to RGBA8.
- **Attachments.** GLES guarantees 4 colour attachments; wgpu's default
  32 bytes per sample per pass is plenty (RGBA8 + RGB10A2 = 8).
- **Bandwidth.** On tiled GPUs each extra full-res target stored costs
  width × height × bytes per frame (about 10 MB for RGB10A2 at 1080×2400),
  and reading depth later forces a depth store. Use clear/discard load and
  store ops wherever a target is not read again, keep screen-space passes
  at half (SSAO, shadow resolve, OIT) or quarter (shafts) resolution,
  and merge passes (AO + cloud shadow + fog in one apply).
- **No framebuffer fetch** in wgpu, so every "read what the previous pass
  wrote" is a pass break; batch them.
- **Gamma.** Keep doing the maths on the stored sRGB numbers (as now) and
  write to an sRGB-encoded surface only after converting back; the
  official look depends on gamma-space multiplication.

## What our client needs

- A world pass that also writes normals, sky light and flags, colour
  before fog.
- Half-res SSAO with the official formula and the apply rules (no AO on
  foliage, weaker on bright surfaces, stronger indoors).
- The official shadow combination, directional sky ambient, cloud
  shadows, caustics.
- WBOIT for particles; a better water pass when the rest is in.
