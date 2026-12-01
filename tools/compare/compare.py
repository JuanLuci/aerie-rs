#!/usr/bin/env python3
"""Pictures of Aerie's client next to the official client's, scene by scene.

Each scene is a place, a direction, a time of day and a field of view in a
world made from a seed. For every seed an Aerie server is started on that
seed; Aerie's client joins it headless, goes to each scene and saves a
frame (`--screenshot`). Each frame is put next to the reference picture of
the same scene, with a picture of where they differ and a score.

    python3 tools/compare/compare.py SCENES.json --refs DIR --out DIR \
        --assets Assets.zip --data CLIENT_DATA_DIR --uuid UUID [--only NAME...]

SCENES.json (see scenes.example.json):

    {
      "defaults": {"fov": 70, "fov_axis": "vertical", "time": 12,
                   "view": 32, "settle": 4, "min_score": 0.6},
      "scenes": [
        {"name": "spawn_noon", "seed": 44574,
         "pos": [947.5, 130, 238.5], "yaw": 120, "pitch": -15,
         "time": 12, "fov": 70, "ref": "spawn_noon.png"}
      ]
    }

- pos: the feet, in blocks; yaw and pitch in degrees, as the game sends
  them (yaw 0 looks toward -Z, growing to the left; pitch up is positive).
- time: the hour of the day (0 to 24). fov: degrees, along `fov_axis`
  ("vertical" or "horizontal", whichever the reference client's setting is).
- ref: the reference picture, under --refs (default: NAME.png). The frame
  is drawn at the reference's size, with nothing over the world: take the
  references with the HUD hidden.
- steps (optional): more client steps before the frame (`--do` syntax).

Out: OUT/ours/NAME.png, OUT/side/NAME.png (reference | ours | difference),
OUT/report.json and OUT/index.html, worst scene first. The exit code is 1
when a scene scores under its min_score.
"""

import argparse
import html
import json
import math
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


class Server:
    """An Aerie server on one seed, in its own folder, the client an op."""

    def __init__(self, exe, assets, account, seed, uuid, work):
        self.dir = work / f"server-{seed}"
        if self.dir.exists():
            shutil.rmtree(self.dir)
        self.dir.mkdir(parents=True)
        (self.dir / "config.json").write_text(json.dumps({
            "Version": 4,
            "ServerName": "Aerie compare",
            "MOTD": "",
            "Password": "",
            "MaxPlayers": 4,
            "MaxViewRadius": 32,
            "Defaults": {"GameMode": "Creative"},
        }))
        if uuid:
            (self.dir / "permissions.json").write_text(
                json.dumps({"users": {uuid: {"groups": ["op"]}}}))
        self.port = free_port()
        cmd = [str(exe), "--bind", f"127.0.0.1:{self.port}", "--assets", str(assets),
               "--world", str(self.dir / "world"), "--seed", str(seed)]
        if account:
            cmd += ["--account", str(account)]
        self.log = open(self.dir / "server.log", "w")
        self.proc = subprocess.Popen(cmd, cwd=self.dir, stdout=self.log,
                                     stderr=subprocess.STDOUT)
        t = time.time()
        while "listening on" not in (self.dir / "server.log").read_text(errors="replace"):
            if self.proc.poll() is not None:
                raise SystemExit(f"the server for seed {seed} stopped: see {self.dir}/server.log")
            if time.time() - t > 300:
                raise SystemExit(f"the server for seed {seed} did not start")
            time.sleep(0.5)

    def stop(self):
        self.proc.send_signal(signal.SIGINT)
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()


def vertical_fov(fov, axis, w, h):
    if axis == "horizontal":
        return math.degrees(2 * math.atan(math.tan(math.radians(fov) / 2) * h / w))
    return fov


