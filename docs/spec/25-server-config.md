# 25 - Server configuration, permissions and shutdown

What the official server keeps in its settings file, which of it Aerie uses,
and how the file, the command line, permissions, the management commands and
shutdown fit together. In prose: the reference was read, nothing is copied
from it.

## The file

The official server keeps one JSON object in `config.json`, in the folder it
is started from. It is versioned (the current version is 4); a file with an
older version is read, upgraded and saved again. Keys are written in
PascalCase. The settings Aerie has are:

| key | meaning | default |
|---|---|---|
| `Version` | the file's version number | 4 |
| `ServerName` | the name clients see in the server information | the official name; Aerie: `Aerie Server` |
| `MOTD` | the message of the day, sent in the same packet | empty |
| `Password` | the password asked of every player; empty means none | empty |
| `MaxPlayers` | how many players may be in the server at once | 100 |
| `MaxViewRadius` | the largest view radius, in chunks | 32 |
| `Defaults.GameMode` | the game mode a new player starts in (`Adventure` or `Creative`) | `Adventure` |

The official file holds many more keys (the default world, hardcore mode,
connection timeouts, rate limits, modules, mods, storage providers, the ban
list, backups, the world map, the update checker, a fallback server and
others). Aerie has none of those systems.

Other facts from the reference:

- A view radius outside 1 to 32 is not an error: the server warns and uses
  the nearest limit.
- A `MaxPlayers` of zero or less means no limit.
- A game mode written in a legacy style is read by name.
- The password is stored and compared as written, never hashed in this file.

## In Aerie

- The file is `config.json` in the folder Aerie is started from, or the
  path given with `--config`.
- **Missing file:** Aerie writes it with the defaults above. Only the keys of
  the settings Aerie has are written (the table, with `Defaults` holding just
  `GameMode`).
- **Existing file:** it is read. A key the file lacks is added with its
  default and the file is written again; if nothing lacks, the file is not
  touched at all. Every other key, known to the official server or not, is
  kept as it is, with its value and its place in the file, so a file from the
  official server is not damaged by running Aerie on it. A key with a value
  of the wrong type falls back to the default for the run (with a warning)
  and is left in the file as written. A file that is not valid JSON, or not
  an object, stops the start and is never overwritten.
- **Override order:** the file, then the command line for this run. Options
  are never written back. The options are `--name`, `--motd`, `--password`,
  `--max-players`, `--max-view-radius`, `--game-mode` and `--config`. An
  empty `--password` means no password. The official server's own options do
  not override these settings; the Aerie options do, as they did before the
  file existed.
- **Used for:** the name and message of the day go into the server
  information every player gets during setup; the password is the one asked
  after login; `MaxPlayers` is also in the server information, and is the
  limit below; `MaxViewRadius` times 32 is the view radius in blocks that the
  server tells each player when it enters the world (the official server
  does the same); `Defaults.GameMode` is the mode the built world starts
  players in. The file's own `Version` is not interpreted: Aerie neither
  upgrades nor downgrades it. The view radius a client asks for is clamped
  to `MaxViewRadius` for the terrain it is sent (spec 43) and the entities
  it sees (spec 34).

## Aerie's own settings

Aerie reads an `Aerie` object in `config.json`, a key the official server
does not have (and is not written by default):

- `SafetyNet` (true or false, default false). The official server ends the
  connection on some client requests that a desync or a client bug can
  cause (spec 14, `SetActiveSlot`). With the safety net on, Aerie answers
  or drops such a request and logs a warning instead, and disconnects (with
  the official reason) only a client refused more than 20 times within 10
  seconds. Off, Aerie behaves as the official server.

## Permissions

**The file.** The official server keeps who may do what in `permissions.json`,
in the folder it is started from (created as an empty object when missing).
It holds `users` (a UUID each, with `permissions`, a list of nodes, and
`groups`, a list of group names) and `groups` (a name each, with `parent` and
`permissions`; an older file may give a bare list of nodes). Names are checked:
a group name is a letter or digit followed by letters, digits, `_`, `:` or
`-`; a node is dot-separated words (letters, digits, `_`, `-`; after the first
word `*` is allowed too) with an optional leading `-`. A bad entry is skipped
with a warning. Older group names are read as the group they became: `op` is
the admin group, `adventure`, `adventurer` and `default` the adventurer group,
`creative` the world editor group.

**Groups.** Six groups always exist, each inheriting the one before it:
`hytale:None`, `hytale:Adventurer`, `hytale:Builder`, `hytale:WorldEditor`,
`hytale:ServerEditor` and `hytale:Admin`. The admin group holds `*`. A player
with no groups in the file is in the adventurer group. The file only stores
what differs from this: a user's groups and nodes, changed groups and new
ones.

