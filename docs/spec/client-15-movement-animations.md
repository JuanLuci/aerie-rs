# Client 15 · Movement animations

Which animation the official client plays on an entity (players and
creatures) from its movement state. Animations are looked up by name in
the model's `animationSets` (client-11). Written from studying the
official client; no code. Animation names below are the set names the
client asks for.

## Inputs

- The entity's movement states: the local player's come from its own
  controller, other entities' from the server's `MovementStates`.
- The horizontal movement direction, from the change in position since
  the last frame.
- **Backward:** the angle between the movement direction and the body's
  yaw is beyond ±120°.
- The vertical velocity (for swimming and climbing).

## Idle entity

When the entity is idle:

| state | animation |
|---|---|
| flying | `FlyCrouchIdle` when crouching, else `FlyIdle` |
| crouching | `Crouch` |
| climbing | `ClimbIdle` |
| in a fluid | `FluidIdle` when standing on the ground, else `SwimIdle` |
| mounted | `MountIdle` (see Mounted) |
| otherwise | `Idle` |

## Moving entity

Checked in this order; the first match wins:

1. **Gliding:** not moving horizontally gives `GlideIdle`; sprinting
   gives `GlideFast`; backward gives `GlideBackward`; else `Glide`.
2. **Flying:** backward gives `FlyCrouchBackward` when crouching, else
   `FlyBackward`. Otherwise crouching gives `FlyCrouch`, sprinting
   `FlyFast`, else `Fly`.
3. **Not climbing:**
   1. a swim jump gives `SwimJump` (kept if already playing);
   2. **in a fluid** (vertical velocity `vy`):
      - moving horizontally and `vy ≥ 0`:
        - swimming (not on the ground): sprinting gives `SwimFast`,
          backward `SwimBackward`, else `Swim`;
        - standing in the fluid: sprinting gives `FluidRun`; crouching
          gives `CrouchWalk` or `CrouchWalkBackward`; else `FluidWalk` or
          `FluidWalkBackward`;
      - moving horizontally and `vy < 0`: sprinting gives
        `SwimDiveFast`, else `SwimDive` or `SwimDiveBackward`;
      - not moving horizontally: `vy < 0` gives `SwimSink`, `vy > 0`
        `SwimFloat`;
   3. rolling gives `SafetyRoll`;
   4. sliding gives `CrouchSlide`, played as a one-shot action;
   5. crouching (or forced crouching): `CrouchWalk` or
      `CrouchWalkBackward`, or `JumpCrouch` while jumping or falling;
   6. jumping: `Jump` when not moving horizontally; otherwise sprinting
      gives `JumpSprint`, walking `JumpWalk`, else `JumpRun`. A jump
      animation that is already playing is kept;
   7. falling: `FallFar` when falling far, else `Fall`;
   8. on the ground, in this order:
      - mantling: `MantleUp`, one-shot;
      - sitting: `Sit`;
      - sleeping: `Sleep2`;
      - sprinting, or not walking while the controller reports a positive
        sprint amount: `Sprint`;
      - walking: `Walk` or `WalkBackward`;
      - otherwise `Run` or `RunBackward`;
   9. otherwise `Idle`.
4. **Climbing:** from the movement relative to the wall. Mostly
   horizontal movement gives `ClimbLeft` or `ClimbRight`. Mostly vertical
   gives `ClimbUp` when `vy > 0` and `ClimbDown` when `vy < 0`. A
   component counts as "mostly" when the other one is under 0.01.

## Mounted

On a mount whose controller is the client's mount controller:
sprinting gives `MountSprint`; walking `MountWalk` or
`MountWalkBackward`; else `MountRun` or `MountRunBackward`. Otherwise
`MountIdle`.

## Variation

Every animation choice resets a timer. After a random 2 to 10 seconds
of the same choice, the client picks the same animation name again.
This draws a new random variant from the set (sets can hold several
weighted animations), so long idles do not loop one clip.

## What our client needs

- Pick the animation with the order above, using the server's movement
  states for other entities, and the 120° rule for backward variants.
- Re-pick every 2–10 s so sets with several animations vary.
