# 51 · Creature aiming

How the official server (build 0.7.7) aims a creature's ranged attack: the
arc a thrown or shot projectile must follow to land on its target, which
of the two arcs it uses, and holding fire while a friend stands in the
way. Written from reading it and from probe runs of both servers on the
same seed; no code. Creature attacks are spec 46; projectiles are spec
44.

## What aiming knows of the projectile

When an Attack action of an instruction with an Aim head motion gets
ready (spec 46), it looks through the steps of the root interaction it
will run (the named one, else the held weapon's of its type) for the
first step tagged `AimingReference`. A projectile step there gives the
**ballistic data**:

| | newer kind (projectile config) | older kind (projectile asset) |
|---|---|---|
| speed | `LaunchForce` | the asset's launch force |
| gravity | `Physics.Gravity` | its gravity |
| up and down, sideways, forward | `SpawnOffset` y, x, z | its vertical, horizontal and depth offsets |
| forward turned with the pitch | `RotateSpawnOffsetByPitch` | its pitch adjust |

With ballistic data the aim solves for an arc; without (no tagged step, a
melee attack), it aims as for close combat (spec 46). The action waits one
turn after this, as before.

## Which arc

Two pitches send a projectile from the start to the target: a flatter one
and a higher one. The Attack's `BallisticMode` picks: `Short` (the
default) the flatter, `Long` the higher, `Alternate` each in turn (the
first time the flatter), `Random` either with even odds.

## The aim

Every turn the Aim head motion, aiming with ballistic data, works out:

- **the start**: the eyes, moved by the projectile's spawn offset turned
  with the head's current yaw (and pitch, when the offset turns with it),
  the same offset the launch uses (spec 44); not moved when the target is
  within 4 blocks of the eyes;
- **the point aimed at**: the target's position (its feet) plus, picked
  once per shot (when the target changed or after each attack), either a
  random point of its hit box (each axis between 10 % and 90 % of the
  box) or, with chance 1 − `HitProbability` when `Spread` is above 0, a
  miss: a random offset in a cube 2 × `Spread` × distance / 10 wide.
  `Spread` is 1 and `HitProbability` 0.33 unless the role says otherwise;
  the goblin lobber sets 0 and 1;
- **the solution**: with the horizontal distance shortened by the
  forward offset (unless that offset turns with the pitch), the pitches
  for speed v and gravity g over horizontal distance d and height h are
  atan((1 ± √k) / c'), with c = g / v², c' = c·d − 10⁻⁵ and
  k = 1 − c'² − 2(c·h − 10⁻⁵); none when k < 0. Without gravity the pitch
  is straight at the point. The yaw is straight at the point;
- **within 4 blocks**: straight at the point from where the projectile
  leaves (the eyes moved sideways along the line by the sideways offset,
  plus the forward one when it does not turn with the pitch, and down by
  the vertical one);
- **out of reach**: straight at the point, with no target (the attack then
  runs without the friendly fire check).

The head turns to the chosen yaw and pitch. With aiming time left, an
attack waits until the head is within 0.1 radians of both (a melee attack
looks at the yaw only, within its cone); without aiming time (the lobber)
it starts at once and the head keeps turning during the wind-up, so the
projectile leaves along the arc.

Leading a moving target (`Deflection`) solves a quartic in the flight
time; it is not described here (see "In Aerie").

## Holding fire

An Attack with `AvoidFriendlyFire` (true unless the role says otherwise;
goblin burners and maces and elite skeletons set it false), whose aim has
a target, does not start while a friend is in the way. The way is the
straight line (not the arc) from its eyes to the target's eyes, continued
past the target. A friend is a player or creature:

- nearer to the attacker than the target (squared distance below the
  line's squared length);
- of its own flock, or of a group the attacker's role takes no damage
  from (`DisableDamageGroups`; the lobber: `Goblin`);
- ahead of the eyes along the line, and whose hit box the line crosses.

Then the aim's solution is cleared and the action counts as done for this
turn: the creature aims again and tries again. The answer is kept per
target for 0.09–0.11 s, like line of sight.

## Rallying (beacons)

A goblin entering combat with another goblin near first rallies it: a
`Beacon` action sends a message to the creatures of its `TargetGroups`
within `Range` (64 unless set), about the entity in `SendTargetSlot` (the
sender itself without one), lasting `ExpirationTime` (1 s unless set), to
all of them or to `SendCount` picked at random. It can run only when the
slot holds an entity.

## Measured

Probe in adventure, seed 1796049298795, flat plains (x 5650, z −5004), a
goblin lobber spawned 10 blocks from the probe, three runs on each server:

- bombs left at 13–27° on Aerie (11 throws), 16–23° on the official server
  (6), rose 0.3–1.1 blocks and came down 0.6–1 block in front of the
  probe after 0.9–1.2 s, on both;
- both servers also threw now and then a bomb nearly flat (−2 to −3°)
  that reached the probe in 0.7 s;
- with 12 goblins frozen in a ring around the probe after the lobber had
  started throwing, Aerie's lobber threw 5 bombs before the ring and none
  in the 40 s after, while it kept aiming (head pitch 0.2–0.4).

## In Aerie

`aim.rs` holds the ballistic data, the arc pitches, the start offset and
the line test. In `brain.rs` the Aim head motion (`Aiming`) and the Attack
action follow the rules above; `world/npcs.rs` finds the projectile of an
attack (`ballistic`) through the `AimingReference` tag of the interaction
book. The `Beacon` action sends through the creature's beacon messages.
