//! The client's OpenGL on a phone (spec loader-02): the macOS client asks
//! for a desktop OpenGL 4.1 core context and compiles `#version 410 core`
//! shaders; Android has only OpenGL ES. With ES on (always on Android,
//! `AERIE_GLES=1` elsewhere) SDL is asked for an ES 3.2 context instead,
//! every GL name the client looks up comes through [`lookup`], and the
//! handful of desktop calls ES lacks get a shim here. The rest pass
//! straight to the host's GLES library.
//!
//! Shaders are rewritten as they are handed to `glShaderSource`
//! ([`to_es`]): the version line, default precisions, desktop extension
//! lines, `noperspective`, and uniform initializers (GLSL ES has none; their
//! values are set on the program after it links).
//!
//! `AERIE_GL_DUMP=<dir>` saves each shader as the client gave it (and as
//! translated) under its hash; `AERIE_GL_DEBUG=1` logs the driver's debug
//! messages (errors with what caused them).

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Mutex, OnceLock};

/// Whether the client draws on OpenGL ES.
pub fn es() -> bool {
    static ES: OnceLock<bool> = OnceLock::new();
    *ES.get_or_init(|| {
        cfg!(target_os = "android") || std::env::var_os("AERIE_GLES").is_some_and(|v| v != "0")
    })
}

fn dump_dir() -> Option<&'static str> {
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    DIR.get_or_init(|| std::env::var("AERIE_GL_DUMP").ok().filter(|d| !d.is_empty()))
        .as_deref()
}

/// SDL's own `SDL_GL_GetProcAddress` (the context's lookup), once the client
/// has asked for it.
static SDL_PROC: OnceLock<u64> = OnceLock::new();

/// The host's address of GL function `name` (no leading underscore).
fn host(name: &str) -> u64 {
    let Ok(c) = CString::new(name) else { return 0 };
    if let Some(&p) = SDL_PROC.get() {
        let f: extern "C" fn(*const c_char) -> u64 = unsafe { std::mem::transmute(p as usize) };
        let a = f(c.as_ptr());
        if a != 0 {
            return a;
        }
    }
    super::image::host_gl(name)
}

/// A host GL function as a typed pointer, looked up once.
macro_rules! real {
    ($name:literal: fn($($t:ty),*) $(-> $r:ty)?) => {{
        static P: OnceLock<usize> = OnceLock::new();
        let p = *P.get_or_init(|| {
            let a = host($name) as usize;
            if a == 0 {
                eprintln!("aerie-loader: the host GL has no {}", $name);
            }
            a
        });
        assert!(p != 0, "no host {}", $name);
        unsafe { std::mem::transmute::<usize, extern "C" fn($($t),*) $(-> $r)?>(p) }
    }};
}

/// Logs `what` the first time only.
fn once(what: &str) {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let mut s = SEEN.lock().unwrap();
    if s.get_or_insert_with(HashSet::new).insert(what.to_owned()) {
        eprintln!("aerie-loader: gl: {what}");
    }
}

/// The address the client gets for GL function `name` (no underscore).
pub fn lookup(name: &str) -> u64 {
    if debug() {
        once(&format!("lookup {name}"));
    }
    if let Some(a) = shim(name) {
        return a;
    }
    let a = host(name);
    if a != 0 || !es() {
        return a;
    }
    // An Apple or EXT name for what ES has in core — through this layer's
    // shim first (e.g. glBlitFramebufferEXT must reach the arg-packing fix),
    // then straight to the host.
    for suffix in ["APPLE", "EXT", "ARB"] {
        if let Some(core) = name.strip_suffix(suffix) {
            if let Some(a) = shim(core) {
                return a;
            }
            let a = host(core);
            if a != 0 {
                return a;
            }
        }
    }
    0
}

fn shim(name: &str) -> Option<u64> {
    use crate::addr;
    if (es() || dump_dir().is_some()) && name == "glShaderSource" {
        return addr!(shader_source);
    }
    // Recording the stage is needed to name dumps and (in ES) to track
    // programs, so hook it when dumping too.
    if (es() || dump_dir().is_some()) && name == "glCreateShader" {
        return addr!(create_shader);
    }
    if !es() {
        return None;
    }
    match name {
        "glCreateShader" => addr!(create_shader),
        "glAttachShader" => addr!(attach_shader),
        "glDetachShader" => addr!(detach_shader),
        "glCreateProgram" => addr!(create_program),
        "glDeleteProgram" => addr!(delete_program),
        "glLinkProgram" => addr!(link_program),
        "glGetString" => addr!(get_string),
        "glGetIntegerv" => addr!(get_integerv),
        "glEnable" => addr!(enable),
        "glDisable" => addr!(disable),
        "glIsEnabled" => addr!(is_enabled),
        "glDrawBuffer" => addr!(draw_buffer),
        "glClearDepth" => addr!(clear_depth),
        "glPolygonMode" => addr!(polygon_mode),
        "glPointSize" => addr!(point_size),
        "glPushGroupMarkerEXT" => addr!(push_group_marker),
        "glPopGroupMarkerEXT" => addr!(pop_group_marker),
        "glVertexAttrib2f" => addr!(vertex_attrib_2f),
        "glVertexAttribI2i" => addr!(vertex_attrib_i2i),
        "glTexImage1D" => addr!(tex_image_1d),
        "glTexImage2D" => addr!(tex_image_2d),
        "glTexParameteri" => addr!(tex_parameteri),
        "glTexParameterf" => addr!(tex_parameterf),
        "glPixelStorei" => addr!(pixel_storei),
        "glTexImage3D" => addr!(tex_image_3d),
        "glUseProgram" if draws_on() => addr!(use_program),
        "glVertexAttribIPointer" if draws_on() => addr!(vertex_attrib_ipointer),
        "glVertexAttribPointer" if draws_on() => addr!(vertex_attrib_pointer),
        "glDrawArrays" if draws_on() => addr!(draw_arrays),
        "glDrawElements" if draws_on() => addr!(draw_elements),
        "glDrawArraysInstanced" if draws_on() => addr!(draw_arrays_instanced),
        "glDrawElementsInstanced" if draws_on() => addr!(draw_elements_instanced),
        "glGenerateMipmap" => addr!(generate_mipmap),
        "glTexStorage2D" => addr!(tex_storage_2d),
        "glTexStorage3D" => addr!(tex_storage_3d),
        "glRenderbufferStorage" => addr!(renderbuffer_storage),
        "glRenderbufferStorageMultisample" => addr!(renderbuffer_storage_multisample),
        "glTexImage2DMultisample" => addr!(tex_image_2d_multisample),
        "glGetFramebufferAttachmentParameteriv" => addr!(get_framebuffer_attachment_parameteriv),
        // >8-argument calls whose packed 32-bit stack args need re-reading.
        "glBlitFramebuffer" => addr!(blit_framebuffer),
        "glTexSubImage3D" => addr!(tex_sub_image_3d),
        "glCompressedTexSubImage3D" => addr!(compressed_tex_sub_image_3d),
        "glGetBufferSubData" => addr!(get_buffer_sub_data),
        "glGetTexImage" => addr!(get_tex_image),
        "glClearTexImage" => addr!(clear_tex_image),
        "glClearTexSubImage" => addr!(clear_tex_sub_image),
        "glBeginQuery" => addr!(begin_query),
        "glEndQuery" => addr!(end_query),
        "glQueryCounter" => addr!(query_counter),
        "glGetQueryObjectui64v" => addr!(get_query_object_ui64v),
        "glGetQueryObjectuiv" => addr!(get_query_objectuiv),
        "glGetQueryObjecti64v" => addr!(get_query_object_ui64v),
        _ => None,
    }
}

// --- SDL: an ES context, and GL names through this layer ------------------

const SDL_GL_CONTEXT_MAJOR_VERSION: i32 = 17;
const SDL_GL_CONTEXT_MINOR_VERSION: i32 = 18;
const SDL_GL_CONTEXT_FLAGS: i32 = 19;
const SDL_GL_CONTEXT_PROFILE_MASK: i32 = 20;
const SDL_GL_CONTEXT_PROFILE_ES: i32 = 0x4;
const SDL_GL_CONTEXT_FORWARD_COMPATIBLE_FLAG: i32 = 0x2;

static SDL_SET_ATTRIBUTE: OnceLock<u64> = OnceLock::new();
static SDL_CREATE_CONTEXT: OnceLock<u64> = OnceLock::new();

/// The client looked up SDL function `name` (found at `a`): the address it
/// gets instead, when this layer stands in between.
pub fn sdl_hook(name: &str, a: u64) -> Option<u64> {
    if a == 0 {
        return None;
    }
    match name {
        "SDL_GL_GetProcAddress" => {
            let _ = SDL_PROC.set(a);
            crate::addr!(sdl_get_proc_address)
        }
        "SDL_GL_SetAttribute" if es() => {
            let _ = SDL_SET_ATTRIBUTE.set(a);
            crate::addr!(sdl_set_attribute)
        }
        "SDL_GL_CreateContext" if es() || debug() => {
            let _ = SDL_CREATE_CONTEXT.set(a);
            crate::addr!(sdl_create_context)
        }
        _ => None,
    }
}

extern "C" fn sdl_get_proc_address(name: *const c_char) -> u64 {
    if name.is_null() {
        return 0;
    }
    let n = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let a = lookup(&n);
    if a == 0 {
        once(&format!("no {n}"));
    }
    a
}

extern "C" fn sdl_set_attribute(attr: i32, value: i32) -> bool {
    let real: extern "C" fn(i32, i32) -> bool =
        unsafe { std::mem::transmute(*SDL_SET_ATTRIBUTE.get().unwrap() as usize) };
    let value = match attr {
        SDL_GL_CONTEXT_MAJOR_VERSION => 3,
        SDL_GL_CONTEXT_MINOR_VERSION => 2,
        SDL_GL_CONTEXT_FLAGS => value & !SDL_GL_CONTEXT_FORWARD_COMPATIBLE_FLAG,
        SDL_GL_CONTEXT_PROFILE_MASK => SDL_GL_CONTEXT_PROFILE_ES,
        _ => value,
    };
    real(attr, value)
}

fn debug() -> bool {
    std::env::var_os("AERIE_GL_DEBUG").is_some_and(|v| v != "0")
}

extern "C" fn sdl_create_context(window: *mut c_void) -> *mut c_void {
    let real: extern "C" fn(*mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(*SDL_CREATE_CONTEXT.get().unwrap() as usize) };
    if es() {
        // ES 3.2, whatever the client asked for last.
        if let Some(&p) = SDL_SET_ATTRIBUTE.get() {
            let set: extern "C" fn(i32, i32) -> bool = unsafe { std::mem::transmute(p as usize) };
            set(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
            set(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
            set(SDL_GL_CONTEXT_MINOR_VERSION, 2);
        }
    }
    let ctx = real(window);
    if ctx.is_null() {
        eprintln!("aerie-loader: gl: no context (ES {})", es());
        return ctx;
    }
    if debug() {
        install_debug();
    }
    ctx
}

/// The pbuffer size for `AERIE_SHOT` (overridable with `AERIE_SHOT_SIZE=WxH`).
fn shot_size() -> (i32, i32) {
    std::env::var("AERIE_SHOT_SIZE")
        .ok()
        .and_then(|s| {
            let (a, b) = s.split_once(['x', 'X'])?;
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        })
        .unwrap_or((1920, 1080))
}

/// Offscreen dev runs make a surfaceless context (`EGL_PLATFORM=surfaceless`,
/// SDL's offscreen video driver), so FBO 0 has no backing: the client's
/// presented frame — and `AERIE_SHOT`'s read of FBO 0 — land nowhere. Give
/// the current context a pbuffer as its default surface so the frame can be
/// read back. `eglMakeCurrent` is per-thread, so this must run on the thread
/// that draws and presents (the first swap), not the one that made the
/// context. Runs once. On device there is a real window surface and this is
/// not called.
pub(crate) fn back_default_fbo() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    back_default_fbo_inner();
}

fn back_default_fbo_inner() {
    const EGL_CONFIG_ID: i32 = 0x3028;
    const EGL_WIDTH: i32 = 0x3057;
    const EGL_HEIGHT: i32 = 0x3056;
    const EGL_NONE: i32 = 0x3038;
    let (w, h) = shot_size();
    unsafe {
        let egl = libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if egl.is_null() {
            once("AERIE_SHOT: no libEGL to back FBO 0");
            return;
        }
        let s = |n: &CStr| libc::dlsym(egl, n.as_ptr());
        let cur_dpy: extern "C" fn() -> *mut c_void =
            std::mem::transmute(s(c"eglGetCurrentDisplay"));
        let cur_ctx: extern "C" fn() -> *mut c_void =
            std::mem::transmute(s(c"eglGetCurrentContext"));
        let query: extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> u32 =
            std::mem::transmute(s(c"eglQueryContext"));
        let choose: extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32 =
            std::mem::transmute(s(c"eglChooseConfig"));
        let create_pbuf: extern "C" fn(*mut c_void, *mut c_void, *const i32) -> *mut c_void =
            std::mem::transmute(s(c"eglCreatePbufferSurface"));
        let make_cur: extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32 =
            std::mem::transmute(s(c"eglMakeCurrent"));
        let get_err: extern "C" fn() -> i32 = std::mem::transmute(s(c"eglGetError"));

        let dpy = cur_dpy();
        let ctx = cur_ctx();
        if dpy.is_null() || ctx.is_null() {
            once("AERIE_SHOT: no current EGL context to back");
            return;
        }
        let mut id = 0i32;
        if query(dpy, ctx, EGL_CONFIG_ID, &mut id) == 0 {
            once("AERIE_SHOT: eglQueryContext(CONFIG_ID) failed");
            return;
        }
        let want = [EGL_CONFIG_ID, id, EGL_NONE];
        let mut config: *mut c_void = std::ptr::null_mut();
        let mut n = 0i32;
        if choose(dpy, want.as_ptr(), &mut config, 1, &mut n) == 0 || n < 1 {
            once("AERIE_SHOT: no EGL config for the context");
            return;
        }
        let attribs = [EGL_WIDTH, w, EGL_HEIGHT, h, EGL_NONE];
        let pbuf = create_pbuf(dpy, config, attribs.as_ptr());
        if pbuf.is_null() {
            once(&format!("AERIE_SHOT: eglCreatePbufferSurface failed ({:#x})", get_err()));
            return;
        }
        if make_cur(dpy, pbuf, pbuf, ctx) == 0 {
            once(&format!("AERIE_SHOT: eglMakeCurrent(pbuffer) failed ({:#x})", get_err()));
            return;
        }
        eprintln!("aerie-loader: gl: AERIE_SHOT — FBO 0 backed by a {w}x{h} pbuffer");
        // Diagnostic: paint FBO 0 magenta once. If captured frames stay
        // magenta the client never draws to FBO 0 (it presents elsewhere);
        // if they go black it targets FBO 0 but draws nothing visible.
        if std::env::var_os("AERIE_SHOT_PROBE").is_some() {
            real!("glClearColor": fn(f32, f32, f32, f32))(1.0, 0.0, 1.0, 1.0);
            real!("glClear": fn(u32))(0x4000); // GL_COLOR_BUFFER_BIT
            eprintln!("aerie-loader: gl: AERIE_SHOT_PROBE — cleared FBO 0 magenta");
        }
    }
}

extern "C" fn debug_message(
    _source: u32,
    ty: u32,
    _id: u32,
    severity: u32,
    len: i32,
    msg: *const c_char,
    _user: *const c_void,
) {
    // Notifications (0x826B) are chatter.
    if severity == 0x826B {
        return;
    }
    let text = if len > 0 {
        String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(msg as *const u8, len as usize) })
            .into_owned()
    } else {
        unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned()
    };
    let kind = if ty == 0x824C { "error" } else { "note" };
    once(&format!("{kind}: {}", text.trim_end()));
}

fn install_debug() {
    let cb = real!("glDebugMessageCallback": fn(usize, *const c_void));
    cb(debug_message as *const () as usize, std::ptr::null());
    let enable = real!("glEnable": fn(u32));
    enable(0x92E0); // GL_DEBUG_OUTPUT
    enable(0x8242); // GL_DEBUG_OUTPUT_SYNCHRONOUS
    eprintln!("aerie-loader: gl: debug messages on");
}

// --- strings and limits the client reads ----------------------------------

extern "C" fn get_string(name: u32) -> *const u8 {
    match name {
        0x1F02 => c"4.1 Aerie (OpenGL ES 3.2)".as_ptr() as *const u8, // GL_VERSION
        0x8B8C => c"4.10".as_ptr() as *const u8,                       // GL_SHADING_LANGUAGE_VERSION
        _ => real!("glGetString": fn(u32) -> *const u8)(name),
    }
}

extern "C" fn get_integerv(pname: u32, out: *mut i32) {
    match pname {
        0x821B if !out.is_null() => unsafe { *out = 4 }, // GL_MAJOR_VERSION
        0x821C if !out.is_null() => unsafe { *out = 1 }, // GL_MINOR_VERSION
        0x826E if !out.is_null() => unsafe { *out = 0 }, // GL_CONTEXT_PROFILE_MASK
        0x0C32 if !out.is_null() => unsafe { *out = 1 }, // GL_DOUBLEBUFFER: ES has no query, say yes
        _ => real!("glGetIntegerv": fn(u32, *mut i32))(pname, out),
    }
}

extern "C" fn get_framebuffer_attachment_parameteriv(
    target: u32,
    attachment: u32,
    pname: u32,
    out: *mut i32,
) {
    // The default framebuffer's colour is GL_BACK_LEFT on desktop, GL_BACK
    // on ES.
    let attachment = if attachment == 0x0402 { 0x0405 } else { attachment };
    real!("glGetFramebufferAttachmentParameteriv": fn(u32, u32, u32, *mut i32))(
        target, attachment, pname, out,
    );
}

/// The format and type ES requires for sized internal format `f` (ES
/// takes only the combinations of its table, where desktop GL converts),
/// and the internal format ES has in its place.
fn es_texture_format(f: i32) -> Option<(i32, u32, u32)> {
    const UBYTE: u32 = 0x1401;
    const USHORT: u32 = 0x1403;
    const UINT: u32 = 0x1405;
    const FLOAT: u32 = 0x1406;
    const HALF: u32 = 0x140B;
    const RED: u32 = 0x1903;
    const RG: u32 = 0x8227;
    const RGB: u32 = 0x1907;
    const RGBA: u32 = 0x1908;
    const DEPTH: u32 = 0x1902;
    Some(match f {
        0x8229 => (f, RED, UBYTE),                  // R8
        0x822B => (f, RG, UBYTE),                   // RG8
        0x8051 => (f, RGB, UBYTE),                  // RGB8
        0x8058 | 0x8C43 => (f, RGBA, UBYTE),        // RGBA8, SRGB8_ALPHA8
        0x8C41 => (f, RGB, UBYTE),                  // SRGB8
        0x8059 => (f, RGBA, 0x8368),                // RGB10_A2
        0x8052 => (0x8059, RGBA, 0x8368),           // RGB10: ES has RGB10_A2
        0x8C3A => (f, RGB, HALF),                   // R11F_G11F_B10F
        0x822D => (f, RED, HALF),                   // R16F
        0x822E => (f, RED, FLOAT),                  // R32F
        0x822F => (f, RG, HALF),                    // RG16F
        0x8230 => (f, RG, FLOAT),                   // RG32F
        0x881B => (f, RGB, HALF),                   // RGB16F
        0x881A => (f, RGBA, HALF),                  // RGBA16F
        0x8815 => (f, RGB, FLOAT),                  // RGB32F
        0x8814 => (f, RGBA, FLOAT),                 // RGBA32F
        0x8232 => (f, 0x8D94, UBYTE),               // R8UI
        0x8234 => (f, 0x8D94, USHORT),              // R16UI
        0x8236 => (f, 0x8D94, UINT),                // R32UI
        0x823C => (f, 0x8228, UINT),                // RG32UI
        0x8D70 => (f, 0x8D99, UINT),                // RGBA32UI
        0x81A5 => (f, DEPTH, USHORT),               // DEPTH_COMPONENT16
        0x81A6 | 0x81A7 => (0x81A6, DEPTH, UINT),   // DEPTH_COMPONENT24 (and 32)
        0x8CAC => (f, DEPTH, FLOAT),                // DEPTH_COMPONENT32F
        0x88F0 => (f, 0x84F9, 0x84FA),              // DEPTH24_STENCIL8
        0x8CAD => (f, 0x84F9, 0x8DAD),              // DEPTH32F_STENCIL8
        _ => return None,
    })
}

