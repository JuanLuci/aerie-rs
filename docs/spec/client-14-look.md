# Client 14 · Looking around (mouse, gamepad, limits)

How the official client turns mouse and gamepad input into the
first-person view direction, and what limits apply. Touch is not part
of the official client; the last section says what a touch client
should keep. Written from studying the official client; no code.

## Mouse

- Mouse motion is accumulated between frames and applied once per
  frame.
- Each axis has its own speed setting (`MouseXSpeed`, `MouseYSpeed`),
  default **3.5**. A pixel of motion turns the view by
  0.01 × (speed ÷ 20) radians: about 0.1° per pixel by default. The
  value is also multiplied by the current zoom factor, so a zoomed-in
  view turns more slowly.
- `MouseInverted` flips the vertical axis.
- With mouse smoothing on, the accumulated motion is not consumed at
  once: what is applied each frame keeps a share of the previous
  frame's remainder, decaying by 0.92 per 1/60 s (factor
  0.92^(60 × frame time)).

## Gamepad

- The right stick gives a yaw and a pitch rate. Each axis has a
  dead zone (a setting in percent): a value below it counts as 0.
- Rate = stick value × (axis sensitivity setting ÷ 50) × 25 × frame
  time, in radians, scaled by the zoom factor like the mouse. An
  "invert Y" setting flips the vertical axis.
- When aim assist is on and the stick is not being moved, a small
  extra turn pulls towards the assisted target.

## Limits

- Pitch is clamped to ±(π/2 − 0.01) radians (about ±89.43°), so the view
  never flips over the top.
- Yaw wraps freely.
- When the player rides something that limits turning (a seat or a
  mount with a yaw limit), yaw is clamped to ±90° around the mount's
  yaw.

## Sending the rotation

The client applies the new head rotation to the local player entity at
once, but accumulates the change and hands it to the player's movement
every 1/60 s (the tick, client-08). If more than 1/12 s piles up, the
excess is dropped, the same cap as the tick. The part of a tick not yet
consumed is used as the interpolation alpha for the head rotation.

## What our client needs

- Use radians per pixel = 0.01 × speed ÷ 20 with a default speed of 3.5
  for the mouse, and the pitch limit above.
- A touch client should keep the same pitch limit and the per-tick
  hand-off, so the server sees the same rotation pace as from the
  official client. The drag-to-turn speed can be its own setting.
