# Loader 02 · OpenGL → GLES for the phone

The macOS client draws with desktop OpenGL (its shaders are
`#version 410 core`, 145 stages dumped at runtime). Android has only OpenGL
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

The client compiles its shaders as `#version 410 core` GLSL; running it
once (see Status) and capturing every string it hands to
`glShaderSource` dumps **145 shader stages** (vertex and fragment). GLES
3.2's language is GLSL ES 3.20. Each shader is rewritten once, when the
client first compiles it, and the result is cached (keyed by the source's
hash) so a phone pays the cost only on the first run. `to_es` does the
rewrite; it:

- changes `#version 410 core` to `#version 320 es`;
- adds default precision qualifiers (`precision highp float; precision
  highp int; precision highp sampler2DArray; …`) after the version and any
  surviving `#extension` lines — GLES requires them and desktop GLSL has
  none;
- drops desktop-only decoration GLES rejects: `noperspective`,
  `layout(origin_upper_left) … gl_FragCoord`, `GL_ARB_*` extension lines;
- strips non-constant global initializers (`uniform float uOpacity = 1.0;`)
  and reports them back to the loader so it can set the default itself —
  GLES has no initializer there;
- the large piece, `floatify`: desktop GLSL silently widens `int` to
  `float`; GLES ES does not, so every mixed expression needs explicit
  casts and float literals. `floatify` tokenises the source, builds a
  **per-function** symbol table (a name may be `ivec2` in one function and
  `vec2` in another), and then, to a fixpoint: promotes integer literals
  mixed with floats (`a * 2` → `a * 2.0`), wraps integer variables and
  groups that meet a float (`i * f` → `float(i) * f`, `30.0 * (a^b)` →
  `30.0 * float(a^b)`), casts the built-in integer variables
  (`gl_VertexID` and friends), promotes the arguments of genType-only
  float builtins (`pow`, `sin`, `mix`, …), and matches ternary arm types.
  Integer-only context is left alone: array sizes and indices, bit shifts
  and masks, `switch` labels, and anything inside an `int(...)`
  conversion.

The cache is the client's own program cache where it has one
(`glGetProgramBinary`/`glProgramBinary` are in the surface above), with the
translated source behind it.

## Why not a general layer (ANGLE, Zink)

A general desktop-GL-on-GLES/Vulkan layer carries every path this client
never takes, and its shader translator is a compiler in its own right.
Here the surface is 158 functions and 145 shader stages, fixed and known
from the binary, so the layer is small, every call is accounted for (the
loader stops on an unlisted GL name as it does for any import), and the
shader step is a targeted rewrite, not a general GLSL compiler. Later, if
it pays, the same lookup hook can point at Vulkan instead.

The rewrite is deliberately a token transform, not a parser, and still
reaches the GL-ES-shaped subset these shaders use without a full GLSL
front end: per-function scoping (a name may be `ivec2` in one function and
`vec2` in another), built-in int variables (`gl_VertexID`), swizzles on
subscripts and calls, genType-only float builtins, int-returning builtin
calls met by a float, uint literal suffixing (`uint h = 10u`), hex
literals met by a float, user-function parameter types, and object-like
`#define` bodies. The one thing a source rewrite cannot settle on its own
is an **unsized uniform array** (`uniform vec4[] uColors;`): desktop GL
sizes it from the client's uniform uploads, where GLES needs a compile-time
length. For now `to_es` caps such an array at a fixed `[64]` so it
compiles; sizing it exactly from the client's `glUniform*v` counts at link
time is the follow-up.

## Status

Working under test. `to_es`/`floatify` live in `darwin::gl`. The shaders
were captured by running the client to its first draw and dumping every
`glShaderSource` string (the offline run needs `AERIE_SKIP_SIG` to get
past token-signature validation, since a real login's keys are not present
on a dev box — the flag is test-only and never set on a device). The
offline harness `translated_shaders_compile_under_gles` (gated by
`AERIE_GLES_CHECK=<dump dir>`) runs every dumped stage through `to_es` and
compiles it against Mesa's real GLES driver under qemu: **145 of 145
stages compile**, the unsized-uniform-array stage among them (capped at
`[64]` by `to_es`, pending exact link-time sizing).

A program with only a vertex stage, which desktop GL links, GLES refuses:
it wants a fragment (or compute) stage to link. `link_program` attaches a
throw-away fragment shader to such a program before the link so the client's
vertex-only programs link under GLES.

The test *client* build still draws with desktop GL through
`$AERIE_GL_LIB` (llvmpipe/Mesa under qemu); the GLES layer is what a phone
uses in its place. The native libraries the client loads alongside GL
already build for Android (`native/build.sh` with
`aarch64-linux-android.cmake`).

### End-to-end run

With `AERIE_GLES=1` the client runs through the real GLES layer (Mesa under
qemu) to the main menu: every program compiles and links, and no GL error
is left in a `AERIE_GL_DEBUG=1` run that is not noted below. Running it
offscreen turned up things the per-shader harness could not:

- **Stack-argument ABI.** Apple's arm64 ABI packs a 32-bit stack argument
  into a 4-byte slot; AAPCS64 (the host's Mesa) gives each its own 8-byte
  slot. The first eight integer arguments are in registers either way, so
  only a GL call with more than eight arguments and two adjacent 32-bit ones
  on the stack mismarshals — the host was reading the low half of the
  `pixels` pointer as `type`. The three such calls the client makes
  (`glBlitFramebuffer`, `glTexSubImage3D`, `glCompressedTexSubImage3D`) are
  shimmed to read the packed slots back; the other over-eight-argument calls
  have an 8-byte pointer as their only or first stack argument and are fine.
- **Surfaceless capture.** The offscreen context (`EGL_PLATFORM=surfaceless`,
  SDL's offscreen driver) has no default framebuffer, so `AERIE_SHOT` backs
  FBO 0 with a pbuffer on the render thread to read the presented frame.
- **Desktop-only formats and queries.** `GL_DEPTH_COMPONENT32` →
  `GL_DEPTH_COMPONENT24`; `glGetIntegerv(GL_DOUBLEBUFFER)` answered; the
  default framebuffer's `GL_BACK_LEFT` attachment mapped to `GL_BACK`.

Still open: `GL_RGB10` and the `GL_UNSIGNED_INT_10_10_10_2` type have no
clean ES equivalent (a considered mapping, not a guess); `glGenerateMipmap`
on a depth texture is a harmless client no-op ES rejects.

Offline the menu renders black, because every backend call is refused
without a real login (`AERIE_SKIP_SIG` only bypasses the local signature
check, not the services), so there is no profile, live config or gameplay
config to draw. **With tokens from a real login it renders in full**: the
GLES layer draws the player's avatar, the 3D scene and the whole menu UI,
frame after frame (each `AERIE_SHOT` capture ~99.9% non-black), through a
clean `SDL_QUIT` shutdown. The capture reads `GL_RGBA`/`UNSIGNED_BYTE` —
the only format GLES guarantees for `glReadPixels`; `GL_RGB` is rejected
with `GL_INVALID_OPERATION`, which is what made every earlier capture
black.
