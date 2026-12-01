# Client 20 · Damage and low-health feedback

What the official client shows and plays when the local player is hurt
and when their health is low. Written from studying the official
client; no code. Health below means the player's health stat as a
fraction h = current / max.

## Assets

- `UI/DamageScreenEffect.png`: full-screen flash when hit.
- `UI/HealthAlertScreenEffect.png`: full-screen low-health vignette.
- `UI/DamageIndicators/HitIndicator…`: three directional hit indicator
  sprites drawn around the crosshair, pointing to where the damage came
  from.

A missing asset is logged ("Missing damage asset ...") and its effect
skipped.

## Damage flash

When the player takes damage the flash's opacity is raised; every frame
it falls by 0.4 per second (by dt × 0.4) until it reaches 0.

## Low-health vignette

The threshold is **h ≤ 0.3**. Each frame:

- **Below the threshold:** the target opacity is
  base = 0.5 + (0.85 − 0.5) × (0.3 − h) / 0.3. That is 0.5 at 30 %
  health and 0.85 at 0.
  - While the heartbeat sound is playing, a pulse is added. A timer
    advances with the frame time. The stage is 2 when h ≤ 0.1, 1 when
    h ≤ 0.2, else 0, and the stage periods are 0.944, 0.862 and
    0.677 s. pulse = sin(timer × π / period) ×
    (0.08 + (0.15 − 0.08) × (0.3 − h) / 0.3).
  - The opacity moves 20 % of the way towards base (+ pulse) each frame.
- **Above the threshold:** the opacity decays by 5 % per frame and
  snaps to 0 once at or below 0.01.

## Sound while low

Below the threshold, two audio categories are turned down. The amount
is (1 − min(h / 0.3, 1)) × −20 dB for the first and × −12 dB for the
second; we did not identify which two categories, likely music and
ambience. The change is only applied when it moved by more than 0.05
dB since the last time. A heartbeat sound plays with its own timing.

## Gamepad rumble

When health drops from one frame to the next by Δ (as a fraction of
max health), and the gamepad is the active input:

- intensity i = clamp(Δ / 0.4, 0, 1);
- motor strength = clamp(0.225 + 0.825 × i, 0, 1) × 65535 on both
  motors;
- duration = 120 ms + i × 180 ms.

## What our client needs

- Draw the flash and the vignette with the timings above. A static red
  overlay or no overlay at all looks clearly different.
- Apply the low-health audio cut and the rumble where the platform has
  them.
