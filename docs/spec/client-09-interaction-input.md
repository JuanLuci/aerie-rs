# Client 09 · From input to interaction chains

How the official client turns button presses into interaction chains
and sends them to the server. Targeting and the prompt are in client-05,
prediction in client-04, the chain model itself in spec 18. Written from
studying the official client; no code. Names in backticks are protocol
or asset fields.

## When it runs

Everything here runs in the interaction module's tick, 60 times per
second (client-08), right before the queued syncs are sent. Nothing is
started from the input event itself: a click is noticed by the next
tick.

## Buttons and interaction types

While the player controls their own character and is alive, each tick
checks these bindings, in this order:

| binding | `InteractionType` |
|---|---|
| primary (attack, break) | Primary (0) |
| secondary (place, block) | Secondary (1) |
| ability 1 to 4 | Ability1 to Ability4 (2 to 5) |
| use | Use (6) |
| pick block | Pick (7) |
| dodge | Dodge (24) |

The same tick also checks the passive types, which need no button:
`Held` (21) for the main-hand item, `HeldOffhand` (22) for the off-hand
item, and `Equipped` (23) once per equipment slot (with the slot index).
Each starts a chain when that item's interactions include the type and
the rules allow it (a chain of that type already running normally
blocks a second one). Pressing a hotbar key
(1 to 9) starts `SwapFrom` (14) for the slot being left; only the first
pressed key counts in a tick.

While the player is dead, none of this runs; a press goes to the
character controller instead.

A type is handled at most once per tick. Before starting it:

- interface state can block input (for example an open screen that
  owns the mouse); then nothing starts;
- the player's current effects can disable a given interaction type
  (one game mode skips this check; we believe Creative);
- the binding must be pressed this tick or still held.

## Fresh click or held

- **Fresh click** (the button went down this tick): try to start a chain.
- **Held** (still down from an earlier tick): try to start a chain again
  only if nothing has asked for a new click. A new click is required
  when:
  - the root interaction that last ran for this type has
    `requireNewClick`, or
  - the held item or the active hotbar or utility slot changed since the
    last chain of this type started (the client remembers, per type, the
    item id and both slot indices of the last chain).

  The next fresh press clears the requirement.

So holding the primary button keeps breaking blocks or swinging the same
weapon, but switching item while holding stops until the next press.

## Starting a chain

1. **Root interaction.** Find the root interaction id for the type, in
   this order:
   1. the player entity's own interaction map (the `interactions` of the
      last `InteractionsUpdate` component the server sent for it): an
      entry for the type wins;
   2. if that component had `overrideAll`, stop: no root;
   3. with an item in hand: the item's interactions for the type. If the
      item has no entry for the type there is **no** root (no fallback to
      the empty hand);
   4. with an empty hand: the unarmed interactions the server sent
      (`UpdateUnarmedInteractions`) for the type.

   So Use (and every other type) comes from the item or the hand, not
   from the block aimed at; block-specific behaviour (opening a door,
   picking berries) is reached through the root's operations, which read
   the targeted block. No root: nothing happens (the client logs "no
   interactions defined"). A root with no operations is rejected.
2. **Rules.** The new chain is checked against the chains already
   running (the root's `rules`, spec 18). If refused: when the root's
   `clickQueuingTimeout` is above 0 and this was a fresh click, the click
   is queued (below).
3. **Cooldown.** If the root's `cooldown` is not ready: a fresh click
   flashes the root's binding in the HUD (hotbar and utility slots) and is
   queued when `clickQueuingTimeout` > 0; a held click does nothing.
4. **Chain data** (`InteractionChainData`): `entityId` of the targeted
   entity (or -1), `blockPosition` of the targeted block (client-05),
   `hitLocation` and `hitNormal` of the ray hit, `hitDetail`, and
   `targetSlot` (the equipment slot for `Equipped`, otherwise
   int.MinValue).
5. **Chain id.** A counter per session: incremented for each new chain,
   and back to 1 if it would overflow.
6. The chain is created, marked as started on the client, and its first
   operations run at once (this is where prediction happens, client-04).
   If the root has `requireNewClick`, holding this type no longer
   retriggers it.

## The click queue

A queued click remembers its type, when it was made, the timeout, and
the equipment slot. Each tick, when **no chain is running**, the client
walks the queued clicks: one whose age (scaled by the game's time
scale) is still within its timeout starts its chain (as a fresh click),
and is removed. A click queued again for the same type before it fires
restarts its timer. This is what makes a click during an attack
animation still register right after it.

## Sending

Every chain that starts, changes state, or produces sync data adds a
`SyncInteractionChain` to a queue. At the end of the tick the queue is
sent as one `SyncInteractionChains` packet. At most 128 entries are kept
per packet; the rest are dropped (with a log line).

Fields of `SyncInteractionChain` as the client fills them:

- `activeHotbarSlot`: the hotbar slot the chain started with;
- `activeUtilitySlot`, `activeToolsSlot`: the current ones;
- `itemInHandId`, `utilityItemId`, `toolsItemId`: the ids of those items,
  sent only on the chain's first sync (later syncs leave them null);
- `initial`: true on the first sync of the chain, false later;
- `desync`: whether the client's chain no longer matches the server's;
- `overrideRootInteraction`: always int.MinValue (no override);
- `interactionType`, `chainId`, `equipSlot`;
- `forkedId` for a forked chain, `data` the chain data above;
- `state`: the chain's current state;
- `newForks`: syncs for forks started since the last sync (nested);
- `operationBaseIndex` and `interactionData`: the per-operation sync data
  produced since the last sync.

## What our client needs

- Poll bindings in the 60 Hz tick and send one batched
  `SyncInteractionChains` per tick.
- Map the Use button to type 6 and start a chain for it through the
  same path as primary and secondary. A Use button that only sends a
  prompt or a block-specific packet will do nothing on the official
  server.
- Implement held retriggering with the new-click rules, and the click
  queue, or attacks feel unresponsive (clicks during a swing are lost).
- Check `Held`, `HeldOffhand` and `Equipped` every tick, so items with
  passive behaviour work.