/// Whether a pixel-unpack buffer is bound (then `pixels` is an offset into
/// it, and a null one is data).
fn unpack_buffer_bound() -> bool {
    let mut b = 0i32;
    real!("glGetIntegerv": fn(u32, *mut i32))(0x88EF, &mut b);
    b != 0
}

/// `glTexImage2D` in ES's terms: ES takes a sized internal format only
/// with the format and type of its table, where desktop GL converts. A
/// texture made without data (a render target) gets the table's; data
/// given as RGBA bytes for an RGB8 texture keeps an RGBA8 one (the data
/// decides). `GL_RGB10` and the 32-bit depth format become the nearest ES
/// has.
#[allow(clippy::too_many_arguments)]
extern "C" fn tex_image_2d(
    target: u32,
    level: i32,
    internalformat: i32,
    width: i32,
    height: i32,
    border: i32,
    format: u32,
    ty: u32,
    pixels: *const c_void,
) {
    let from = internalformat;
    let (mut internalformat, mut format, mut ty) = (internalformat, format, ty);
    if let Some((f, fmt, t)) = es_texture_format(internalformat) {
        if pixels.is_null() && !unpack_buffer_bound() {
            (internalformat, format, ty) = (f, fmt, t);
        } else if internalformat == 0x8051 && format == 0x1908 && ty == 0x1401 {
            internalformat = 0x8058; // RGBA bytes: RGBA8
        } else {
            internalformat = f;
        }
    }
    if pixels.is_null() && level == 0 {
        trace_storage("glTexImage2D target", from, internalformat, width, height, 1);
    }
    if target == 0x0DE1 && level == 0 {
        note_depth_texture(internalformat, format, ty, width, height);
    }
    real!("glTexImage2D": fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void))(
        target, level, internalformat, width, height, border, format, ty, pixels,
    );
}

/// The ES internal format for a desktop one of a texture or renderbuffer
/// with storage only (no data): the table's, or the sized form of an
/// unsized one.
fn es_storage_format(f: i32) -> i32 {
    es_texture_format(f).map_or(sized(f as u32) as i32, |(e, _, _)| e)
}

/// Logs a storage call when `AERIE_GL_DEBUG` is set (each distinct one once).
fn trace_storage(what: &str, from: i32, to: i32, w: i32, h: i32, d: i32) {
    if debug() {
        once(&format!("{what}: {from:#x} -> {to:#x} ({w}x{h}x{d})"));
    }
}

/// `glTexImage3D` (arrays, 3D textures) in ES's terms, as `glTexImage2D`.
#[allow(clippy::too_many_arguments)]
extern "C" fn tex_image_3d(
    target: u32,
    level: i32,
    internalformat: i32,
    width: i32,
    height: i32,
    depth: i32,
    border: i32,
    format: u32,
    ty: u32,
    pixels: *const c_void,
) {
    let from = internalformat;
    let (mut internalformat, mut format, mut ty) = (internalformat, format, ty);
    if let Some((f, fmt, t)) = es_texture_format(internalformat) {
        if pixels.is_null() && !unpack_buffer_bound() {
            (internalformat, format, ty) = (f, fmt, t);
        } else if internalformat == 0x8051 && format == 0x1908 && ty == 0x1401 {
            internalformat = 0x8058;
        } else {
            internalformat = f;
        }
    }
    trace_storage("glTexImage3D", from, internalformat, width, height, depth);
    if debug() {
        once(&format!("glTexImage3D({target:#x}) format {format:#x} type {ty:#x} data {}", !pixels.is_null()));
    }
    real!("glTexImage3D": fn(u32, i32, i32, i32, i32, i32, i32, u32, u32, *const c_void))(
        target, level, internalformat, width, height, depth, border, format, ty, pixels,
    );
}

extern "C" fn tex_storage_2d(target: u32, levels: i32, ifmt: i32, w: i32, h: i32) {
    let f = es_storage_format(ifmt);
    trace_storage("glTexStorage2D", ifmt, f, w, h, 1);
    real!("glTexStorage2D": fn(u32, i32, i32, i32, i32))(target, levels, f, w, h);
}

extern "C" fn tex_storage_3d(target: u32, levels: i32, ifmt: i32, w: i32, h: i32, d: i32) {
    let f = es_storage_format(ifmt);
    trace_storage("glTexStorage3D", ifmt, f, w, h, d);
    real!("glTexStorage3D": fn(u32, i32, i32, i32, i32, i32))(target, levels, f, w, h, d);
}

/// Renderbuffers: ES renders only to sized formats of its own (no 32-bit
/// integer depth, no unsized ones, no RGB10).
extern "C" fn renderbuffer_storage(target: u32, ifmt: i32, w: i32, h: i32) {
    let f = es_storage_format(ifmt);
    trace_storage("glRenderbufferStorage", ifmt, f, w, h, 1);
    real!("glRenderbufferStorage": fn(u32, i32, i32, i32))(target, f, w, h);
}

extern "C" fn renderbuffer_storage_multisample(target: u32, samples: i32, ifmt: i32, w: i32, h: i32) {
    let f = es_storage_format(ifmt);
    trace_storage("glRenderbufferStorageMultisample", ifmt, f, w, h, samples);
    real!("glRenderbufferStorageMultisample": fn(u32, i32, i32, i32, i32))(target, samples, f, w, h);
}

/// The 2D depth textures (name -> internal format, format, type, size):
/// ES makes no mipmaps of depth, which desktop GL does.
static DEPTH_TEXTURES: Mutex<Option<HashMap<u32, (i32, u32, u32, i32, i32)>>> = Mutex::new(None);

fn bound_texture_2d() -> u32 {
    let mut t = 0i32;
    real!("glGetIntegerv": fn(u32, *mut i32))(0x8069, &mut t); // TEXTURE_BINDING_2D
    t as u32
}

fn note_depth_texture(ifmt: i32, format: u32, ty: u32, w: i32, h: i32) {
    let name = bound_texture_2d();
    let mut g = DEPTH_TEXTURES.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if matches!(format, 0x1902 | 0x84F9) {
        m.insert(name, (ifmt, format, ty, w, h));
        drop(g);
        fix_depth_filters(0x0DE1);
    } else {
        m.remove(&name);
    }
}

/// `glGenerateMipmap`: for a depth texture (a depth pyramid the client
/// then fills level by level) the levels are made empty, as ES has no
/// mipmap generation for depth.
extern "C" fn generate_mipmap(target: u32) {
    let depth = if target == 0x0DE1 {
        let name = bound_texture_2d();
        DEPTH_TEXTURES
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|m| m.get(&name).copied())
    } else {
        None
    };
    let Some((ifmt, format, ty, w, h)) = depth else {
        real!("glGenerateMipmap": fn(u32))(target);
        return;
    };
    let mut unpack = 0i32;
    real!("glGetIntegerv": fn(u32, *mut i32))(0x88EF, &mut unpack);
    if unpack != 0 {
        real!("glBindBuffer": fn(u32, u32))(0x88EC, 0);
    }
    let (mut lw, mut lh, mut level) = (w, h, 0);
    while lw > 1 || lh > 1 {
        lw = (lw / 2).max(1);
        lh = (lh / 2).max(1);
        level += 1;
        real!("glTexImage2D": fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void))(
            target, level, ifmt, lw, lh, 0, format, ty, std::ptr::null(),
        );
    }
    if unpack != 0 {
        real!("glBindBuffer": fn(u32, u32))(0x88EC, unpack as u32);
    }
    if debug() {
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!("aerie-loader: gl: glGenerateMipmap: depth {ifmt:#x} {w}x{h}: {level} levels made empty (call {n})");
        }
    }
}

// --- draw counts (AERIE_GL_DRAWS=1, a test) ---------------------------------

fn draws_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AERIE_GL_DRAWS").is_some_and(|v| v != "0"))
}

static CURRENT_PROGRAM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// This frame's draws: (program, draw framebuffer) -> (calls, elements).
static DRAWS: std::sync::LazyLock<Mutex<HashMap<(u32, u32), (u64, u64)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn count_draw(n: i64) {
    let prog = CURRENT_PROGRAM.load(std::sync::atomic::Ordering::Relaxed);
    let mut fbo = 0i32;
    real!("glGetIntegerv": fn(u32, *mut i32))(0x8CA6, &mut fbo); // DRAW_FRAMEBUFFER_BINDING
    let mut d = DRAWS.lock().unwrap();
    let e = d.entry((prog, fbo as u32)).or_default();
    e.0 += 1;
    e.1 += n.max(0) as u64;
}

extern "C" fn use_program(p: u32) {
    CURRENT_PROGRAM.store(p, std::sync::atomic::Ordering::Relaxed);
    real!("glUseProgram": fn(u32))(p);
}

extern "C" fn draw_arrays(mode: u32, first: i32, count: i32) {
    count_draw(count as i64);
    real!("glDrawArrays": fn(u32, i32, i32))(mode, first, count);
}

extern "C" fn draw_elements(mode: u32, count: i32, ty: u32, idx: *const c_void) {
    count_draw(count as i64);
    real!("glDrawElements": fn(u32, i32, u32, *const c_void))(mode, count, ty, idx);
}

extern "C" fn draw_arrays_instanced(mode: u32, first: i32, count: i32, inst: i32) {
    count_draw(count as i64 * inst as i64);
    real!("glDrawArraysInstanced": fn(u32, i32, i32, i32))(mode, first, count, inst);
}

extern "C" fn draw_elements_instanced(mode: u32, count: i32, ty: u32, idx: *const c_void, inst: i32) {
    count_draw(count as i64 * inst as i64);
    real!("glDrawElementsInstanced": fn(u32, i32, u32, *const c_void, i32))(mode, count, ty, idx, inst);
}

/// `AERIE_GL_FBO_DUMP=8,10` (with `AERIE_GL_DRAWS` and `AERIE_SHOT`): the
/// colour attachments of these framebuffers as they are at the end of the
/// frame, raw, in the format and type the driver reads them in
/// (`fbo{id}-c{i}-f{frame}-{w}x{h}-{format}-{type}.raw`).
fn dump_fbos(f: u64) {
    let (Some(list), Some(dir)) = (
        std::env::var("AERIE_GL_FBO_DUMP").ok(),
        std::env::var("AERIE_SHOT").ok(),
    ) else {
        return;
    };
    let geti = |p: u32| {
        let mut v = 0i32;
        real!("glGetIntegerv": fn(u32, *mut i32))(p, &mut v);
        v
    };
    let bind = real!("glBindFramebuffer": fn(u32, u32));
    let read_buffer = real!("glReadBuffer": fn(u32));
    let attach_iv = real!("glGetFramebufferAttachmentParameteriv": fn(u32, u32, u32, *mut i32));
    let (old_read, old_buf) = (geti(0x8CAA), geti(0x0C02));
    for id in list.split(',').filter_map(|x| x.trim().parse::<u32>().ok()) {
        bind(0x8CA8, id);
        for i in 0..8u32 {
            let att = 0x8CE0 + i;
            let mut ty = 0i32;
            attach_iv(0x8CA8, att, 0x8CD0, &mut ty); // OBJECT_TYPE
            if ty == 0 {
                continue;
            }
            read_buffer(att);
            let (fmt, typ) = (geti(0x8B9B) as u32, geti(0x8B9A) as u32);
            let mut vp = [0i32; 4];
            real!("glGetIntegerv": fn(u32, *mut i32))(0x0BA2, vp.as_mut_ptr());
            let (w, h) = shot_size();
            let bpp = match typ {
                0x1406 => 16, // FLOAT (RGBA)
                0x140B => 8,  // HALF_FLOAT
                _ => 4,
            };
            let comps = match fmt { 0x1903 | 0x8D94 => 1, 0x8227 | 0x8228 => 2, _ => 4 };
            let size = (w * h) as usize * bpp.max(4) * comps.max(1);
            let mut buf = vec![0u8; size];
            real!("glReadPixels": fn(i32, i32, i32, i32, u32, u32, *mut c_void))(
                0, 0, w, h, fmt, typ, buf.as_mut_ptr().cast(),
            );
            let name = format!("{dir}/fbo{id}-c{i}-f{f}-{w}x{h}-{fmt:x}-{typ:x}.raw");
            let _ = std::fs::write(&name, &buf);
            eprintln!("aerie-loader: gl: dumped {name}");
        }
    }
    bind(0x8CA8, old_read as u32);
    read_buffer(old_buf as u32);
}

extern "C" fn vertex_attrib_ipointer(i: u32, size: i32, ty: u32, stride: i32, p: *const c_void) {
    once(&format!(
        "glVertexAttribIPointer(prog {}, {i}, size {size}, type {ty:#x}, stride {stride}, offset {})",
        CURRENT_PROGRAM.load(std::sync::atomic::Ordering::Relaxed),
        p as usize
    ));
    real!("glVertexAttribIPointer": fn(u32, i32, u32, i32, *const c_void))(i, size, ty, stride, p);
}

extern "C" fn vertex_attrib_pointer(i: u32, size: i32, ty: u32, norm: u8, stride: i32, p: *const c_void) {
    once(&format!(
        "glVertexAttribPointer(prog {}, {i}, size {size}, type {ty:#x}, norm {norm}, stride {stride}, offset {})",
        CURRENT_PROGRAM.load(std::sync::atomic::Ordering::Relaxed),
        p as usize
    ));
    real!("glVertexAttribPointer": fn(u32, i32, u32, u8, i32, *const c_void))(i, size, ty, norm, stride, p);
}

/// At the end of frame `f`: every 30th frame, the frame's draws by program
/// (with its shaders' dump names) and framebuffer.
pub fn frame_end(f: u64) {
    if !draws_on() {
        return;
    }
    let d = std::mem::take(&mut *DRAWS.lock().unwrap());
    if f % 30 != 0 {
        return;
    }
    dump_fbos(f);
    let p = PROGRAMS.lock().unwrap();
    let mut rows: Vec<_> = d.into_iter().collect();
    rows.sort_by_key(|((prog, fbo), _)| (*fbo, *prog));
    eprintln!("aerie-loader: gl: draws of frame {f}:");
    for ((prog, fbo), (calls, n)) in rows {
        let names: Vec<String> = p
            .attached
            .get(&prog)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let st = match p.stage.get(s)? {
                    0x8B31 => "vert",
                    0x8B30 => "frag",
                    _ => return None,
                };
                Some(format!("{st}-{:016x}", p.hash.get(s)?))
            })
            .collect();
        eprintln!("aerie-loader: gl:   fbo {fbo} prog {prog} [{}]: {calls} draws, {n} vertices", names.join(" "));
    }
}

/// Texture parameters ES does not have (the LOD bias, the border colour's
/// integer forms) are dropped.
fn es_tex_param(pname: u32) -> bool {
    !matches!(pname, 0x8501) // GL_TEXTURE_LOD_BIAS
}

extern "C" fn tex_parameteri(target: u32, pname: u32, v: i32) {
    if es_tex_param(pname) {
        if debug() && target != 0x0DE1 {
            once(&format!("glTexParameteri({target:#x}, {pname:#x}, {v:#x})"));
        }
        if pname == 0x884C {
            real!("glTexParameteri": fn(u32, u32, i32))(target, pname, v);
            depth_filter(target, pname, v);
            return;
        }
        let v = depth_filter(target, pname, v);
        real!("glTexParameteri": fn(u32, u32, i32))(target, pname, v);
    }
}

extern "C" fn tex_parameterf(target: u32, pname: u32, v: f32) {
    if es_tex_param(pname) {
        if matches!(pname, 0x2800 | 0x2801) {
            let v = depth_filter(target, pname, v as i32);
            real!("glTexParameteri": fn(u32, u32, i32))(target, pname, v);
        } else {
            real!("glTexParameterf": fn(u32, u32, f32))(target, pname, v);
        }
    }
}

/// The nearest form of a filter (`GL_LINEAR*` -> `GL_NEAREST*`).
fn nearest_filter(v: i32) -> i32 {
    match v {
        0x2601 => 0x2600,                   // LINEAR -> NEAREST
        0x2701..=0x2703 => 0x2700,          // *_MIPMAP_* -> NEAREST_MIPMAP_NEAREST
        v => v,
    }
}

fn is_bound_depth_texture(target: u32) -> bool {
    target == 0x0DE1
        && DEPTH_TEXTURES
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|m| m.contains_key(&bound_texture_2d()))
}

fn compare_mode_none(target: u32) -> bool {
    let mut mode = 0i32;
    real!("glGetTexParameteriv": fn(u32, u32, *mut i32))(target, 0x884C, &mut mode);
    mode == 0 // GL_NONE
}

/// ES does not filter depth textures read as values (no compare mode):
/// with a linear filter such a texture is incomplete and reads as zero,
/// where desktop GL filters it. Its filters become the nearest ones.
fn depth_filter(target: u32, pname: u32, v: i32) -> i32 {
    if !is_bound_depth_texture(target) {
        return v;
    }
    let tex = bound_texture_2d();
    match pname {
        0x2800 | 0x2801 => {
            // MAG_FILTER, MIN_FILTER: kept as asked, for a compare mode later.
            WANTED_FILTERS.lock().unwrap().insert((tex, pname), v);
            if compare_mode_none(target) { nearest_filter(v) } else { v }
        }
        0x884C if v != 0 => {
            // A compare mode on: the filters asked for come back (ES filters
            // depth compared with a reference).
            let wanted: Vec<(u32, i32)> = [0x2800u32, 0x2801]
                .iter()
                .filter_map(|p| WANTED_FILTERS.lock().unwrap().get(&(tex, *p)).map(|w| (*p, *w)))
                .collect();
            for (p, w) in wanted {
                real!("glTexParameteri": fn(u32, u32, i32))(target, p, w);
            }
            v
        }
        _ => v,
    }
}

