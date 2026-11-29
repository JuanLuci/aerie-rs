#!/usr/bin/env python3
"""Builds the Android app (arm64) of the Aerie client: the library with cargo-ndk, then an APK
that holds it, signed with a debug key.

    python3 crates/aerie-client/android/build-apk.py [--release]

Needs: the Android SDK (ANDROID_HOME) with build-tools and a platform, the NDK (ANDROID_NDK_HOME,
else ANDROID_HOME/ndk/<version>), the aarch64-linux-android Rust target, cargo-ndk, a JDK
(keytool) and AERIE_GEN_DIR (the generated tables the protocol crate reads, see docs/PROJECT.md).
Output: <target dir>/android/aerie-client.apk

Adapted from the Android packaging of the MIT snapshot (THIRD_PARTY_NOTICES.md): the steps
(cargo ndk, aapt2 compile and link, the library added to the APK, zipalign, apksigner) and the
16 KB page flag are its; the rest is Aerie's.
"""

import os
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]

APPLICATION_ID = "io.github.juanluci.aerie"
LABEL = "Aerie"
VERSION_NAME = "0.0.1"
VERSION_CODE = 1
MIN_SDK = 26
TARGET_SDK = 35
ABI = "arm64-v8a"
LIBRARY = "libaerie_client.so"
# Every LOAD segment aligned for 16 KB pages, which Android 15 devices may use.
PAGE_FLAGS = "-C link-arg=-Wl,-z,max-page-size=16384"


def run(*args, **kwargs):
    print("+", " ".join(str(a) for a in args), flush=True)
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def newest(folder):
    entries = sorted(p for p in Path(folder).iterdir() if p.is_dir()) if Path(folder).is_dir() else []
    return entries[-1] if entries else None


def main():
    release = "--release" in sys.argv
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk:
        sys.exit("build-apk: set ANDROID_HOME to the Android SDK")
    sdk = Path(sdk)
    ndk = os.environ.get("ANDROID_NDK_HOME") or newest(sdk / "ndk")
    if not ndk:
        sys.exit("build-apk: set ANDROID_NDK_HOME (or put the NDK in $ANDROID_HOME/ndk/<version>)")
    build_tools = newest(sdk / "build-tools")
    platform = newest(sdk / "platforms")
    if not build_tools or not platform:
        sys.exit("build-apk: the SDK needs build-tools and a platform (sdkmanager 'build-tools;35.0.0' 'platforms;android-35')")
    android_jar = platform / "android.jar"
    profile = "release" if release else "fast"

    env = dict(os.environ, ANDROID_NDK_HOME=str(ndk), ANDROID_HOME=str(sdk))
    env["RUSTFLAGS"] = " ".join(f for f in (env.get("RUSTFLAGS", ""), PAGE_FLAGS) if f)
    target_dir = Path(env.get("CARGO_TARGET_DIR", ROOT / "target"))
    run("cargo", "ndk", "-t", ABI, "--platform", MIN_SDK, "build", "--profile", profile,
        "-p", "aerie-client", "--lib", cwd=ROOT, env=env)
    lib = target_dir / "aarch64-linux-android" / profile / LIBRARY
    if not lib.is_file():
        sys.exit(f"build-apk: {lib} was not built")

    out = target_dir / "android"
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    manifest = (HERE / "AndroidManifest.xml").read_text(encoding="utf-8")
    manifest = manifest.replace("@APPLICATION_ID@", APPLICATION_ID).replace("@LABEL@", LABEL)
    (out / "AndroidManifest.xml").write_text(manifest, encoding="utf-8")
    compiled = out / "compiled"
    compiled.mkdir()
    aapt2 = build_tools / "aapt2"
    run(aapt2, "compile", "--dir", HERE / "res", "-o", compiled)
    base = out / "base.apk"
    run(aapt2, "link", "-o", base, "--manifest", out / "AndroidManifest.xml", "-I", android_jar,
        "--min-sdk-version", MIN_SDK, "--target-sdk-version", TARGET_SDK,
        "--version-code", VERSION_CODE, "--version-name", VERSION_NAME,
        "--debug-mode", *sorted(compiled.glob("*.flat")))
    unsigned = out / "unsigned.apk"
    shutil.copyfile(base, unsigned)
    with zipfile.ZipFile(unsigned, "a") as apk:
        apk.write(lib, f"lib/{ABI}/{LIBRARY}", compress_type=zipfile.ZIP_DEFLATED)
    aligned = out / "aligned.apk"
    run(build_tools / "zipalign", "-f", "-P", "16", "4", unsigned, aligned)
    keystore = out.parent / "aerie-debug.keystore"
    if not keystore.exists():
        run("keytool", "-genkeypair", "-keystore", keystore, "-storepass", "android",
            "-keypass", "android", "-alias", "aerie-debug", "-keyalg", "RSA", "-keysize", "2048",
            "-validity", "10000", "-dname", "CN=Aerie debug")
    apk = out / "aerie-client.apk"
    run(build_tools / "apksigner", "sign", "--ks", keystore, "--ks-key-alias", "aerie-debug",
        "--ks-pass", "pass:android", "--key-pass", "pass:android", "--out", apk, aligned)
    run(build_tools / "apksigner", "verify", apk)
    print(f"\nbuilt {apk}\ninstall: adb install -r {apk}")


if __name__ == "__main__":
    main()
