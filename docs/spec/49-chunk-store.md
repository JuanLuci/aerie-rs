# 49 · The chunk store

Where Aerie keeps what players changed in the world, and how much of it is
in memory. Clients never see this: the official server has a format of its
own (region files of compressed chunks), and Aerie does not need to match
it. What must persist was taken from what the official server keeps with
a chunk: the blocks with their rotation and filler, the block health, the
support values, the fluids, the block state (containers, benches, beds),
and data other systems keep with the chunk (creatures, spawn markers).

## What a column keeps

Only what differs from the generated terrain (spec 40), which the
generator can make again. Per column (32 × 32 × 320), per section (32 × 32
× 32) that has something:

- **Blocks**: the changed cells, each with its block, rotation and filler
  (the offset to a multi-block block's main cell). An emptied cell is the
  block `air`. Blocks are kept by key, not by id, since ids move when the
  assets change.
- **Support values** (spec 10) that are not 0, decoration included.
- **Block health** (spec 12) of damaged blocks: the health left. The time
  of the last hit is not kept: a block read back starts healing 5 s later.
- **Fluids** (spec 45): the cells whose fluid or level differs from the
  generated terrain's (fluid `Empty` for an emptied cell), kept by fluid
  key.
- **Marked cells**: cells waiting for a block-physics or fluid update
  (spec 10, 45), so a flow cut by a save goes on afterwards.

Per column:

- **Block state** (spec 20): containers' slots, upgraded crafting benches,
  processing benches, claimed beds, as the same text lines the world
  writes for them (`@ x y z kind`, the state's lines, an empty line).
- **Extras**: named data other systems keep with the column, as bytes
  (below).

A column with none of these has no record.

## Files

`<world>/chunks/r.RX.RZ.bin`, one file per region of 32 × 32 columns
(`RX = floor(cx / 32)`). A region file is:

| bytes | what |
|---|---|
| 8 | `AERIECR1` |
| 4 | the number of columns it holds, `n` (little endian, as everything here) |
| 15 × n | the index: the column's slot (`z % 32 × 32 + x % 32`, 2 bytes), flags (1 byte: bit 0, compressed), offset of its record from the start of the file (4), length (4), CRC-32 of the stored bytes (4) |
| … | the records, one after the other |

A record of 64 bytes or more is compressed with zstd (level 3) when that
makes it smaller.

### A column's record

Numbers are LEB128 varints unless said otherwise; signed ones are
zigzag-coded; a string is its length then UTF-8 bytes.

- version (1 byte, 1);
- the block keys used (count, strings), then the fluid keys;
- the number of sections, then for each: its y (signed), and
  - the changed cells, either as a list (byte 0, the count, then the first
    cell and the gaps between the next ones) or as a mask of the whole
    section (byte 1, 4096 bytes, bit `i` for cell `i`), whichever is
    smaller; cells are numbered `y × 1024 + z × 32 + x` within the section;
    then for each cell `key << 1 | extra`, and when `extra` is set its
    rotation and filler (signed);
  - support values: cells as a list (as above), then one byte each;
  - block health: cells as a list, then a 32-bit float each;
  - fluids: cells as a list, then for each its fluid key and level (1 byte);
  - marked cells as a list;
- the block state text (as a string);
- the extras: count, then name (string) and bytes (count, bytes) for each.

## Writing

- **Periodic save**: every 150 ticks (5 s), with the players' files. Each
  loaded column's record is built from memory and compared with the one
  last read or written (by hash); only changed columns are written.
- **Unload**: when a column leaves every player's view (the `UnloadChunks`
  of spec 43 left no player with it), its record is written and its
  changes leave memory. A column loaded without a player (the world
  touched it, a player left) leaves memory once no player has had it for
  10 s, at a periodic save.
- **Shutdown**: everything is written before the server stops.
- Records are queued and a writer thread of their own writes them, so
  the world never waits on the disk; a burst of records (a step that
  unloads several columns) is gathered for 0.2 s and each region file is
  written once. Reads look at the queue first. At shutdown the queue is
  written by the stopping thread.
- A region file is rewritten whole: to `r.RX.RZ.bin.tmp`, flushed to the
  disk, then renamed over the old file (and the folder flushed). A server
  killed mid-save leaves the old file and a temporary file, removed at the
  next start: it loses that save, never the file. A server killed between
  saves loses what changed since the last one (at most 5 s).
- A region file that cannot be read when it is to be written (damaged) is
  renamed `r.RX.RZ.bin.damaged-SECONDS` and a new one started: never
  written over. A record whose checksum does not match is not read.

## Loading

- A column's changes are read when a player is about to be sent the column
  (its `SetColumn`, spec 43), before its sections are made, and also when
  the world touches a column not in memory (a block set there, a block
  looked up through the hub, a respawn at a bed).
- So memory holds the changes of the columns near players (and of the
  last 10 s), not the whole world.
- Read back, a column's changed sections and those below them get their
  light worked out from their blocks (spec 37), and the column's highest
  blocks are looked for again.
- What memory already holds for a cell wins over the record (a column
  the world wrote in before reading it). Such a column is read in at the
  next save, under what memory holds, so its record is not lost.
- Blocks or fluids whose key the assets do not have any more are left out
  (with a warning) and are gone at the column's next write.

## Moving an old world

A world saved before the chunk store kept its changes in text files next
to the save: `blocks.txt` (one line per change, the last one for a cell
wins), `block-state.txt`, `support.txt` and `fluids.txt`. At the first
start with any of them there, they are read whole, written into the store
column by column (over what the store already holds for those columns),
and only then renamed with `.migrated` added. A start killed during the
move does it again at the next start. Afterwards their changes leave
memory like any column's.

## Data of other systems

A system that keeps data of its own with columns (creatures, spawn
markers) can:

- read and set it by name: `Hub::column_extra(col, name)` and
  `Hub::set_column_extra(col, name, Some(bytes) | None)`; the column's
  changes are read in when needed;
- or register a keeper (`world/columns.rs`, `KEEPERS`): its `save` is
  called when the column is written (with whether the column then leaves
  memory, so the system lets go of what it holds there) and returns the
  column's bytes; its `load` gets them back when the column comes back.

Extras whose name has no keeper are kept as they are. No system uses this
yet: creatures (spec 47) keep their own file.

## Measured

A world of 3 000 000 changed blocks, 300 000 support values, 60 000 fluid
cells and 3 000 chests over 64 × 64 columns around the spawn, written in
the old text files (79 MB) by a script; the game's generator running,
the server idle with no player (resident memory 8 s after it listens,
start until it listens; the same machine, terrain files already made):

| | start | memory |
|---|---|---|
| empty world, before | 2.3 s | 422 MB |
| large world, before (all of it read at start) | 4.3 – 4.8 s | 534 MB |
| large world, first start (moved into the store) | 7.2 s | 557 MB |
| large world, after | 2.0 – 2.2 s | 423 MB |
| empty world, after | 2.3 s | 422 MB |

The store holds that world in 7.4 MB (4 225 columns in 9 region files).
With a player at the spawn, only the columns it has are read in (about 150
at the default radius).

## In Aerie

`chunkstore.rs` is the format and the files (`Store`, `Column`);
`world/columns.rs` moves columns between the store and the world's maps,
the keepers and the move of old worlds. The play loop (`join.rs`) reads a
column in before its `SetColumn`; `Hub::columns_unloaded` writes and drops
the columns no player has.