/// The filters the client asked for on depth textures ((texture, pname) -> value).
static WANTED_FILTERS: std::sync::LazyLock<Mutex<HashMap<(u32, u32), i32>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// The bound depth texture's filters, made nearest when it is read as
/// values (called when it gets its depth format).
fn fix_depth_filters(target: u32) {
    if !compare_mode_none(target) {
        return;
    }
    for pname in [0x2800u32, 0x2801] {
        let mut v = 0i32;
        real!("glGetTexParameteriv": fn(u32, u32, *mut i32))(target, pname, &mut v);
        let n = nearest_filter(v);
        if n != v {
            WANTED_FILTERS.lock().unwrap().insert((bound_texture_2d(), pname), v);
            real!("glTexParameteri": fn(u32, u32, i32))(target, pname, n);
        }
    }
}

/// `glPixelStorei`: only the parameters ES has (desktop's byte swapping,
/// bit order and the image-height/skip-images pack forms are not there).
extern "C" fn pixel_storei(pname: u32, v: i32) {
    let es = matches!(
        pname,
        0x0CF2..=0x0CF5 // UNPACK_ROW_LENGTH, SKIP_ROWS, SKIP_PIXELS, ALIGNMENT
            | 0x0D02..=0x0D05 // PACK_ROW_LENGTH, SKIP_ROWS, SKIP_PIXELS, ALIGNMENT
            | 0x806E // UNPACK_IMAGE_HEIGHT
            | 0x806D // UNPACK_SKIP_IMAGES
    );
    if es {
        real!("glPixelStorei": fn(u32, i32))(pname, v);
    }
}

// --- capabilities ES does not have -------------------------------------------

/// A desktop capability as ES knows it: `None` when ES has no such switch
/// (it is always on, or there is nothing to turn on).
fn cap(c: u32) -> Option<u32> {
    match c {
        0x8642 => None,          // GL_PROGRAM_POINT_SIZE: always on
        0x884F => None,          // GL_TEXTURE_CUBE_MAP_SEAMLESS: always on
        0x809D => None,          // GL_MULTISAMPLE: by the surface
        0x8DB9 => None,          // GL_FRAMEBUFFER_SRGB: by the format
        0x0B20 | 0x0B41 => None, // line and polygon smoothing
        0x8861 => None,          // GL_POINT_SPRITE
        0x864F => None,          // GL_DEPTH_CLAMP
        0x3000..=0x3007 => None, // GL_CLIP_DISTANCEi
        0x8F9D => Some(0x8D69),  // GL_PRIMITIVE_RESTART: the fixed index
        c => Some(c),
    }
}

extern "C" fn enable(c: u32) {
    match cap(c) {
        Some(c) => real!("glEnable": fn(u32))(c),
        None => once(&format!("glEnable({c:#x}) has no ES switch; left as is")),
    }
}

extern "C" fn disable(c: u32) {
    if let Some(c) = cap(c) {
        real!("glDisable": fn(u32))(c);
    }
}

extern "C" fn is_enabled(c: u32) -> u8 {
    match cap(c) {
        Some(c) => real!("glIsEnabled": fn(u32) -> u8)(c),
        None => 1,
    }
}

// --- calls with a desktop shape ------------------------------------------------

extern "C" fn draw_buffer(mode: u32) {
    // ES wants attachment i at place i.
    let mut bufs = [0u32; 8];
    let n = match mode {
        0x8CE0..=0x8CE7 => {
            let i = (mode - 0x8CE0) as usize;
            bufs[i] = mode;
            i + 1
        }
        m => {
            bufs[0] = m;
            1
        }
    };
    real!("glDrawBuffers": fn(i32, *const u32))(n as i32, bufs.as_ptr());
}

extern "C" fn clear_depth(d: f64) {
    real!("glClearDepthf": fn(f32))(d as f32);
}

extern "C" fn polygon_mode(_face: u32, mode: u32) {
    if mode != 0x1B02 {
        once(&format!("glPolygonMode({mode:#x}): ES fills only"));
    }
}

extern "C" fn point_size(_size: f32) {}
extern "C" fn push_group_marker(_len: i32, _marker: *const c_char) {}
extern "C" fn pop_group_marker() {}

extern "C" fn vertex_attrib_2f(i: u32, x: f32, y: f32) {
    real!("glVertexAttrib4f": fn(u32, f32, f32, f32, f32))(i, x, y, 0.0, 1.0);
}

extern "C" fn vertex_attrib_i2i(i: u32, x: i32, y: i32) {
    real!("glVertexAttribI4i": fn(u32, i32, i32, i32, i32))(i, x, y, 0, 1);
}

#[allow(clippy::too_many_arguments)]
extern "C" fn tex_image_1d(
    _target: u32,
    _level: i32,
    _ifmt: i32,
    _w: i32,
    _border: i32,
    _fmt: u32,
    _ty: u32,
    _data: *const c_void,
) {
    once("glTexImage1D: ES has no 1D textures; skipped");
}

/// A sized internal format for an unsized one (immutable storage wants it).
fn sized(ifmt: u32) -> u32 {
    match ifmt {
        0x1908 => 0x8058, // GL_RGBA -> GL_RGBA8
        0x1907 => 0x8051, // GL_RGB -> GL_RGB8
        0x1903 => 0x8229, // GL_RED -> GL_R8
        0x8227 => 0x822B, // GL_RG -> GL_RG8
        0x1902 => 0x81A6, // GL_DEPTH_COMPONENT -> 24
        0x84F9 => 0x88F0, // GL_DEPTH_STENCIL -> DEPTH24_STENCIL8
        0x81A7 => 0x8CAC, // GL_DEPTH_COMPONENT32 -> 32F
        f => f,
    }
}

extern "C" fn tex_image_2d_multisample(
    target: u32,
    samples: i32,
    ifmt: u32,
    w: i32,
    h: i32,
    fixed: u8,
) {
    real!("glTexStorage2DMultisample": fn(u32, i32, u32, i32, i32, u8))(
        target,
        samples,
        sized(ifmt),
        w,
        h,
        fixed,
    );
}

// --- read-backs and clears ES lacks --------------------------------------------

extern "C" fn get_buffer_sub_data(target: u32, offset: isize, size: isize, data: *mut c_void) {
    if size <= 0 || data.is_null() {
        return;
    }
    let map = real!("glMapBufferRange": fn(u32, isize, isize, u32) -> *const c_void);
    let p = map(target, offset, size, 0x1); // GL_MAP_READ_BIT
    if p.is_null() {
        once("glGetBufferSubData: the buffer did not map");
        return;
    }
    unsafe { std::ptr::copy_nonoverlapping(p as *const u8, data as *mut u8, size as usize) };
    real!("glUnmapBuffer": fn(u32) -> u8)(target);
}

/// A framebuffer of this layer's own, made once.
fn scratch_fbo() -> u32 {
    static FBO: OnceLock<u32> = OnceLock::new();
    *FBO.get_or_init(|| {
        let mut f = 0u32;
        real!("glGenFramebuffers": fn(i32, *mut u32))(1, &mut f);
        f
    })
}

fn get_int(pname: u32) -> i32 {
    let mut v = 0i32;
    real!("glGetIntegerv": fn(u32, *mut i32))(pname, &mut v);
    v
}

/// The texture bound to `target` (2D and 2D array).
fn bound_texture(target: u32) -> u32 {
    get_int(match target {
        0x8C1A => 0x8C1D, // GL_TEXTURE_2D_ARRAY
        0x806F => 0x806A, // GL_TEXTURE_3D
        _ => 0x8069,      // GL_TEXTURE_2D
    }) as u32
}

/// Runs `f` with `tex` (level `level`, layer `layer` of an array) as the
/// scratch framebuffer's colour or depth attachment, then puts the
/// framebuffer bindings back.
fn with_attached(tex: u32, level: i32, layer: Option<i32>, depth: bool, f: impl FnOnce()) {
    let (read, draw) = (get_int(0x8CAA) as u32, get_int(0x8CA6) as u32);
    let bind = real!("glBindFramebuffer": fn(u32, u32));
    bind(0x8D40, scratch_fbo()); // GL_FRAMEBUFFER
    let at = if depth { 0x8D00 } else { 0x8CE0 }; // DEPTH / COLOR0
    match layer {
        Some(l) => real!("glFramebufferTextureLayer": fn(u32, u32, u32, i32, i32))(
            0x8D40, at, tex, level, l,
        ),
        None => real!("glFramebufferTexture2D": fn(u32, u32, u32, u32, i32))(
            0x8D40, at, 0x0DE1, tex, level,
        ),
    }
    f();
    real!("glFramebufferTexture2D": fn(u32, u32, u32, u32, i32))(0x8D40, at, 0x0DE1, 0, 0);
    bind(0x8CA8, read);
    bind(0x8CA9, draw);
}

extern "C" fn get_tex_image(target: u32, level: i32, fmt: u32, ty: u32, pixels: *mut c_void) {
    let mut w = 0;
    let mut h = 0;
    let param = real!("glGetTexLevelParameteriv": fn(u32, i32, u32, *mut i32));
    param(target, level, 0x1000, &mut w); // GL_TEXTURE_WIDTH
    param(target, level, 0x1001, &mut h); // GL_TEXTURE_HEIGHT
    if target != 0x0DE1 {
        once(&format!("glGetTexImage({target:#x}): only 2D textures read back"));
        return;
    }
    let tex = bound_texture(target);
    with_attached(tex, level, None, fmt == 0x1902, || {
        real!("glReadPixels": fn(i32, i32, i32, i32, u32, u32, *mut c_void))(
            0, 0, w, h, fmt, ty, pixels,
        );
    });
}

/// Clears `tex` to the value at `data` (zero when null), in `x,y,w,h` of
/// each layer from `z` for `d` layers.
#[allow(clippy::too_many_arguments)]
fn clear_texture(
    tex: u32,
    level: i32,
    region: Option<[i32; 6]>,
    fmt: u32,
    ty: u32,
    data: *const c_void,
) {
    let depth = fmt == 0x1902 || fmt == 0x84F9;
    let integer = matches!(fmt, 0x8D94..=0x8D9A | 0x8228);
    let mut f = [0f32; 4];
    let mut i = [0i32; 4];
    if !data.is_null() {
        let n = match fmt {
            0x1903 | 0x8D94 | 0x1902 => 1, // RED, RED_INTEGER, DEPTH
            0x8227 | 0x8228 => 2,          // RG, RG_INTEGER
            0x1907 | 0x8D98 => 3,          // RGB, RGB_INTEGER
            _ => 4,
        };
        for k in 0..n {
            unsafe {
                match ty {
                    0x1406 => f[k] = *(data as *const f32).add(k), // FLOAT
                    0x1401 => f[k] = *(data as *const u8).add(k) as f32 / 255.0, // UNSIGNED_BYTE
                    0x1404 | 0x1405 => i[k] = *(data as *const i32).add(k), // INT, UNSIGNED_INT
                    _ => once(&format!("glClearTexImage: type {ty:#x} cleared to zero")),
                }
            }
        }
    }
    let layers = match region {
        Some(r) => (r[2], r[5].max(1)),
        None => (0, 1),
    };
    let array = get_int(0x8C1D) as u32 == tex && tex != 0;
    for l in layers.0..layers.0 + layers.1 {
        let layer = array.then_some(l);
        with_attached(tex, level, layer, depth, || {
            let scissor = real!("glScissor": fn(i32, i32, i32, i32));
            let had = real!("glIsEnabled": fn(u32) -> u8)(0x0C11);
            if let Some(r) = region {
                real!("glEnable": fn(u32))(0x0C11); // GL_SCISSOR_TEST
                scissor(r[0], r[1], r[3], r[4]);
            }
            if depth {
                real!("glClearBufferfv": fn(u32, i32, *const f32))(0x1801, 0, f.as_ptr());
            } else if integer {
                real!("glClearBufferiv": fn(u32, i32, *const i32))(0x1800, 0, i.as_ptr());
            } else {
                real!("glClearBufferfv": fn(u32, i32, *const f32))(0x1800, 0, f.as_ptr());
            }
            if region.is_some() && had == 0 {
                real!("glDisable": fn(u32))(0x0C11);
            }
        });
    }
}

extern "C" fn clear_tex_image(tex: u32, level: i32, fmt: u32, ty: u32, data: *const c_void) {
    clear_texture(tex, level, None, fmt, ty, data);
}

#[allow(clippy::too_many_arguments)]
extern "C" fn clear_tex_sub_image(
    tex: u32,
    level: i32,
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    h: i32,
    d: i32,
    fmt: u32,
    ty: u32,
    data: *const c_void,
) {
    clear_texture(tex, level, Some([x, y, z, w, h, d]), fmt, ty, data);
}

// --- Apple arm64 stack-argument packing -----------------------------------
//
// Apple's arm64 ABI packs a function's stack arguments tightly — a 32-bit
// argument takes a 4-byte slot — where AAPCS64 (the host's Mesa) gives every
// stack argument its own 8-byte slot. The first eight integer arguments are
// in x0–x7 either way, so only a function with more than eight arguments and
// two adjacent 32-bit ones on the stack mismarshals: Mesa reads the second
// from the wrong offset (it was seeing the low half of the `pixels` pointer
// as `type`). These are the GL calls where that happens; each reads the two
// packed 32-bit slots back out of one host-ABI 8-byte slot.

/// `glBlitFramebuffer(... , mask, filter)` — `mask`|`filter` share a slot.
#[allow(clippy::too_many_arguments)]
extern "C" fn blit_framebuffer(
    sx0: i32,
    sy0: i32,
    sx1: i32,
    sy1: i32,
    dx0: i32,
    dy0: i32,
    dx1: i32,
    dy1: i32,
    mask_filter: u64,
) {
    let (mask, filter) = (mask_filter as u32, (mask_filter >> 32) as u32);
    real!("glBlitFramebuffer": fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32))(
        sx0, sy0, sx1, sy1, dx0, dy0, dx1, dy1, mask, filter,
    );
}

/// `glTexSubImage3D(... , format, type, pixels)` — `format`|`type` share a
/// slot; `pixels` is 8-byte aligned and lands at the same offset in both ABIs.
#[allow(clippy::too_many_arguments)]
extern "C" fn tex_sub_image_3d(
    target: u32,
    level: i32,
    xoff: i32,
    yoff: i32,
    zoff: i32,
    width: i32,
    height: i32,
    depth: i32,
    format_type: u64,
    pixels: *const c_void,
) {
    let (format, ty) = (format_type as u32, (format_type >> 32) as u32);
    if debug() {
        once(&format!("glTexSubImage3D({target:#x}, level {level}, format {format:#x}, type {ty:#x})"));
    }
    real!("glTexSubImage3D": fn(u32, i32, i32, i32, i32, i32, i32, i32, u32, u32, *const c_void))(
        target, level, xoff, yoff, zoff, width, height, depth, format, ty, pixels,
    );
}

/// `glCompressedTexSubImage3D(... , format, imageSize, data)` — `format`|
/// `imageSize` share a slot; `data` is 8-byte aligned.
#[allow(clippy::too_many_arguments)]
extern "C" fn compressed_tex_sub_image_3d(
    target: u32,
    level: i32,
    xoff: i32,
    yoff: i32,
    zoff: i32,
    width: i32,
    height: i32,
    depth: i32,
    format_size: u64,
    data: *const c_void,
) {
    let (format, image_size) = (format_size as u32, (format_size >> 32) as i32);
    real!("glCompressedTexSubImage3D": fn(u32, i32, i32, i32, i32, i32, i32, i32, u32, i32, *const c_void))(
        target, level, xoff, yoff, zoff, width, height, depth, format, image_size, data,
    );
}

// --- queries -----------------------------------------------------------------
// Timer queries: ES has none in core; they report no time. Occlusion: ES has
// no sample count, only "any sample passed"; the client culls what its query
// reports as zero samples, so a query ES rejects (or a result read as 0)
// makes chunks and entities vanish. A count becomes the any-passed query,
// whose 1 reads as "visible".

const TIME_ELAPSED: u32 = 0x88BF;
const SAMPLES_PASSED: u32 = 0x8914;
const ANY_SAMPLES_PASSED: u32 = 0x8C2F;

fn es_query_target(target: u32) -> u32 {
    if es() && target == SAMPLES_PASSED { ANY_SAMPLES_PASSED } else { target }
}

extern "C" fn begin_query(target: u32, id: u32) {
    if target == TIME_ELAPSED {
        TIMERS.lock().unwrap().insert(id);
        return;
    }
    real!("glBeginQuery": fn(u32, u32))(es_query_target(target), id);
}

extern "C" fn end_query(target: u32) {
    if target != TIME_ELAPSED {
        real!("glEndQuery": fn(u32))(es_query_target(target));
    }
}

extern "C" fn query_counter(id: u32, _target: u32) {
    TIMERS.lock().unwrap().insert(id);
}

extern "C" fn get_query_object_ui64v(id: u32, pname: u32, out: *mut u64) {
    if out.is_null() {
        return;
    }
    if TIMERS.lock().unwrap().contains(&id) {
        unsafe { *out = u64::from(pname == 0x8867) };
        return;
    }
    let mut v = 0u32;
    real!("glGetQueryObjectuiv": fn(u32, u32, *mut u32))(id, pname, &mut v);
    unsafe { *out = u64::from(v) };
}

extern "C" fn get_query_objectuiv(id: u32, pname: u32, out: *mut u32) {
    if TIMERS.lock().unwrap().contains(&id) {
        if !out.is_null() {
            // GL_QUERY_RESULT_AVAILABLE: ready; the result: no time.
            unsafe { *out = u32::from(pname == 0x8867) };
        }
        return;
    }
    real!("glGetQueryObjectuiv": fn(u32, u32, *mut u32))(id, pname, out);
}

static TIMERS: std::sync::LazyLock<Mutex<HashSet<u32>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

// --- shaders ------------------------------------------------------------------

/// What this layer keeps about shaders and programs.
#[derive(Default)]
struct Programs {
    /// Each shader's uniform initializers, taken out of its source.
    defaults: HashMap<u32, Vec<UniformInit>>,
    /// The shaders attached to each program.
    attached: HashMap<u32, Vec<u32>>,
    /// Each shader's stage (`glCreateShader`'s type).
    stage: HashMap<u32, u32>,
    /// Each shader's source hash (the name `AERIE_GL_DUMP` saves it under).
    hash: HashMap<u32, u64>,
}

static PROGRAMS: std::sync::LazyLock<Mutex<Programs>> =
    std::sync::LazyLock::new(|| Mutex::new(Programs::default()));

/// A uniform's initial value, from `uniform TYPE NAME = VALUE;`.
#[derive(Clone, Debug, PartialEq)]
pub struct UniformInit {
    pub ty: String,
    pub name: String,
    pub value: String,
}

extern "C" fn create_shader(ty: u32) -> u32 {
    let s = real!("glCreateShader": fn(u32) -> u32)(ty);
    PROGRAMS.lock().unwrap().stage.insert(s, ty);
    s
}

extern "C" fn attach_shader(prog: u32, shader: u32) {
    real!("glAttachShader": fn(u32, u32))(prog, shader);
    PROGRAMS
        .lock()
        .unwrap()
        .attached
        .entry(prog)
        .or_default()
        .push(shader);
}

/// Program ids are reused once deleted: a new program starts with nothing
/// attached (the no-op fragment shader of an old one included).
extern "C" fn create_program() -> u32 {
    let prog = real!("glCreateProgram": fn() -> u32)();
    PROGRAMS.lock().unwrap().attached.remove(&prog);
    prog
}