def shoot(args, s, port, size, out):
    """Our client's frame of scene `s`."""
    x, y, z = s["pos"]
    steps = [
        "wait 9",
        f"chat /tp {x} {y} {z}",
        f"chat /time set {s['time']}",
        "fly",
        f"wait {s['settle']}",
        f"look {math.radians(s['yaw'])} {math.radians(s['pitch'])}",
        "wait 1",
    ]
    steps += [st for st in s.get("steps", "").split(";") if st.strip()]
    fov = vertical_fov(s["fov"], s["fov_axis"], *size)
    cmd = [str(args.client), "--server", f"127.0.0.1:{port}", "--assets", str(args.assets),
           "--view", str(s["view"]), "--fov", f"{fov:.3f}", "--no-hud",
           "--screenshot", str(out), "--size", str(size[0]), str(size[1]),
           "--do", "; ".join(steps)]
    if args.data:
        cmd += ["--data", str(args.data)]
    if args.uuid:
        cmd += ["--uuid", args.uuid]
    env = dict(os.environ, RUST_LOG=os.environ.get("RUST_LOG", "warn"))
    log = out.with_suffix(".log")
    with open(log, "w") as f:
        r = subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, env=env, timeout=600)
    if r.returncode != 0 or not out.exists():
        raise RuntimeError(f"the client failed: see {log}")


def gray(a):
    return a[..., 0] * 0.299 + a[..., 1] * 0.587 + a[..., 2] * 0.114


def box_mean(a, r):
    """The mean over a (2r+1)² window, by summed areas."""
    p = np.pad(a, r + 1, mode="edge")
    c = p.cumsum(0).cumsum(1)
    k = 2 * r + 1
    s = c[k:, k:] - c[:-k, k:] - c[k:, :-k] + c[:-k, :-k]
    return s[: a.shape[0], : a.shape[1]] / (k * k)


