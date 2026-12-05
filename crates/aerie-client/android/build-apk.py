#!/usr/bin/env python3
"""Builds the Android app (arm64) of the Aerie client: the library with cargo-ndk, then an APK
that holds it, signed with a debug key.

    python3 crates/aerie-client/android/build-apk.py [--release]

Needs: the Android SDK (ANDROID_HOME) with build-tools (d8) and a platform (android.jar), the NDK
(ANDROID_NDK_HOME, else ANDROID_HOME/ndk/<version>), the aarch64-linux-android Rust target,
cargo-ndk, a JDK (javac, keytool) and AERIE_GEN_DIR (the generated tables the protocol crate
reads, see docs/PROJECT.md). The Java of the app (android/java: the activity, the keyboard
editor, the service) is compiled with javac and turned into classes.dex with d8.
Signing: with the release key when AERIE_KEYSTORE is set (AERIE_KEYSTORE_PASS or
AERIE_KEYSTORE_PASS_FILE, AERIE_KEY_ALIAS, default "aerie"), else a debug key kept in the target dir.
Output: <target dir>/android/aerie-client.apk

The official client (GameActivity, crates/aerie-play running the player's own macOS build under
aerie-loader) needs SDL's Java side, compiled in with the app's: AERIE_SDL_JAVA names its folder
(SDL's android-project/app/src/main/java), by default the SDL 3.2.26 source that
crates/aerie-loader/native/build.sh fetches. AERIE_NATIVE_ANDROID names the folder of the native
libraries that build.sh makes for Android (libSDL3.so and the codecs), put in the APK with the
NDK's libc++_shared.so. Without that folder the APK has no official client.

Adapted from the Android packaging of the MIT snapshot (THIRD_PARTY_NOTICES.md): the steps
(cargo ndk, aapt2 compile and link, the library added to the APK, zipalign, apksigner), the 16 KB
page flag and the javac plus d8 step are its; the rest is Aerie's.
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


def start_cache(out):
    """The hosted server's start-up cache to ship in the APK (assets/cache/), so the first world
    hosted on the phone does not build the registries from the game files (minutes on a phone).

    AERIE_APK_CACHE: a folder that already holds one (`aerie-server check --assets ZIP
    --cache-dir DIR` makes it). AERIE_APK_ASSETS: an Assets.zip to make it from here, with the
    server built for this machine. The phone uses it only for the same game files (by content)
    and the same registry code as this build; otherwise it builds them as before. Neither set:
    no cache in the APK."""
    folder = os.environ.get("AERIE_APK_CACHE")
    assets = os.environ.get("AERIE_APK_ASSETS")
    if not folder and not assets:
        return []
    if not folder:
        folder = out / "start-cache"
        # `check` builds the registries and the asset list into the cache and exits; it may
        # still report registries the client would refuse, which does not matter here.
        subprocess.run(["cargo", "run", "--release", "-p", "aerie-server", "--", "check",
                        "--assets", assets, "--cache-dir", str(folder)], cwd=ROOT)
    files = sorted(p for p in Path(folder).iterdir()
                   if p.is_file() and p.name.startswith(("registries-", "assets-")))
    if not any(p.name.startswith("registries-") for p in files):
        sys.exit(f"build-apk: no start-up cache in {folder}")
    print(f"start-up cache: {', '.join(p.name for p in files)}", flush=True)
    return files


def sdl_java():
    """SDL's Java side (org.libsdl.app), which GameActivity extends."""
    default = Path.home() / ".cache/aerie-native/SDL3-3.2.26/android-project/app/src/main/java"
    folder = Path(os.environ.get("AERIE_SDL_JAVA", default))
    sources = sorted(folder.rglob("*.java"))
    if not sources:
        sys.exit(f"build-apk: no SDL Java sources in {folder} (set AERIE_SDL_JAVA)")
    return sources