extern "C" fn delete_program(prog: u32) {
    real!("glDeleteProgram": fn(u32))(prog);
    PROGRAMS.lock().unwrap().attached.remove(&prog);
}

extern "C" fn detach_shader(prog: u32, shader: u32) {
    real!("glDetachShader": fn(u32, u32))(prog, shader);
    if let Some(list) = PROGRAMS.lock().unwrap().attached.get_mut(&prog) {
        list.retain(|&s| s != shader);
    }
}

extern "C" fn shader_source(shader: u32, count: i32, strings: *const *const c_char, lens: *const i32) {
    let mut src = String::new();
    for k in 0..count.max(0) as usize {
        let p = unsafe { *strings.add(k) };
        if p.is_null() {
            continue;
        }
        let part = if lens.is_null() || unsafe { *lens.add(k) } < 0 {
            unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
        } else {
            unsafe { std::slice::from_raw_parts(p as *const u8, *lens.add(k) as usize) }.to_vec()
        };
        src.push_str(&String::from_utf8_lossy(&part));
    }
    let (out, defaults) = if es() { to_es(&src) } else { (src.clone(), Vec::new()) };
    // AERIE_GL_NO_HIZ=1 (a test): the Hi-Z culling pass calls every chunk
    // visible, to tell its result from the rest of the world's drawing.
    let out = if std::env::var_os("AERIE_GL_NO_HIZ").is_some_and(|v| v != "0") {
        out.replace(
            "outVisible = HiZOcclusionCull(center, halfSize);",
            // The call stays: its uniforms and inputs must stay active.
            "outVisible = HiZOcclusionCull(center, halfSize) | 1;",
        )
    } else {
        out
    };
    // Triangles culled by a NaN in a vertex's w: desktop GPUs drop them,
    // but GLSL ES leaves `sqrt(-1.0)` undefined (drivers fold it to 0 or
    // infinity, drawing streaks to infinity). The vertex goes outside the
    // clip volume instead; a face's vertices share the decision, so the
    // whole triangle is clipped.
    let out = if es() {
        // AERIE_GL_NO_VCULL=1 (a test): no culling in vertex shaders at all.
        let cull = if std::env::var_os("AERIE_GL_NO_VCULL").is_some_and(|v| v != "0") {
            "gl_Position = gl_Position;"
        } else {
            "gl_Position = vec4(2.0, 2.0, 2.0, 1.0);"
        };
        let out = out.replace("gl_Position.w = NaN;", cull);
        // AERIE_GL_NO_DISCARD=1 (a test): fragment shaders discard nothing.
        if std::env::var_os("AERIE_GL_NO_DISCARD").is_some_and(|v| v != "0") {
            out.replace("discard;", "{}")
        } else {
            out
        }
    } else {
        out
    };
    let out = if es() {
        let stage = PROGRAMS.lock().unwrap().stage.get(&shader).copied();
        match stage {
            Some(0x8B31) => flat_integers(&out, "out"),
            Some(0x8B30) => flat_integers(&out, "in"),
            _ => out,
        }
    } else {
        out
    };
    PROGRAMS.lock().unwrap().hash.insert(shader, fnv(src.as_bytes()));
    if let Some(dir) = dump_dir() {
        let h = fnv(src.as_bytes());
        let stage = match PROGRAMS.lock().unwrap().stage.get(&shader).copied() {
            Some(0x8B31) => "vert",
            Some(0x8B30) => "frag",
            Some(0x8DD9) => "geom",
            Some(0x8E88) => "tesc",
            Some(0x8E87) => "tese",
            Some(0x91B9) => "comp",
            _ => "unk",
        };
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(format!("{dir}/{stage}-{h:016x}.glsl"), &src);
        if es() {
            let _ = std::fs::write(format!("{dir}/{stage}-{h:016x}.es.glsl"), &out);
        }
    }
    if es() {
        PROGRAMS.lock().unwrap().defaults.insert(shader, defaults);
    }
    let c = CString::new(out.replace('\0', "")).unwrap();
    let p = c.as_ptr();
    real!("glShaderSource": fn(u32, i32, *const *const c_char, *const i32))(
        shader,
        1,
        &p,
        std::ptr::null(),
    );
}

