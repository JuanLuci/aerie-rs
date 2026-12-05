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

## The Darwin layer (what answers the imports)

The client is compiled for macOS, so it speaks Apple's ABI: variadic
arguments on the stack, Darwin's errno and signal numbers, Darwin struct
layouts (stat, sockaddr, msghdr, kevent, …) and Darwin's framework calls.
`crates/aerie-loader/src/darwin` is the layer that answers each import over
bionic (Android's C library) or Rust. One module per area:

| module | what it answers |
|---|---|
| `errno`, `va`, `signal`, `time` | errno translation, variadic shims, the GC's signals, Mach time |
| `fs`, `net` | files and `mmap`; sockets, name lookup and kqueue over epoll, with Darwin's struct layouts |
| `pthread`, `tlv` | Darwin's static mutex/cond initializers made lazily; thread-local variables and `_tlv_atexit` |
| `cc` | CommonCrypto (MD5/SHA/HMAC/PBKDF2) over `sha2` |
| `objc`, `cf` | a small Objective-C runtime (`objc_msgSend` trampoline) and CoreFoundation, toll-free bridged to the same objects |
| `sec`, `tls` | Security.framework (EC keys, certificates, SecTrust over webpki) and SecureTransport over rustls |
| `sys` | `sysctl`/`sysconf`, the Mach VM calls, `dlopen`/`dlsym`/`dlclose`, NativeAOT's thunk pool |
| `image` | mapping a bundled Mach-O (Noesis) and answering its imports by the library it names |
| `codec` | open-source image codecs answered from native builds (libpng's `png_*`) |

Two details the client's .NET runtime (NativeAOT) depends on:

- **16 KiB pages.** Apple's arm64 uses 16 KiB pages, and the runtime finds
  a thunk's data page from the thunk's address by rounding down to the page
  size. Every mapping the loader hands back (`mmap`, `vm_allocate`,
  `vm_remap`) is aligned to 16 KiB, and `getpagesize`/`sysconf` report it.
- **The thunk pool.** `vm_remap` copies the template thunk pages into place
  and makes them executable; `FlushProcessWriteBuffers` (`task_threads`) is
  emulated with a `membarrier`.

## Running so far (under qemu arm64)

The client reaches, in order: SDL 3 starts and makes an OpenGL 4.5 core
context (llvmpipe in the test); it builds its 77 GPU programs; audio
initialises (silent, no device); input actions map; Noesis loads with all
224 imports answered and runs its initializers; the session service is
reached over TLS (the loader's SecureTransport opens the HTTPS connection,
the JWKS is fetched and the server's certificate chain checked against the
system roots); and the client validates the player's identity and session
tokens.

That last step is where an offline test stops: the tokens are signed by the
game's real keys, so the client only passes it with tokens from a real
login (the Aerie launcher mints them on the device). Everything before it
runs.

With tokens from a real login (`--auth-mode authenticated`), the client
goes the rest of the way: it loads the live and gameplay config, reaches
`MainMenu`, builds its 76 GPU programs, and renders the full interactive
menu — the player's own avatar posed in the 3D scene, the world behind it,
and the whole UI — then shuts down cleanly on `SDL_QUIT` (friends service,
NAT traversal and the game session all torn down in order). The GL → GLES
3.2 translation (loader-02) draws every frame through a real GLES driver;
with `AERIE_GLES=1` the test uses it in place of desktop GL.

Two libraries the bundled copies were built against are replaced with
native builds, the same way as SDL (`native/build.sh`): **libpng** (+zlib),
which `SDL_image` needs for the menu's avatar-preview cache (read and
write), and whose `png_*` symbols `darwin::codec` answers from
`libpng16.so`. `SDL_image` reaches a few SDL entry points the GL/window
shims do not cover (`SDL_IOFromFile`, …); those resolve straight from the
native `libSDL3.so`, whose C ABI matches. libpng's error path uses
`setjmp`/`longjmp`, answered from host libc (the mask-saved flag lives in
the `jmp_buf`, so glibc's variants stay a consistent pair, and the
client's Darwin-sized buffer has room to spare).

The remaining unanswered imports (from `AERIE_MISSING=1`):

- **Network.framework** (~35: `nw_connection_*`, `nw_framer_*`,
  `nw_parameters_create_secure_udp`, `nw_tls_*`) and the **Security**
  `sec_protocol_*` options (~17). These are .NET 10's second TLS back end
  for `SslStream` (`pal_networkframework.m`: TLS inside Network.framework,
  fed through an `nw_framer` by the managed stream). It is opt-in
  (`System.Net.Security.UseNetworkFramework` /
  `DOTNET_SYSTEM_NET_SECURITY_USENETWORKFRAMEWORK`, off by default), so
  `SslStream` keeps SecureTransport, which `darwin::tls` answers; these
  imports are never called. The game's own transport to a world server is
  QUIC through the bundled `libquiche.dylib` (mapped as a Mach-O, it has no
  Android build here) over the UDP sockets of `darwin::net`.
- **GSS** (~20 Kerberos/GSSAPI symbols): not on the game path; unneeded so
  far.
- **`waitid$NOCANCEL`**: answered (host `waitid`), reached only on a fault.

`AERIE_SIGNALS=1` names each frame of a fault as `image+offset`;
`AERIE_SHOT=<dir>` saves presented frames; `AERIE_MISSING=1` lists any
unanswered import.

## On the phone

The Android app runs the official client next to Aerie's own: the home's
"Hytale" destination (`crates/aerie-client/src/official.rs`) downloads the
macOS build once with the player's own launcher sign-in (the app bundle;
not the server or the node editor; the app's `Assets.zip` is shared and
given to the client with `--assets-path`, which takes a zip), makes a game
session for the player and writes the start's arguments to a private file.
`GameActivity` (SDL's activity, its own `:game` process) reads and deletes
that file and loads `libaerie_play.so` (`crates/aerie-play`), whose
`SDL_main` sets the environment, sends stdout and stderr to
`official.log` and starts the client with `aerie_loader::launch`. The APK
carries the native builds of `native/build.sh` for Android and the NDK's
`libc++_shared.so` (`build-apk.py`, `AERIE_NATIVE_ANDROID`).

The loader builds for `aarch64-linux-android` as is; what bionic lacks is
done in Rust (`qsort_r`, the instruction-cache flush) and
`MAP_FIXED_NOREPLACE` is named by its Linux value.
