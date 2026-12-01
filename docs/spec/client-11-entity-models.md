# Client 11 · Entity models: scale, units and hitboxes

How the official client sizes an entity's model and its hitbox from what
the server sends. Written from studying the official client and its
shipped shaders; no code. Names in backticks are protocol fields.

## Where the model comes from

An entity's look arrives as a `ModelUpdate` component (in the entity's
first update, and again whenever it changes). It carries a `Model` and
an `entityScale`. The client uses the **`Model`** and ignores
`entityScale`: the server has already folded the entity's scale into
`Model.scale` (spec 37 for creatures).

When the model is set, the client copies from it:

- the **scale** (`Model.scale`), unless a client-side override is
  active, which replaces it;
- the eye height (`eyeHeight`) and the crouch, sitting and sleeping
  offsets;
- the hitbox and its pose variants (below);
- the detail boxes, particles, trails, attachments and light.

## Units

Model geometry (nodes, boxes, pivots) is authored in model units of
**1/64 block**. A model point p ends up at

    world = entity position + rotation × (p × scale / 64)

with `scale` as above. One kind of entity is drawn at twice its scale
(we did not identify which). Particles and trails attached to a model are scaled by the
same scale.

So a model with `scale` 1 that is 115 units tall is 1.8 blocks tall. A
client that divides by 32 instead of 64, or multiplies `Model.scale` by
`entityScale` again, draws everything twice as big (or worse).

## Hitbox

- If the model has a `hitbox`, it is used as is, in blocks, relative to
  the entity's position (feet).
- Without one, the default box is x and z from -0.25 to 0.25, y from 0
  to 0.5.
- Pose variants are built from it by raising only the top: crouching
  uses top + `crouchOffset`, sitting top + `sittingOffset`, sleeping
  top + `sleepingOffset`. Standing uses the box unchanged.
- When an override scale differs from the model's own scale, the hitbox
  is scaled by override ÷ model scale.

Targeting (client-05) and entity collision use these boxes.

## What our client needs

- Size models with `Model.scale / 64` per model unit, and never apply
  `entityScale` on top.
- Use the hitbox from the model (or the default above) for targeting
  and the debug view, with the pose variants.