def ssim(a, b, r=4):
    """Structural similarity of two grey pictures (0..1), and its map."""
    c1, c2 = 0.01 ** 2, 0.03 ** 2
    ma, mb = box_mean(a, r), box_mean(b, r)
    va = box_mean(a * a, r) - ma * ma
    vb = box_mean(b * b, r) - mb * mb
    cov = box_mean(a * b, r) - ma * mb
    m = ((2 * ma * mb + c1) * (2 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
    return float(m.mean()), m


def compare(ref_path, ours_path, side_path):
    ref = Image.open(ref_path).convert("RGB")
    ours = Image.open(ours_path).convert("RGB")
    if ours.size != ref.size:
        ours = ours.resize(ref.size, Image.BILINEAR)
    a = np.asarray(ref, dtype=np.float32) / 255
    b = np.asarray(ours, dtype=np.float32) / 255
    # Structure on a smaller picture: texel noise and a pixel of shift
    # count less than shapes, light and colour.
    small = (max(1, ref.size[0] // 2), max(1, ref.size[1] // 2))
    ga = gray(np.asarray(ref.resize(small, Image.BOX), dtype=np.float32) / 255)
    gb = gray(np.asarray(ours.resize(small, Image.BOX), dtype=np.float32) / 255)
    structure, smap = ssim(ga, gb)
    mae = float(np.abs(a - b).mean())
    # Colour: the mean colour of each part of a 8x8 grid.
    grid = lambda x: np.asarray(Image.fromarray((x * 255).astype(np.uint8)).resize((8, 8), Image.BOX),
                                dtype=np.float32) / 255
    colour = float(np.abs(grid(a) - grid(b)).mean())
    score = max(0.0, structure) * (1 - min(1.0, colour * 4)) ** 0.5
    # The difference: dark where they agree, red to yellow where not.
    d = np.clip(np.abs(a - b).mean(axis=2) * 4, 0, 1)
    heat = np.stack([np.clip(d * 2, 0, 1), np.clip(d * 2 - 1, 0, 1), np.zeros_like(d)], axis=2)
    diff = Image.fromarray((heat * 255).astype(np.uint8))
    w, h = ref.size
    side = Image.new("RGB", (w * 3, h + 28), (20, 24, 30))
    for i, (im, label) in enumerate([(ref, "official"), (ours, "aerie"), (diff, "difference")]):
        side.paste(im, (i * w, 28))
        ImageDraw.Draw(side).text((i * w + 8, 8), label, fill=(230, 230, 230))
    ImageDraw.Draw(side).text((w * 3 - 260, 8),
                              f"score {score:.3f}  ssim {structure:.3f}  colour {colour:.3f}",
                              fill=(255, 210, 90))
    side.save(side_path)
    return {"score": round(score, 4), "ssim": round(structure, 4),
            "colour": round(colour, 4), "mae": round(mae, 4)}


def report(out, rows):
    rows = sorted(rows, key=lambda r: r.get("score", -1))
    (out / "report.json").write_text(json.dumps(rows, indent=2))
    items = []
    for r in rows:
        name = html.escape(r["name"])
        if "error" in r:
            items.append(f"<h2>{name}: failed</h2><pre>{html.escape(r['error'])}</pre>")
            continue
        bad = " bad" if r["score"] < r["min_score"] else ""
        items.append(
            f"<h2 class='{bad}'>{name} &mdash; score {r['score']:.3f} "
            f"(ssim {r['ssim']:.3f}, colour {r['colour']:.3f}, min {r['min_score']})</h2>"
            f"<img src='side/{name}.png'>")
    (out / "index.html").write_text(
        "<!doctype html><meta charset=utf-8><title>Aerie vs official</title>"
        "<style>body{background:#14181e;color:#ddd;font:14px sans-serif;margin:16px}"
        "img{max-width:100%}.bad{color:#f66}</style>" + "\n".join(items))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("scenes", type=Path)
    ap.add_argument("--refs", type=Path, required=True, help="the reference pictures")
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--assets", type=Path, required=True, help="the game's Assets.zip")
    ap.add_argument("--data", type=Path, help="the client's data folder (its account)")
    ap.add_argument("--uuid", help="the client's player id (made an op, for /tp and /time)")
    ap.add_argument("--account", type=Path, help="the server's account file")
    ap.add_argument("--client", type=Path, default=ROOT / "target/release/aerie-client")
    ap.add_argument("--server", type=Path, default=ROOT / "target/release/aerie-server")
    ap.add_argument("--only", nargs="*", help="these scenes only")
    args = ap.parse_args()
    for k in ("refs", "out", "assets", "data", "account", "client", "server"):
        if getattr(args, k) is not None:
            setattr(args, k, getattr(args, k).resolve())

    spec = json.loads(args.scenes.read_text())
    base = {"fov": 70, "fov_axis": "vertical", "time": 12, "view": 32, "settle": 4,
            "min_score": 0.6}
    base.update(spec.get("defaults", {}))
    scenes = [dict(base, **s) for s in spec["scenes"]]
    if args.only:
        scenes = [s for s in scenes if s["name"] in args.only]
    for d in ("ours", "side"):
        (args.out / d).mkdir(parents=True, exist_ok=True)

    rows = []
    for seed in sorted({s["seed"] for s in scenes}):
        server = Server(args.server, args.assets, args.account, seed, args.uuid, args.out / "work")
        try:
            for s in (s for s in scenes if s["seed"] == seed):
                name = s["name"]
                ref = args.refs / s.get("ref", f"{name}.png")
                row = {"name": name, "seed": seed, "min_score": s["min_score"]}
                try:
                    size = Image.open(ref).size
                    ours = args.out / "ours" / f"{name}.png"
                    shoot(args, s, server.port, size, ours)
                    row.update(compare(ref, ours, args.out / "side" / f"{name}.png"))
                    print(f"{name}: score {row['score']:.3f} (ssim {row['ssim']:.3f}, "
                          f"colour {row['colour']:.3f})")
                except Exception as e:  # one scene failing does not stop the rest
                    row["error"] = str(e)
                    print(f"{name}: {e}", file=sys.stderr)
                rows.append(row)
        finally:
            server.stop()
    report(args.out, rows)
    print(f"report: {args.out / 'index.html'}")
    failed = [r for r in rows if "error" in r or r["score"] < r["min_score"]]
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
