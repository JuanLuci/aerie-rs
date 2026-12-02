//! Android: the audio backend (Oboe, C++) needs the C++ runtime, which is not
//! linked into the library on its own. Without it the app fails to load
//! (`__cxa_pure_virtual`). Link libc++ and its ABI library statically from the
//! NDK sysroot.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_HOME");
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_ROOT");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    let ndk = env::var("ANDROID_NDK_HOME")
        .or_else(|_| env::var("ANDROID_NDK_ROOT"))
        .expect("ANDROID_NDK_HOME is needed for an Android build");
    let triple = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "aarch64-linux-android",
        "arm" => "arm-linux-androideabi",
        "x86" => "i686-linux-android",
        _ => "x86_64-linux-android",
    };
    let host = if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let lib: PathBuf = [
        ndk.as_str(),
        "toolchains/llvm/prebuilt",
        host,
        "sysroot/usr/lib",
        triple,
    ]
    .iter()
    .collect();
    // By full path: putting this folder on the search path would also pick
    // the static libc over the shared one.
    for a in ["libc++_static.a", "libc++abi.a"] {
        println!("cargo:rustc-link-arg={}", lib.join(a).display());
    }
}
