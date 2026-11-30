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
| `crates/horizon-client/src/ui_theme.rs` | `src/ui/` | the design only, no code: an immediate-mode `Ui` laid out in dp, one pass that draws and records the hit rectangles, a glyph cache per face and size and rounded-corner masks packed in a shelf atlas (rewritten on Aerie's own pipeline; the snapshot's draws through that project's HUD atlas) |
| `crates/horizon-theme/src/lib.rs` | `src/ui/theme.rs` | the dark palette's colour values, the spacing scale and the radii, trimmed; type sizes and control heights are Aerie's own |

Everything else in `src/` is written for Aerie. In particular the touch controls (`src/input.rs`)
and the perf counter are new: the snapshot's versions are tied to that project's controller
state and settings, and were not used.

None of the snapshot's patched third-party crates (`third_party/`) is used: the client builds on
the crates.io releases of `winit`, `wgpu` and `android-activity`.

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
