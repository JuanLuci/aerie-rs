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
| `packaging/android/AndroidManifest.xml` | `android/AndroidManifest.xml` | NativeActivity app entry, the Vulkan and touchscreen features, landscape, the `configChanges` list; the project's launchers, services, providers and permissions were left out |
| `packaging/android/res/values/themes.xml` | `android/res/values/themes.xml` | the black full-screen window theme (renamed) |
| `packaging/android/build_apk.py` | `android/build-apk.py` | the build steps (cargo ndk, aapt2 compile and link, the library added to the APK, zipalign, apksigner with a debug key) and the 16 KB page linker flag; condensed and rewritten for a one-library app |
| `crates/horizon-client-render/src/gfx.rs` | `src/gfx.rs` | the rule that PowerVR Rogue GPUs use OpenGL ES before Vulkan on Android, and the idea of trying one backend after another until a device opens; rewritten for wgpu's current API |
| `crates/horizon-client-render/src/logging.rs` | `src/diag/logfile.rs` | the writer thread with a flush handshake, the per-site flood limit, the kept recent lines for reports and the console hook; the log4j line layout and the dated `.gz` archives (they follow another game's logging set-up) were left out, size-based rotation into numbered files is new |
| `crates/horizon-client-render/src/crash.rs` | `src/diag/crash.rs` | the panic hook shape, the payload and message helpers, the backtrace-to-lines reader (`stack_lines`, `short_path`) and the system details; the report layout of another game's crash reports, its server and worker-thread cases, the watchdog and memory-limit reports were left out, the report layout is new |
| `crates/horizon-system/src/scrub.rs` | `src/diag/scrub.rs` | the e-mail, IP and UUID matchers and the user-folder and user-name rules; the secret terms, the account-file rule, the token, bearer and `key=value` rules and the link rule (the client's own `setup::scrub`) are new |
| `crates/horizon-client/src/native_tombstone.rs` | `src/diag/tombstone.rs` | the summary of an Android native crash tombstone, nearly as it is |
| `crates/horizon-client/src/diagnostics/exit_reports.rs` | `src/diag/exits.rs` | the `getHistoricalProcessExitReasons` call sequence, the per-exit fields, the trace stream read and the reason names; rewritten for the `jni` 0.22 API with text output in place of JSON |
| `crates/horizon-client/src/diagnostics.rs` | `src/diag/mod.rs` | the idea of a session record with a phase and a clean-exit mark, read at the next start; rewritten as plain text files and a history of how earlier runs ended (the ZIP export, the heartbeat thread and the redaction by regex were not used) |
| `crates/horizon-client-render/src/system_stats.rs` | `src/diag/stats.rs` | the `/proc` field reader and memory note, the thermal zone sorting and the fastest-core finder; the sampler thread, the platform probes and the device tiers were left out |

Not taken from the snapshot's files of that project that follow another game's code: the layouts of its crash reports and log files (`crash.rs` and `logging.rs` follow that game's own formats). Only the generic parts above were used.

Everything else in `src/` is written for Aerie. In particular the touch controls (`src/input.rs`)
and the perf counter are new: the snapshot's versions are tied to that project's controller
state and settings, and were not used.

None of the snapshot's patched third-party crates (`third_party/`) is used: the client builds on
the crates.io releases of `winit`, `wgpu` and `android-activity`.

## Crates

The client depends on crates from crates.io (wgpu, winit, quinn, rustls, image, glam, bytemuck,
and others, see `Cargo.lock`). They are not copied into the repository and keep their own
licences (MIT, Apache-2.0 and similar).