def build_dex(build_tools, android_jar, out):
    """javac (Java 8 level, against the platform's android.jar) then d8: out/dex/classes.dex."""
    sources = sorted((HERE / "java").rglob("*.java")) + sdl_java()
    if not sources:
        sys.exit("build-apk: no Java sources in android/java")
    classes = out / "classes"
    dex = out / "dex"
    classes.mkdir()
    dex.mkdir()
    run("javac", "--release", "8", "-Xlint:-options", "-encoding", "UTF-8",
        "-classpath", android_jar, "-d", classes, *sources)
    class_files = sorted(classes.rglob("*.class"))
    run(build_tools / "d8", "--lib", android_jar, "--min-api", MIN_SDK, "--output", dex,
        *class_files)
    result = dex / "classes.dex"
    if not result.is_file():
        sys.exit("build-apk: d8 made no classes.dex")
    return result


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
    # The official client's libraries: aerie-play (the loader) and the native builds it answers
    # the client's open-source libraries with.
    extra = []
    native = os.environ.get("AERIE_NATIVE_ANDROID")
    if native:
        run("cargo", "ndk", "-t", ABI, "--platform", MIN_SDK, "build", "--profile", profile,
            "-p", "aerie-play", "--lib", cwd=ROOT, env=env)
        extra.append(target_dir / "aarch64-linux-android" / profile / "libaerie_play.so")
        extra += sorted(p for p in Path(native).glob("lib*.so") if p.name != "libz.so")
        cxx = next(Path(ndk).glob("toolchains/llvm/prebuilt/*/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so"), None)
        if not cxx:
            sys.exit("build-apk: no libc++_shared.so in the NDK")
        extra.append(cxx)
    else:
        print("build-apk: AERIE_NATIVE_ANDROID not set; the APK has no official client", flush=True)

    out = target_dir / "android"
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    manifest = (HERE / "AndroidManifest.xml").read_text(encoding="utf-8")
    manifest = manifest.replace("@APPLICATION_ID@", APPLICATION_ID).replace("@LABEL@", LABEL)
    (out / "AndroidManifest.xml").write_text(manifest, encoding="utf-8")
    compiled = out / "compiled"
    compiled.mkdir()
    aapt2 = build_tools / "aapt2"
    # The resources: android/res, plus the app icon (the site's), which the launcher and the
    # background-work notification use (a notification without an icon is refused, and that
    # ends the app).
    res = out / "res"
    shutil.copytree(HERE / "res", res)
    icon_dir = res / "mipmap-xxxhdpi"
    icon_dir.mkdir()
    shutil.copyfile(ROOT / "site" / "aerie-192.png", icon_dir / "ic_launcher.png")
    run(aapt2, "compile", "--dir", res, "-o", compiled)
    dex = build_dex(build_tools, android_jar, out)
    base = out / "base.apk"
    run(aapt2, "link", "-o", base, "--manifest", out / "AndroidManifest.xml", "-I", android_jar,
        "--min-sdk-version", MIN_SDK, "--target-sdk-version", TARGET_SDK,
        "--version-code", VERSION_CODE, "--version-name", VERSION_NAME,
        "--debug-mode", *sorted(compiled.glob("*.flat")))
    unsigned = out / "unsigned.apk"
    shutil.copyfile(base, unsigned)
    cache = start_cache(out)
    with zipfile.ZipFile(unsigned, "a") as apk:
        apk.write(dex, "classes.dex", compress_type=zipfile.ZIP_DEFLATED)
        apk.write(lib, f"lib/{ABI}/{LIBRARY}", compress_type=zipfile.ZIP_DEFLATED)
        for f in extra:
            apk.write(f, f"lib/{ABI}/{f.name}", compress_type=zipfile.ZIP_DEFLATED)
        for f in cache:
            apk.write(f, f"assets/cache/{f.name}", compress_type=zipfile.ZIP_DEFLATED)
    aligned = out / "aligned.apk"
    run(build_tools / "zipalign", "-f", "-P", "16", "4", unsigned, aligned)
    apk = out / "aerie-client.apk"
    release_ks = os.environ.get("AERIE_KEYSTORE")
    if release_ks:
        # The release key: every build signed with it installs over the last one. The keystore
        # and its password stay out of the repository; the password comes from
        # AERIE_KEYSTORE_PASS or the file AERIE_KEYSTORE_PASS_FILE (apksigner reads either).
        if os.environ.get("AERIE_KEYSTORE_PASS"):
            ks_pass = "env:AERIE_KEYSTORE_PASS"
        elif os.environ.get("AERIE_KEYSTORE_PASS_FILE"):
            ks_pass = "file:" + os.environ["AERIE_KEYSTORE_PASS_FILE"]
        else:
            sys.exit("build-apk: AERIE_KEYSTORE needs AERIE_KEYSTORE_PASS or AERIE_KEYSTORE_PASS_FILE")
        alias = os.environ.get("AERIE_KEY_ALIAS", "aerie")
        run(build_tools / "apksigner", "sign", "--ks", release_ks, "--ks-key-alias", alias,
            "--ks-pass", ks_pass, "--out", apk, aligned)
    else:
        # A debug key made once per build folder: a build from another folder or machine does
        # not install over it (uninstall first).
        keystore = out.parent / "aerie-debug.keystore"
        if not keystore.exists():
            run("keytool", "-genkeypair", "-keystore", keystore, "-storepass", "android",
                "-keypass", "android", "-alias", "aerie-debug", "-keyalg", "RSA", "-keysize",
                "2048", "-validity", "10000", "-dname", "CN=Aerie debug")
        run(build_tools / "apksigner", "sign", "--ks", keystore, "--ks-key-alias", "aerie-debug",
            "--ks-pass", "pass:android", "--key-pass", "pass:android", "--out", apk, aligned)
    run(build_tools / "apksigner", "verify", apk)
    print(f"\nbuilt {apk}\ninstall: adb install -r {apk}")


if __name__ == "__main__":
    main()
