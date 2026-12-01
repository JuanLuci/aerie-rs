<p align="center">
  <img src="docs/media/banner.webp" alt="Aerie: a Hytale server and client, rebuilt in Rust" width="100%">
</p>

<p align="center">
  <a href="https://juanluci.github.io/aerie-rs/"><b>Website</b></a> ·
  <a href="#build-from-source"><b>Build</b></a> ·
  <a href="#host-a-server"><b>Host a server</b></a> ·
  <a href="docs/spec"><b>Specs</b></a> ·
  <a href="https://github.com/JuanLuci/aerie-rs/issues"><b>Issues</b></a> ·
  <a href="#contributing"><b>Contributing</b></a>
</p>

<p align="center">
  <a href="#project-status"><img src="https://img.shields.io/badge/checked%20against-the%20official%20server-2F6FA3" alt="Checked against the official server"></a>
  <img src="https://img.shields.io/badge/server%20idle-~170%20MB-2F6FA3" alt="Server idle memory: about 170 MB">
  <img src="https://img.shields.io/badge/runs%20on-Linux%20%C2%B7%20Windows%20%C2%B7%20Android-16324F" alt="Runs on Linux, Windows and Android">
  <a href="#license"><img src="https://img.shields.io/badge/license-Apache%202.0%20%2B%20Commons%20Clause-16324F" alt="License: Apache 2.0 with the Commons Clause"></a>
</p>

# Aerie

**A Hytale server and client, written from scratch in Rust.** The same world
for the same seed, the same creatures and the same rules as the official
server, checked against it system by system, in one native program that is
light enough to host a world on a phone. You play it with your own copy of
the game.

> [!NOTE]
> Aerie is a fan project. It is not affiliated with, endorsed by or connected
> to Hypixel Studios. "Hytale" is a trademark of Hypixel Studios Canada Inc.

## What works today

- **The world.** World generation from the game's own data: the same world,
  cell for cell, as the official server for the same seed, with caves,
  structures, water and biomes. Light from the sky and from blocks.
- **Playing.** Breaking and placing blocks, inventory, crafting and benches,
  chests, doors, falling blocks, food and effects, commands, saved players,
  other players.
- **Creatures.** Built from the game's assets with their behaviour: they
  wander, notice you, chase, flee, keep their distance, move in flocks and
  attack. Damage, death, drops and respawn.
- **Combat.** Melee hits checked by the server, blocking with weapons and
  shields, knockback, weapon wear, hit effects.
- **Login.** Signs in with a game account and lets the release client in
  through the authenticated login.
- **Phones.** The server also runs as a library inside the Android app: open
  the app, sign in, and play your own world on the device.

## Performance

Aerie is built to run where the official server cannot: phones and small
machines.

| | Aerie |
| --- | --- |
| Server memory, idle | about 170 MB |
| Server memory, first start (building everything from `Assets.zip`) | about 350 MB at its peak |
| Server memory, walking through new terrain with the generator on | about 570 MB at its peak |
| Sending the 225 columns around the spawn to a joining player | about 80 ms |
| World generation threads | one fewer than the machine's cores, at least one |

Measured on Linux with a release build; the method is in the pull requests
that changed each number.

## Download

There are no releases yet. Build from source below; the Android app is built
with `crates/aerie-client/android/build-apk.py`.

**You need to own the game.** Aerie contains no game code and no game files:
it reads the assets from your own installation, at run time.

## Host a server

```sh
aerie-server --bind 0.0.0.0:5520 --assets path/to/Assets.zip
aerie-server login            # once, so release clients accept the server
```

