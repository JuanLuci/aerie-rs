#!/bin/bash
# Builds the open-source libraries the client loads, for the host the
# loader runs on, instead of loading the macOS copies.
#
#   native/build.sh <toolchain.cmake> <out-dir> [library ...]
#
# The toolchain file picks the target (an aarch64 Linux cross compiler to
# test under qemu, or the Android NDK's file for phones). Sources are
# fetched once into $AERIE_NATIVE_SRC (default ~/.cache/aerie-native).
# $AERIE_NATIVE_SYSROOT names extra headers and libraries for the target
# (for SDL off Android: Mesa's GL and EGL headers).
# Each library comes out as lib<name>.so in <out-dir>, the name the
# loader maps the client's lib<name>.dylib to.
set -euo pipefail

TOOLCHAIN=$(realpath "$1")
OUT=$(realpath -m "$2")
shift 2
SRC=${AERIE_NATIVE_SRC:-$HOME/.cache/aerie-native}
WORK=$OUT/.build
mkdir -p "$SRC" "$OUT" "$WORK"

fetch() { # url file
    [ -f "$SRC/$2" ] || curl -fsSL -o "$SRC/$2.part" "$1" && { [ -f "$SRC/$2" ] || mv "$SRC/$2.part" "$SRC/$2"; }
}

unpack() { # file dir
    [ -d "$SRC/$2" ] || tar -C "$SRC" -xf "$SRC/$1"
}

cmake_lib() { # name source-dir [cmake args]
    local name=$1 dir=$2
    shift 2
    cmake -S "$dir" -B "$WORK/$name" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN" \
        -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DCMAKE_INSTALL_PREFIX="$WORK/prefix" -DCMAKE_PREFIX_PATH="$WORK/prefix" \
        ${AERIE_NATIVE_SYSROOT:+-DCMAKE_C_FLAGS=-I$AERIE_NATIVE_SYSROOT/usr/include} "$@" >"$WORK/$name.log"
    ninja -C "$WORK/$name" install >>"$WORK/$name.log"
}

# The C compiler: $CC, or the one the toolchain file names.
cc() {
    if [ -n "${CC:-}" ]; then
        echo "$CC"
    else
        sed -n 's/^set(CMAKE_C_COMPILER \(.*\))/\1/p' "$TOOLCHAIN" | tr -d '"'
    fi
}

# The autotools --host triple for a compiler: the file name without its
# directory, API suffix and the -gcc/-clang tool name (aarch64-linux-gnu,
# aarch64-linux-android).
config_host() {
    basename "$1" | sed -E 's/[0-9]*-(clang|gcc)(\+\+)?$//'
}

autotools_lib() { # name source-dir [configure args]
    local name=$1 dir=$2 c
    shift 2
    c=$(cc)
    rm -rf "$WORK/$name" && cp -r "$dir" "$WORK/$name"
    (cd "$WORK/$name" && CC=$c ./configure --host="$(config_host "$c")" --prefix="$WORK/prefix" \
        --enable-shared --disable-static "$@" && make -j"$(nproc)" && make install) >"$WORK/$name.log" 2>&1
}

sdl3() {
    fetch https://github.com/libsdl-org/SDL/releases/download/release-3.2.26/SDL3-3.2.26.tar.gz SDL3-3.2.26.tar.gz
    unpack SDL3-3.2.26.tar.gz SDL3-3.2.26
    local extra=()
    # Off Android, nothing here draws to a screen: offscreen video, no
    # desktop dependencies.
    grep -q ANDROID "$TOOLCHAIN" || extra=(-DSDL_UNIX_CONSOLE_BUILD=ON -DSDL_X11=OFF -DSDL_WAYLAND=OFF
        -DSDL_KMSDRM=OFF -DSDL_PIPEWIRE=OFF -DSDL_PULSEAUDIO=OFF -DSDL_ALSA=OFF -DSDL_JACK=OFF
        -DSDL_SNDIO=OFF -DSDL_DBUS=OFF -DSDL_IBUS=OFF -DSDL_OFFSCREEN=ON -DSDL_OPENGL=ON)
    cmake_lib sdl3 "$SRC/SDL3-3.2.26" -DSDL_STATIC=OFF -DSDL_TESTS=OFF -DSDL_VULKAN=OFF "${extra[@]}"
    cp -L "$WORK/prefix/lib/libSDL3.so" "$OUT/libSDL3.so"
}

