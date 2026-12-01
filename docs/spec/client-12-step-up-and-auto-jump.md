# Client 12 · Stepping up and auto-jump

How the official client's local player gets onto slabs, stairs and
one-block ledges while walking. Movement runs in the character
controller during the 60 Hz tick (client-08). Written from studying the
official client; no code. Names in backticks are fields of the
server's `MovementSettings` (spec 32) or client settings.

## When it runs

During ground movement, when the player's box would hit an obstacle
horizontally (one axis at a time), the controller tries a step before
it stops the player against the obstacle. This happens only while the
player is not moving upwards (vertical velocity below zero, which is
the normal case on the ground, where gravity keeps pulling).

## Small steps (always on)

Let `top` be the top of the obstacle box that was hit and `y` the
player's feet.

1. If `y < top` and `top − y ≤ 0.625`, it is a **small step**. The
   controller then looks for more obstacle boxes stacked above at that
   spot, and raises `top` to each one's top while the total rise stays
   within 0.625. A slab (0.5) or a stair step is a small step; a full
   block is not.
2. Small steps are allowed whatever the auto-jump setting, with one
   exception: when the setting is on and the cell being walked into
   holds a block whose type opts out of auto-jump (a flag on the block
   type, we did not identify which field), no step at all is taken
   there.

## Auto-jump (setting on by default)

The player setting `AutoJumpObstacle` (default **on**) also lets the
player step onto obstacles that are not small, typically a full block.
When the obstacle is not a small step, it is allowed only if all of
these hold:

- the setting is on;
- the block in the cell being walked into is not one of the block types
  that opt out of auto-jump (a flag on the block type);
- the auto-jump effect is not already running (its timer is at 0);
- the player is on the ground;
- the player's box fits one block higher (nothing above the ledge or
  the player's head);
- the angle between the horizontal movement direction and the
  direction the player is facing (yaw) is at most
  `autoJumpObstacleMaxAngle` degrees. Walking sideways or backwards
  into a ledge does not climb it.

When it triggers:

- the effect timer is set to `autoJumpObstacleEffectDuration`, or to
  `autoJumpObstacleSprintEffectDuration` while sprinting; it counts down
  by one tick (1/60 s) per tick;
- the player plays a step sound event: `StepSprint` when sprinting,
  `StepWalk` when walking, `StepCrouchWalk` when crouch-walking,
  `StepRun` otherwise.

While the effect timer is above 0, ground acceleration is multiplied
by 1 − `autoJumpObstacleSpeedLoss`, or 1 − `autoJumpObstacleSprintSpeedLoss`
while sprinting: the player loses some speed after climbing.

`autoJumpDisableJumping`, when set, suppresses the normal jump in some
situations around an auto-jump; we did not pin down exactly when.

## Doing the step

If the step is allowed (small, or auto-jump), the controller:

1. moves the feet to `top`;
2. checks that the player's box is free there;
3. if it is free: the step happens instantly. The feet go to `top` plus
   0.0001, and the rise (`top − old y`) is remembered so the view can
   ease it in. Any pending push from a moving platform is applied.
   There is **no jump arc**: the player does not leave the ground;
4. if it is not free: the old height is kept, and the player is stopped
   against the obstacle as below.

If the step is not allowed, the player is stopped against the obstacle:
the position on that axis is set to the obstacle face minus half the
player's box width minus 0.0001.

## What our client needs

- Step up to 0.625 blocks automatically, so slabs and stairs need no
  jump.
- Implement auto-jump as an instant step of up to a full block, gated
  by the facing angle, free space and a cooldown, with the speed loss
  and step sound, and on by default.
- Smooth the camera over the rise instead of snapping.