The options (world folder, seed, view radius, game mode, worldgen threads,
memory limits) are listed at the top of
[`crates/aerie-server/src/main.rs`](crates/aerie-server/src/main.rs). Hosting Aerie servers for money
is allowed: see [License](#license). Running a server is also subject to the
game's own rules for servers: the
[server operator policies](https://hytale.com/server-policies) and the
[EULA](https://hytale.com/eula) (what may be sold, no gambling, disclosed
prices and odds).

## Build from source

You need Rust, Python 3, and the game installed (or the official server
download). Once, before the first build, generate the protocol and asset
tables from your own copy:

```sh
python tools/gen.py
cargo build --release
```

`tools/gen.py` finds the game in its default install folder (or pass
`--server-jar` and `--assets`), uses the game's bundled Java runtime, and
writes `gen/`, which git ignores. It reads the server's protocol classes with
the Vineflower decompiler (downloaded once from Maven Central and checked
against a pinned hash) in a temporary folder, keeps only the facts (names,
types, offsets, packet ids) and deletes the rest. Run it again after a game
update.

| Path | What |
| --- | --- |
| `crates/aerie-server` | Dedicated server, also usable as a library (the client hosts worlds with it) |
| `crates/aerie-client` | Client for Android, Linux and Windows (its own licence) |
| `crates/aerie-game` | The client's game session being rebuilt 1:1: modules, frame loop, interaction (client licence) |
| `crates/aerie-protocol` | Wire format and packets |
| `crates/aerie-assets` | Reads the player's `Assets.zip` and builds registries |
| `crates/aerie-auth` | Game account login and session-service calls |
| `docs/spec` | Behaviour specs the code is written from |
| `docs/differences.md` | What still differs from the official server |
| `tools/diff` | Probe scripts that compare Aerie with the official server |

## How it is made

- **No game code.** Nothing here is copied from the official server or
  client. We study how the official server behaves (reverse engineering for
  interoperability, as the game's EULA allows), describe it in our own words
  in [`docs/spec`](docs/spec), and write our own code with our own structure.
- **No game files and no game data**, here or in releases. Assets are read at
  run time from the player's own installation.
- **Checked, not guessed.** A scripted client, [the probe](docs/probe.md),
  plays the same scenario on Aerie and on the official server and compares
  every packet. What still differs is written down in
  [`docs/differences.md`](docs/differences.md).
- **Fair play.** Aerie does not bypass authentication, anti-cheat or any
  access control, gives no player an advantage over the official client, and
  sends the same kind of traffic the official client sends.

Aerie has not accepted, and does not use material from, the game's Shared
Source programme.

## Contributing

Issues and pull requests are welcome. Never paste decompiled code or
captured game data into issues, pull requests or commits: describe behaviour
in your own words. Before a pull request, run the tests and the public-tree
check:

```sh
cargo test --release
tools/ci/guard.sh origin/main
```

## Project status

What is done, compared with the official server, and what is left. The
[issues](https://github.com/JuanLuci/aerie-rs/issues) hold the details.

| Area | Status | Main gaps |
| --- | --- | --- |
| Login and setup | ✅ Done | Keeping the server login safely (#22) |
| World generation | ✅ Done | Chest contents from world spawners |
| Light and time | ✅ Done | Saving the clock |
| Blocks, inventory, crafting | 🟦 Mostly done | Carried blocks (#45), build-forbidding environments (#44), nearby chests for benches (#10, #11) |
| Interactions | 🟦 Mostly done | A few interaction types still approximated (#1) |
| Creatures | 🟨 In progress | Spawning on their own (#27), being saved with the world (#23) |
| Combat and damage | 🟨 In progress | Projectiles, guard breaking (#26), drowning and bed respawn (#25) |
| Living world | 🟨 In progress | Fluids flow (spec 45); farming, weather, random ticks, buckets (#29) |
| Phones | 🟦 Mostly done | A memory and start-up budget written down (#21) |
| Client | 🟨 Early | Water, particles, the rest of the in-game screens |

## For Hypixel Studios

Aerie is made by fans who love the game. If anything here concerns you (a
request to change or remove something, a question about how the project is
made, or anything else), please
**[✉️ email the Aerie team](mailto:juanluci2077+aerie@gmail.com)** and we will
answer quickly and in good faith. We will act on any removal request
promptly, without arguing.

We would also be glad to talk about the project, what we learned building it,
or working together.

## License

The server and the shared crates use the [Apache License 2.0 with the
Commons Clause, plus an exception for server hosting](LICENSE). The client
(`crates/aerie-client` and `crates/aerie-game`) has [its own licence](crates/aerie-client/LICENSE).

In plain words (the licence files are what count):

- **You may** read, build, use and change the code, fork it under the same
  terms, contribute back, and run your own servers with it.
- **You may** host Aerie servers for money: hosting companies can offer it in
  their paid plans, and servers can sell things to their players. Plugins,
  mods and configuration are yours; changes to Aerie itself that a paid
  server runs must be published under the same licence.
- **You may** make videos, streams and guides with it, monetized or not.
- **You may not** sell Aerie itself or a work based on it: no paid copies,
  paid forks or paid builds.

Made by [Juan Luci](https://github.com/JuanLuci) and
[the Aerie contributors](https://github.com/JuanLuci/aerie-rs/graphs/contributors).
