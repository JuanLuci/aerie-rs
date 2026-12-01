# Client 17 · Sending the player's movement

When and how the official client sends `ClientMovement`. Written from
studying the official client; no code. Names in backticks are protocol
fields.

## When

The network module's tick (60 per second, client-08) checks the local
player and sends at most **one `ClientMovement` per tick, only when
something changed** since the last one sent:

- the position;
- the body orientation;
- the look orientation;
- the movement states;
- whether the player is mounted, and, while mounted, the rider's
  movement states.

When nothing changed, nothing is sent. Standing still costs no
packets.

The packet goes into the outgoing queue unless that same packet object
is already queued.

## What

Only the parts that changed are filled; the others stay null:

| field | when | value |
|---|---|---|
| `absolutePosition` | position changed | the feet position (the client keeps it as 32-bit floats, sent as doubles) |
| `bodyOrientation` | body rotation changed | yaw, pitch, roll |
| `lookOrientation` | head rotation changed | yaw, pitch, roll |
| `movementStates` | states changed, or the player just stopped being mounted | all the movement state flags |
| `riderMovementStates` | mounted and the rider's states changed (or just mounted) | the rider's flags |
| `mountedTo` | always | the id of the entity ridden, or 0 |
| `wishMovement` | when the input asks to move (its length > 0) | the wished movement vector |
| `velocity` | always (whenever a packet goes) | the current velocity |

`relativePosition` is never used: the official client always sends the
absolute position. `teleportAck` is sent separately, in answer to the
server's teleport (spec 32).

When the player rides a mount, the position, body and comparison come
from the mount entity instead of the player.

After sending, the client remembers the sent position, rotations and
states for the next comparison, and restarts a timer used for the
movement-sending statistics.

## What our client needs

- Send from the 60 Hz tick, only on change, with only the changed fields
  filled, and never more than one per tick.
- Always use `absolutePosition`.
