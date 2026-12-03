# Loader 01 · The macOS client on Android

The official game client also ships for macOS on arm64, the same
instruction set as Android phones. `aerie-loader` runs that build on
Android: it maps the player's own copy (downloaded with their account;
nothing of the game ships with Aerie), binds what it imports to our own
implementations and starts it. Written from reading the binary's public
Mach-O structures; no game code is copied.

## What the executable is (measured on the copy studied)

- A 64-bit arm64 Mach-O executable, preferred base 0x1_0000_0000, about
  80 MB of address space: `__TEXT` 56 MB (read, execute), `__DATA_CONST`
  16 KB, `__DATA` 23 MB (5 MB in the file, the rest zero-filled),
  `__LINKEDIT`.
- Entry point through `LC_MAIN`. The program is ahead-of-time compiled
  .NET: no bytecode, native code throughout.
- Fixups: chained, pointer format `DYLD_CHAINED_PTR_64_OFFSET` only.
  529 imports, 580 bound slots, 21 911 rebased slots.
- Libraries linked: libSystem, libobjc, libswiftCore, libswiftFoundation,
  libicucore, CoreFoundation, CryptoKit, Foundation, Network, Security,
  GSS. Imports actually come from seven of them:

| library | imports |
|---|---|
| libSystem (libc, pthreads, CommonCrypto, Mach) | 314 |
| Security | 114 |
| CoreFoundation | 38 |
| Network | 35 |
| GSS | 20 |
| Foundation | 4 |
| libobjc | 4 |

  libswiftCore, libswiftFoundation, CryptoKit and libicucore are linked
  but no symbol is imported from them directly.
- Beyond these, the program loads libraries at run time by name: SDL 3
  (about 240 functions named), OpenGL through the context's procedure
  lookup (about 140 functions; the shaders are GLSL `#version 410 core`,
  macOS's highest), OpenAL (about 30), the Noesis UI library and the
  Discord social SDK. These ship inside the app bundle.

## How Aerie's loader differs from a generic one

- **A closed inventory.** Every import (static, and every name looked up
  at run time) is listed from the binary before it runs, and each is
  implemented, redirected or deliberately turned off. An import outside
  the list stops the load with its name instead of being stubbed
  silently.
- **Graphics made for this client.** Only the OpenGL functions and
  shaders this client uses are translated (to OpenGL ES 3.2, later
  Vulkan), shaders once and cached, with the GL state tracked so
  redundant calls are dropped, rather than a general desktop-GL layer.
- **The local world is Aerie's server** (native, already hosting on a
  phone in about 30 s), not the official Java server.
- **Phone parts are ours:** touch controls, UI scale, render scale and
  frame pacing, and, where it pays, a routine of the client redirected
  to our own Rust code.

## Development

`aerie-loader inspect FILE` prints an image's segments, libraries and
fixups; `aerie-loader imports FILE` lists its imports by library. The
loader is tested on a development machine with qemu's arm64 user mode
before it goes to a phone.

## The rest of the app bundle

Next to the executable (`Hytale.app/Contents/MacOS`) the build ships its
libraries. Most are open-source libraries that Android builds natively, so
the loader does not map their macOS copies: the client's lookups for them
are answered with native Android builds of the same libraries.

| library | what it is | on Android |
|---|---|---|
| libSDL3, libSDL3_image | window, input, images | native build |
| libopenal | 3D audio | native build (OpenAL Soft) |
| libogg, libvorbis, libvorbisfile, libopus | audio codecs | native build |
| libpng16, libz, libzstd, libwuffs | images and compression | native build |
| libquiche | QUIC | native build |
| libsodium | cryptography | native build |
| librnnoise | voice noise removal | native build |
| Noesis | interface library (closed) | mapped by the loader |
| libdiscord_partner_sdk | Discord (closed) | turned off |

Noesis, Discord and libsodium are universal files (x86_64 and arm64); the
loader takes the arm64 slice. Noesis and Discord use the older fixup format
(`LC_DYLD_INFO` rebase and bind opcodes), which the loader reads into the
same fixup list as the chained format.

Noesis (measured): 224 imports, 1 039 bound slots, 110 248 rebased slots,
5 061 exported names (a C interface, `new_*` and the like, that the client
calls). Its imports:

| library | imports | answered by |
|---|---|---|
| libSystem | 73 | Darwin ABI shims over bionic |
| OpenGL | 63 | the GL translation (Noesis draws with GL itself) |
| libc++ | 62 | Android's libc++: Apple's `std::__1` names map to its `std::__ndk1` names |
| CoreFoundation | 11 | shims |
| CoreText | 6 | font lookup, over Android's font files |
| libobjc, AppKit, Foundation | 9 | clipboard; shims |

`aerie-loader exports FILE` lists the names an image defines.
