# 28 - Commands

How a chat line that starts with `/` is read, checked and answered. The
chat lines themselves (keys, parameter kinds and order) are in spec 29.

## How the official server reads a line

**Words.** The text after the `/` is split on spaces. Double or single
quotes keep spaces inside a word (the quotes stay in the word). `,`, `[`
and `]` are words of their own, and a backslash escapes `" ' , [ ] \`
(the character right after an escaped one is not looked at, so it cannot
end a word). Unbalanced quotes, a lonely backslash, an unknown escape, a
`[` inside a list and a `]` without `[` each have their own reply.

**Positional words and options.** Everything before the first `--name` is
positional; from there on, `--name=value`, or `--name value value`, is an
option and the words after it are its values. A positional word followed
by a `,`, or inside `[ ]`, is a list, and a command that does not take a
list answers "not a list" for it.

**The tree.** A command has a name (lower-cased for the lookup), aliases,
sub-commands, variants and required arguments. The first positional word
picks a sub-command by name or alias. A command with no matching
sub-command may have a variant: another form with a different number of
required words, picked by how many words there are. Groups (commands that
only hold sub-commands) print their usage when called with nothing and
answer with fuzzy suggestions when the first word is not a sub-command.

**Arguments.** Each required argument takes one word (a position takes
three). The type decides what is accepted and what the reply is: a whole
number, a decimal number, text, a block position (`~` marks relative,
numbers or `_`/`c` marks), a block, item or item quality by key (case does
not matter, the reply and the command use the real key), an online player
(a name, or the start of one), a game mode (`adventure`, `creative`, `a`,
`c`), the world (`default`), an entity stat. Options are matched by
exact name, else by the only name they begin, else by the only name that
contains them.

## Replies to a bad line

All are chat lines with keys (spec 29).

| situation | reply |
|---|---|
| no such command | `server.modules.command.notFound` with `cmd` = the whole line after `/` |
| word errors | `server.commands.parsing.error.unbalancedQuotes`, `invalidEscape` (`index`, `input`), `invalidEscapeForSymbol`, `cannotBeginListInsideList`, `cannotEndListWithoutStarting` (`index`), `endCommandWithOpenList` (`listEndToken`), `cantDoublePlaceSpecialTokens`, `tooManyListItems`, `allArgumentsInListNeedSameLength`, `notAList` (`name`) |
| a group with a word that is no sub-command | `…commandCollectionSubcommandNotFound` with `subcommand` and `suggestions`: the five best fuzzy matches of the names and aliases, each on its own line as `/group name`; ties keep the order of a Java hash set of those names |
| a group with nothing | `server.commands.help.usage`: ":", "  (", the "use help on any sub-command" key, ")", a new line and the usage of the whole group |
| wrong number of required words | `…wrongNumberRequiredParameters` with `expected`, `actual`, then a new line, `server.commands.help.usagecolon` with the short usage of the command that was reached, a new line, and `server.commands.help.useHelpToLearnMore` with the full command name |
| a word of the wrong type | `…argtype.integer.fail`, `double.fail`, `integerCoordinate.fail` (`input`), `…argtype.gamemode.invalid` (`input`, `suggestions`), `server.commands.errors.noSuchPlayer` (`username`), `…noSuchWorld` (`name`) |
| unknown block, item, item quality | `server.commands.notfound` (`type`, `id`, red) and then `server.general.failed.didYouMean` (`choices`, the five best fuzzy matches as a list) |
| unknown stat | `server.commands.entityStats.entityStatNotFound` (`name`) and the same "did you mean" |
| unknown option | `…couldNotFindOptionalArgName` (`input`) |
| option with the wrong number of values | `…wrongNumberOfParametersForArgument` (`argument`, `expected`, `actual`, `input`) |

The fuzzy score counts the letters of the typed text found in order in the
candidate (one point each, three for a letter right after the previous
match), best first. The short usage lists, for a command with variants or
sub-commands, each of them on its own line indented by depth, and for a
leaf its name followed by `<arg>` words (colour `#C1E0FF`) and `[--opt=?]`
words (colour `#7E9EBC`; a default shows its value, a flag has no `=`).

The order of the commands inside a hash set or map of the official server
decides ties, and the order of options in the usage text is the official
one, not the order they are declared in.

## `/who`

One line: `server.formatting.list.header` (`count`, `header` the world name
as text), the inline suffix key when there are at most four players, then
`server.commands.who.playerWithDisplayName` for each (`username`,
`displayName`), separated by the list separator key. More than four go one
per line (`list.row`). There is no `/list`: it answers "not found".

## `/help`

For a player it sends no chat line: it opens a page (a custom page packet)
with every command the player may use, sorted, the first one (or the one
named, by name or alias) selected. The page is built by interface commands:
a list of buttons, then for the selected command its name, sub-command
cards (three per row, with the usage and description key), variants,
aliases, permission, usage, parameters (required, optional, default, flag,
each with tag, type and description) and argument types with examples.
Buttons carry events (`Command`, `Subcommand`, `Variant`, `NavigateUp`,
`SendToChat`, `@SearchQuery`) the client sends back to change the page.

## `/world settings`

`/world` (alias `worlds`) holds `settings` (alias `ws`, only under
`world`), a group with one sub-command per world setting: `worldgentype`,
`worldmaptype`, `chunkstoragetype`, `ticking`, `blockticking`, `pvp`,
`timepaused`, `spawningnpc`, `spawnmarkers`, `freezeallnpcs`,
`compassupdating`, `playersaving`, `chunksaving`, `chunkunloading`,
`gamemode`, `gameplayconfig`, `pregenerate`, `keeploaded` and
`disabledfluidtickers`. Each takes the `--world` option. A plain setting
answers its current value when called with nothing, `set VALUE` changes it
and `reset` puts back the value a fresh world has; the replies are
`server.commands.world.settings.currentValue` (`worldName`, `currentValue`,
and the setting's display name as a message parameter), `displaySet` and
`displaySetDefault` (`worldName`, `newValue`, `oldValue`, display). The
region settings (`pregenerate`, `keeploaded`) take four numbers, and the
list setting (`disabledfluidtickers`) has `add`, `remove` and `clear`. The
world's name is `default`.

`gameplayconfig` takes any text: it is stored as typed and read back as
typed, whether or not such a configuration exists. What it changes is in
spec 15 ("Switching the configuration while the world runs").

## The command list for completion

The client completes commands from a list the server sends,
`CommandTreeSync` (238), and asks the server for argument values while the
player types.

**When.** Once when the player enters play: right after setup ends, before
the server tags (spec 05). Again whenever the player's groups change: `/op
self`, `/op add`, `/op remove`, and the group forms of `/perm`. A change to
a player's own permission nodes, to a group's nodes, or to the game mode
does not send it again.

**Which commands.** Every top-level command the player may run, in the
order of the official command table (an open hash table of 256 slots keyed
by the lower-cased name; the slot is the name's Java string hash, multiplied
by `0x9E3779B9`, folded with its upper 16 bits and masked; the table is read
from the highest slot down). Under each command, its sub-commands the player
may run, in their declared order. The rule is the one that decides running
(spec 25): a sub-command needs its own permission, and its parent's unless
it was put in a group of its own. Variants and options are not filtered.

**One entry** (a command or a sub-command):

- name, aliases (in Java hash-set order), description key;
- the usage text: `/` and the full path, then ` <arg>` for each required
  argument of the form with the most arguments (the command itself and its
  variants, sorted by how many arguments they have, a stable sort);
- the variants: empty when the command has none. Otherwise the command and
  its variants in the same order, each with its pattern (`<a> <b>`, or the
  command's own name for a form without arguments), its arguments, its usage
  text and its description. A group (a command that only holds sub-commands)
  is not listed as a form of its own when it takes no arguments;
- the sub-commands and, beside each, a hint: ` ...` when it has
  sub-commands or variants of its own, else its arguments as `<a> <b>`, else
  nothing;
- the required arguments of the command itself;
- the options: `--` and the lower-cased name, a hint (`=<name>` with the
  declared name; empty for a flag), the type id (none for a flag) and the
  description key;
- the suggestion overrides: absent unless an argument takes its suggestions
  from another type. The coordinate forms of `/tp` (not `/tp all`) suggest a
  whole position at `x`: start = the index of `x`, count 3.

**One argument:** its name, description key, the type's id, the type's name
key, and the number of values the type has: 2 for booleans, 4 for game modes
(`c`, `a`, `creative`, `adventure`), the number of keys for blocks, items and
item qualities, -1 for every other type.

**Type ids.** On the official server each type gets a random UUID at start
and the client only uses it to ask for values. Some types share one: the
single coordinates (decimal and whole) and the relative rotation; an online
player and a player looked up by name; text and the text lists. Aerie gives
each such group a fixed UUID of its own.

**Asking for values** (`ArgValuesRequest`, 239, a type id and the text typed
so far). The answer is `ArgValuesResponse` (247): the type id, at most 150
values, one `false` continuation flag per value, and whether the list is
complete (nothing was left out). No answer for an unknown id, an id longer
than 128 characters or a text longer than 256, or when the same type was
asked by that player less than 50 ms before. What each type answers:

| type | values |
|---|---|
| boolean | `false`, `true` when the text starts `false`, else `true`, `false` |
| game mode | `c`, `a`, `creative`, `adventure` that start with the text (any case) |
| one coordinate | `~` when the text is empty or starts with `~` |
| block position | `~ ~ ~` likewise, then the player's position rounded down (`x y z`) |
| position | `~ ~ ~` likewise, then the player's position with two decimals |
| player | the names of online players that start with the text (any case) |
| world | `default` when it starts with the text |
| block, item, item quality | below |
| numbers, text, UUIDs, rotations | nothing |

Blocks, items and qualities: with no text, the keys in asset order, the
first 150. Otherwise the keys that start with the text (any case), then those
that contain it, each group shortest first and then by name; then the keys
the text fits loosely (the fuzzy score of "Replies to a bad line" at least
the text's length), best first, equal scores in asset order.

## When a command runs

A world command runs on the world's thread during a tick: it makes its
changes and sends its reply there, and its block changes go out with that
tick's others, as their own packets. Something that changes the same
section in a later tick (a door used right after the reply) comes in a
packet of its own. Aerie queues the command lines it receives and runs
them at the start of the next tick, then flushes their changes at that
tick's end (issue #70).

## In Aerie

`commands.rs` holds the tree for the commands Aerie knows: `block` (all its
sub-commands, as usage; `set` and `setticking` run), `give` (self form,
other form, `armor` as usage), `gamemode` (both forms), `player` (the whole
tree as usage; `stats add/get/set/settomax/reset` run), `help`, `who`, and
the management commands `kick`, `maxplayers`, `stop` and `op` (spec 25, which
also says who may run what). It
splits the words, finds the command, counts and checks the words and
answers every failure above. A valid line is handed to `world.rs` with the
main spelling of the command, players by their real names and the options
Aerie understands. `/help` opens the page for the commands in the tree.

The list for completion (`command_list`) is built from the same tree, for
one player, from the nodes Aerie runs (`done`): a command appears when it,
one of its variants or one of its sub-commands runs; variants Aerie cannot
run are left out of the forms, and the usage and hints are worked out from
what is left. `suggest` answers the value requests. `world.rs` sends the
list at join and from `/op`, and answers 239.

The page builder `/help` uses is shared with the other custom pages
(spec 33).

`world settings gameplayconfig` (current value, `set`, `reset`) runs; the
other settings are in the tree (usage, wrong counts and types are answered)
but answer "not available". Only `settings` is in the tree of `world`.

Commands outside the tree (`/pos`, `/perf`, `/setblock`, `/fill`, `/clear`,
`/tp`, `/entity`) are passed on untouched: the official server answers
`/pos`, `/perf` and `/setblock` as unknown, and has other commands under
`/fill` and `/clear`; Aerie keeps its own for tests and tools.

## `/give` options `--quality` and `--metadata`

`--quality=KEY` names an item quality (any letter case); the stack then has
that quality as its override (spec 14). An unknown name answers
`server.commands.notfound` (type `ItemQuality`) and `didYouMean` with the
five best fuzzy matches. Ties in the fuzzy score keep the order of the
official asset map of qualities: an open hash table on the lower-cased
keys (31-multiplier hash, 32 slots, read from the last slot down).

`--metadata=TEXT` is read as a document (spec 14, "Reading a document") when
the command runs, after the item and the other options passed their checks.
A text with spaces or quotes must be written as a quoted word (with `\"`
for inner quotes: a quote taking its escape makes the next character skip
the escape check, so a backslash that comes right after an escaped quote
must be preceded by a character). A failure answers
`server.commands.give.invalidMetadata` with the reader's message as `error`
and gives nothing. Without a quality the stack has the item's own;
`--durability` is not read yet. The invalid escape answers
(`invalidEscapeForSymbol`) carry the character's code as a number.

## Not done yet

- `/give --metadata` whose whole value is a lone `,` or `]`: the official
  parser drops it as a list mark and answers with a wrong-number-of-values
  line (zero given); Aerie hands the character on and answers with the
  document reader's message.
- `--help` on any command (the long usage with argument types) answers a
  plain "not available" line.
- The page of `/help` lists only the commands in Aerie's tree (the official
  one lists all of its commands), uses its own page key, and the client
  events (clicks, search) are not answered.
