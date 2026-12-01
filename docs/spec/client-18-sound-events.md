# Client 18 · Playing sound events

How the official client turns a `SoundEvent` (sent by the server in its
asset updates) into sounds, layer by layer. Written from studying the
official client; no code. Names in backticks are protocol fields. Parts
we are less sure of are marked.

## The data

A `SoundEvent` has an overall `volume` and `pitch`, `maxInstance`,
`preventSoundInterruption`, the distances `startAttenuationDistance` and
`maxDistance`, `spatialBlend`, an `audioCategory`, ducking rules, and a
list of `layers`. Each `SoundEventLayer` has:

- `volume`, `startDelay`, `fadeIn`, `looping`;
- `probability` (percent), `probabilityRerollDelay`;
- `roundRobinHistorySize`;
- `randomSettings`: `minVolume`, `maxVolume`, `minPitch`, `maxPitch`,
  `maxStartOffset`;
- `files`.

The client turns these into its own per-event and per-layer records
when the assets arrive. A layer whose file is missing is skipped with a
log line ("Missing sound asset").

## Playing an event

Every layer of the event is started on its own.

### 1. Probability

A random number r in [0, 100) is drawn. If `probability` < r, the layer
does not play this time:

- a non-looping layer stays silent;
- a looping layer normally waits `probabilityRerollDelay` seconds and
  draws again (one kind of request skips the retry; we did not identify
  which).

A layer with probability 100 always plays.

### 2. Choosing the file

- One file, or `roundRobinHistorySize` < 1: a file chosen uniformly at
  random.
- Otherwise: the client remembers, per event and layer, the last
  `roundRobinHistorySize` files played (a ring). It picks uniformly
  among the files **not** in that history. If every file is in the
  history, it picks among all of them. The chosen file is pushed into
  the history.

### 3. Volume, pitch and start

- **Volume:** a random value in [`minVolume`, `maxVolume`] × the
  category's current volume × the event's volume, clamped to
  [0.001, 2].
- **Start offset:** a random value in [0, `maxStartOffset`] seconds into
  the file.
- **Pitch:** the event's pitch with the layer's random pitch range
  applied (we believe uniformly between `minPitch` and `maxPitch`).
- **Fade-in:** if `fadeIn` > 0, the volume ramps up over that time,
  never longer than the time the caller allows.
- `looping` layers loop; others play once.

The sound is placed in the 3D world with the event's attenuation
(`startAttenuationDistance` to `maxDistance`) and `spatialBlend`, routed
to its audio category (volume, ducking), and registered so that
`maxInstance` and `preventSoundInterruption` can be enforced.

## Distance attenuation

The audio device uses OpenAL's **linear, clamped** distance model. Each
3D source gets its event's `startAttenuationDistance` as the reference
distance and `maxDistance` as the maximum distance, so its gain is:

- 1 within `startAttenuationDistance` of the listener;
- falling linearly to 0 at `maxDistance`;
- 0 beyond it.

The listener follows the camera (position and orientation) every frame
(client-08's final audio update).

## Block and item sound sets

Sounds of blocks and items are reached through a sound set: the set maps
an event kind (break, hit, build, walk and so on) to a sound event
index. A missing entry plays nothing (logged as "Sound set does not
contain a definition for ..."). For repeating kinds, a random interval
between the set's minimum and maximum is drawn for the next repeat.

## What our client needs

- Play every layer of an event independently, with the probability and
  round-robin rules above. A client that plays only the first file of
  the first layer sounds repetitive compared with the official one.
- Randomize volume, pitch and start as above, and clamp the volume.
