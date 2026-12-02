# 21. Blocks that hold items

A chest is a block with an item container as its block state (spec 20):
a number of slots given by the block (20 unless it says otherwise).

## Opening

The block's use interaction opens it (a block type of spec 18). For a
player without a window open on that block already:

1. The player's page becomes the bench page and a container window opens
   with the block's item id as its data and the container's slots as its
   inventory section.
2. The sound of the block's "open window" state plays at the block's
   centre.
3. When this is the first window on the block, the block switches to its
   "open window" interaction state (the lid opens for everyone).

Several players can have the same container open; each sees the others'
changes (the window is updated in the tick of the change).

## Moving items

Every slot takes and gives any item; the inventory moves of spec 14 work
between the player's sections and the window's.

## Closing

When a window closes: with no window left on the block, the block
switches to its "close window" state — unless the block is set to stay
open while empty and is empty — and the close sound plays at the block.

## The block goes

When the block is replaced by anything but one of its own interaction
states, its windows close and everything it held drops at the middle of
its base (x + 0.5, y, z + 0.5). A container block set over another
container takes its items instead.

## Loot

A container block with a drop list (its `ItemContainerBlock` component's
`Droplist`, as a world generator's block spawner entry gives it) is
filled when it comes into the world: the list is drawn once (the same
draw as a block's drops, spec 10), and each stack drawn goes into a slot
of its own. The slots are taken in a shuffled order: the slot numbers
0 to capacity - 1, shuffled from the last down (each swapped with one
drawn at or before it, `Random.nextInt(i + 1)`) by a `java.util.Random`
seeded with the three-value hash of the cell's x, y and z (the hash of
spec 36's weather draws). With the gameplay config's default the drop
list is then cleared, so it is drawn only once.

## In Aerie

Containers live in the world state per position, written with the block
state file of spec 20 (`@ x y z container <slots>`, a `slot` line per
filled slot); empty ones are not written. Block data comes from the
asset side: capacity, stay-open flag and the two state sounds.

Loot: the world generator keeps, with each column, the cells its block
spawners made into a container with a drop list. The draw is made the
first time the container is used (opened, or replaced: breaking a
never-opened one drops its draw), while its cell is still as generated;
nobody can see a container's slots before that, so this stands for the
official draw on load.

## Benches reading containers

A bench counts and uses the containers within its search box (spec 09):
every container block's main cell counts from the moment it is placed,
opened or not. Taking a bench's inputs from a container changes it as a
move would: players with it open see its slots change.

## Double chests

Two small chests side by side become one large chest through the
connected-block rules (spec 23): the placed cell takes the large block
and the other its second cell. Read in the reference: the official
placement replaces both cells' block data, so each small chest's container
goes away and drops what it held (as a removed container does), and the
large chest starts with an empty container of its own, larger capacity,
opened from either cell. Aerie does the same through its block changes:
both small chests' contents drop (the one whose cell becomes the large
chest's second cell too), and the large chest's container is made at its
main cell with the large block's capacity. Not compared live: `/block set`
does not join chests, and the probe places blocks only by command.

## Not done yet

Loot of a prefab's own containers (one asset has one); a container replaced by another one keeping
its items; a container carried as an item; windows of a player who
leaves; the slots over a block's new, smaller capacity dropping.

Opening is a step of the use chain: the page and the window go out while
the chain runs, so they come before the chain's own answer in the same
tick (in Aerie too, since #65).

## A window that stays only while its block does (#81)

A window open on a chest or a bench is checked against its block when the
player moves or is teleported, acts in the window, moves items, and when
the block at that position changes. It closes (the `CloseWindow` packet,
then the usual close steps: container block shown closed, bench block back
to default, queue cancelled, sounds, a structural input given back) when
the squared distance from the player's position to the block's corner is
over 49 (more than 7 blocks), or when the block there is no longer the
one it was opened on. Another interaction state of the same block counts as
the same block. A removed block's windows close through the same steps.

## Checked against the official server

A small chest placed, opened with a recorded use chain, two stones moved
in, closed (`chest` scenario with `tools/diff/chains.py` and the window
packets): the same page, window, sounds, block states, inventory and
window updates, and chain states.

A chest and a workbench each opened, then the block set to `Empty`, to
stone, and the player sent 20 blocks away (`goto`): the window closes on
both servers, with the same final player state, block states and chat.

A small chest holding 100 and 50 logs and 7 sticks in three slots, removed
(`/block set … Empty`) with its window open: the window closes and the three
stacks drop in the same tick at the block's bottom centre, spread by the
same small random push, on both servers. Reopening a chest after closing
it switches it back to its open state on both (when the open and the close
fall in one Aerie tick, only the final state goes out).
