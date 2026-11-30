# Third-party notices

The Aerie client (this folder) is under its own licence, in `LICENSE`. The few parts below come
from other projects and keep the licence they had.

## MIT code

Taken from a snapshot of an MIT-licensed project, as of commit
`97dd36553a67cbd7af3038603464f7725b9efaa0` (the last state under the MIT licence), and nothing
from after it. Copyright (c) 2026 Ludovic Marie and the Horizon contributors; the licence text is
in `LICENSES/MIT-Horizon.txt`.

| from (in the snapshot) | to (here) | what |
|---|---|---|
| `packaging/android/AndroidManifest.xml` | `android/AndroidManifest.xml` | NativeActivity app entry, the Vulkan and touchscreen features, landscape, the `configChanges` list; the project's launchers, providers and most permissions were left out; its work service and its notification and foreground-service permissions are kept |
| `packaging/android/res/values/themes.xml` | `android/res/values/themes.xml` | the black full-screen window theme (renamed) |
| `packaging/android/build_apk.py` | `android/build-apk.py` | the build steps (cargo ndk, aapt2 compile and link, the library added to the APK, zipalign, apksigner with a debug key) and the 16 KB page linker flag; condensed and rewritten for a one-library app |
| `packaging/android/java/.../StarlingActivity.java` | `android/java/io/github/juanluci/aerie/AerieActivity.java` | the NativeActivity subclass: library loaded by the activity's class loader so the natives resolve, immersive bars, window insets to the game (keyboard height, safe margins), open link, clipboard, the calls to the keyboard editor and the service; everything else of the original (launchers, pickers, mods, Keystore, update, gamepads, gyroscope) left out |
| `packaging/android/java/.../TextMirror.java` | `android/java/io/github/juanluci/aerie/TextMirror.java` | the invisible `EditText` that mirrors the game's focused text field so the system keyboard (suggestions, swipe, clipboard) types into it; package and names changed, otherwise as is |
| `packaging/android/java/.../WorkService.java` | `android/java/io/github/juanluci/aerie/WorkService.java` | the foreground service that keeps the process alive while the app waits for the sign-in or the download; texts changed, an Android 15 timeout handler added |
| `packaging/android/java/.../StartupRecovery.java` | `android/java/io/github/juanluci/aerie/StartupRecovery.java` | the "start did not reach the first frame" marker file; rewritten as a counter without the original's performance-session file |
| `crates/horizon-client/src/android.rs`, `android_lib.rs` | `src/android.rs`, `src/platform.rs` | the shape of the natives (keyboard height, insets, text edits, action, keys) and the JNI calls to the activity; rewritten for the `jni` 0.22 API and Aerie's own types |
| `crates/horizon-client-render/src/gfx.rs` | `src/gfx.rs` | the rule that PowerVR Rogue GPUs use OpenGL ES before Vulkan on Android, and the idea of trying one backend after another until a device opens; rewritten for wgpu's current API |
| `crates/horizon-client/src/ui_theme.rs` | `src/ui/` | the design only, no code: an immediate-mode `Ui` laid out in dp, one pass that draws and records the hit rectangles, a glyph cache per face and size and rounded-corner masks packed in a shelf atlas (rewritten on Aerie's own pipeline; the snapshot's draws through that project's HUD atlas) |
| `crates/horizon-theme/src/lib.rs` | `src/ui/theme.rs` | the dark palette's colour values, the spacing scale and the radii, trimmed; type sizes and control heights are Aerie's own |
| `crates/horizon-client-render/src/gfx.rs` | `src/gfx.rs` (`first_present_mode`) | Fifo as the first present mode, never Mailbox, after a Mali driver stalled for seconds in a Mailbox present; one function, rewritten with a test |
| `crates/horizon-client/src/android.rs` (`main`, `finish_and_exit`) | `src/device.rs` (`begin`, `first_start`, `finish_and_exit`), `src/lib.rs` | the guard against making winit's event loop twice in one process: a second start ends the process, and the end of a run finishes the activity and ends the process; the Java call became the NDK's `ANativeActivity_finish` |
| `crates/horizon-client/src/android.rs` (`frame_hint`, `FrameHints`) | `src/device.rs` (`frame_hint`) | the performance hint session (ADPF) of the render thread and the frame rate vote on the window, looked up in `libandroid.so` at run time; the display's maximum rate (a Java call there) is not used, and the cap is an option of the client |
| `crates/horizon-client/src/android.rs` (`thermal`, `thermal_status`, `thermal_headroom`) | `src/device.rs` | the thermal status and headroom of the NDK, looked up at run time; shown in the log line of the frame rate |
| `crates/horizon-threads/src/jobs.rs` | `src/jobs.rs` | the shared worker pool (sources ranked by class then key, per-worker state, idle release, panics contained); the heap census tags, the allocator release calls, the thread priority hints and the guest stack were removed, the worker count is from `available_parallelism` (`AERIE_JOB_THREADS` overrides it); the mesh source that uses it (`src/meshjobs.rs`) is new |
| `crates/horizon-client-render/src/gfx/upload.rs` | `src/upload.rs` | the reused staging belt for buffer and texture uploads, with its power-of-two rule for large writes and its tests; the animated-sprite wording and the snapshot's test GPU lock were replaced |
| `crates/horizon-client-render/src/gfx/timing.rs` | `src/gputime.rs` | the ring of timestamp slots read back a few frames late and the rule that a device without timestamps gives no times; rewritten around the timestamp writes of the one world pass (the stand-in marker passes were left out) |
| `crates/horizon-client-render/src/dynamic_resolution.rs` | `src/dynres.rs` | the resolution scale that follows the median GPU time of a window of frames toward a target frame rate, between a floor and 100 percent, with its tests; the shader-pack wording was changed |
| `crates/horizon-client-render/src/mipmap.rs` (idea only) | `src/mips.rs` | only the idea of keeping a cutout's alpha-test coverage in every mip level and averaging colour in linear light; that file follows another game's engine code, so nothing of it was copied and the code here is written from the published technique and tiles of the Aerie atlas |
| `crates/horizon-client-render/src/logging.rs` | `src/diag/logfile.rs` | the writer thread with a flush handshake, the per-site flood limit, the kept recent lines for reports and the console hook; the log4j line layout and the dated `.gz` archives (they follow another game's logging set-up) were left out, size-based rotation into numbered files is new |
| `crates/horizon-client-render/src/crash.rs` | `src/diag/crash.rs` | the panic hook shape, the payload and message helpers, the backtrace-to-lines reader (`stack_lines`, `short_path`) and the system details; the report layout of another game's crash reports, its server and worker-thread cases, the watchdog and memory-limit reports were left out, the report layout is new |
| `crates/horizon-system/src/scrub.rs` | `src/diag/scrub.rs` | the e-mail, IP and UUID matchers and the user-folder and user-name rules; the secret terms, the account-file rule, the token, bearer and `key=value` rules and the link rule (the client's own `setup::scrub`) are new |
| `crates/horizon-client/src/native_tombstone.rs` | `src/diag/tombstone.rs` | the summary of an Android native crash tombstone, nearly as it is |
| `crates/horizon-client/src/diagnostics/exit_reports.rs` | `src/diag/exits.rs` | the `getHistoricalProcessExitReasons` call sequence, the per-exit fields, the trace stream read and the reason names; rewritten for the `jni` 0.22 API with text output in place of JSON |
| `crates/horizon-client/src/diagnostics.rs` | `src/diag/mod.rs` | the idea of a session record with a phase and a clean-exit mark, read at the next start; rewritten as plain text files and a history of how earlier runs ended (the ZIP export, the heartbeat thread and the redaction by regex were not used) |
| `crates/horizon-client-render/src/system_stats.rs` | `src/diag/stats.rs` | the `/proc` field reader and memory note, the thermal zone sorting and the fastest-core finder; the sampler thread, the platform probes and the device tiers were left out |
| `crates/horizon-client-render/src/touch.rs` | `src/touch/mod.rs` | the touch layer: a role per finger decided when it lands (move, look, button, ignore) and kept until it lifts, presses latched until the next poll, the drag slop and hold delay that tell taps, holds and drags apart, the dynamic joystick strip, the D-pad's quantised directions; the game's actions (attack, use, shield, offhand, hotbar, chat, item rules) were left out, a double tap on the world was added, and the snapshot's controller state became Aerie's own `TouchInput` |
| `crates/horizon-client-render/src/touch/layout.rs` | `src/touch/layout.rs` | controls placed in fractions of the surface with square sizes, per-scheme layout rows, visibility overrides, left-handed mirroring, the JSON settings with tolerant load, atomic save and `sanitize`; Aerie's own controls, defaults and layout unit (capped in dp so tablets keep a phone's size) |
| `crates/horizon-client-render/src/touch/aim.rs` | `src/touch/aim.rs` | the drag-to-turn mapping (equal turn for equal physical drags on both axes, per-axis sensitivity); in radians |
| `crates/horizon-client-render/src/touch/draw.rs` | `src/touch/draw.rs` | how the joystick, knob and D-pad cells are laid out from the input; drawn through Aerie's UI toolkit instead of that project's HUD batch |
| `crates/horizon-client-render/src/touch/tests/{mod,gestures}.rs` | `src/touch/tests.rs` and the tests in each file | the gesture tests, rewritten for Aerie's controls |
| `crates/horizon-client/src/bedrock_touch.rs`, `tools/bedrock_touch_manifest.py` | `src/touch/bedrock.rs`, `assets/bedrock-buttons.json`, `tools/bedrock_buttons_manifest.py` | the scheme only, no code and not the manifest: Bedrock's touch buttons fetched on the device from a pinned revision of Mojang's public bedrock-samples repository, each file checked by its git blob SHA-1, the repository's licence kept beside them |

Rule: nothing is taken from another game's own code. The snapshot is a client for another game, and much of it is that game's code ported to Rust (its renderer, light engine, models, mesher, protocol and the like); none of that is used here, even where it would fit. Only device and infrastructure code is reused (packaging, the Android process, drivers and GPU workarounds, hints to the system), and each such file is listed above.

Not taken from the snapshot's files of that project that follow another game's code: the layouts of its crash reports and log files (`crash.rs` and `logging.rs` follow that game's own formats). Only the generic parts above were used.

The snapshot's touch files are themselves adapted from Starling (`starling-client/starling`,
`android` branch at `150a414b09a1`, by Vasysik and the Starling contributors), under the same MIT
licence and copyright line. Everything else in `src/` is written for Aerie (for instance the perf
counter: the snapshot's is tied to that project's own state).

None of the snapshot's patched third-party crates (`third_party/`) is used: the client builds on
the crates.io releases of `winit`, `wgpu` and `android-activity`.

## Bedrock touch buttons and the game's icons (not in this repository)

Nothing of Mojang's is in this repository or in the APK. `assets/bedrock-buttons.json` holds only
file names, paths and hashes. When the player agrees (the popup links Mojang's EULA,
https://www.minecraft.net/en-us/eula), the client downloads those files from Mojang's public
`Mojang/bedrock-samples` repository into the app's private folder, with that repository's
`LICENSE.md` beside them; they stay under Mojang's terms. Otherwise the buttons use icons read at
run time from the player's own copy of the game's `Assets.zip`; none is copied into the project.
The snapshot's own button art is not used.

## Fonts (SIL Open Font License 1.1)

`assets/fonts/Geist-Regular.ttf`, `Geist-SemiBold.ttf` and `GeistMono-Regular.ttf` are the Geist and
Geist Mono faces, Copyright 2024 The Geist Project Authors (https://github.com/vercel/geist-font),
copied unchanged from the same snapshot (`crates/horizon-theme/fonts/`). The licence text is in
`LICENSES/OFL-Geist.txt` (and next to the fonts). The fonts are bundled in the client and never sold
by themselves.

## Crates

The client depends on crates from crates.io (wgpu, winit, quinn, rustls, image, glam, bytemuck, ab_glyph,
and others, see `Cargo.lock`). They are not copied into the repository and keep their own
licences (MIT, Apache-2.0 and similar).
