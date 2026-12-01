# Client 05 · Interaction target and the "Use" prompt

How the official client decides, every frame, what the player is
pointing at, how far it reaches, and when it shows the interaction
prompt. The official client is a desktop client with a centre crosshair;
the last section says what a touch client needs to reproduce. Written
from studying the official client; no code. Names in backticks are asset
or protocol fields.

## Reach

The reach R is chosen each frame:

1. Normally, from the client's settings: **5 blocks in Adventure, 10 in
   Creative** (an Adventure option to place at range uses its own
   setting, also 5 by default; an active builder tool uses the tool's
   reach).
2. If no builder tool is active and the held item has an interaction
   configuration with a `UseDistance` table, the table's entry for the
   current game mode replaces it. The server's defaults are Adventure 5
   and Creative 6. A table without an entry for the mode gives a reach
   of 0 (nothing can be targeted).
3. In third person the camera's distance behind the player is added, so
   the reach is still measured from the player.

## The ray

From the camera position along the view direction, through block
cells in order (voxel traversal), up to R:

- empty cells are skipped;
- cells that hold only a fluid are skipped: the player targets through
  water to the block behind it, never the water itself;
- a cell with a block is hit only if the ray hits one of the block's
  hitbox boxes (`HitboxType`, rotated with the block, quarter turns
  about the cell centre). Cells whose hitbox the ray misses (the open
  part of a stair, a torch's empty space) are passed through;
- for a filler cell of a multi-cell block, the hit is reported for the
  owner block: owner cell = cell − filler offset (three signed 5-bit
  values, x bits 0–4, z bits 5–9, y bits 10–14), owner's block id and
  rotation.

The result keeps: the hit cell, the owner cell, the exact hit point and
face normal, block id, rotation and the hitbox used.

Then entities are tested along the same ray, but only up to the block
hit's distance (or R if no block was hit). The nearest entity in that
range wins over the block.

## Target kinds

- **Entity**, if an entity was hit within R (distance from the camera
  to the entity hit point).
- **Block**, if a block was hit within R.
- **Nothing** otherwise.

Only a block target draws the selection outline (spec client-01).

## The prompt

The crosshair prompt (block or entity name plus an action text) is
shown:

- for a **block** target, when the block type has a `Use` interaction
  in its `Interactions` and that interaction is usable from the client,
  or when the block is harvestable (`Gathering.Harvest`) and the held
  item allows it. The action text is the block's `InteractionHint`
  (a translation key) or, if it has none, the generic key
  `server.interactionHints.generic`. The name shown is the block's item
  name;
- for an **entity** target, when the entity is marked interactable; its
  own hint text or the generic one.

There is no prompt for plain blocks you can only break or place
against. The prompt is cleared as soon as the target changes or leaves
reach.

## What a touch client needs

- Keep the same centre ray (a fixed reticle) for targeting: the
  official client never targets the touched point. Tapping elsewhere
  should not change what "Use" acts on.
- Show a "Use" button exactly when the prompt above would show, labelled
  with the same hint text; pressing it runs the target's `Use`
  interaction (block or entity) as the desktop key would.
- Break and place act on the same target: break on the hit cell's
  owner block; place against the hit face.
- Keep the reach rules (5 / 10 / item `UseDistance`); on a phone the
  camera is usually third-person, so remember to add the camera
  distance.

## How to check

1. **Reach.** Adventure, no item config: a block 4.9 blocks away is
   targeted, 5.1 is not. Creative: 9.9 targeted. Held item with
   `UseDistance` {Adventure: 3}: a block at 3.5 is not targeted.
2. **Missing mode.** Held item with `UseDistance` {Creative: 6} in
   Adventure: nothing is targeted.
3. **Water.** Looking at stone under 2 blocks of water: the target is
   the stone, not the water.
4. **Hitbox.** Ray through the open quarter of a stair hits the block
   behind it.
5. **Filler.** Ray hitting the top cell of a door reports the door's
   bottom cell as owner, the door's id and rotation.
6. **Entity priority.** An entity at 3 blocks in front of a block at
   4 blocks: target is the entity; entity at 5 behind a block at 4:
   target is the block.
7. **Prompt.** A chest (has `Use`) shows the prompt with its
   `InteractionHint`; a block with `Use` and no hint shows the generic
   key; stone shows none.
8. **Third person.** With the camera 4 blocks behind, a block 4.5
   blocks from the player (8.5 from the camera) is targeted in
   Adventure.
