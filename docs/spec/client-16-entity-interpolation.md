# Client 16 · Entity interpolation and the server tick clock

How the official client moves other entities smoothly between server
updates. Written from studying the official client; no code. Parts we
are less sure of are marked.

## The server tick clock

The time module keeps an estimate of the server's tick, as a fractional
tick number:

- **Tick rate.** It starts at the session's tick rate (30 per second
  until the server says otherwise). Afterwards it is smoothed each
  client tick: rate = 0.99 × rate + 0.01 × (1000 ÷ the average interval,
  in ms, between the last 20 server tick updates).
- **Advance.** Each client tick (1/60 s, client-08) the clock moves
  forward by rate × 1/60 ÷ the time scale.
- **Drift.** The client keeps the last 10 differences between the
  server tick it was told and its own clock. When their average is more
  than 0.1 tick away, the clock is pulled towards it by 5 % of the excess
  beyond that 0.1 deadband each tick (the stored differences are shifted
  by the same amount).

## The interpolation delay

Entities are drawn at **render tick = clock − delay**, where:

- the extra delay from the network is the measured ping (in seconds) ×
  rate × 1.5, in ticks. It is smoothed: it rises quickly (10 % per tick
  towards a larger value) and falls slowly (1 % per tick);
- delay = clamp(1.1 + that extra, 0, 8) ticks;
- the render tick never moves backwards: if the new value would be
  smaller than the last one, the last one is kept.

So on a good connection entities are shown about 1.1 server ticks
behind the newest update (about 37 ms at 30 ticks per second), and never
more than 8 ticks behind.

## Snapshots per entity

Each entity keeps the last **10 snapshots**: server tick, position, body
rotation and look rotation.

- A snapshot older than the newest one held is ignored. When there are
  already 10, the oldest is dropped.
- If more than 5 ticks passed since the previous snapshot, a copy of the
  previous state is first inserted one tick before the new one. This
  keeps the entity standing still through the gap instead of sliding
  slowly across it.
- The first snapshot is applied at once.

## Each client tick

For each entity other than the local player (and not one the player
rides or is attached to), the client:

1. remembers its current position, body and look rotation as
   "previous";
2. finds the two snapshots around the render tick and interpolates
   between them: linear for the position, spherical for the rotations.
   If the render tick is past the newest snapshot, the newest is used
   (no extrapolation). If it is before the oldest, the oldest is used;
3. stores the result as "current".

## Each frame

The drawn position and rotation are previous + (current − previous) ×
the interpolation alpha (client-08), so motion is smooth at any frame
rate.

## What our client needs

- Keep the server tick clock and the delay as above, and draw entities
  in the past by that delay. Snapping to each update, or lerping towards
  the latest position, looks jerky or laggy compared with the official
  client.
- Keep 10 snapshots per entity and handle gaps over 5 ticks.