wuffs() {
    # Only WUFFS_VERSION's major and minor (0.4) must match the client.
    fetch https://raw.githubusercontent.com/google/wuffs/v0.4.0-alpha.9/release/c/wuffs-v0.4.c wuffs-v0.4.c
    "$(cc)" -O2 -fPIC -shared -o "$OUT/libwuffs.so" -x c "$SRC/wuffs-v0.4.c" \
        -DWUFFS_IMPLEMENTATION -DWUFFS_CONFIG__MODULES -DWUFFS_CONFIG__MODULE__BASE \
        -DWUFFS_CONFIG__MODULE__ADLER32 -DWUFFS_CONFIG__MODULE__CRC32 -DWUFFS_CONFIG__MODULE__DEFLATE \
        -DWUFFS_CONFIG__MODULE__ZLIB -DWUFFS_CONFIG__MODULE__PNG
}

zlib() {
    # libpng links zlib; the cross toolchain's sysroot carries neither, so
    # build it here into the shared prefix for libpng to find.
    fetch https://zlib.net/fossils/zlib-1.3.1.tar.gz zlib-1.3.1.tar.gz
    unpack zlib-1.3.1.tar.gz zlib-1.3.1
    cmake_lib zlib "$SRC/zlib-1.3.1" -DZLIB_BUILD_EXAMPLES=OFF
    cp -L "$WORK/prefix/lib/libz.so" "$OUT/libz.so"
}

libpng() {
    # SDL_image's PNG read and write paths (the menu's avatar-preview cache
    # reaches the write side). Needs zlib in the prefix first.
    [ -f "$WORK/prefix/lib/libz.so" ] || zlib
    fetch https://downloads.sourceforge.net/libpng/libpng-1.6.43.tar.xz libpng-1.6.43.tar.xz
    unpack libpng-1.6.43.tar.xz libpng-1.6.43
    # The toolchain file confines find_package to the sysroot, so name
    # zlib's build outputs directly rather than relying on a search.
    cmake_lib libpng "$SRC/libpng-1.6.43" -DPNG_SHARED=ON -DPNG_STATIC=OFF \
        -DPNG_TESTS=OFF -DPNG_TOOLS=OFF -DPNG_FRAMEWORK=OFF \
        -DZLIB_INCLUDE_DIR="$WORK/prefix/include" \
        -DZLIB_LIBRARY="$WORK/prefix/lib/libz.so"
    cp -L "$WORK/prefix/lib/libpng16.so" "$OUT/libpng16.so"
}

openal() {
    fetch https://github.com/kcat/openal-soft/releases/download/1.24.3/openal-soft-1.24.3.tar.bz2 openal-soft-1.24.3.tar.bz2
    unpack openal-soft-1.24.3.tar.bz2 openal-soft-1.24.3
    # On Android it logs with __android_log_print but does not link liblog
    # itself, and the device's linker refuses a library with that symbol open.
    local log=()
    grep -q ANDROID "$TOOLCHAIN" && log=(-DCMAKE_SHARED_LINKER_FLAGS=-llog)
    cmake_lib openal "$SRC/openal-soft-1.24.3" "${log[@]}" -DALSOFT_UTILS=OFF -DALSOFT_EXAMPLES=OFF \
        -DALSOFT_TESTS=OFF -DALSOFT_INSTALL_CONFIG=OFF -DALSOFT_INSTALL_HRTF_DATA=OFF \
        -DALSOFT_INSTALL_AMBDEC_PRESETS=OFF -DALSOFT_EMBED_HRTF_DATA=ON
    cp -L "$WORK/prefix/lib/libopenal.so" "$OUT/libopenal.so"
}

