# 31 - Teleport

The teleport family of commands: `/tp` in all its forms, `/spawn`, `/warp`
and the per-player teleport history. What the official server does, and
what Aerie does the same way. In prose: the reference was read, nothing is
copied from it.

## What the official server does

**One moving primitive.** Every command ends by moving a player to a
position and a rotation. A field of the target that is "not a number"
means "leave this as it is". The moved player's client gets a
`ClientTeleport` (a teleport id that counts up per player, the new
position, body rotation and head rotation, and a flag that clears its
velocity). Other players see the new transform of that entity.

**The client confirms.** The client answers a teleport with a movement
packet that carries the teleport id and where it now stands. Until it has
confirmed every teleport it was sent, the server ignores the position and
rotations the client reports, because they describe the place it was moved
from. A confirmation counts when it names the oldest unconfirmed teleport
and the place is the one sent (within a small tolerance that grows with
the size of the coordinates, since the client keeps 32-bit floats).

**Words.** A coordinate is a decimal number read the way Java reads one:
optional spaces and sign, digits, a point, an exponent, a trailing `f` or
`d`, `NaN`, `Infinity`. Marks in front: `~` relative to where the player
stands, `_` the height of the ground at that column (plus the number),
`c` the number is in chunks (times 32). A rotation word is in degrees,
and `~` anywhere in it makes it relative to the current head rotation.
An option is `--name=value`; a bad number answers with the parse-failure
message naming the word. The command tree (names, aliases `teleport`,
permissions, argument types, usage lines) is spec 28's.

**`/tp` forms**, chosen by the number of plain words:

- `x y z [--yaw= --pitch= --roll=]`: moves the sender. Without rotation
  options the rotation stays (the body keeps its pitch and roll, the yaw
  is the head's); with any, the missing ones stay and the answer is the
  "with look" message that prints the three angles in degrees.
- `player x y z [options]`: the same for another player (the answer goes
  to the sender; the moved player is told nothing).
- `player`: the sender goes to that player, facing as it faces.
- `player target`: the first goes to the second; the sender is told.
- `all x y z [options]`: every player in the world goes there; each one
  gets a notification naming the sender, and the sender one summary line.
- `home` and `world [--player=]`: to the world's spawn point, facing the
  spawn direction. `top`: straight up above the highest solid block of the
  player's column (two above its top), keeping the rotation.
- `back [--count=N]`, `forward [--count=N]`, `history`: see below.

A `y` made of `_` finds the ground of its column and says "No ground found"
when there is none. A player name nobody carries answers with the "no such
player" family of messages (which one depends on the form).

**History.** Each player has two lists: places it was before a teleport
(newest first, at most 100) and places it came back from. Every teleport
of a player records where it stood, with a label that says why ("Teleport
to (x, y, z)", "Home", "Warp 'name'", "World default" ...), and clears the
forward list. `back` and `forward` take `--count` entries (default one;
zero or less is an error line, a word that is no number counts as one),
go to the last one taken, push where the player stood on the other list,
and tell how many are left each way. `history` prints the two sizes or an
"empty" line. The history ends with the player's session.

**`/spawn [player] [--spawnIndex=N]`**: to the world's spawn. The world has
one spawn point, so any index but 0 gets two lines: the index is not
found, and out of range. The form that names a player says so in its
answer even when the player is the sender.

**`/warp`**: a named place, kept in a file that survives restarts.
`set NAME` saves the sender's position and head rotation (the four words
`go`, `list`, `remove`, `reload` and `set` are refused as names), `NAME` or
`go NAME` goes there, `remove NAME`, `reload` re-reads the file, and
`list --page=N` prints eight warps a page, newest first, with page number
checks. Names compare without case. `list` with no page opens a window
for a player.

## In Aerie

`teleport.rs` holds the logic (words, moves, history, warps, the command
bodies) behind a small `Host` trait that `world.rs` implements, with the
one hook in the movement handler that holds back the client's report until
its teleports are confirmed. The tree, usage lines and argument types are
in `commands.rs`. History lives in memory per player; the warps are in a
text file next to the world's blocks.

The spawn point is the built world's (16, 66, 16) facing 3 pi / 2.

## Not done yet

- **`/warp list` without a page** opens a window on the official server;
  Aerie answers with a line pointing at `--page=1`. Needs the window
  system for custom pages.
- **Ground height (`_`, `/tp top`)** is the height of Aerie's own terrain,
  so the numbers differ from the official world's. The rule is the same.
- **What other players see.** Aerie sends the new transform at once and
  then again for each movement packet the moved client sends; the official
  server sends fewer updates. The positions and rotations are the same.
  This is the general movement echo, not the teleport.
- **The spawn teleport at join** carries no rotation in Aerie (join, #73).
- The official server also tells everybody when a player joins or leaves;
  not part of this system.

## Checked against the official server

The probe ran four command lists (about 170 lines: every form with
absolute, relative, chunk, ground and malformed words, rotation options,
history, `/spawn`, `/warp`) with one player, and a list of 25 lines with a
second player that stands still, on both servers. The chat answers (message
keys and parameters), the `ClientTeleport` packets (id, coordinates,
rotations, flags), the notifications and the other player's received
teleports match, apart from the points above.
