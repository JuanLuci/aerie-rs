# Client 22 · Audio ducking

Ducking is how the official client turns some audio categories down while
other sounds play. These notes come from studying the official client and
contain no code. It builds on client-18 (sound events and categories).

## Rules

The rules are carried by `AudioCategoryDuckingRule`. Both `SoundEvent` and
`AudioCategory` have a `duckingRules` list. Each rule has:

- `targetAudioCategoryIndex`: the category to turn down.
- `duckingVolumeDb`: how far down. The client turns this into a linear gain
  `g = 10^(dB / 20)`, and uses 0 when dB ≤ −100. A gain that is not finite is
  treated as 1, and a negative gain is clamped to 0.
- `attackMs`, `holdMs`, `releaseMs`: these are milliseconds. Values that are
  negative or not finite become 0.
- `curve` and `releaseCurve` (`FadeCurve`): the curves for the way down and the
  way back.
- `priority`: higher wins (see "Combining entries").

Each category also has `maxDuckingDb`, the floor that ducking never goes below,
turned into a gain the same way.

## Ducker entries

Every category holds a set of **entries**, keyed by the duck's source:

| Source kind | Meaning |
|---|---|
| 0 | sound event |
| 1 | audio category |
| 2 | damage effect |
| 3 | stinger |

The key packs the source kind into bits 48–55 and the source id into the low
bits.

An entry has:

- a priority and a **target** gain;
- a **current** gain;
- a **start** gain (where the running phase began);
- a **release target** gain;
- the attack, hold and release times and a phase timer;
- the two curves;
- a **sustained** flag, true while its source is playing;
- a **phase**, one of Attacking, Holding, Releasing or Settled.

### When a sound with rules starts

For each rule whose target category exists, the entry for this source is added
to the target category, or updated if it is already there.

- **A new entry** starts with current = start = release target = 1, in the
  Settled phase, and not sustained.
- **An existing entry** takes the new parameters, and the timer is adjusted:
  - If it was attacking and the target changed, the attack restarts from the
    current gain.
  - Otherwise the remaining timer is cut down to the new length of the phase it
    is in: attack, hold or release. A Settled entry has no timer to cut.

Then the entry becomes **sustained**:

1. Start = current.
2. The phase becomes Attacking, with the timer set to the attack time.
3. If the attack time is 0, current jumps to the target and the phase becomes
   Settled.

### When the sound stops

The entry stops being sustained.

- If the hold time is above 0, the phase becomes Holding, with the timer set to
  the hold time.
- Otherwise the entry goes straight to Releasing, as follows.

### Entering Releasing

1. Start = current.
2. The timer is set to the release time.
3. The **release target** is chosen among the other entries in this category,
   leaving out entries that are themselves Releasing. Of those, take the ones
   that are sustained or below gain 1. Among them, keep the highest priority,
   and use the lowest current gain at that priority. With no such entry, the
   release target is 1.

So releasing one duck slides to whatever other duck is still holding the
category down, not straight back to full volume. With a release time of 0,
current jumps to the release target.

### Direct ducks

Damage effects (the low-health cut of client-20) and stingers do not use
attack. They set an entry straight to its target gain, sustained and Settled.
Turning one off starts Releasing with the given release time and curve.

## Per-frame update

Each frame, with `dtMs = dt × 1000`, every entry is updated unless it is
Settled and unchanged:

- **Attacking.**
  1. Timer −= dtMs.
  2. If the timer is still above 0: `t = (attack − timer) / attack` and
     `current = start + curve(t) × (target − start)`.
  3. Once the timer reaches 0: current = target and the phase becomes Settled.
- **Holding.** Timer −= dtMs. When the timer reaches 0, the entry enters
  Releasing.
- **Releasing.** The same as Attacking, using the release time, the release
  curve and the release target. When the timer reaches 0, current = release
  target.
- **Settled.** Nothing changes.

After updating, entries that are Releasing with an expired timer are removed.

## Curves

With `t` in [0, 1] (0 or less gives 0, 1 or more gives 1):

| `FadeCurve` | value |
|---|---|
| Linear | t |
| Logarithmic | log10(9t + 1) |
| Exponential | (10^t − 1) / 9 |
| SCurve | t² (3 − 2t) |
| EqualPowerSine | sin(t·π/2) when the gain goes up; 1 − cos(t·π/2) when it goes down |

"Goes down" means the phase's end gain is below its start gain.

## Combining entries

Each frame, a category's **duck gain** is computed:

- With no entries, it is 1.
- Otherwise:
  1. Look at the entries that are sustained or below gain 1.
  2. Keep the ones with the highest priority.
  3. Take the lowest current gain among them.
  4. Raise it to at least the category's `maxDuckingDb` gain.

Two ducks of the same priority do not multiply: the deeper one wins. A
higher-priority duck overrides a deeper one of lower priority.

### Hierarchy

A category's effective ducking is its own duck gain times its parent's effective
ducking, all the way up the `parentAudioCategoryIndex` chain. When a category's
duck gain changes, the effective values of its descendants are recomputed, and
their playing sounds pick up the new volume.

## Not traced

- `SoundEvent.bypassDucking`: the flag exists on sound events, but how it
  exempts a sound was not traced.
- Which stinger sounds are used.
