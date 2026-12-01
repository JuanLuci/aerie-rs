# 22. Doors and blocks that change when used

A door is a block flagged as a door whose use interaction is the door
type (a block type of spec 18). Its positions are interaction states of
the block: closed (the default, and the two "close door" states), opened
in (`OpenDoorOut`) and opened out (`OpenDoorIn`); each state can have a
shape of its own, and a sound.

## Using a door

1. An open door closes. A closed door opens away from the player: out
   when the player stands in front of it (by the door's yaw, comparing
   the player's position with the block's centre), in otherwise. A
   horizontal door (a trapdoor) always opens in.
2. The state to switch to is named by where the door comes from: closing
   from opened in is `CloseDoorOut`, from opened out `CloseDoorIn`;
   opening in is `OpenDoorOut`, opening out `OpenDoorIn`.
3. The new state's shape must fit: each of its cells is empty, holds a
   block of no material (soft), or is part of this door. When it does
   not, a door that swings both ways tries the other way; when neither
   fits, the door switches to its `DoorBlocked` state (not when it was
   closing) and the step fails.
4. Soft blocks in the new shape's cells break, with their physics or soft
   drops at the middle of the cell's base.
5. The door switches state; the cells of its old and new shapes are
   updated.
6. The new state's sound plays at the middle of the door's closed shape.

## Double doors

The door next to it on its far side — one door width times two minus one
along the door's own x axis turned by its yaw — makes a double door with
it when it is a door of the same shape, turned the other way round, at
its base cell, in the state looked for.

- Before moving, a partner in the same state as the door must be able to
  go the opposite way; if it cannot, both ways are tried swapped, else
  the door is blocked.
- After the door moved, a partner in the opposite state of where the door
  was follows: the opposite way (a horizontal one the same way).
- The sound of a double door plays between the two.

## Other blocks that change when used

Doors are one case of a block whose use (or a held item's step aimed at
it) changes it. Four more block steps of spec 18 do it. All of them first
check their target like any block step (spec 18, "Block types").

### Change state

The step carries a map from interaction state to interaction state
(`default` names the block's first state, and a block without states is
in `default`). The target's current state is looked up; with no entry,
or when the state it maps to is not one of the block's states, the step
fails. Otherwise the cell takes the block of the new state with the same
rotation, without particles, and the new state's interaction sound plays
at the middle of the cell (`x + 0.5`, `y + 0.5`, `z + 0.5`) for every
player in reach, the user included. A state with no sound of its own
uses the block's own interaction sound; with neither, nothing plays. A
step flagged "require block placement" fails in worlds where placing
blocks is not allowed.

Examples: candles, torches and braziers that switch between lit and out
(`default` → off, off → on, on → off); a lantern recoloured by a crystal
held in the other hand (behind a block condition).

### Change block

The step carries a map from block to block. The target's block must be
a key (else the step fails); the cell becomes the mapped block with the
same rotation, as a player's change would (neighbours are checked for
support). The step's state carries the position, the new block and its
rotation. The step's own sound, if any, plays at the middle of the new
block for every player in reach except the user, whose client plays it
itself. With "require not broken", a broken held item fails the step.
Example: a hoe tilling grass and dirt into tilled soil.

### Block condition

The step passes when one of its matchers matches the target, else it
fails. A block without an item never matches. A matcher can ask for:

- a face: the face the client says it used must be the matcher's face,
  turned by the block's yaw and pitch unless the matcher says the face
  is static;
- a block: its item id, its interaction state (`default` for a block
  without one) and a tag, each only when given.

A matcher with no block part matches on its face alone. A creative
player whose place mode is not the default one never passes.

### Harvesting a crop

The step harvests the target when gathering is allowed and the block has
a harvest drop; otherwise it fails.

1. The harvest drops are rolled and given to the user as picked up
   (spec 12): what does not fit is thrown.
2. A crop whose farming settings name a stage set to use after a harvest
   (and whose starting stage set exists) goes back to the first stage of
   that set. For a stage that sets an interaction state, the cell switches
   to that state (keeping its rotation) and the stage's sound plays at
   the cell's corner (`x`, `y`, `z`, not its middle) for everyone in
   reach.
3. Any other harvestable block is removed.

No harvest sound plays. A berry bush in its last stage goes back to its
bare state and drops berries (and, by chance, a stick or more); it then
grows back over game time by its stage durations.

## In Aerie

`use_door` in the world; the asset side flags doors (and horizontal
ones) and gives each interaction state's sound, the block's own
interaction sound (as the state `default`) and, for a crop that grows
again, the state and sound of its first stage after a harvest.
`change_state`, `change_block`, `block_matches` and `harvest_crop` in the
world do the other block steps.

## Not done yet

The "blocked" animation's return to the closed state; doors opened by
creatures. Crops do not grow: a harvested bush stays bare. Only stages
that set an interaction state are followed after a harvest (stages that
place another block or a prefab are not); the change state step's
"update block state" setting is not read.

## Checked against the official server

A door and a trapdoor placed, opened and closed with a recorded use
chain: the same block changes cell by cell (states, parts, cleared
cells), the same sounds at the same points, the same chain states.

A double door (issue #40): two doors placed side by side with placement
chains, the second turned half round, then used from the first and from
the second, open and shut. On both servers: the same placements, both
doors moving together in one batch of block changes (the same states,
parts and rotations), the opening and closing sounds between the two
doors, and the same chain answers. With a solid block where the partner
swings, the pair opens the other way on both; with both ways blocked,
both doors switch to their blocked state on both.

A jungle candle and a berry bush in its last stage, placed with `/block
set`, used with an empty hand (two uses of the candle, one of the bush):
on both servers the candle goes to its off state with the off sound at
the middle of its cell, then back on without a sound; the bush goes back
to its bare state with the crop growth sound at the cell's corner, and
the same chain answers. The bush's drops are rolled: one berry on both,
plus a stick on the official server in that run (a chance roll).