ogg() {
    fetch https://downloads.xiph.org/releases/ogg/libogg-1.3.5.tar.xz libogg-1.3.5.tar.xz
    unpack libogg-1.3.5.tar.xz libogg-1.3.5
    cmake_lib ogg "$SRC/libogg-1.3.5" -DINSTALL_DOCS=OFF
    cp -L "$WORK/prefix/lib/libogg.so" "$OUT/libogg.so"
}

vorbis() {
    fetch https://downloads.xiph.org/releases/vorbis/libvorbis-1.3.7.tar.xz libvorbis-1.3.7.tar.xz
    unpack libvorbis-1.3.7.tar.xz libvorbis-1.3.7
    cmake_lib vorbis "$SRC/libvorbis-1.3.7" -DOGG_INCLUDE_DIR="$WORK/prefix/include" \
        -DOGG_LIBRARY="$WORK/prefix/lib/libogg.so"
    cp -L "$WORK/prefix/lib/libvorbis.so" "$OUT/libvorbis.so"
    cp -L "$WORK/prefix/lib/libvorbisfile.so" "$OUT/libvorbisfile.so"
}

opus() {
    fetch https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz opus-1.5.2.tar.gz
    unpack opus-1.5.2.tar.gz opus-1.5.2
    cmake_lib opus "$SRC/opus-1.5.2" -DOPUS_BUILD_PROGRAMS=OFF -DOPUS_BUILD_TESTING=OFF
    cp -L "$WORK/prefix/lib/libopus.so" "$OUT/libopus.so"
}

sodium() {
    fetch https://download.libsodium.org/libsodium/releases/libsodium-1.0.20.tar.gz libsodium-1.0.20.tar.gz
    unpack libsodium-1.0.20.tar.gz libsodium-1.0.20
    autotools_lib sodium "$SRC/libsodium-1.0.20"
    cp -L "$WORK/prefix/lib/libsodium.so" "$OUT/libsodium.so"
}

rnnoise() {
    fetch https://github.com/xiph/rnnoise/releases/download/v0.2/rnnoise-0.2.tar.gz rnnoise-0.2.tar.gz
    unpack rnnoise-0.2.tar.gz rnnoise-0.2
    # The 0.2 release leaves out os_support.h, which the NEON code
    # includes for two macros.
    rm -rf "$WORK/rnnoise-src" && cp -r "$SRC/rnnoise-0.2" "$WORK/rnnoise-src"
    cat >"$WORK/rnnoise-src/src/os_support.h" <<'H'
#ifndef OS_SUPPORT_H
#define OS_SUPPORT_H
#include <string.h>
#ifndef OPUS_INLINE
#define OPUS_INLINE inline
#endif
#define OPUS_CLEAR(dst, n) (memset((dst), 0, (n) * sizeof(*(dst))))
#endif
H
    autotools_lib rnnoise "$WORK/rnnoise-src" --disable-examples --disable-doc
    cp -L "$WORK/prefix/lib/librnnoise.so" "$OUT/librnnoise.so"
}

# Android's linker finds a library by its plain file name: versioned
# sonames and NEEDED entries (libvorbis.so.0.4.9) would never resolve in the
# APK. Cut each to lib<name>.so in place (NUL padding keeps the layout).
android_sonames() {
    grep -q ANDROID "$TOOLCHAIN" || return 0
    python3 - "$OUT"/lib*.so <<'PY'
import re, sys
for path in sys.argv[1:]:
    data = bytearray(open(path, "rb").read())
    pat = re.compile(rb"(lib[A-Za-z0-9_+-]+\.so)((?:\.[0-9]+)+)\x00")
    n = 0
    for m in list(pat.finditer(data)):
        a, b = m.start(2), m.end(2)
        data[a:b] = b"\x00" * (b - a)
        n += 1
    if n:
        open(path, "wb").write(data)
        print(f"{path}: {n} versioned names cut")
PY
}

all=(sdl3 wuffs zlib libpng openal ogg vorbis opus sodium rnnoise)
for lib in "${@:-${all[@]}}"; do
    echo "building $lib"
    "$lib"
done
android_sonames
