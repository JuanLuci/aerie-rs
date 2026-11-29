# aerie-client

Aerie's own client: it joins a server (Aerie or another that speaks the same protocol), builds a
mesh for every block section it is sent, draws them with the block textures of the player's own
`Assets.zip`, and lets you fly a free camera around. Mobile first: Android leads, the desktop
build is for development and tests.

Screenshots of the same spawn view on Aerie and on another server are in `docs/client/`.

Licence: PolyForm Shield 1.0.0 with the Aerie Additional Terms (`LICENSE`). The rest of the
repository has its own licence. Third-party parts are listed in `THIRD_PARTY_NOTICES.md`.

## What it does now

- wgpu rendering: Vulkan first, OpenGL ES as the fallback (Android and desktop).
- Android: a NativeActivity app that survives going to the background and coming back (the
  window and its surface are made again; the device, the world and the connection stay).
- Joins a server the way the probe does (insecure login), receives the chunks and the block types.
- One mesh per 32x32x32 section, cube faces only, textured from `Assets.zip` (read at run time;
  no game file is in the repository), with the block tints, alpha cut-outs for leaves and fog.
- Free camera: WASD, Space/Shift, Ctrl for speed, the mouse wheel changes the speed, click grabs the
  mouse and Esc lets it go. On a touch screen: a floating stick on the left, drag on the right to
  look, two buttons for up and down.
- `--screenshot FILE`: connect, wait for the terrain, draw one frame offscreen, save a PNG, exit.
  Works without a display (a software Vulkan such as lavapipe is enough).

## Not done yet

- Shapes that are not cubes (plants, stairs, slabs, doors, torches, fences, and so on) are drawn as cubes
  with their own texture.
- Fluids (water, lava), block rotation and fillers (multi-block shapes), biome tint maps, light,
  ambient occlusion, mipmaps, sky and sun.
- Entities, the player model, the hand, sound, UI text, a menu or server list, chat.
- Block interaction (breaking and placing); the camera is not a player (no collision, no gravity).
- A perf overlay (the frame rate goes to the log and the window title).
- Android: no on-device settings screen; the server and the path of the assets come from a file
  (below). No ARMv7 or x86 builds.

## Desktop

```
export AERIE_GEN_DIR=/path/to/aerie-rs/gen      # the tables the protocol crate reads (docs/PROJECT.md)
cargo run --profile fast -p aerie-client -- --server 127.0.0.1:5540 --assets /path/to/Assets.zip
```

`--help` lists the options. A screenshot without a window:

```
aerie-client --server 127.0.0.1:5540 --assets Assets.zip --screenshot out.png \
             --at 0 100 0 0 -0.5 --size 1280 720
```

`--at X Y Z YAW PITCH`: yaw and pitch in radians; yaw 0 looks toward -Z, a positive yaw turns
left, a positive pitch looks up. Without `--at` the camera starts where the server puts the
player. `AERIE_BACKEND=vulkan|gl` picks the graphics API.

## Android (arm64)

Needs the Android SDK (build-tools, a platform), the NDK (r28c was used), `cargo-ndk`, the Rust
target `aarch64-linux-android`, a JDK, and `AERIE_GEN_DIR`:

```
rustup target add aarch64-linux-android
cargo install cargo-ndk --locked
export ANDROID_HOME=$HOME/android-sdk ANDROID_NDK_HOME=$ANDROID_HOME/ndk/28.2.13676358
export AERIE_GEN_DIR=/path/to/aerie-rs/gen
python3 crates/aerie-client/android/build-apk.py          # --release for an optimised build
adb install -r "$CARGO_TARGET_DIR/android/aerie-client.apk"
```

The same steps by hand: `cargo ndk -t arm64-v8a --platform 26 build --profile fast -p aerie-client --lib`
gives `libaerie_client.so`; `android/build-apk.py` packs it with `android/AndroidManifest.xml`.

On the phone, put two things in the app's folder (no permission needed; `adb push` works):
`/sdcard/Android/data/io.github.juanluci.aerie/files/Assets.zip` (the player's own game assets)
and `aerie-client.args` in the same folder, with the options on one line, for example
`--server 192.168.1.20:5540`.