**Which nodes a group has.** Besides the nodes the file gives it, a group has
every command that was put into it by the command's definition. A command is
in the group it names, or else in the group its parent names (the parent's own,
not the grandparent's); a command with neither is in no group, so only `*`
(admin) reaches it. A variant (the same command with other words, such as
`give <player> <item>`) is never put into any group, whatever it names: only
`*` reaches it, unless its node is the one of the command it belongs to. A
command's node is `hytale.system.command.NAME` for the server's own commands
(`hytale.universe.command.block` for `block`, `hytale.teleport.command.tp`
and `.warp`), the parent's node with `.NAME` added for a sub-command, and
the parent's node again for a variant; many commands name their node
(`hytale.command.give.self`, `.give.other`, `gamemode.self`, `.other`,
`teleport.all`, `spawn.self`, `warp.go`, `recipe.learn.other` and so on). The
commands Aerie has are in:

| group | commands |
|---|---|
| adventurer | `help`, `who`, `recipe list` |
| builder | `block set`, `gamemode` (self), `give` (self) and `give armor`, `player stats`, `player effect` (self forms), `player respawn` (self), `player zone`, `spawn` (self), `warp go`, `warp list`, `recipe learn`, `recipe forget` |
| world editor | `block` and its sub-commands (under it, one level), `player` and its sub-commands one level down, `player lives`, `tp` and `tp home/top/back/forward/history`, `tp world`, `spawn set`, `recipe` |
| admin | `player reset`, `tp all`, `spawn default` |
| none (admin only) | `kick`, `maxplayers`, `stop`, `op add` / `op remove`, `warp` itself, `warp set/remove/reload`, every variant of a command (`give <player> …`, `gamemode … <player>`, `spawn <player>`, `recipe … <player>`) and sub-commands two levels below a command that names a group (`player camera …`, `player viewradius …`) |
| no permission at all | `op`, `op self` |

**The check.** Asking whether a player has a node goes: the player's own nodes;
then for each group of the player the group's nodes from the file, the nodes
the commands gave it, and the same for each parent up the chain (at most 32).
In a set of nodes a deny (`-node`, `-*`, or a deny wildcard) wins over an allow,
the exact node is looked at before wildcards, the longest deny wildcard before
`*`, and the shorter allow wildcards (`a.*`, `a.b.*`) after it. A set that says
nothing hands the question on; no answer at all means no.

**Using a command.** The tree is walked as before (sub-command by the first
word, variant by the word count); where the walk stops the node must be
allowed: the player has its node and, unless the command was put into a group
of its own, the command above it is allowed too. The check comes after the
sub-command and variant are chosen and before everything else about that node
(a group's "not a sub-command" hints, `--help`, the number of words, the
types). A refusal is the chat line `server.commands.parsing.error.
noPermissionForCommand` without parameters. A command with no permission at
all is always allowed.

**What a player sees.** Usage text (a group called with nothing, a wrong word
count) and the `/help` page list only the commands, sub-commands and variants
the player may use; a command left with nothing to list says
`server.commands.help.noPermissibleSubCommand` under its name.

**Becoming an operator.** `/op self` (no permission needed) on a server started
with `--allow-op` puts the player in the admin group, or takes them out when
they already are (`server.commands.op.self.added` / `.removed`). Without the
flag it answers `server.commands.op.self.multiplayerTip` (parameters
`uuidCommand`, `permissionFile`, `launchArg`) and, for a player who is
already an operator, `server.commands.op.self.currentlyOpNote`. `/op add
PLAYER` and `/op remove PLAYER` (admin only) take a UUID or the name of a
player online (an equal name, else the shortest one it begins; anything else
is `server.commands.parsing.argtype.playerUuid.fail` with `input`). They
answer `server.commands.op.added` / `.removed` with `username` (bold text:
the name, or the UUID for someone offline), `.already` / `.notOp` when
nothing changes, and tell the player online `server.commands.op.added.target`
or `.removed.target`. A player who had no groups and is added to one is in the
new group alone; taking them out of their last group puts them back in the
default group. Every change is written to the file at once.

## Management commands

- **`/kick PLAYER`** (admin only): the player is the name (or the start of the
  name) or the UUID of a player online. Anyone else would be looked up in the
  game's profile service; a server without a login answers
  `server.commands.parsing.argtype.playerUuidLookup.noAuth` (`input`), and so
  does Aerie, which has no such service. They get a disconnect packet with the message key
  `server.general.disconnect.kick.reason` and the connection is closed. The
  sender gets `server.commands.kick.success` (`username`), or
  `server.commands.errors.noSuchPlayer` when nobody was disconnected.
- **`/maxplayers [--amount=N]`** (admin only): the amount is an option, not a
  word. With no amount it tells the limit
  (`server.commands.maxplayers.get`, `maxPlayers`; `.getInfinite` for zero or
  less); with one it sets it (`.set`, or `.setInfinite`). It is the same value
  as `MaxPlayers`: the server information new players get and the "server
  full" check use it from then on. The official server also writes the new
  value to `config.json`.
- **`/stop [--crash]`**, alias `shutdown` (admin only): answers
  `server.commands.stop.success`, then shuts down exactly as for Ctrl+C (the
  disconnect with the stopping key, save, exit); with `--crash` the process
  ends with a failure status.

## A full server

The official server checks the count when a connection reaches its
*authenticated* login handler, before the player is asked for anything. When
the number of players already in the world has reached `MaxPlayers`, the
connection gets a disconnect packet whose message is the translation key
`client.general.disconnect.serverFull` and is closed. The insecure
(development) login has no such check: a full server still lets those
players in. Aerie does the same: the check runs right after the version
check, only when Aerie has a server login and the client sent an identity
token.

## Shutdown

On Ctrl+C or SIGTERM the official server runs its shutdown: before the worlds
stop, every connected player gets a disconnect packet. The message is the
shutdown reason's own text when it has one; a signal has none, so players get
the translation key `server.general.disconnect.stoppingServer`. Then the
worlds are saved and the process ends.

Aerie: it stops accepting connections, queues that disconnect for every
player (the same key), gives the connections half a second to write it, then
saves what players carry (items, selected slots, stats, position) and the
block state with the same code that runs when a player leaves, closes the
endpoint and returns. Placed and broken blocks are written as they happen,
so they need nothing more.

## Not done yet

- The official server's other keys are only kept, not used.
- `/maxplayers --amount=N` changes the limit for the run only; the official
  server also saves it to `config.json`.
- Upgrading a file of an older version.
- The `perm` commands (groups, users, list, test, reload), `/setgroup`, `/op`
  for players who never joined by name, `/whitelist`, `/ban`: not present.
  Changes made to `permissions.json` by hand while the server runs are not
  read (the official server reloads on `/perm reload`).
- Commands outside Aerie's tree (`/pos`, `/perf`, `/setblock`, `/fill`,
  `/clear`, `/tp`, `/entity`) are not checked for permissions.
