#!/usr/bin/env python3
"""Writes assets/bedrock-buttons.json: the Bedrock touch textures the client may fetch on the
device, at one pinned revision of Mojang's public bedrock-samples repository, with the git blob
SHA-1 and the size of each file. Only names, paths and hashes go in the manifest: no texture is
kept, here or anywhere in the project (the files are hashed in memory and dropped).

    python3 tools/bedrock_buttons_manifest.py [REVISION]   # default: the repository's HEAD

Needs git (for the revision) and network access to raw.githubusercontent.com.
"""
import hashlib
import json
import subprocess
import sys
import urllib.request
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "assets" / "bedrock-buttons.json"
REPO = "Mojang/bedrock-samples"
BASE = "resource_pack/textures/"

# The client's icon name and the texture that is it. `_pressed` variants are drawn while held.
FILES = {
    "stick": "ui/joystick_frame.png",
    "stick_knob": "ui/joystick_knob.png",
    "dpad_up": "gui/controls/up.png",
    "dpad_up_pressed": "gui/controls/up_pressed.png",
    "dpad_down": "gui/controls/down.png",
    "dpad_down_pressed": "gui/controls/down_pressed.png",
    "dpad_left": "gui/controls/left.png",
    "dpad_left_pressed": "gui/controls/left_pressed.png",
    "dpad_right": "gui/controls/right.png",
    "dpad_right_pressed": "gui/controls/right_pressed.png",
    "up": "gui/controls/flyingascend.png",
    "up_pressed": "gui/controls/flyingascend_pressed.png",
    "down": "gui/controls/flyingdescend.png",
    "down_pressed": "gui/controls/flyingdescend_pressed.png",
    "sprint": "ui/sprint.png",
    "sprint_pressed": "ui/sprint_pressed.png",
    "settings": "ui/gear.png",
}


def blob(revision, path):
    url = f"https://raw.githubusercontent.com/{REPO}/{revision}/{path}"
    data = urllib.request.urlopen(url, timeout=30).read()
    sha = hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()
    return {"source": path, "sha1": sha, "size": len(data)}


def main():
    if len(sys.argv) > 1:
        revision = sys.argv[1]
    else:
        out = subprocess.run(["git", "ls-remote", f"https://github.com/{REPO}.git", "HEAD"],
                             capture_output=True, check=True, text=True).stdout
        revision = out.split()[0]
    files = []
    for name, source in FILES.items():
        entry = {"name": name, **blob(revision, BASE + source)}
        files.append(entry)
        print(f"{entry['size']:>6} {name:<20} {source}")
    manifest = {
        "repository": REPO,
        "revision": revision,
        # Kept beside the textures on the device: the terms they come with.
        "license": blob(revision, "LICENSE.md"),
        "files": files,
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\r\n")
    print(OUT, revision)


if __name__ == "__main__":
    main()