- Forms the tree knows but Aerie cannot run: `player stats dump`, `block
  get`, … answer a plain "not available" line.
- The command list for completion holds only what Aerie runs, so it is a
  part of the official one. The order of the top level follows each name's
  first slot in the official table; where two names collide there, the
  official order depends on the other commands too.
- Values for blocks and items: equal scores, and the list for an empty text,
  follow the official asset maps, which Aerie does not reproduce (as for the
  "did you mean" lists).
- "Did you mean" lists for blocks, items and stats: the order of equal
  scores follows the official asset maps, which Aerie does not reproduce,
  so the lists can differ after the first entries. Item qualities are
  checked; their lists follow the official order (above).
- Everything for `/tp` (spec of the teleport family, issue 33).
- Permissions: see spec 25. Commands outside the tree are not checked.
- The other sub-commands of `/world` (`list`, `remove`, `prune`, `load`,
  `add`, `setdefault`, `save`, `pause`, `config`, `perf`, `tps`,
  `rocksdb`), so `/world` alone and a mistyped word list a shorter usage and
  fewer suggestions than the official server. The values of the provider
  settings (`worldgentype` …) are not checked as keys.
- Running the other `world settings` forms.

## Checked against the official server

`/world settings gameplayconfig` with nothing, `set` a shipped
configuration, a name that is no asset and the default's name in lower case,
`reset`, `--world=default`, an unknown world, missing and extra words, an
unknown option, `/world settings` alone and with an unknown word, `/ws`
(unknown at the top, as on the official server): the same decoded chat
lines, parameters and usage text on both servers.

Scripts of `cmd` lines (valid and invalid forms of each command, unknown
commands, missing, wrong and extra arguments, odd quoting, lists), run on
both servers and compared as decoded chat lines. Same keys, parameter names
and kinds, order, colours and children for every line of the tree except
the points under "Not done yet".

The list for completion (`tools/diff/tree.py tree`), types compared by name
since their ids differ: for a player with every permission, the 18 commands
Aerie has and their 66 sub-commands, entry for entry (382 lines the same);
for a player with eleven chosen nodes and a deny of everything else, the
whole list (8 commands, the same 4556 bytes). Both servers sent it again
after `/op add` and `/op remove` from another player. `/gamemode MODE
PLAYER` answers the same lines. Value requests (`tree.py values`) for game
modes, booleans, coordinates, positions, players, worlds, qualities, numbers,
text, UUIDs, blocks and items: 24 of 28 the same; the rest differ only where
asset order decides (above).