fn fnv(b: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &x in b {
        h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

extern "C" fn link_program(prog: u32) {
    // Desktop GL links a program that has only a vertex shader (transform
    // feedback / rasterizer-discard passes); GLSL ES refuses it ("program
    // lacks a fragment shader"). Attach a no-op fragment shader so the link
    // succeeds — its output is discarded by these passes anyway. Compute
    // programs (a compute shader, no vertex) are left alone.
    {
        let (has_vert, has_frag, has_comp) = {
            let p = PROGRAMS.lock().unwrap();
            let stages: Vec<u32> = p
                .attached
                .get(&prog)
                .into_iter()
                .flatten()
                .filter_map(|s| p.stage.get(s).copied())
                .collect();
            (
                stages.contains(&0x8B31),
                stages.contains(&0x8B30),
                stages.contains(&0x91B9),
            )
        };
        if has_vert && !has_frag && !has_comp {
            let fs = real!("glCreateShader": fn(u32) -> u32)(0x8B30);
            let src = CString::new(
                "#version 320 es\nprecision mediump float;\nout vec4 _aerie_unused;\nvoid main() { _aerie_unused = vec4(0.0); }",
            )
            .unwrap();
            let ptr = src.as_ptr();
            real!("glShaderSource": fn(u32, i32, *const *const c_char, *const i32))(
                fs,
                1,
                &ptr,
                std::ptr::null(),
            );
            real!("glCompileShader": fn(u32))(fs);
            real!("glAttachShader": fn(u32, u32))(prog, fs);
            // Kept as attached, so a relink of this program finds it.
            let mut p = PROGRAMS.lock().unwrap();
            p.stage.insert(fs, 0x8B30);
            p.attached.entry(prog).or_default().push(fs);
            drop(p);
            once("attached a no-op fragment shader to a vertex-only program");
        }
    }
    real!("glLinkProgram": fn(u32))(prog);
    let defaults: Vec<UniformInit> = {
        let p = PROGRAMS.lock().unwrap();
        p.attached
            .get(&prog)
            .into_iter()
            .flatten()
            .filter_map(|s| p.defaults.get(s))
            .flatten()
            .cloned()
            .collect()
    };
    if defaults.is_empty() {
        return;
    }
    let mut ok = 0;
    real!("glGetProgramiv": fn(u32, u32, *mut i32))(prog, 0x8B82, &mut ok); // GL_LINK_STATUS
    if ok == 0 {
        return;
    }
    let loc_of = real!("glGetUniformLocation": fn(u32, *const c_char) -> i32);
    for d in defaults {
        let Ok(name) = CString::new(d.name.as_str()) else { continue };
        let loc = loc_of(prog, name.as_ptr());
        if loc < 0 {
            continue;
        }
        if !set_uniform(prog, loc, &d) {
            once(&format!("uniform {} {} = {}: not set", d.ty, d.name, d.value));
        }
    }
}

/// The numbers of a GLSL constant: `1.0`, `-2`, `true`,
/// `vec3(1.0, 0.5, 0)`, and the constant arithmetic the client writes in an
/// initializer (`1.0 / (1.80 * 64.0)`, `vec4(0.2, 2.0, 0.95, 500.0 * 0.95)`)
/// — one value for every component, or one for all.
fn numbers(value: &str, n: usize) -> Option<Vec<f64>> {
    let v = value.trim();
    // A constructor wrapper (`vec4(...)`/`float(...)`) only, not a `(` that
    // belongs to the expression itself (`1.0 / (a * b)`).
    let inner = strip_ctor(v).unwrap_or(v);
    let parts: Vec<f64> =
        split_top(inner).iter().map(|p| eval_const(p.trim())).collect::<Option<_>>()?;
    match parts.len() {
        1 => Some(vec![parts[0]; n]),
        k if k == n => Some(parts),
        _ => None,
    }
}

/// The body of a constructor call `ident( ... )` that is the whole value,
/// e.g. `vec4(1.0, 2.0, 3.0, 4.0)` → `1.0, 2.0, 3.0, 4.0`.
fn strip_ctor(v: &str) -> Option<&str> {
    let open = v.find('(')?;
    let head = v[..open].trim();
    if head.is_empty() || !head.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let body = v.strip_suffix(')')?.get(open + 1..)?;
    balanced(body).then_some(body)
}

fn balanced(s: &str) -> bool {
    let mut d = 0i32;
    for b in s.bytes() {
        match b {
            b'(' => d += 1,
            b')' => {
                d -= 1;
                if d < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    d == 0
}

/// Split on commas at the top paren level (vec components).
fn split_top(s: &str) -> Vec<&str> {
    let (mut out, mut d, mut start) = (Vec::new(), 0i32, 0usize);
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => d += 1,
            b')' => d -= 1,
            b',' if d == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Evaluate one scalar GLSL constant expression: numeric literals (with the
/// `f`/`u` suffixes GLSL allows), `true`/`false`, `+ - * /`, unary sign and
/// parentheses. `None` for anything else (a named constant, a call), which
/// leaves the uniform at its linked default.
fn eval_const(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut p = 0usize;
    let v = eval_add(b, &mut p)?;
    skip_ws(b, &mut p);
    (p == b.len()).then_some(v)
}

fn skip_ws(b: &[u8], p: &mut usize) {
    while b.get(*p).is_some_and(|c| c.is_ascii_whitespace()) {
        *p += 1;
    }
}

fn eval_add(b: &[u8], p: &mut usize) -> Option<f64> {
    let mut v = eval_mul(b, p)?;
    loop {
        skip_ws(b, p);
        match b.get(*p) {
            Some(b'+') => {
                *p += 1;
                v += eval_mul(b, p)?;
            }
            Some(b'-') => {
                *p += 1;
                v -= eval_mul(b, p)?;
            }
            _ => return Some(v),
        }
    }
}

fn eval_mul(b: &[u8], p: &mut usize) -> Option<f64> {
    let mut v = eval_unary(b, p)?;
    loop {
        skip_ws(b, p);
        match b.get(*p) {
            Some(b'*') => {
                *p += 1;
                v *= eval_unary(b, p)?;
            }
            Some(b'/') => {
                *p += 1;
                v /= eval_unary(b, p)?;
            }
            _ => return Some(v),
        }
    }
}

fn eval_unary(b: &[u8], p: &mut usize) -> Option<f64> {
    skip_ws(b, p);
    match b.get(*p) {
        Some(b'-') => {
            *p += 1;
            Some(-eval_unary(b, p)?)
        }
        Some(b'+') => {
            *p += 1;
            eval_unary(b, p)
        }
        _ => eval_atom(b, p),
    }
}

fn eval_atom(b: &[u8], p: &mut usize) -> Option<f64> {
    skip_ws(b, p);
    if b.get(*p) == Some(&b'(') {
        *p += 1;
        let v = eval_add(b, p)?;
        skip_ws(b, p);
        if b.get(*p) != Some(&b')') {
            return None;
        }
        *p += 1;
        return Some(v);
    }
    let start = *p;
    while b.get(*p).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.') {
        *p += 1;
    }
    let tok = std::str::from_utf8(&b[start..*p]).ok()?;
    match tok {
        "true" => Some(1.0),
        "false" => Some(0.0),
        "" => None,
        t => t.trim_end_matches(['f', 'F', 'u', 'U']).parse::<f64>().ok(),
    }
}

fn set_uniform(prog: u32, loc: i32, d: &UniformInit) -> bool {
    let (n, int) = match d.ty.as_str() {
        "float" => (1, false),
        "vec2" => (2, false),
        "vec3" => (3, false),
        "vec4" => (4, false),
        "int" | "bool" | "uint" => (1, true),
        "ivec2" | "bvec2" | "uvec2" => (2, true),
        "ivec3" | "bvec3" | "uvec3" => (3, true),
        "ivec4" | "bvec4" | "uvec4" => (4, true),
        _ => return false,
    };
    let Some(v) = numbers(&d.value, n) else { return false };
    if int {
        let v: Vec<i32> = v.iter().map(|x| *x as i32).collect();
        match n {
            1 => real!("glProgramUniform1iv": fn(u32, i32, i32, *const i32))(prog, loc, 1, v.as_ptr()),
            2 => real!("glProgramUniform2iv": fn(u32, i32, i32, *const i32))(prog, loc, 1, v.as_ptr()),
            3 => real!("glProgramUniform3iv": fn(u32, i32, i32, *const i32))(prog, loc, 1, v.as_ptr()),
            _ => real!("glProgramUniform4iv": fn(u32, i32, i32, *const i32))(prog, loc, 1, v.as_ptr()),
        }
    } else {
        let v: Vec<f32> = v.iter().map(|x| *x as f32).collect();
        match n {
            1 => real!("glProgramUniform1fv": fn(u32, i32, i32, *const f32))(prog, loc, 1, v.as_ptr()),
            2 => real!("glProgramUniform2fv": fn(u32, i32, i32, *const f32))(prog, loc, 1, v.as_ptr()),
            3 => real!("glProgramUniform3fv": fn(u32, i32, i32, *const f32))(prog, loc, 1, v.as_ptr()),
            _ => real!("glProgramUniform4fv": fn(u32, i32, i32, *const f32))(prog, loc, 1, v.as_ptr()),
        }
    }
    true
}

/// Default precisions: ES requires one for floats and for every opaque
/// type a shader declares.
/// The int→float conversion the translator inserts (`_af(x)`): overloaded
/// by width, so `vec3(_af(ivec3_expr))` keeps all three components (a plain
/// `float(...)` would keep only the first).
const AF_PRELUDE: &str = "\
float _af(int x){return float(x);}vec2 _af(ivec2 x){return vec2(x);}\
vec3 _af(ivec3 x){return vec3(x);}vec4 _af(ivec4 x){return vec4(x);}\
float _af(uint x){return float(x);}vec2 _af(uvec2 x){return vec2(x);}\
vec3 _af(uvec3 x){return vec3(x);}vec4 _af(uvec4 x){return vec4(x);}\
float _af(float x){return x;}vec2 _af(vec2 x){return x;}\
vec3 _af(vec3 x){return x;}vec4 _af(vec4 x){return x;}\
float _af(bool x){return float(x);}vec2 _af(bvec2 x){return vec2(x);}\
vec3 _af(bvec3 x){return vec3(x);}vec4 _af(bvec4 x){return vec4(x);}\n";

const PRECISIONS: &str = "precision highp float;\nprecision highp int;\n\
precision highp sampler2D;\nprecision highp sampler3D;\nprecision highp samplerCube;\n\
precision highp sampler2DArray;\nprecision highp sampler2DShadow;\n\
precision highp samplerCubeShadow;\nprecision highp sampler2DArrayShadow;\n\
precision highp samplerBuffer;\nprecision highp sampler2DMS;\nprecision highp samplerCubeArray;\n\
precision highp isampler2D;\nprecision highp isampler3D;\nprecision highp isamplerCube;\n\
precision highp isampler2DArray;\nprecision highp isamplerBuffer;\n\
precision highp usampler2D;\nprecision highp usampler3D;\nprecision highp usamplerCube;\n\
precision highp usampler2DArray;\nprecision highp usamplerBuffer;\n\
precision highp image2D;\nprecision highp iimage2D;\nprecision highp uimage2D;\n\
precision highp image2DArray;\nprecision highp iimage2DArray;\nprecision highp uimage2DArray;\n\
precision highp image3D;\nprecision highp imageBuffer;\nprecision highp iimageBuffer;\n\
precision highp uimageBuffer;\n";

/// A `#version 410 core` shader as GLSL ES 3.20, and the uniform
/// initializers taken out of it.
/// GLSL ES wants integer varyings `flat` (a vertex shader's integer
/// outputs, a fragment shader's integer inputs); desktop GLSL takes them
/// without it for outputs only transform feedback reads. `dir` is the
/// storage qualifier of the varyings in this stage ("out" or "in").
pub fn flat_integers(src: &str, dir: &str) -> String {
    const INTS: [&str; 8] = ["int", "ivec2", "ivec3", "ivec4", "uint", "uvec2", "uvec3", "uvec4"];
    let mut out = String::with_capacity(src.len() + 64);
    for line in src.split_inclusive('\n') {
        let t = line.trim_start();
        let mut words = t.split_whitespace();
        let is = words.next() == Some(dir)
            && words
                .next()
                .is_some_and(|ty| INTS.contains(&ty.trim_end_matches(';')));
        if is {
            let indent = &line[..line.len() - t.len()];
            out.push_str(indent);
            out.push_str("flat ");
            out.push_str(t);
        } else {
            out.push_str(line);
        }
    }
    out
}

pub fn to_es(src: &str) -> (String, Vec<UniformInit>) {
    // GLES forbids non-constant global initializers; move them to macros
    // first, then make desktop GLSL's implicit int→float mixing explicit
    // (`clamp(x, 0, 1)`, `v * 2`, `float d = 0;`, …), which GLES also lacks.
    let src = hoist_nonconst_globals(src);
    let src = floatify(&src);
    let src = src.as_str();
    let mut out = String::with_capacity(src.len() + PRECISIONS.len() + 64);
    let mut defaults = Vec::new();
    let mut versioned = false;
    for line in src.lines() {
        let t = line.trim_start();
        if t.starts_with("#version") {
            out.push_str("#version 320 es\n");
            versioned = true;
            continue;
        }
        // Desktop extensions: what they add is core in ES 3.2 or guarded.
        if t.starts_with("#extension") && (t.contains("GL_ARB_") || t.contains("GL_NV_")) {
            out.push('\n');
            continue;
        }
        // `layout(origin_upper_left) in vec4 gl_FragCoord;` redeclares a
        // built-in with a desktop-only qualifier; ES has neither the
        // qualifier nor the redeclaration, and its gl_FragCoord origin is
        // already as wanted. Drop the line.
        if t.contains("gl_FragCoord") && t.contains("layout(") && t.contains("origin_upper_left") {
            out.push('\n');
            continue;
        }
        let line = line.replace("noperspective ", "");
        // GLSL ES forbids an unsized uniform array (`uniform vec4[] uColors;`);
        // desktop GL sizes it from the client's uploads. Until the loader sets
        // the length at link time from the `glUniform*v` counts, give it a
        // fixed upper bound so the shader compiles.
        let line = if t.contains("uniform ") && line.contains("[]") {
            line.replacen("[]", "[64]", 1)
        } else {
            line
        };
        match uniform_default(&line) {
            Some((kept, d)) => {
                out.push_str(&kept);
                defaults.push(d);
            }
            None => out.push_str(&line),
        }
        out.push('\n');
    }
    if !versioned {
        out.insert_str(0, "#version 320 es\n");
    }
    // Precisions go after the version line and any extension lines (they
    // are statements, which extension lines may not follow).
    let mut at = 0;
    let mut pos = 0;
    for l in out.split_inclusive('\n') {
        pos += l.len();
        let t = l.trim_start();
        if t.starts_with("#version") || t.starts_with("#extension") {
            at = pos;
        }
    }
    if out.contains("_af(") {
        out.insert_str(at, AF_PRELUDE);
    }
    out.insert_str(at, PRECISIONS);
    (out, defaults)
}

/// `uniform TYPE NAME = VALUE;` as `uniform TYPE NAME;` and its value.
fn uniform_default(line: &str) -> Option<(String, UniformInit)> {
    let t = line.trim_start();
    let rest = t.strip_prefix("uniform ")?;
    let eq = rest.find('=')?;
    let semi = rest.rfind(';')?;
    if semi < eq {
        return None;
    }
    let decl: Vec<&str> = rest[..eq].split_whitespace().collect();
    // [precision] TYPE NAME
    let (ty, name) = match decl.as_slice() {
        [ty, name] => (*ty, *name),
        [_, ty, name] => (*ty, *name),
        _ => return None,
    };
    if name.contains('[') {
        return None;
    }
    let indent = &line[..line.len() - t.len()];
    let kept = format!("{indent}uniform {} {name};{}", rest[..eq].trim_end().trim_end_matches(name).trim_end(), &rest[semi + 1..]);
    Some((
        kept,
        UniformInit {
            ty: ty.to_owned(),
            name: name.to_owned(),
            value: rest[eq + 1..semi].trim().to_owned(),
        },
    ))
}

// ---- non-constant global initializers -------------------------------------

/// GLES requires a global (file-scope) variable's initializer to be a
/// constant expression; the client has globals computed from uniforms
/// (`float ViewportRatio = InvViewportSize.x / InvViewportSize.y;`). Turn an
/// un-mutated, unqualified initialized global into an object-like macro, so
/// its uses expand to the expression. Mutated globals and `const`/`uniform`/
/// `in`/`out` declarations are left as they are.
fn hoist_nonconst_globals(src: &str) -> String {
    let toks = lex(src);
    let sig: Vec<usize> = (0..toks.len())
        .filter(|&k| !matches!(toks[k].0, Tk::Ws | Tk::Comment | Tk::Pp))
        .collect();

    // brace depth before each significant token
    let mut brace = vec![0i32; sig.len()];
    {
        let mut d = 0i32;
        for (p, &k) in sig.iter().enumerate() {
            match toks[k].1.as_str() {
                "{" => {
                    brace[p] = d;
                    d += 1;
                }
                "}" => {
                    d -= 1;
                    brace[p] = d;
                }
                _ => brace[p] = d,
            }
        }
    }

    // names used as an lvalue (assignment / inc / dec), with counts
    let mut lvalue: HashMap<&str, u32> = HashMap::new();
    for (p, &k) in sig.iter().enumerate() {
        if toks[k].0 != Tk::Ident {
            continue;
        }
        let next = sig.get(p + 1).map(|&n| toks[n].1.as_str());
        let prev = if p > 0 { Some(toks[sig[p - 1]].1.as_str()) } else { None };
        let assigned = matches!(
            next,
            Some("=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "++" | "--")
        ) || matches!(prev, Some("++" | "--"));
        if assigned {
            *lvalue.entry(toks[k].1.as_str()).or_insert(0) += 1;
        }
    }

    const QUALS: &[&str] = &[
        "const", "uniform", "in", "out", "varying", "attribute", "flat", "layout", "centroid",
        "smooth", "noperspective", "patch", "sample", "buffer", "shared", "coherent", "volatile",
        "restrict", "readonly", "writeonly",
    ];

    // statement starts at depth 0: after ';' '}' '{' or the very start
    let mut hoist: Vec<(usize, usize, String, String)> = Vec::new(); // (start_sig, semi_sig, name, expr)
    let mut p = 0;
    while p < sig.len() {
        let at_start = p == 0 || matches!(toks[sig[p - 1]].1.as_str(), ";" | "{" | "}");
        if !at_start || brace[p] != 0 {
            p += 1;
            continue;
        }
        // collect leading idents up to '='
        let mut q = p;
        let mut idents = Vec::new();
        let mut ok = true;
        while q < sig.len() {
            let t = &toks[sig[q]];
            if t.0 == Tk::Ident {
                idents.push(q);
                q += 1;
            } else if t.1 == "=" {
                break;
            } else {
                ok = false;
                break;
            }
        }
        if !ok || idents.len() < 2 || q >= sig.len() || toks[sig[q]].1 != "=" {
            p += 1;
            continue;
        }
        let name_pos = *idents.last().unwrap();
        let type_pos = idents[idents.len() - 2];
        let name = toks[sig[name_pos]].1.clone();
        let ty = toks[sig[type_pos]].1.as_str();
        let has_qual = idents.iter().any(|&i| QUALS.contains(&toks[sig[i]].1.as_str()));
        let is_type = is_float_type(ty) || is_int_type(ty);
        if has_qual || !is_type || lvalue.get(name.as_str()).copied().unwrap_or(0) != 1 {
            p += 1;
            continue;
        }
        // find the ';' ending this statement at depth 0
        let mut r = q + 1;
        let mut depth = 0i32;
        let mut semi = None;
        while r < sig.len() {
            match toks[sig[r]].1.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" if depth > 0 => depth -= 1,
                ";" if depth == 0 => {
                    semi = Some(r);
                    break;
                }
                _ => {}
            }
            r += 1;
        }
        let Some(semi) = semi else {
            p += 1;
            continue;
        };
        // reconstruct the initializer expression on one line
        let mut expr = String::new();
        for &k in &sig[q + 1..semi] {
            if !expr.is_empty() {
                expr.push(' ');
            }
            expr.push_str(toks[k].1.trim());
        }
        hoist.push((p, semi, name, expr));
        p = semi + 1;
    }

    if hoist.is_empty() {
        return src.to_owned();
    }

    // rebuild: replace each hoisted statement's tokens with a #define line
    let start_tok: HashMap<usize, (usize, String, String)> = hoist
        .iter()
        .map(|(s, e, n, x)| (sig[*s], (sig[*e], n.clone(), x.clone())))
        .collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < toks.len() {
        if let Some((end_tok, name, expr)) = start_tok.get(&i) {
            out.push_str(&format!("#define {name} ({expr})\n"));
            i = *end_tok + 1;
            continue;
        }
        out.push_str(&toks[i].1);
        i += 1;
    }
    out
}

// ---- int → float literal promotion ---------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tk {
    Ws,
    Comment,
    Pp,
    Ident,
    Int,
    Float,
    Punct,
}

/// Family of a value: float-like, int-like, or not known.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fam {
    F,
    I,
    U,
}

fn is_float_type(w: &str) -> bool {
    matches!(w, "float" | "double")
        || w.starts_with("vec")
        || w.starts_with("dvec")
        || w.starts_with("mat")
}

fn is_int_type(w: &str) -> bool {
    matches!(w, "int" | "uint" | "bool")
        || w.starts_with("ivec")
        || w.starts_with("uvec")
        || w.starts_with("bvec")
        || w.contains("sampler")
        || w.contains("image")
}

/// Integer-conversion constructors. A float inside one of these is converted
/// to int, so when deciding whether a surrounding expression is float-typed its
/// contents must be skipped (`clamp(int(a.x*b.x), 0, n)` is an all-int clamp).
fn is_int_ctor(name: &str) -> bool {
    matches!(
        name,
        "int" | "uint" | "ivec2" | "ivec3" | "ivec4" | "uvec2" | "uvec3" | "uvec4"
    )
}

/// A signed hexadecimal integer literal (`0x1F`), i.e. one that cannot be made
/// a float by appending `.0` and so must be wrapped `float(...)` when it meets
/// a float.
fn is_hex_int(s: &str) -> bool {
    (s.starts_with("0x") || s.starts_with("0X")) && !s.contains(['u', 'U'])
}

/// Scans significant positions `lo..hi` for a float value, skipping the
/// contents of any integer-conversion constructor (`int(...)` etc.).
fn range_floatish(
    toks: &[(Tk, String)],
    sig: &[usize],
    lo: usize,
    hi: usize,
    syms: &HashMap<String, Fam>,
    extra: &HashSet<usize>,
) -> bool {
    let mut j = lo;
    while j < hi {
        if toks[sig[j]].0 == Tk::Ident
            && is_int_ctor(&toks[sig[j]].1)
            && j + 1 < hi
            && toks[sig[j + 1]].1 == "("
        {
            let mut d = 0i32;
            j += 1; // the '('
            while j < hi {
                match toks[sig[j]].1.as_str() {
                    "(" => d += 1,
                    ")" => {
                        d -= 1;
                        if d == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            continue;
        }
        if floatish_at(toks, sig, j, syms, extra) {
            return true;
        }
        j += 1;
    }
    false
}

/// Builtin functions whose result is float-family (so a call to one reads as
/// a float operand).
fn float_builtin(name: &str) -> bool {
    matches!(
        name,
        "sin" | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "radians"
            | "degrees"
            | "exp"
            | "log"
            | "exp2"
            | "log2"
            | "sqrt"
            | "inversesqrt"
            | "pow"
            | "abs"
            | "sign"
            | "floor"
            | "trunc"
            | "round"
            | "roundEven"
            | "ceil"
            | "fract"
            | "mod"
            | "min"
            | "max"
            | "clamp"
            | "mix"
            | "step"
            | "smoothstep"
            | "length"
            | "distance"
            | "dot"
            | "cross"
            | "normalize"
            | "faceforward"
            | "reflect"
            | "refract"
            | "texture"
            | "textureLod"
            | "textureProj"
            | "textureGrad"
            | "textureProjLod"
            | "textureOffset"
            | "textureLodOffset"
            | "texelFetch"
            | "float"
            | "vec2"
            | "vec3"
            | "vec4"
            | "mat2"
            | "mat3"
            | "mat4"
    )
}

/// Builtins whose result is always float-family (unlike `min`/`max`/`clamp`/
/// `abs`/`sign`, which return their argument type).
fn returns_float(name: &str) -> bool {
    float_builtin(name) && !matches!(name, "abs" | "sign" | "min" | "max" | "clamp")
}

/// Built-in variables that carry a float value.
fn gl_float_ident(name: &str) -> bool {
    matches!(
        name,
        "gl_FragCoord" | "gl_Position" | "gl_PointCoord" | "gl_FragDepth" | "gl_PointSize"
    )
}

/// Built-in variables that carry an integer value (no implicit widening in
/// GLSL ES, so `gl_VertexID * 0.25` needs `float(gl_VertexID)`).
fn gl_int_ident(name: &str) -> bool {
    matches!(
        name,
        "gl_VertexID"
            | "gl_InstanceID"
            | "gl_VertexIndex"
            | "gl_InstanceIndex"
            | "gl_InvocationID"
            | "gl_PrimitiveID"
            | "gl_PrimitiveIDIn"
            | "gl_Layer"
            | "gl_ViewportIndex"
            | "gl_SampleID"
            | "gl_SampleMaskIn"
            | "gl_LocalInvocationIndex"
            | "gl_NumSamples"
    )
}

/// Does the significant token at `p` begin/contribute a float value? Used to
/// tell whether a literal is mixed with a float.
fn floatish_at(toks: &[(Tk, String)], sig: &[usize], p: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> bool {
    if extra.contains(&sig[p]) {
        return true;
    }
    let t = &toks[sig[p]];
    match t.0 {
        Tk::Float => true,
        Tk::Ident => {
            // a member/swizzle (`v.x`): its family is the base's, which is
            // scanned on its own, so don't resolve the member name as if it
            // were a same-named variable.
            if p >= 1 && toks[sig[p - 1]].1 == "." {
                return false;
            }
            // a call to a float-returning builtin, or a float-typed name/var
            if p + 1 < sig.len() && toks[sig[p + 1]].1 == "(" {
                return returns_float(&t.1);
            }
            syms.get(&t.1) == Some(&Fam::F) || gl_float_ident(&t.1)
        }
        _ => false,
    }
}

/// Builtin arguments that are integers however float the call is, so their
/// literals must stay int: `(function, 0-based arg index)`.
fn int_arg(name: &str, arg: usize) -> bool {
    matches!(
        (name, arg),
        ("texelFetch", 1 | 2)
            | ("texelFetchOffset", 1 | 2)
            | ("textureSize", 1)
            | ("textureLodOffset", 3)
            | ("textureOffset", 2 | 3)
            | ("textureGather", 2)
    )
}

/// Is the significant token at sig-position `p` an immediate operand of a
/// bitwise/shift/modulo operator? Those require integer operands, so a literal
/// next to one must not be promoted to float even inside a float-only builtin.
fn int_op_neighbor(toks: &[(Tk, String)], sig: &[usize], p: usize) -> bool {
    let is = |s: &str| matches!(s, ">>" | "<<" | "&" | "|" | "^" | "%");
    if p > 0 && is(&toks[sig[p - 1]].1) {
        return true;
    }
    if p + 1 < sig.len() && is(&toks[sig[p + 1]].1) {
        return true;
    }
    false
}

fn lex(src: &str) -> Vec<(Tk, String)> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out: Vec<(Tk, String)> = Vec::new();
    let mut line_start = true;
    while i < b.len() {
        let c = b[i];
        if c == b'#' && line_start {
            // Whole preprocessor line, honouring `\` continuations.
            let s = i;
            while i < b.len() {
                if b[i] == b'\n' {
                    let mut back = i;
                    while back > s && (b[back - 1] == b' ' || b[back - 1] == b'\t') {
                        back -= 1;
                    }
                    if back > s && b[back - 1] == b'\\' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push((Tk::Pp, src[s..i].to_owned()));
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let s = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push((Tk::Comment, src[s..i].to_owned()));
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let s = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.push((Tk::Comment, src[s..i].to_owned()));
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
            let s = i;
            while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
                if b[i] == b'\n' {
                    line_start = true;
                }
                i += 1;
            }
            out.push((Tk::Ws, src[s..i].to_owned()));
            continue;
        }
        line_start = false;
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push((Tk::Ident, src[s..i].to_owned()));
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            let s = i;
            let hex = c == b'0' && i + 1 < b.len() && (b[i + 1] | 0x20) == b'x';
            if hex {
                i += 2;
                while i < b.len() && (b[i].is_ascii_hexdigit() || matches!(b[i] | 0x20, b'u')) {
                    i += 1;
                }
                out.push((Tk::Int, src[s..i].to_owned()));
                continue;
            }
            let mut is_float = false;
            while i < b.len() {
                let d = b[i];
                if d.is_ascii_digit() {
                    i += 1;
                } else if d == b'.' {
                    is_float = true;
                    i += 1;
                } else if (d | 0x20) == b'e'
                    && i + 1 < b.len()
                    && (b[i + 1].is_ascii_digit() || matches!(b[i + 1], b'+' | b'-'))
                {
                    is_float = true;
                    i += 2;
                } else {
                    break;
                }
            }
            // suffixes
            while i < b.len() && matches!(b[i] | 0x20, b'f' | b'l' | b'u') {
                if matches!(b[i] | 0x20, b'f') {
                    is_float = true;
                }
                i += 1;
            }
            out.push((if is_float { Tk::Float } else { Tk::Int }, src[s..i].to_owned()));
            continue;
        }
        // Punctuation: longest operators first.
        const OPS: &[&str] = &[
            "<<=", ">>=", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=",
            "|=", "^=", "++", "--", "<<", ">>",
        ];
        let rest = &src[i..];
        let op = OPS.iter().find(|o| rest.starts_with(**o));
        let len = op.map_or(1, |o| o.len());
        out.push((Tk::Punct, src[i..i + len].to_owned()));
        i += len;
    }
    out
}

/// Records `name`'s family, dropping it as ambiguous if it was already seen
/// with a conflicting float/int class.
fn fam_put(map: &mut HashMap<String, Fam>, amb: &mut HashSet<String>, name: &str, fam: Fam) {
    if amb.contains(name) {
        return;
    }
    if let Some(&prev) = map.get(name) {
        if (prev == Fam::F) != (fam == Fam::F) {
            amb.insert(name.to_owned());
            map.remove(name);
        }
    } else {
        map.insert(name.to_owned(), fam);
    }
}

/// Names declared with a float- or int-family type (variables, parameters,
/// function return types and numeric `#define`s), from a scan of `TYPE name`
/// pairs. A name declared both float and int in different scopes is dropped
/// as ambiguous — there is no scoping here, so the safe choice is to touch
/// it nowhere.
/// Parameter families of each user-defined function, by position, read from
/// its signature (`void f(float a, int b)` → `[F, I]`). Lets a call promote or
/// cast an integer argument passed where the function wants a float.
fn function_params(toks: &[(Tk, String)]) -> HashMap<String, Vec<Fam>> {
    let sig: Vec<usize> = (0..toks.len())
        .filter(|&k| !matches!(toks[k].0, Tk::Ws | Tk::Comment | Tk::Pp))
        .collect();
    let mut map: HashMap<String, Vec<Fam>> = HashMap::new();
    let mut bd = 0i32;
    for i in 0..sig.len() {
        match toks[sig[i]].1.as_str() {
            "{" => bd += 1,
            "}" => bd -= 1,
            _ => {}
        }
        if bd != 0 {
            continue;
        }
        // `type name (` at top level opens a function signature.
        if i + 2 < sig.len()
            && toks[sig[i]].0 == Tk::Ident
            && toks[sig[i + 1]].0 == Tk::Ident
            && toks[sig[i + 2]].1 == "("
        {
            let open = i + 2;
            let mut depth = 0i32;
            let mut c = open;
            while c < sig.len() {
                match toks[sig[c]].1.as_str() {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                c += 1;
            }
            if c >= sig.len() {
                continue;
            }
            let type_fam = |lo: usize, hi: usize| -> Option<Fam> {
                for p in lo..hi {
                    let w = &toks[sig[p]].1;
                    if matches!(
                        w.as_str(),
                        "in" | "out" | "inout" | "const" | "highp" | "mediump" | "lowp"
                    ) {
                        continue;
                    }
                    if toks[sig[p]].0 != Tk::Ident {
                        return None;
                    }
                    return Some(if is_float_type(w) {
                        Fam::F
                    } else if w == "uint" || w.starts_with("uvec") {
                        Fam::U
                    } else {
                        Fam::I
                    });
                }
                None
            };
            let mut params: Vec<Fam> = Vec::new();
            let (mut start, mut depth) = (open + 1, 0i32);
            for k in (open + 1)..c {
                match toks[sig[k]].1.as_str() {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth -= 1,
                    "," if depth == 0 => {
                        if let Some(f) = type_fam(start, k) {
                            params.push(f);
                        }
                        start = k + 1;
                    }
                    _ => {}
                }
            }
            if let Some(f) = type_fam(start, c) {
                params.push(f);
            }
            map.insert(toks[sig[i + 1]].1.clone(), params);
        }
    }
    map
}

fn symbol_families(toks: &[(Tk, String)]) -> HashMap<String, Fam> {
    let mut map: HashMap<String, Fam> = HashMap::new();
    let mut ambiguous: HashSet<String> = HashSet::new();

    let sig: Vec<usize> = (0..toks.len())
        .filter(|&k| !matches!(toks[k].0, Tk::Ws | Tk::Comment | Tk::Pp))
        .collect();
    for (wi, w) in sig.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        if toks[a].0 != Tk::Ident || toks[b].0 != Tk::Ident {
            continue;
        }
        let ty = toks[a].1.as_str();
        // Samplers/images are opaque — not int operands, never cast.
        if ty.contains("sampler") || ty.contains("image") {
            continue;
        }
        let fam = if is_float_type(ty) {
            Fam::F
        } else if ty == "uint" || ty.starts_with("uvec") {
            Fam::U
        } else if is_int_type(ty) {
            Fam::I
        } else {
            continue;
        };
        fam_put(&mut map, &mut ambiguous, &toks[b].1, fam);
        // Comma-separated declarators share the type: `float a, b, c;`. Stop
        // at `, TYPE name`, which is a new (differently typed) declarator.
        let mut k = wi + 2;
        while k + 1 < sig.len() {
            let sep = &toks[sig[k]].1;
            let nxt = &toks[sig[k + 1]];
            if sep == "," && nxt.0 == Tk::Ident && !is_float_type(&nxt.1) && !is_int_type(&nxt.1) {
                fam_put(&mut map, &mut ambiguous, &nxt.1, fam);
                k += 2;
            } else {
                break;
            }
        }
    }

    // Object-like `#define`s: numeric literals and aliases to a float-typed
    // expression (`#define uvMotionScale uUVMotionParams.x`). Run twice so a
    // define that names another define resolves. Declarations are already in,
    // so the base type is known.
    for _ in 0..2 {
        for (kind, text) in toks.iter() {
            if *kind != Tk::Pp {
                continue;
            }
            let body = text.trim_start();
            let Some(rest) = body.strip_prefix('#') else { continue };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix("define") else { continue };
            let rest = rest.trim_start();
            let name_len = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
            if name_len == 0 {
                continue;
            }
            let name = &rest[..name_len];
            let after = &rest[name_len..];
            if after.starts_with('(') {
                continue; // function-like macro
            }
            if let Some(fam) = define_body_fam(after, &map) {
                fam_put(&mut map, &mut ambiguous, name, fam);
            }
        }
    }
    map
}

/// The family of a `#define` body (numeric or an alias to a typed value):
/// float if it holds any float literal or float-typed name/call, else int if
/// it holds an integer, else unknown.
fn define_body_fam(body: &str, map: &HashMap<String, Fam>) -> Option<Fam> {
    let toks = lex(body);
    let sig: Vec<usize> = (0..toks.len())
        .filter(|&k| !matches!(toks[k].0, Tk::Ws | Tk::Comment | Tk::Pp))
        .collect();
    let (mut saw_float, mut saw_int) = (false, false);
    for (p, &k) in sig.iter().enumerate() {
        match toks[k].0 {
            Tk::Float => saw_float = true,
            Tk::Int => {
                let t = &toks[k].1;
                if !t.starts_with("0x") && !t.starts_with("0X") {
                    saw_int = true;
                }
            }
            Tk::Ident => {
                let name = &toks[k].1;
                let is_call = p + 1 < sig.len() && toks[sig[p + 1]].1 == "(";
                if (is_call && returns_float(name)) || gl_float_ident(name) {
                    saw_float = true;
                } else if !is_call {
                    match map.get(name) {
                        Some(Fam::F) => saw_float = true,
                        Some(_) => saw_int = true,
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }
    if saw_float {
        Some(Fam::F)
    } else if saw_int {
        Some(Fam::I)
    } else {
        None
    }
}

fn is_binop(s: &str) -> bool {
    matches!(
        s,
        "*" | "/"
            | "+"
            | "-"
            | "<"
            | ">"
            | "<="
            | ">="
            | "=="
            | "!="
            | "="
            | "+="
            | "-="
            | "*="
            | "/="
            | "?"
    )
}

/// The family of the operand that ends at significant token `end` (walking
/// left over a value: an identifier, a call `…)`, a subscript `…]`, a
/// literal, or a swizzle).
fn operand_left(toks: &[(Tk, String)], sig: &[usize], mut pos: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<Fam> {
    if extra.contains(&sig[pos]) {
        return Some(Fam::F);
    }
    let t = &toks[sig[pos]];
    match t.0 {
        Tk::Float => Some(Fam::F),
        Tk::Int => Some(Fam::I),
        Tk::Ident => {
            // swizzle/member `base . this`: its family is the base's, whatever
            // the base is — a name, a subscript (`arr[0].x`) or a call result.
            if pos >= 2 && toks[sig[pos - 1]].1 == "." {
                return operand_left(toks, sig, pos - 2, syms, extra);
            }
            if gl_float_ident(&t.1) {
                return Some(Fam::F);
            }
            if gl_int_ident(&t.1) {
                return Some(Fam::I);
            }
            syms.get(&t.1).copied()
        }
        Tk::Punct if t.1 == ")" => {
            // find matching '(' and the name before it
            let close = pos;
            let mut depth = 0;
            while pos < sig.len() {
                let s = &toks[sig[pos]].1;
                if s == ")" {
                    depth += 1;
                } else if s == "(" {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                if pos == 0 {
                    return None;
                }
                pos -= 1;
            }
            if pos >= 1 && toks[sig[pos - 1]].0 == Tk::Ident {
                let name = &toks[sig[pos - 1]].1;
                if returns_float(name) {
                    return Some(Fam::F);
                }
                return syms.get(name).copied();
            }
            // A grouping paren: its family is its contents'.
            if group_has_float(toks, sig, pos, close, syms, extra) {
                return Some(Fam::F);
            }
            if group_has_uint(toks, sig, pos, close, syms) {
                return Some(Fam::U);
            }
            None
        }
        Tk::Punct if t.1 == "]" => {
            // skip chained subscripts to the base ident
            let mut depth = 0;
            while pos < sig.len() {
                let s = &toks[sig[pos]].1;
                if s == "]" {
                    depth += 1;
                } else if s == "[" {
                    depth -= 1;
                }
                if depth == 0 && toks[sig[pos]].1 == "[" {
                    // step left of '['; if another ']' chain continues
                    if pos == 0 {
                        return None;
                    }
                    if toks[sig[pos - 1]].1 == "]" {
                        pos -= 1;
                        depth = 0;
                        continue;
                    }
                    if toks[sig[pos - 1]].0 == Tk::Ident {
                        return syms.get(&toks[sig[pos - 1]].1).copied();
                    }
                    return None;
                }
                if pos == 0 {
                    return None;
                }
                pos -= 1;
            }
            None
        }
        _ => None,
    }
}

/// The family of the operand that begins at significant token `start`.
fn operand_right(toks: &[(Tk, String)], sig: &[usize], mut pos: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<Fam> {
    // skip a leading unary sign
    while pos < sig.len() && matches!(toks[sig[pos]].1.as_str(), "-" | "+" | "!") {
        pos += 1;
    }
    if pos >= sig.len() {
        return None;
    }
    if extra.contains(&sig[pos]) {
        return Some(Fam::F);
    }
    let t = &toks[sig[pos]];
    match t.0 {
        Tk::Float => Some(Fam::F),
        Tk::Int => Some(Fam::I),
        Tk::Ident => {
            if pos + 1 < sig.len() && toks[sig[pos + 1]].1 == "(" {
                if returns_float(&t.1) {
                    return Some(Fam::F);
                }
                return syms.get(&t.1).copied();
            }
            if gl_float_ident(&t.1) {
                return Some(Fam::F);
            }
            if gl_int_ident(&t.1) {
                return Some(Fam::I);
            }
            syms.get(&t.1).copied()
        }
        Tk::Punct if t.1 == "(" => {
            // grouping paren: scan to its match
            let mut depth = 0;
            let mut close = pos;
            while close < sig.len() {
                match toks[sig[close]].1.as_str() {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                close += 1;
            }
            if group_has_float(toks, sig, pos, close, syms, extra) {
                Some(Fam::F)
            } else if group_has_uint(toks, sig, pos, close, syms) {
                Some(Fam::U)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether the tokens strictly between a `(`/`)` pair hold a float value.
fn group_has_float(toks: &[(Tk, String)], sig: &[usize], open: usize, close: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> bool {
    (open + 1..close).any(|p| floatish_at(toks, sig, p, syms, extra))
}

/// Whether the tokens strictly between a `(`/`)` pair hold a uint value (a
/// `u`-suffixed literal or a uint-family name), ignoring swizzle members.
fn group_has_uint(toks: &[(Tk, String)], sig: &[usize], open: usize, close: usize, syms: &HashMap<String, Fam>) -> bool {
    (open + 1..close).any(|p| {
        if p >= 1 && toks[sig[p - 1]].1 == "." {
            return false;
        }
        let t = &toks[sig[p]];
        (t.0 == Tk::Int && t.1.contains(['u', 'U']))
            || (t.0 == Tk::Ident && syms.get(&t.1) == Some(&Fam::U))
    })
}

/// Whether the tokens strictly between a `(`/`)` pair hold an integer value.
fn group_has_int(toks: &[(Tk, String)], sig: &[usize], open: usize, close: usize, syms: &HashMap<String, Fam>) -> bool {
    (open + 1..close).any(|p| {
        // skip a swizzle/member (`v.x`): `x` is not the variable `x`
        if p >= 1 && toks[sig[p - 1]].1 == "." {
            return false;
        }
        let t = &toks[sig[p]];
        t.0 == Tk::Int
            || (t.0 == Tk::Ident
                && (matches!(syms.get(&t.1), Some(Fam::I) | Some(Fam::U)) || gl_int_ident(&t.1)))
    })
}

/// If the operand ending at `end` is a grouping `(...)` that is wholly
/// integer (so it can be safely wrapped), return its `(open, close)` span.
fn int_group_left(toks: &[(Tk, String)], sig: &[usize], end: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<(usize, usize)> {
    if toks[sig[end]].1 != ")" {
        return None;
    }
    let mut depth = 0i32;
    let mut pos = end;
    loop {
        match toks[sig[pos]].1.as_str() {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        if pos == 0 {
            return None;
        }
        pos -= 1;
    }
    // must be a grouping paren (not a call)
    if pos >= 1 && toks[sig[pos - 1]].0 == Tk::Ident {
        return None;
    }
    if group_has_int(toks, sig, pos, end, syms) && !group_has_float(toks, sig, pos, end, syms, extra) {
        Some((pos, end))
    } else {
        None
    }
}

/// As [`int_group_left`] but for an operand that begins at `start`.
fn int_group_right(toks: &[(Tk, String)], sig: &[usize], start: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<(usize, usize)> {
    let mut s = start;
    while s < sig.len() && matches!(toks[sig[s]].1.as_str(), "-" | "+" | "!") {
        s += 1;
    }
    if s >= sig.len() || toks[sig[s]].1 != "(" {
        return None;
    }
    let mut depth = 0i32;
    let mut close = s;
    while close < sig.len() {
        match toks[sig[close]].1.as_str() {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        close += 1;
    }
    if close >= sig.len() {
        return None;
    }
    if group_has_int(toks, sig, s, close, syms) && !group_has_float(toks, sig, s, close, syms, extra) {
        Some((s, close))
    } else {
        None
    }
}

/// The builtins that return their argument's type (`abs`, `sign`, `min`,
/// `max`, `clamp`), so a call to one with only integer arguments yields an int.
fn arg_typed_builtin(name: &str) -> bool {
    matches!(name, "abs" | "sign" | "min" | "max" | "clamp")
}

/// If the value beginning at `start` is a call to an argument-typed builtin
/// whose arguments hold no float (so it returns int), returns its span.
fn int_call_right(
    toks: &[(Tk, String)],
    sig: &[usize],
    start: usize,
    syms: &HashMap<String, Fam>,
    extra: &HashSet<usize>,
) -> Option<(usize, usize)> {
    let mut s = start;
    while s < sig.len() && matches!(toks[sig[s]].1.as_str(), "-" | "+" | "!") {
        s += 1;
    }
    if s + 1 >= sig.len() || toks[sig[s]].0 != Tk::Ident || !arg_typed_builtin(&toks[sig[s]].1) {
        return None;
    }
    if toks[sig[s + 1]].1 != "(" {
        return None;
    }
    let mut d = 0i32;
    let mut c = s + 1;
    while c < sig.len() {
        match toks[sig[c]].1.as_str() {
            "(" => d += 1,
            ")" => {
                d -= 1;
                if d == 0 {
                    break;
                }
            }
            _ => {}
        }
        c += 1;
    }
    if c >= sig.len() || range_floatish(toks, sig, s + 2, c, syms, extra) {
        return None;
    }
    Some((s, c))
}

/// As [`int_call_right`] but for a call whose `)` is at significant position
/// `end`.
fn int_call_left(
    toks: &[(Tk, String)],
    sig: &[usize],
    end: usize,
    syms: &HashMap<String, Fam>,
    extra: &HashSet<usize>,
) -> Option<(usize, usize)> {
    if toks[sig[end]].1 != ")" {
        return None;
    }
    let mut d = 0i32;
    let mut o = end;
    loop {
        match toks[sig[o]].1.as_str() {
            ")" => d += 1,
            "(" => {
                d -= 1;
                if d == 0 {
                    break;
                }
            }
            _ => {}
        }
        if o == 0 {
            return None;
        }
        o -= 1;
    }
    if o == 0 || toks[sig[o - 1]].0 != Tk::Ident || !arg_typed_builtin(&toks[sig[o - 1]].1) {
        return None;
    }
    if range_floatish(toks, sig, o + 1, end, syms, extra) {
        return None;
    }
    Some((o - 1, end))
}

/// If the value ending at significant position `end` is a plain int-typed
/// variable primary (an identifier, with any `.swizzle`/`[idx]` postfix, but
/// not a call), returns `(start, end)` of that primary in sig indices.
fn int_primary_left(toks: &[(Tk, String)], sig: &[usize], end: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<(usize, usize)> {
    if extra.contains(&sig[end]) {
        return None; // already wrapped
    }
    // a hex literal can't take a `.0` suffix, so it is cast like a variable
    if is_hex_int(&toks[sig[end]].1) {
        return Some((end, end));
    }
    let mut cur = end;
    loop {
        let t = &toks[sig[cur]];
        if t.1 == "]" {
            // skip the subscript to its '['
            let mut depth = 0i32;
            while cur < sig.len() {
                match toks[sig[cur]].1.as_str() {
                    "]" => depth += 1,
                    "[" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                if cur == 0 {
                    return None;
                }
                cur -= 1;
            }
            if cur == 0 {
                return None;
            }
            cur -= 1; // token before '['
            continue;
        }
        if t.0 == Tk::Ident {
            // swizzle/member: `base . this`
            if cur >= 2 && toks[sig[cur - 1]].1 == "." {
                cur -= 2;
                continue;
            }
            // not a call
            if cur + 1 < sig.len() && toks[sig[cur + 1]].1 == "(" {
                return None;
            }
            let fam = syms.get(&t.1).copied();
            if matches!(fam, Some(Fam::I) | Some(Fam::U)) || gl_int_ident(&t.1) {
                return Some((cur, end));
            }
            return None;
        }
        return None;
    }
}

/// If the value starting at significant position `start` is a plain int-typed
/// variable primary, returns `(start, end)` of that primary.
fn int_primary_right(toks: &[(Tk, String)], sig: &[usize], start: usize, syms: &HashMap<String, Fam>, extra: &HashSet<usize>) -> Option<(usize, usize)> {
    let mut s = start;
    while s < sig.len() && matches!(toks[sig[s]].1.as_str(), "-" | "+" | "!") {
        s += 1;
    }
    if s >= sig.len() || extra.contains(&sig[s]) {
        return None;
    }
    // a hex literal can't take a `.0` suffix, so it is cast like a variable
    if is_hex_int(&toks[sig[s]].1) {
        return Some((s, s));
    }
    if toks[sig[s]].0 != Tk::Ident {
        return None;
    }
    if s + 1 < sig.len() && toks[sig[s + 1]].1 == "(" {
        return None; // a call
    }
    if !matches!(syms.get(&toks[sig[s]].1).copied(), Some(Fam::I) | Some(Fam::U))
        && !gl_int_ident(&toks[sig[s]].1)
    {
        return None;
    }
    // extend over postfix .swizzle / [idx]
    let mut end = s;
    loop {
        if end + 1 < sig.len() && toks[sig[end + 1]].1 == "." && end + 2 < sig.len() {
            end += 2;
        } else if end + 1 < sig.len() && toks[sig[end + 1]].1 == "[" {
            let mut depth = 0i32;
            let mut k = end + 1;
            while k < sig.len() {
                match toks[sig[k]].1.as_str() {
                    "[" => depth += 1,
                    "]" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            end = k;
        } else {
            break;
        }
    }
    Some((s, end))
}

/// Encloses the given significant index in a call: returns `(name, arg_index,
/// any_sibling_is_float, declared_param_family)`. The last is the family the
/// function declares for this argument position, when it is a known user
/// function.
fn enclosing_call(
    toks: &[(Tk, String)],
    sig: &[usize],
    at: usize,
    syms: &HashMap<String, Fam>,
    extra: &HashSet<usize>,
    fnp: &HashMap<String, Vec<Fam>>,
) -> Option<(String, usize, bool, Option<Fam>)> {
    // walk left to the '(' that opens this argument list
    let mut depth = 0i32;
    let mut k = at;
    let mut arg = 0usize;
    loop {
        let s = &toks[sig[k]].1;
        match s.as_str() {
            ")" | "]" => depth += 1,
            "(" | "[" => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            "," if depth == 0 => arg += 1,
            _ => {}
        }
        if k == 0 {
            return None;
        }
        k -= 1;
    }
    // sig[k] is '(' ; the name is before it
    if toks[sig[k]].1 != "(" || k == 0 || toks[sig[k - 1]].0 != Tk::Ident {
        return None;
    }
    let name = toks[sig[k - 1]].1.clone();
    // Find the end of this argument list, then scan it for a float — looking
    // inside grouping parens (`clamp((sin(t)*0.5+0.5), 0, 1)` is float-typed)
    // but not inside an integer conversion (`clamp(int(a.x*b.x), 0, n)` is an
    // all-int clamp, not float).
    let mut depth2 = 0i32;
    let mut j = k + 1;
    let end = loop {
        if j >= sig.len() {
            break j;
        }
        match toks[sig[j]].1.as_str() {
            "(" | "[" => depth2 += 1,
            ")" | "]" => {
                if depth2 == 0 {
                    break j;
                }
                depth2 -= 1;
            }
            _ => {}
        }
        j += 1;
    };
    let sibling_float = range_floatish(toks, sig, k + 1, end, syms, extra);
    let param_fam = fnp.get(&name).and_then(|p| p.get(arg)).copied();
    Some((name, arg, sibling_float, param_fam))
}

/// Splits the source at top-level function boundaries and runs [`floatify_one`]
/// on each region with a clean global symbol table. A name used with different
/// types in different functions (`ivec2 posSS` in one, `vec2 posSS` in another)
/// resolves per function instead of being dropped as globally ambiguous.
fn floatify(src: &str) -> String {
    let toks = lex(src);

    // Global symbol table: declarations at brace-depth 0 AND paren-depth 0
    // (so function parameters and locals are excluded), plus every `#define`.
    let globals = {
        let (mut bd, mut pd) = (0i32, 0i32);
        let mut g: Vec<(Tk, String)> = Vec::new();
        for t in &toks {
            if t.0 == Tk::Punct {
                match t.1.as_str() {
                    "{" => bd += 1,
                    "}" => bd -= 1,
                    "(" => pd += 1,
                    ")" => pd -= 1,
                    _ => {}
                }
            }
            if t.0 == Tk::Pp || (bd == 0 && pd == 0) {
                g.push(t.clone());
            }
        }
        symbol_families(&g)
    };
    // Function parameter families are global (a call in any region may target
    // any function), so read them once from the whole source.
    let fnp = function_params(&toks);

    // Cut after every top-level function body so each region carries at most
    // one function's locals. `}` of a function (a brace opened right after a
    // `)`) that returns brace-depth to 0 ends a region.
    let mut out = String::with_capacity(src.len());
    let mut region = String::new();
    let mut bd = 0i32;
    let mut brace_is_fn: Vec<bool> = Vec::new();
    let mut last_sig: Option<&str> = None; // last non-ws/comment token text
    for t in &toks {
        region.push_str(&t.1);
        if t.0 == Tk::Punct {
            match t.1.as_str() {
                "{" => {
                    bd += 1;
                    brace_is_fn.push(last_sig == Some(")"));
                }
                "}" => {
                    bd -= 1;
                    let was_fn = brace_is_fn.pop().unwrap_or(false);
                    if was_fn && bd == 0 {
                        out.push_str(&floatify_one(&region, &globals, &fnp));
                        region.clear();
                    }
                }
                _ => {}
            }
        }
        if !matches!(t.0, Tk::Ws | Tk::Comment) {
            last_sig = Some(&t.1);
        }
    }
    if !region.is_empty() {
        out.push_str(&floatify_one(&region, &globals, &fnp));
    }
    out
}

fn floatify_one(
    src: &str,
    globals: &HashMap<String, Fam>,
    fnp: &HashMap<String, Vec<Fam>>,
) -> String {
    let toks = lex(src);
    let syms = {
        // Locals (declared in this region) override the global seed.
        let mut s = globals.clone();
        for (k, v) in symbol_families(&toks) {
            s.insert(k, v);
        }
        s
    };
    // Object-like `#define`s are plain GLSL expressions the compiler expands at
    // every use, so they need the same int→float/uint treatment as code. Run
    // the passes over each macro body here (function-like macros are left
    // alone — their parameters have no known type).
    let mut toks = toks;
    for t in toks.iter_mut() {
        if t.0 != Tk::Pp {
            continue;
        }
        if let Some((head, body)) = split_define_body(&t.1) {
            if !body.trim().is_empty() {
                t.1 = format!("{head}{}", run_passes(lex(&body), syms.clone(), fnp));
            }
        }
    }
    run_passes(toks, syms, fnp)
}

/// Splits an object-like `#define NAME body` line into (`"#define NAME "`,
/// `body`). Returns `None` for anything that is not an object-like define.
fn split_define_body(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix("define")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let name_len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    if name_len == 0 {
        return None;
    }
    let after = &rest[name_len..];
    if after.starts_with('(') {
        return None; // function-like macro
    }
    let body_start = line.len() - after.len();
    Some((line[..body_start].to_string(), line[body_start..].to_string()))
}

fn run_passes(
    mut toks: Vec<(Tk, String)>,
    syms: HashMap<String, Fam>,
    fnp: &HashMap<String, Vec<Fam>>,
) -> String {
    let sig: Vec<usize> = (0..toks.len())
        .filter(|&k| !matches!(toks[k].0, Tk::Ws | Tk::Comment | Tk::Pp))
        .collect();
    // map token index → position in sig
    let mut sig_pos = vec![usize::MAX; toks.len()];
    for (p, &k) in sig.iter().enumerate() {
        sig_pos[k] = p;
    }
    // bracket depth of '[' at each significant position, so array indices
    // and sizes are left alone.
    let mut sub_depth = vec![0i32; sig.len()];
    {
        let mut d = 0i32;
        for (p, &k) in sig.iter().enumerate() {
            let s = &toks[k].1;
            if s == "[" {
                sub_depth[p] = d; // the '[' itself is not inside yet
                d += 1;
            } else if s == "]" {
                d -= 1;
                sub_depth[p] = d;
            } else {
                sub_depth[p] = d;
            }
        }
    }

    // Token indices whose value now reads as float (promoted literals and
    // wrapped primaries). Analysis consults this instead of re-reading
    // mutated text, so passes stay consistent; text is written once at the
    // end.
    let mut extra: HashSet<usize> = HashSet::new();

    // A literal becomes a float once it is seen mixed with a float; marking
    // it float can in turn make a neighbour float (`a * 2 + 1`), so the scan
    // repeats until nothing new is promoted. (Promotion flips the token to
    // Float directly, which the resolvers read.)
    loop {
        let mut promote: Vec<usize> = Vec::new();
        for (p, &k) in sig.iter().enumerate() {
            if toks[k].0 != Tk::Int {
                continue;
            }
            let text = &toks[k].1;
            // leave hex and unsigned literals as integers
            if text.starts_with("0x") || text.starts_with("0X") || text.contains(['u', 'U']) {
                continue;
            }
            if sub_depth[p] > 0 {
                continue;
            }
            let left = if p > 0 { Some(&toks[sig[p - 1]].1) } else { None };
            let right = if p + 1 < sig.len() { Some(&toks[sig[p + 1]].1) } else { None };

            // 1) mixed with a float operand across a binary operator
            let mut hit = false;
            if let Some(op) = left {
                if is_binop(op) && p >= 2 {
                    // step over a unary sign in front of the literal
                    let mut q = p - 1;
                    if matches!(toks[sig[q]].1.as_str(), "-" | "+")
                        && q >= 1
                        && (is_binop(&toks[sig[q - 1]].1)
                            || matches!(toks[sig[q - 1]].1.as_str(), "(" | "," | "return"))
                    {
                        q -= 1;
                    }
                    if q >= 1 && is_binop(&toks[sig[q]].1) {
                        if operand_left(&toks, &sig, q - 1, &syms, &extra) == Some(Fam::F) {
                            hit = true;
                        }
                    }
                }
            }
            if !hit {
                if let Some(op) = right {
                    if is_binop(op) && p + 2 <= sig.len() && p + 1 < sig.len() {
                        if operand_right(&toks, &sig, p + 2, &syms, &extra) == Some(Fam::F) {
                            hit = true;
                        }
                    }
                }
            }

            // 2) function argument
            if !hit {
                if let Some((name, arg, sibling_float, param_fam)) =
                    enclosing_call(&toks, &sig, p, &syms, &extra, fnp)
                {
                    if int_arg(&name, arg) {
                        // stays int
                    } else if param_fam == Some(Fam::F) && !int_op_neighbor(&toks, &sig, p) {
                        // a user function declares this argument float
                        hit = true;
                    } else if returns_float(&name) && !int_op_neighbor(&toks, &sig, p) {
                        // genType-only float builtin (pow, sin, mix, …): it has
                        // no integer overload, so every numeric argument is
                        // float even with no float sibling in view. This covers
                        // `pow(1 - x, 4)` where `x` is a cross-scope-ambiguous
                        // float param the symbol table had to drop. A literal
                        // that is an operand of a bitwise/shift/modulo operator
                        // inside the argument (`vec4(v >> 8, …)`) must stay int,
                        // so those are excluded.
                        hit = true;
                    } else if float_builtin(&name) && sibling_float {
                        // abs/sign/min/max/clamp keep their argument type, so a
                        // literal here is float only when mixed with one.
                        hit = true;
                    } else if syms.get(&name) == Some(&Fam::F) && sibling_float {
                        hit = true;
                    }
                }
            }

            if hit {
                promote.push(k);
            }
        }
        if promote.is_empty() {
            break;
        }
        for k in promote {
            toks[k].1.push_str(".0");
            toks[k].0 = Tk::Float;
        }
    }

    let mut wraps_all: Vec<(usize, usize)> = Vec::new();

    // Ternary arms must share a type (`cond ? a : b`). In a float context —
    // either arm is a float, or the result is assigned to a float — the int
    // arms are made float: literals promoted, a whole int-variable arm
    // wrapped. `float r = cond ? 1 : 0;` is the common shape.
    for (qp, &qk) in sig.iter().enumerate() {
        if toks[qk].1 != "?" || sub_depth[qp] > 0 {
            continue;
        }
        // find the matching ':' at this level
        let (mut depth, mut tern) = (0i32, 0i32);
        let mut colon = None;
        let mut j = qp + 1;
        while j < sig.len() {
            match toks[sig[j]].1.as_str() {
                "(" | "[" => depth += 1,
                ")" | "]" if depth > 0 => depth -= 1,
                ")" | "]" | ";" if depth == 0 => break,
                "?" if depth == 0 => tern += 1,
                ":" if depth == 0 => {
                    if tern == 0 {
                        colon = Some(j);
                        break;
                    }
                    tern -= 1;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(colon) = colon else { continue };
        // arm B ends at a depth-0 terminator
        let mut depth = 0i32;
        let mut end = colon + 1;
        while end < sig.len() {
            match toks[sig[end]].1.as_str() {
                "(" | "[" => depth += 1,
                ")" | "]" if depth > 0 => depth -= 1,
                ")" | "]" | ";" | "," | ":" if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        let arm_a = (qp + 1)..colon;
        let arm_b = (colon + 1)..end;
        // float context? (a float inside an `int(...)` arm does not make the
        // arm float-typed)
        let arm_floatish = range_floatish(&toks, &sig, arm_a.start, arm_a.end, &syms, &extra)
            || range_floatish(&toks, &sig, arm_b.start, arm_b.end, &syms, &extra);
        let mut assigned_float = false;
        if !arm_floatish {
            // scan left for an '=' at this level
            let mut d = 0i32;
            let mut p = qp;
            while p > 0 {
                p -= 1;
                match toks[sig[p]].1.as_str() {
                    ")" | "]" => d += 1,
                    "(" | "[" if d > 0 => d -= 1,
                    "(" | "[" | ";" | "{" | "}" if d == 0 => break,
                    "=" | "+=" | "-=" | "*=" | "/=" if d == 0 => {
                        assigned_float = p >= 1 && operand_left(&toks, &sig, p - 1, &syms, &extra) == Some(Fam::F);
                        break;
                    }
                    _ => {}
                }
            }
        }
        if !(arm_floatish || assigned_float) {
            continue;
        }
        for p in arm_a.clone().chain(arm_b.clone()) {
            let t = &toks[sig[p]];
            if t.0 == Tk::Int
                && sub_depth[p] == 0
                && !t.1.starts_with("0x")
                && !t.1.starts_with("0X")
                && !t.1.contains(['u', 'U'])
            {
                toks[sig[p]].1.push_str(".0");
                toks[sig[p]].0 = Tk::Float;
            }
        }
        // a whole-arm int variable
        for arm in [arm_a, arm_b] {
            if arm.len() >= 1 {
                if let Some((s, e)) = int_primary_right(&toks, &sig, arm.start, &syms, &extra) {
                    if e + 1 == arm.end || e == arm.end.saturating_sub(1) {
                        if !extra.contains(&sig[s]) && !extra.contains(&sig[e]) {
                            extra.insert(sig[s]);
                            extra.insert(sig[e]);
                            wraps_all.push((s, e));
                        }
                    }
                }
            }
        }
    }

    // Int *variables* mixed with a float need an explicit `float(...)`; GLSL
    // ES has no implicit widening. Wrap an int-variable primary that is a
    // binary operand opposite a float, or an int argument to a float-argument
    // function. Repeated to a fixpoint (so `i * j * f` casts both), tracking
    // results in `extra`; the text is applied afterwards.
    loop {
        let mut round: Vec<(usize, usize)> = Vec::new();
        for (q, &k) in sig.iter().enumerate() {
            if !is_binop(&toks[k].1) || toks[k].1 == "?" || sub_depth[q] > 0 {
                continue;
            }
            let assign = matches!(toks[k].1.as_str(), "=" | "+=" | "-=" | "*=" | "/=");
            let left_float = q >= 1 && operand_left(&toks, &sig, q - 1, &syms, &extra) == Some(Fam::F);
            let right_float =
                q + 1 < sig.len() && operand_right(&toks, &sig, q + 1, &syms, &extra) == Some(Fam::F);
            if left_float && q + 1 < sig.len() {
                let span = int_primary_right(&toks, &sig, q + 1, &syms, &extra)
                    .or_else(|| int_group_right(&toks, &sig, q + 1, &syms, &extra))
                    .or_else(|| int_call_right(&toks, &sig, q + 1, &syms, &extra));
                if let Some(span) = span {
                    // For an assignment the right side is the whole RHS, not
                    // just a primary (`c = isSharp ? … `), so only wrap when
                    // the primary is the entire RHS.
                    let whole = span.1 + 1 >= sig.len()
                        || matches!(toks[sig[span.1 + 1]].1.as_str(), ";" | ",");
                    if !assign || whole {
                        round.push(span);
                    }
                }
            }
            if right_float && q >= 1 && !assign {
                let span = int_primary_left(&toks, &sig, q - 1, &syms, &extra)
                    .or_else(|| int_group_left(&toks, &sig, q - 1, &syms, &extra))
                    .or_else(|| int_call_left(&toks, &sig, q - 1, &syms, &extra));
                if let Some(span) = span {
                    round.push(span);
                }
            }
        }
        // Int-variable primaries passed to a float-argument function.
        for (p, &k) in sig.iter().enumerate() {
            if toks[k].0 != Tk::Ident || sub_depth[p] > 0 || extra.contains(&k) {
                continue;
            }
            if p == 0 || !matches!(toks[sig[p - 1]].1.as_str(), "(" | ",") {
                continue;
            }
            let Some((s, e)) = int_primary_right(&toks, &sig, p, &syms, &extra) else {
                continue;
            };
            // the whole argument must be just this primary (next is ',' or ')')
            if e + 1 >= sig.len() || !matches!(toks[sig[e + 1]].1.as_str(), "," | ")") {
                continue;
            }
            if let Some((name, arg, sibling_float, param_fam)) =
                enclosing_call(&toks, &sig, p, &syms, &extra, fnp)
            {
                if int_arg(&name, arg) {
                    continue;
                }
                let want_float = param_fam == Some(Fam::F)
                    || if matches!(name.as_str(), "min" | "max" | "clamp" | "abs" | "sign") {
                        sibling_float
                    } else {
                        returns_float(&name)
                    };
                if want_float {
                    round.push((s, e));
                }
            }
        }
        round.sort();
        round.dedup();
        // keep only spans not already wrapped
        round.retain(|&(s, e)| !extra.contains(&sig[s]) && !extra.contains(&sig[e]));
        if round.is_empty() {
            break;
        }
        for &(s, e) in &round {
            extra.insert(sig[s]);
            extra.insert(sig[e]);
            wraps_all.push((s, e));
        }
    }

    // Apply the float wraps to the token text.
    wraps_all.sort();
    wraps_all.dedup();
    for (s, e) in wraps_all {
        // `_af` is a function call, which a `const` initializer may not hold;
        // there the cast stays `float(` (such constants are scalars).
        let in_const = sig[..s]
            .iter()
            .rev()
            .map(|&k| toks[k].1.as_str())
            .take_while(|t| !matches!(*t, ";" | "{" | "}"))
            .any(|t| t == "const");
        let cast = if in_const { "float(" } else { "_af(" };
        toks[sig[s]].1.insert_str(0, cast);
        toks[sig[e]].1.push(')');
    }

    // GLSL ES has no int→uint widening either: an integer literal that meets a
    // definitely-uint value across an operator (or initialises a uint) needs a
    // `u` suffix — `uint h = 10;` → `10u`, `uDims.x == 1` → `1u`. Only fires
    // when the opposite operand resolves to the uint family, so it never turns
    // a genuine int literal unsigned. Disjoint from the float work above (a
    // uint-context literal is never mixed with a float, and floated literals
    // are no longer `Tk::Int`).
    let uint_suffix: Vec<usize> = sig
        .iter()
        .enumerate()
        .filter(|&(p, &k)| {
            let t = &toks[k];
            if t.0 != Tk::Int || sub_depth[p] > 0 {
                return false;
            }
            if t.1.starts_with("0x") || t.1.starts_with("0X") || t.1.contains(['u', 'U', '.']) {
                return false;
            }
            // sibling across a binary/comparison/assignment operator is uint?
            let left_u = p >= 2
                && uint_ctx_op(&toks[sig[p - 1]].1)
                && operand_left(&toks, &sig, p - 2, &syms, &extra) == Some(Fam::U);
            let right_u = p + 2 < sig.len()
                && uint_ctx_op(&toks[sig[p + 1]].1)
                && operand_right(&toks, &sig, p + 2, &syms, &extra) == Some(Fam::U);
            left_u || right_u
        })
        .map(|(_, &k)| k)
        .collect();
    for k in uint_suffix {
        toks[k].1.push('u');
    }

    toks.into_iter().map(|(_, s)| s).collect()
}

/// Operators across which an integer literal shares a type with its neighbour
/// (arithmetic, comparison, bitwise/shift and assignment), used to decide when
/// a literal must take a `u` suffix to match a uint operand.
fn uint_ctx_op(s: &str) -> bool {
    matches!(
        s,
        "+" | "-"
            | "*"
            | "/"
            | "%"
            | "<<"
            | ">>"
            | "&"
            | "|"
            | "^"
            | "=="
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "="
            | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&="
            | "|="
            | "^="
            | "<<="
            | ">>="
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_shader_becomes_es() {
        let src = "#version 410 core\n#extension GL_ARB_shading_language_packing : enable\n\
uniform sampler2D uTexture;\nuniform float uOpacity = 1.0;\n  uniform vec3 uTint = vec3(1.0, 0.5, 0.0); // tint\n\
noperspective out vec2 uv;\nvoid main() {}\n";
        let (es, d) = to_es(src);
        assert!(es.starts_with("#version 320 es\n"));
        assert!(!es.contains("GL_ARB_"));
        assert!(!es.contains("noperspective"));
        assert!(es.contains("uniform float uOpacity;\n"));
        assert!(es.contains("  uniform vec3 uTint; // tint\n"));
        let p = es.find("precision highp float;").unwrap();
        assert!(p > es.find("#version").unwrap() && p < es.find("uniform").unwrap());
        assert_eq!(
            d,
            vec![
                UniformInit { ty: "float".into(), name: "uOpacity".into(), value: "1.0".into() },
                UniformInit { ty: "vec3".into(), name: "uTint".into(), value: "vec3(1.0, 0.5, 0.0)".into() },
            ]
        );
    }

    #[test]
    fn constants_read_as_numbers() {
        assert_eq!(numbers("1.0", 1), Some(vec![1.0]));
        assert_eq!(numbers("vec3(1.0, 0.5, 0)", 3), Some(vec![1.0, 0.5, 0.0]));
        assert_eq!(numbers("vec4(0.25)", 4), Some(vec![0.25; 4]));
        assert_eq!(numbers("true", 1), Some(vec![1.0]));
        assert_eq!(numbers("2u", 1), Some(vec![2.0]));
        assert_eq!(numbers("someConst", 1), None);
    }

    #[test]
    fn floatify_promotes_only_mixed_literals() {
        let src = "void f() {\n\
float a = 0;\n\
int i = 0;\n\
float b = a * 2 + 1;\n\
int j = i * 2 + 1;\n\
float c = clamp(a, 0, 1);\n\
int k = min(i, 3);\n\
if (a < 64) a = 1;\n\
if (i < 64) i = 1;\n\
vec4 t = textureLod(s, uv, 0);\n\
float arr[4];\n\
a = arr[2];\n\
int n = 7 / 2;\n\
float r = sqrt(i + 0.5);\n\
float q = a * i;\n\
}\n";
        let o = floatify(src);
        assert!(o.contains("float a = 0.0;"), "{o}");
        assert!(o.contains("int i = 0;\n"), "{o}");
        assert!(o.contains("float b = a * 2.0 + 1.0;"), "{o}");
        assert!(o.contains("int j = i * 2 + 1;"), "{o}");
        assert!(o.contains("float c = clamp(a, 0.0, 1.0);"), "{o}");
        assert!(o.contains("int k = min(i, 3);"), "{o}");
        assert!(o.contains("if (a < 64.0) a = 1.0;"), "{o}");
        assert!(o.contains("if (i < 64) i = 1;"), "{o}");
        assert!(o.contains("textureLod(s, uv, 0.0)"), "{o}");
        assert!(o.contains("float arr[4];"), "{o}"); // array size kept int
        assert!(o.contains("a = arr[2];"), "{o}"); // index kept int
        assert!(o.contains("int n = 7 / 2;"), "{o}"); // int division kept
        assert!(o.contains("sqrt(_af(i) + 0.5)"), "{o}"); // int var cast
        assert!(o.contains("float q = a * _af(i);"), "{o}"); // int var cast
    }

    #[test]
    fn floatify_ternary_arms_in_float_context() {
        let src = "void f() {\nbool b = true;\nint i = 0;\nfloat r = b ? 1 : 0;\nint j = b ? 1 : 0;\nfloat s = b ? i : 2;\n}\n";
        let o = floatify(src);
        assert!(o.contains("float r = b ? 1.0 : 0.0;"), "{o}");
        assert!(o.contains("int j = b ? 1 : 0;"), "{o}"); // int target: untouched
        assert!(o.contains("float s = b ? _af(i) : 2.0;"), "{o}");
    }

    #[test]
    fn floatify_scopes_a_name_used_as_both_int_and_float() {
        // `p` is an int vector in one function and a float vector in another.
        // A global table would drop it as ambiguous; per-function scoping keeps
        // each use correct, so the int group `(p.x ^ p.y)` is cast once.
        let src = "float ai(ivec2 p) {\n    return 3.0 * (p.x ^ p.y);\n}\n\
float af(vec2 p) {\n    return p.x * 2.0;\n}\n";
        let o = floatify(src);
        assert!(o.contains("return 3.0 * _af((p.x ^ p.y));"), "{o}");
        assert!(o.contains("return p.x * 2.0;"), "{o}"); // float p untouched
    }

    #[test]
    fn floatify_casts_builtin_int_variables() {
        let src = "void f() {\n    int g = gl_VertexID - 4 * int(gl_VertexID * 0.25);\n}\n";
        let o = floatify(src);
        assert!(o.contains("int(_af(gl_VertexID) * 0.25)"), "{o}");
        // the int-int subtraction and multiply stay int
        assert!(o.contains("gl_VertexID - 4 * int("), "{o}");
    }

    #[test]
    fn floatify_ignores_float_inside_int_conversion() {
        // A float that is converted to int does not make its surrounding
        // clamp/ternary float-typed.
        let src = "void f() {\n    ivec2 m = ivec2(1);\n    float x = 2.0;\n\
    int a = clamp(int(x * 3.0), 0, m.x - 1);\n    int b = true ? m.x : int(x);\n}\n";
        let o = floatify(src);
        assert!(o.contains("clamp(int(x * 3.0), 0, m.x - 1)"), "{o}"); // 0 and 1 stay int
        assert!(o.contains("true ? m.x : int(x)"), "{o}"); // arms stay int
    }

    #[test]
    fn floatify_suffixes_uint_literals() {
        let src = "void f() {\n    uint h = 10;\n    uvec2 d = uvec2(1u);\n\
    uint m = (1 << h) - 1;\n    bool b = d.x == 1;\n    int i = 2;\n    int j = i + 1;\n}\n";
        let o = floatify(src);
        assert!(o.contains("uint h = 10u;"), "{o}"); // assigned to uint
        assert!(o.contains("(1u << h)"), "{o}"); // shift against uint var
        assert!(o.contains("d.x == 1u"), "{o}"); // compared to uint member
        assert!(o.contains("int i = 2;"), "{o}"); // plain int untouched
        assert!(o.contains("int j = i + 1;"), "{o}"); // int arithmetic untouched
    }

    #[test]
    fn floatify_casts_int_returning_calls_and_user_float_params() {
        let src = "void sink(vec3 c, float occlusion, bool flag);\n\
void f() {\n    int lo = 0;\n    int hi = 4;\n    float avg = 1.0;\n\
    avg /= abs(hi - lo);\n    sink(vec3(0.0), 1, true);\n}\n";
        let o = floatify(src);
        assert!(o.contains("avg /= _af(abs(hi - lo));"), "{o}"); // int-returning call cast
        assert!(o.contains("sink(vec3(0.0), 1.0, true)"), "{o}"); // int literal to float param
    }

    /// Translates every `*.glsl` of an `AERIE_GL_DUMP` directory (named by
    /// `AERIE_ES_CHECK`) to `*.check.glsl`, for an offline compiler check.
    #[test]
    #[ignore]
    fn translate_dump_dir() {
        let Ok(dir) = std::env::var("AERIE_ES_CHECK") else { return };
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            if !n.ends_with(".glsl") || n.matches('.').count() != 1 {
                continue;
            }
            let src = std::fs::read_to_string(&p).unwrap();
            let src = if n.starts_with("vert") {
                flat_integers(&src, "out")
            } else {
                flat_integers(&src, "in")
            };
            let (es, _) = to_es(&src);
            std::fs::write(p.with_extension("check.glsl"), es).unwrap();
        }
    }

    #[test]
    fn const_initializers_keep_a_constructor_cast() {
        let src = "#define N 4\nconst float k = 1.0 / N;\nvoid main() { float a = 1.0 / N; }\n";
        let o = floatify(src);
        assert!(o.contains("const float k = 1.0 / float(N);"), "{o}");
        assert!(o.contains("float a = 1.0 / _af(N);"), "{o}");
    }

    #[test]
    fn int_vectors_keep_their_width() {
        let src = "#version 410 core\nin ivec4 p;\nout vec3 o;\n\
                   void main() { o = vec3(p.xyz) / 512.0; }\n";
        let (o, _) = to_es(src);
        // Whatever the pass wraps, the wrapper must not narrow a vector.
        assert!(!o.contains("float(p"), "{o}");
        if o.contains("_af(") {
            assert!(o.contains("vec3 _af(ivec3 x)"), "{o}");
        }
    }

    #[test]
    fn floatify_casts_hex_literals_met_by_float() {
        let src = "void f() {\n    uint v = 7u;\n    float a = float(v & 0xFFu) / 0xFF;\n\
    int m = v2 & 0x0F;\n}\n";
        let o = floatify(src);
        assert!(o.contains("/ _af(0xFF)"), "{o}"); // hex met by float is cast
        assert!(o.contains("v & 0xFFu"), "{o}"); // uint hex mask untouched
        assert!(o.contains("v2 & 0x0F"), "{o}"); // hex in a pure bit-op untouched
    }

    #[test]
    fn floatify_translates_object_macro_bodies() {
        let src = "#define NSAMPLES 8\n#define STEP (1.0 / NSAMPLES)\n\
uniform uvec2 uDims;\n#define FULL (uDims.x == 1)\n\
#define SCALE(x) ((x) * 2)\nvoid f() {}\n";
        let o = floatify(src);
        assert!(o.contains("#define STEP (1.0 / _af(NSAMPLES))"), "{o}");
        assert!(o.contains("#define FULL (uDims.x == 1u)"), "{o}");
        assert!(o.contains("#define NSAMPLES 8\n"), "{o}"); // plain int macro kept
        assert!(o.contains("#define SCALE(x) ((x) * 2)"), "{o}"); // function-like left alone
    }

    #[test]
    fn floatify_leaves_preprocessor_and_hex() {
        let src = "#define HAS_COLOR 1\nconst int E = 15;\nuint m = 0xFFu;\n";
        let o = floatify(src);
        assert!(o.contains("#define HAS_COLOR 1\n"), "{o}");
        assert!(o.contains("const int E = 15;"), "{o}");
        assert!(o.contains("0xFFu"), "{o}");
    }

    #[test]
    fn extension_lines_that_stay_come_before_the_precisions() {
        let (es, _) = to_es("#version 410 core\n#extension GL_EXT_foo : enable\nvoid main() {}\n");
        assert!(es.find("#extension GL_EXT_foo").unwrap() < es.find("precision").unwrap());
    }

    #[test]
    fn numbers_reads_plain_literals_and_constructors() {
        assert_eq!(numbers("1.0", 1), Some(vec![1.0]));
        assert_eq!(numbers("-2", 1), Some(vec![-2.0]));
        assert_eq!(numbers("true", 1), Some(vec![1.0]));
        assert_eq!(numbers("vec3(1.0, 0.5, 0)", 3), Some(vec![1.0, 0.5, 0.0]));
        // one value fills every component
        assert_eq!(numbers("vec4(0.0)", 4), Some(vec![0.0, 0.0, 0.0, 0.0]));
    }

    #[test]
    fn numbers_evaluates_constant_arithmetic() {
        // a scalar whose '(' belongs to the expression, not a constructor
        let v = numbers("1.0 / (1.80 * 64.0)", 1).unwrap();
        assert!((v[0] - 1.0 / (1.80 * 64.0)).abs() < 1e-12, "{v:?}");
        // a per-component expression inside a constructor
        let v = numbers("vec4(0.2, 2.0, 0.95, 500.0 * 0.95)", 4).unwrap();
        assert_eq!(v, vec![0.2, 2.0, 0.95, 500.0 * 0.95]);
    }

    #[test]
    fn numbers_declines_named_constants() {
        // a named constant is not a literal: leave the uniform at its default
        assert_eq!(numbers("SOME_CONST", 1), None);
        assert_eq!(numbers("vec2(1.0, X)", 2), None);
    }

    // ---- a real GLES compile of every translated shader -------------------
    //
    // `AERIE_GLES_CHECK=<dir>` points at a shader dump (from
    // `AERIE_GL_DUMP`). This makes a surfaceless GLES 3.2 context (Mesa
    // under qemu), runs each `<stage>-<hash>.glsl` through [`to_es`] and
    // compiles it, and fails with the ones the driver rejects and why. With
    // the var unset it is a no-op, so the normal `cargo test` stays offline.

    use std::ffi::{c_char, c_int, c_void};

    fn sym(lib: *mut c_void, name: &str) -> *mut c_void {
        let c = std::ffi::CString::new(name).unwrap();
        unsafe { libc::dlsym(lib, c.as_ptr()) }
    }

    #[test]
    fn translated_shaders_compile_under_gles() {
        let Ok(dir) = std::env::var("AERIE_GLES_CHECK") else {
            return;
        };

        // EGL + GLES, loaded at run time (no link-time dependency).
        let egl = unsafe {
            libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL)
        };
        let gles = unsafe {
            libc::dlopen(c"libGLESv2.so.2".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL)
        };
        assert!(!egl.is_null() && !gles.is_null(), "no libEGL/libGLESv2");

        type GetDisplay = extern "C" fn(*mut c_void) -> *mut c_void;
        type Initialize = extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> u32;
        type BindApi = extern "C" fn(u32) -> u32;
        type ChooseConfig =
            extern "C" fn(*mut c_void, *const c_int, *mut *mut c_void, c_int, *mut c_int) -> u32;
        type CreateContext =
            extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const c_int) -> *mut c_void;
        type MakeCurrent =
            extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32;
        type GetError = extern "C" fn() -> c_int;

        let get_display: GetDisplay = unsafe { std::mem::transmute(sym(egl, "eglGetDisplay")) };
        let initialize: Initialize = unsafe { std::mem::transmute(sym(egl, "eglInitialize")) };
        let bind_api: BindApi = unsafe { std::mem::transmute(sym(egl, "eglBindAPI")) };
        let choose: ChooseConfig = unsafe { std::mem::transmute(sym(egl, "eglChooseConfig")) };
        let create_ctx: CreateContext =
            unsafe { std::mem::transmute(sym(egl, "eglCreateContext")) };
        let make_current: MakeCurrent = unsafe { std::mem::transmute(sym(egl, "eglMakeCurrent")) };
        let egl_error: GetError = unsafe { std::mem::transmute(sym(egl, "eglGetError")) };

        const EGL_OPENGL_ES_API: u32 = 0x30A0;
        const EGL_RENDERABLE_TYPE: c_int = 0x3040;
        const EGL_OPENGL_ES3_BIT: c_int = 0x0040;
        const EGL_SURFACE_TYPE: c_int = 0x3033;
        const EGL_PBUFFER_BIT: c_int = 0x0001;
        const EGL_NONE: c_int = 0x3038;
        const EGL_CONTEXT_MAJOR_VERSION: c_int = 0x3098;
        const EGL_CONTEXT_MINOR_VERSION: c_int = 0x30FB;

        let dpy = get_display(std::ptr::null_mut()); // EGL_DEFAULT_DISPLAY
        assert!(!dpy.is_null(), "eglGetDisplay failed");
        let (mut major, mut minor) = (0, 0);
        assert!(initialize(dpy, &mut major, &mut minor) != 0, "eglInitialize failed");
        assert!(bind_api(EGL_OPENGL_ES_API) != 0);

        let cfg_attribs = [
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES3_BIT,
            EGL_SURFACE_TYPE,
            EGL_PBUFFER_BIT,
            EGL_NONE,
        ];
        let mut config: *mut c_void = std::ptr::null_mut();
        let mut n = 0;
        assert!(
            choose(dpy, cfg_attribs.as_ptr(), &mut config, 1, &mut n) != 0 && n >= 1,
            "eglChooseConfig failed"
        );
        let ctx_attribs = [
            EGL_CONTEXT_MAJOR_VERSION,
            3,
            EGL_CONTEXT_MINOR_VERSION,
            2,
            EGL_NONE,
        ];
        let ctx = create_ctx(dpy, config, std::ptr::null_mut(), ctx_attribs.as_ptr());
        assert!(!ctx.is_null(), "eglCreateContext failed: {:#x}", egl_error());
        // Surfaceless: EGL_KHR_surfaceless_context (Mesa has it).
        assert!(
            make_current(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) != 0,
            "eglMakeCurrent failed: {:#x}",
            egl_error()
        );

        type CreateShader = extern "C" fn(u32) -> u32;
        type ShaderSource = extern "C" fn(u32, c_int, *const *const c_char, *const c_int);
        type CompileShader = extern "C" fn(u32);
        type GetShaderiv = extern "C" fn(u32, u32, *mut c_int);
        type GetInfoLog = extern "C" fn(u32, c_int, *mut c_int, *mut c_char);

        let create_shader: CreateShader =
            unsafe { std::mem::transmute(sym(gles, "glCreateShader")) };
        let shader_source: ShaderSource =
            unsafe { std::mem::transmute(sym(gles, "glShaderSource")) };
        let compile_shader: CompileShader =
            unsafe { std::mem::transmute(sym(gles, "glCompileShader")) };
        let get_shaderiv: GetShaderiv = unsafe { std::mem::transmute(sym(gles, "glGetShaderiv")) };
        let get_info_log: GetInfoLog =
            unsafe { std::mem::transmute(sym(gles, "glGetShaderInfoLog")) };

        const GL_COMPILE_STATUS: u32 = 0x8B81;

        let stage_enum = |p: &str| -> Option<u32> {
            Some(match p {
                "vert" => 0x8B31,
                "frag" => 0x8B30,
                "geom" => 0x8DD9, // not in ES core; skipped below
                "tesc" => 0x8E88,
                "tese" => 0x8E87,
                "comp" => 0x91B9,
                _ => return None,
            })
        };

        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .expect("dump dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                let s = p.to_string_lossy();
                s.ends_with(".glsl") && !s.ends_with(".es.glsl")
            })
            .collect();
        entries.sort();

        let mut ok = 0usize;
        let mut skipped = 0usize;
        // Shaders that only fail on a GLES limitation the source rewrite cannot
        // lift on its own (an unsized uniform array needs the loader to inject
        // the length from the client's uniform setup at link time).
        let mut unsupported = 0usize;
        let mut fails: Vec<String> = Vec::new();
        for path in &entries {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let prefix = name.split('-').next().unwrap_or("unk");
            let Some(ty) = stage_enum(prefix) else {
                skipped += 1;
                continue;
            };
            // GLES core has no geometry/tessellation stages (3.2 adds them
            // as extensions only); leave those for later.
            if matches!(prefix, "geom" | "tesc" | "tese") {
                skipped += 1;
                continue;
            }
            let src = std::fs::read_to_string(path).unwrap();
            let (es_src, _) = to_es(&src);
            let c = CString::new(es_src.replace('\0', "")).unwrap();
            let p = c.as_ptr();
            let sh = create_shader(ty);
            shader_source(sh, 1, &p, std::ptr::null());
            compile_shader(sh);
            let mut status = 0;
            get_shaderiv(sh, GL_COMPILE_STATUS, &mut status);
            if status != 0 {
                ok += 1;
            } else {
                let mut buf = vec![0u8; 8192];
                let mut len = 0;
                get_info_log(sh, buf.len() as c_int, &mut len, buf.as_mut_ptr() as *mut c_char);
                buf.truncate(len.max(0) as usize);
                let log = String::from_utf8_lossy(&buf);
                let first = log.lines().take(4).collect::<Vec<_>>().join(" | ");
                let errs: Vec<&str> = log.lines().filter(|l| l.contains("error:")).collect();
                let only_unsized =
                    !errs.is_empty() && errs.iter().all(|l| l.contains("unsized array"));
                if only_unsized {
                    unsupported += 1;
                } else {
                    fails.push(format!("{name}: {first}"));
                }
                // Save the translated source (numbered) for inspection.
                let fdir = format!("{dir}/../fail");
                let _ = std::fs::create_dir_all(&fdir);
                let numbered: String = es_src
                    .lines()
                    .enumerate()
                    .map(|(i, l)| format!("{:4} {l}\n", i + 1))
                    .collect();
                let _ = std::fs::write(format!("{fdir}/{name}.log"), format!("{log}\n\n{numbered}"));
            }
        }

        eprintln!(
            "GLES {major}.{minor} compile: {ok} ok, {} failed, {unsupported} need-runtime-sizing, {skipped} skipped (non-ES stages), of {} shaders",
            fails.len(),
            entries.len()
        );
        for f in &fails {
            eprintln!("  FAIL {f}");
        }
        let report = format!(
            "{ok} ok, {} failed, {unsupported} need-runtime-sizing, {skipped} skipped, {} total\n\n{}\n",
            fails.len(),
            entries.len(),
            fails.join("\n")
        );
        let _ = std::fs::write(format!("{dir}/../gles-report.txt"), report);
        assert!(fails.is_empty(), "{} shader(s) failed to compile", fails.len());
    }
}

#[cfg(test)]
mod flat_tests {
    #[test]
    fn integer_varyings_become_flat() {
        let v = "in vec3 a;\nout int outVisible;\n  out vec2 uv;\nflat out int k;\n";
        assert_eq!(
            super::flat_integers(v, "out"),
            "in vec3 a;\nflat out int outVisible;\n  out vec2 uv;\nflat out int k;\n"
        );
        let f = "in uvec2 id;\nout vec4 c;\n";
        assert_eq!(super::flat_integers(f, "in"), "flat in uvec2 id;\nout vec4 c;\n");
    }
}
