# Client 13 · View bobbing and camera shakes

How the official client moves the first-person camera while the player
walks, and how other camera shakes are played. Written from studying the
official client; no code. Names in backticks are protocol fields; the
assets come from the server (`UpdateViewBobbing`, `UpdateCameraShake`).

## The data

`UpdateViewBobbing` maps each `MovementType` to a `ViewBobbing`, whose
`firstPerson` is a `CameraShakeConfig`:

- `duration`, `startTime`, `continuous`;
- `easeIn` and `easeOut` (a time and an easing type);
- `offset`: lists of noise for x, y and z;
- `rotation`: lists of noise for pitch, yaw and roll.

Each noise (`NoiseConfig`) has a `seed`, a `type` (sin, cos, random and
so on), a `frequency`, an `amplitude` and a clamp. A channel's value at
time t is the sum of its noises at t.

## How a noise is evaluated

Each `NoiseConfig` becomes a chain, evaluated at time t:

1. **Source**, by `type`:
   - `Sin`: sin(x); `Cos`: cos(x);
   - `Random`: an integer hash of (seed, x truncated to an integer),
     read as a signed 32-bit value × 2⁻³¹, clamped to [-1, 1];
   - `Perlin_Linear`, `Perlin_Hermite`, `Perlin_Quintic`: 1D gradient
     noise. With i = floor(x) and f = x − i, take gradients g0 and g1
     from a table of 32 values (index = hash(seed, i) & 31 and
     hash(seed, i+1) & 31). With w = fade(f), the value is
     2 × (w × (f − 1) × g1 + f × g0 × (1 − w)), clamped to [-1, 1]. The
     fade is f (linear), f²(3 − 2f) (Hermite) or f³(f(6f − 15) + 10)
     (quintic).

   The hash of (seed, i) is: x = i × 0x653 XOR seed;
   h = x³ × 0xec4d (32-bit wrapping); result h XOR (h >> 13)
   (arithmetic shift). The 32 gradients are drawn once per run from an
   unseeded random generator and spread to exactly [-1, 1], so Perlin
   bobbing differs slightly from run to run, even in the official client.
2. **Seed:** the config's `seed`, or, when it is 0, a value derived from
   the system clock when the shake is built.
3. **Clamp:** when the clamp is not the default [-1, 1] and min < max,
   the value is clamped to [min, max]. With `normalize`, it is then
   mapped back to [-1, 1]: (v − min) × 2 / (max − min) − 1.
4. **Scale:** the chain is evaluated at x = t × `frequency` and the
   result multiplied by `amplitude`. A config with zero frequency or
   zero amplitude contributes nothing.

A channel's value is the sum of its configs.

## Choosing the profile

Each frame the client maps the player's movement state to a
`MovementType`, checking in this order:

1. mounted: `Mounting` (or the profile next to it, for one mount case);
2. flying: `Flying`;
3. in a fluid: `Swimming`;
4. idle or idle horizontally: `Idle`;
5. climbing: `Climbing`;
6. not on the ground: `None` (no bobbing);
7. crouching: `Crouching`;
8. walking: `Walking`;
9. not sprinting and not moving faster than walking: `Running`;
   otherwise `Sprinting`.

When the type changes, the client switches to that type's profile (a
built-in empty profile if the server sent none for it), restarts its
timer and takes the bobbing intensity from the player's settings. When
the type is `None`, the shake fades out instead. All of this happens
only when the view-bobbing setting is on and the camera is the player's
first-person view.

## Playing a shake

Every active shake (bobbing or a timed shake from the server) is updated
each frame:

1. **Timer.** It advances by the frame time, up to the `duration`.
   During the first `easeIn.time` seconds the weight goes from 0 to 1
   along the ease-in curve; it stays 1 until `duration − easeOut.time`;
   then it falls back to 0 along the ease-out curve.
2. **Intensity.** The shake's intensity moves towards its target by 5 %
   each update (new = 0.95 × old + 0.05 × target), so changes in strength
   are smooth.
3. **Sample time.** A continuous shake samples its noise at the camera's
   running time; a non-continuous one samples at `startTime` plus its own
   timer.
4. **Offset.** The x, y and z sums are scaled by intensity × weight and
   applied in the camera's local space (x right, y up, z forward).
5. **Rotation.** Pitch, yaw and roll are scaled by intensity and turned
   into a rotation. For view bobbing, that rotation is blended with the
   previous frame's by the weight, so bobbing starts and stops without a
   jump.

## What our client needs

- Read `UpdateViewBobbing` and drive the first-person camera with the
  profile of the current movement type, through the selection order
  above.
- Ease in, ease out and smooth the intensity as above. A client that
  switches profiles instantly or adds a fixed sine bob will look and
  feel different from the official one.

## In Aerie

The client plays the profiles as above (`bob.rs`). There is no bobbing
setting yet, so the intensity is always 1. With no walk key, a moving
player is running (or sprinting). The first-person arms and held item
are placed at the rocked camera, so the bob shows as the world moving
while the arms keep their own movement animation.

The first-person movement animation is picked from the held item's set
by the same state: `Fly`/`FlyIdle`/`FlyFast`/`FlyBackward` when flying,
`Jump`/`JumpWalk`/`JumpRun` rising, `Fall` falling, `RunBackward`,
`Sprint`, `Run` or `Idle` on the ground, each falling back to the next
plainer one (and last to `Idle`) when the set lacks it. A new one plays
from its start.