- Per-argument permissions (none exist for the commands Aerie has) and the
  command list sent to clients' tab completion are not sent.
- The `/help` page shows only the commands Aerie has, so its list is a part
  of the official one for the same player.
- A client with a login (an authenticated server): `/kick` of a player who is
  not online asks the profile service on the official server.

## Checked against the official server

- The key names, defaults and the sample file written by the official server
  were read from the reference and from a sample file: Aerie started on a
  copy of that file used its values and left it byte for byte as it was.
- Checked against the official server: the shutdown disconnect is byte for
  byte the same; with `MaxPlayers` 1 an insecure second player is let in on
  both. The refusal on the authenticated path is taken from the reference
  (comparing it needs an official server with its own login).
- Permissions, `/op`, `/kick`, `/maxplayers`: the same probe scripts were run
  on a private copy of the official server (its own folder, port and empty
  `permissions.json`, started with `--allow-op`) and on Aerie, and the
  decoded chat lines diffed (`tools/diff/state.py`): as a plain player,
  `who`, `help` and `op self` answer and every other command, every
  sub-command (valid or with a wrong word count) and `kick`, `maxplayers`,
  `stop`, `op add/remove` answer "no permission"; `/op` and a group called with
  nothing list only what the player may use; as an operator, `op self`
  (toggle), `op add/remove` (by name, prefix, UUID, unknown name, already,
  not an operator), `maxplayers` (tell, set to a number, to zero, wrong
  values), `kick` (a name, an unknown name, an unknown UUID, oneself)
  and the usual commands give the same lines. A second player kicked by the
  first got the same disconnect packet (decoded, field by field) and the
  connection closed on both; a player joining after `/maxplayers
  --amount=7` was told the same limit in the server information.
  The `/help` page for a plain player lists the same buttons for the commands
  Aerie has (the official list is longer). The shared official server was not
  used: it grants every player every command.
- `/stop` was run the same way (the private official server was the one
  stopped): the same reply line, the same decoded disconnect packet (the
  stopping key) and both processes ended after saving.
- Teleport, spawn, warp and recipe commands: a plain player and an operator ran
  every form (and wrong-word-count forms) on both servers; the chat lines are
  the same. A builder or world editor could not be tried (the official server
  has no command to set a group that Aerie has), so the group rules for those
  are from the reference and unit tests.
- Not compared: the "no permission" check with a deny node, a custom group or
  a parent set in the file (read from the reference, covered by unit tests
  only), and `/stop --crash`.
