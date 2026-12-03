# The Android NDK, arm64 (arm64-v8a), API 21 and up: the phones the loader
# targets. $ANDROID_NDK_HOME points at the NDK (r28c or compatible).
#
# This wraps the NDK's own toolchain file, which sets the Android platform,
# the compilers and the sysroot that the CMake libraries (SDL's Android
# backend, OpenAL, the codecs) need. The autotools and single-file
# libraries (sodium, rnnoise, wuffs) do not read their compiler from here;
# the build sets $CC and $CXX for them. The word ANDROID here is the marker
# build.sh greps for.

if(NOT DEFINED ENV{ANDROID_NDK_HOME})
  message(FATAL_ERROR "set ANDROID_NDK_HOME to the NDK (e.g. .../ndk/android-ndk-r28c)")
endif()

set(ANDROID_ABI arm64-v8a)
set(ANDROID_PLATFORM android-21)

include($ENV{ANDROID_NDK_HOME}/build/cmake/android.toolchain.cmake)
