"""Lists the fluid changes a probe capture holds around an origin
(spec 45): one line per packet, with the milliseconds since the first
listed one, `set x y z fluid level` for a single cell (`ServerSetFluid`)
and `batch` with a section's cells (`ServerSetFluids`). Block changes
there (`ServerSetBlock(s)`) are listed as `block x y z id`.

    python3 tools/diff/fluids.py C ox,oy,oz [radius] [--final]

With `--final`, only the last fluid of every cell that changed, sorted:
the state to diff between two runs (timing differs between servers, the
result should not). Fluid ids are the registry's (the same on both
servers when they run the same assets).
"""
import sys, struct, pathlib, glob, signal

signal.signal(signal.SIGPIPE, signal.SIG_DFL)

args = [a for a in sys.argv[1:] if not a.startswith('--')]
final = '--final' in sys.argv
cap = pathlib.Path(args[0])
o = [int(v) for v in args[1].split(',')]
R = int(args[2]) if len(args) > 2 else 16


def varint(b, p):
    n = sh = 0
    while True:
        c = b[p]; p += 1; n |= (c & 127) << sh; sh += 7
        if c < 128:
            return n, p


rows = [l.split('\t') for l in open(cap / 'index.tsv').read().splitlines() if l[:1].isdigit()]
t0 = None
last = {}
for r in rows:
    seq, pid = int(r[0]), int(r[1])
    if pid not in (140, 141, 142, 143):
        continue
    t = int(r[5]) if len(r) > 5 else 0
    b = open(glob.glob(str(cap / ('%04d-%d-*.bin' % (seq, pid))))[0], 'rb').read()
    cells = []
    if pid == 142:
        cells = [struct.unpack('<iiiib', b[:17])]
    elif pid == 140:
        x, y, z, blk = struct.unpack('<iiii', b[:16]); cells = [(x, y, z, blk)]
    else:
        sx, sy, sz = struct.unpack('<iii', b[:12])
        n, p = varint(b, 12)
        for _ in range(n):
            if pid == 143:
                i, f, l = struct.unpack('<hib', b[p:p + 7]); p += 7; v = (f, l)
            else:
                i, blk = struct.unpack('<hi', b[p:p + 6]); p += 9; v = (blk,)
            cells.append((sx * 32 + (i & 31), sy * 32 + (i >> 10), sz * 32 + ((i >> 5) & 31)) + v)
    cells = [(c[0] - o[0], c[1] - o[1], c[2] - o[2]) + tuple(c[3:]) for c in cells]
    cells = [c for c in cells if all(abs(v) <= R for v in c[:3])]
    if not cells:
        continue
    if pid in (140, 141):
        for c in cells:
            last[('block',) + c[:3]] = c[3]
        if not final:
            print('%6d block %s' % (t - (t0 or t), ' | '.join('%d %d %d %d' % c for c in cells)))
        continue
    if t0 is None:
        t0 = t
    for c in cells:
        last[('fluid',) + c[:3]] = c[3:]
    if not final:
        kind = 'set' if pid == 142 else 'batch'
        print('%6d %s %s' % (t - t0, kind, ' | '.join('%d %d %d f%d l%d' % c for c in sorted(cells))))
if final:
    for k in sorted(last):
        print(*k, *(last[k] if isinstance(last[k], tuple) else (last[k],)))
