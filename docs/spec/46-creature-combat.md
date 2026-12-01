# 46. Creatures in combat

What a creature's behaviour (spec 41) needs, beyond its sensors and
motions, to fight as it does on the official server: what it holds, the
world clock, its kills, how its attacks pick their swings and when an
attack is over. Intelligent roles (skeletons, goblins, trorks) rely on all
of them; without them they never reach their attack.

## What a creature holds

A creature with a behaviour has a small inventory of its own:

- a **hotbar** of `HotbarSize` slots (3 by default, at least 3 and at most
  8) with one active slot, the first at the start;
- **off-hand slots**, `OffHandSlots` of them (none by default, at most 4),
  with one active slot or none (-1), `DefaultOffHandSlot` at the start.

The role's `HotbarItems` and `OffHandItems` fill the slots in order (an
item that is not known leaves its slot empty; a drop list entry is not
rolled yet, see `differences.md`). What it holds in its hands is the
active hotbar slot's item and the active off-hand slot's item. When either
changes, its equipment is sent again to the players who see it, in that
tick's entity update. Its attacks use the active hotbar slot.

### Inventory actions

An `Inventory` action has an `Operation` (`Add` by default), an `Item`, a
`Count` (1), a `Slot` (0) and `UseTarget` (true: it acts on the entity its
instruction's sensor found; false: on the creature itself).

It can run when it may act on someone (with `UseTarget`, the sensor found
a position) and it has an item, or its operation needs none
(`ClearHeldItem`, `RemoveHeldItem`, `EquipHotbar`, `EquipOffHand`). With
`UseTarget` and no target entity it does not complete. An unknown item
completes and changes nothing.

| operation | does |
|---|---|
| `EquipHotbar` without item | makes `Slot` the active hotbar slot, if it is one |
| `EquipHotbar` with item | puts the item in `Slot` and makes it active |
| `SetHotbar` | puts the item in `Slot`, the active slot unchanged |
| `EquipOffHand` without item | makes `Slot` (-1: none) the active off-hand slot |
| `EquipOffHand` with item | puts it in the off-hand `Slot` and makes it active |
| `SetOffHand` | puts it in the off-hand `Slot` |
| `Equip` | holds the item: the slot holding it becomes active, else it goes to the first empty slot (the first slot when none) |
| `Add` / `Remove` | adds `Count` to a slot with that item or the first empty one / takes `Count` away, from the first slot on |
| `RemoveHeldItem` | takes `Count` from the active slot's stack |
| `ClearHeldItem` | nothing in the hand: an empty slot becomes active, else the first slot is emptied and made active |

State transitions often hold such actions ("equip the weapon when
entering combat"); a transition runs its actions one after the other, so
an action that could never run would keep the creature in the transition.

## The clock

`Time` sensors read the world clock as it is at the start of the
creatures' tick: the day progress, or the scaled day time (the night
halves and the day stretched to their real shares) when the sensor scales
it, which it does by default. A role's waking period (`[0, 24]` for a
skeleton scout, `[6.01, 17.99]` for most) decides whether it sleeps; a
night-time sensor makes skeletons and trorks take a torch in their off
hand.

## Kills

When a creature's hit (its own or its projectile's) kills a player or a
creature, the kill and the victim's position are kept for the killer's
next behaviour tick, and forgotten after it, as the damage it took is.

A `Kill` sensor matches while there is such a kill: of the entity in its
`TargetSlot` when it has one, else of any. It gives the victim's position
(no entity) to its instruction. Goblins laugh at what they killed this
way.

A dead player is no target: sensors that look for entities skip it, and a
remembered target that died is forgotten. A creature that killed its
target goes back to its idle states.

## Attacks

### Swings in a row

A chaining step picks one of its branches. A player's client chooses; a
creature, which has no client, chooses as a client would:

- each chaining step (by its chain id, else by its own interaction) keeps
  the branch it took last, 0 before the first time;
- the next branch is the one after it, back to the first past the last;
- back to the first also when more than the step's `ChainingAllowance`
  seconds have passed since any chaining step of this creature last ran
  (never on its first);
- the step finishes at once and goes on with that branch.

So a goblin scrapper's club combo starts on its second swing and its
fourth swing in a row is the overhead one (`Next` lists three side swings
and the overhead swing).

### When an attack is over

An attack keeps the creature busy until its pause (drawn from the
action's `AttackPauseRange` when it starts) has run down and its own
chain has ended. The chains its projectiles run when they hit or land do
not count: a scout draws its next arrow while the last one still flies.

## Names

A creature is named by its role's `NameTranslationKey` where a message
names it (a death message, the kill feed); a role without one by its role
name.
