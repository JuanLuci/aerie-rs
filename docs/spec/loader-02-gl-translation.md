# Loader 02 · OpenGL → GLES for the phone

The macOS client draws with desktop OpenGL (its shaders are
`#version 410 core`, 68 of them in the executable). Android has only OpenGL
ES. The loader answers the client's GL lookups with a translation layer —
pointed at by `$AERIE_GL_LIB` — that turns the desktop-GL calls and shaders
into GLES 3.2, the version every target phone has. It is written for this
client only: just the functions and shader features it uses, not a general
desktop-GL layer.

## The function surface (measured on the copy studied)

The client and Noesis together name **158** GL functions. **132** of them
are GLES 3.2 core already and pass straight through. The remaining **24**
(the rest are string-scan noise) fall into four groups:

| group | functions | how |
|---|---|---|
| **alias** — Apple/EXT names for a core call | `glBindVertexArrayAPPLE`, `glGenVertexArraysAPPLE`, `glDeleteVertexArraysAPPLE`, `glIsVertexArrayAPPLE`, `glBlitFramebufferEXT`, `glRenderbufferStorageMultisampleEXT` | call the un-suffixed GLES core function |
| **wrap** — a desktop signature a core call covers | `glDrawBuffer` → `glDrawBuffers(1,&buf)`; `glClearDepth(d)` → `glClearDepthf(d as f32)`; `glTexImage2DMultisample` → `glTexStorage2DMultisample`; `glTexImage1D` → `glTexImage2D` height 1; `glVertexAttrib2f`/`glVertexAttribI2i` → the 4-component core form | a thin shim |
| **stub** — no effect the client depends on | `glPolygonMode` (only `GL_FILL` exists on GLES), `glPointSize` (set in the shader), `glPushGroupMarkerEXT`/`glPopGroupMarkerEXT` (debug markers) | no-op, logged once |
| **emulate** — read-back and clears GLES lacks | `glGetTexImage`/`glGetBufferSubData` (read through a scratch FBO / `glMapBufferRange`), `glClearTexImage`/`glClearTexSubImage` (clear via FBO or a zero upload), the timer queries `glBeginQuery`/`glQueryCounter`/`glGetQueryObjectui64v` (`EXT_disjoint_timer_query`, or report 0) | a little state per object |

So the API side is small. Most calls are a table of pass-through pointers
into the phone's `libGLESv2.so`; two dozen are shims; a handful keep state.
The loader already routes GL lookups through `$AERIE_GL_LIB` (see
`darwin::image::gl_symbol`), so the layer is a single `.so` exporting these
names.

## The shaders (the real work)

68 shaders ship as `#version 410 core` GLSL. GLES 3.2's language is GLSL ES
3.20. Each shader is rewritten once, when the client first compiles it, and
the result is cached (keyed by the source's hash) so a phone pays the cost
only on the first run. The rewrite:

- changes `#version 410 core` to `#version 320 es`;
- adds default precision qualifiers (`precision highp float; precision
  highp int; precision highp sampler2DArray; …`) — GLES requires them and
  desktop GLSL has none;
- keeps `in`/`out`/`layout(location=…)`/UBOs as they are (both languages
  have them at these versions);
- maps the desktop built-ins and extensions the shaders use
  (`#ifdef GL_ARB_gpu_shader5` and the like) to their GLES equivalents or a
  constant, so the guarded path a phone can run is the one taken;
- leaves the GLSL otherwise intact: these shaders are already written
  against the GL-ES-shaped subset (texture arrays, explicit locations, no
  fixed-function), so no large rewrite is needed.

The cache is the client's own program cache where it has one
(`glGetProgramBinary`/`glProgramBinary` are in the surface above), with the
translated source behind it.

## Why not a general layer (ANGLE, Zink)

A general desktop-GL-on-GLES/Vulkan layer carries every path this client
never takes, and its shader translator is a compiler in its own right.
Here the surface is 158 functions and 68 shaders, fixed and known from the
binary, so the layer is small, every call is accounted for (the loader
stops on an unlisted GL name as it does for any import), and the shader
step is a targeted rewrite, not a general GLSL compiler. Later, if it pays,
the same lookup hook can point at Vulkan instead.

## Status

Planned. The test build uses desktop GL through `$AERIE_GL_LIB`
(llvmpipe/Mesa under qemu); the GLES layer is what a phone uses in its
place. The native libraries the client loads alongside GL already build for
Android (`native/build.sh` with `aarch64-linux-android.cmake`).
