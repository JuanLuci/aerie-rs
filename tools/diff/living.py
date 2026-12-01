"""Block changes of the living world (spec 50) in a probe capture: every
change in a box, by block name, with the seconds since a reference change
(the last change of the setup, given as a cell), then a summary per kind
of change (`from -> to`: count, and the median and quartiles of when).

    python3 tools/diff/living.py CAPTURE x0,y0,z0 x1,y1,z1 REFx,REFy,REFz [--list]

Random block ticks cannot match between two runs cell by cell: compare
the counts and when they happened. Crop stages are timed by game time and
should match closely. Needs the dump example (see cap.py; `DUMP=` to point
at it).
"""
import sys, struct, pathlib, glob, statistics
sys.path.insert(0, __import__('os').path.dirname(__file__))
from blockids import mapping

args = [a for a in sys.argv[1:] if not a.startswith('--')]
cap = pathlib.Path(args[0])
lo = [int(v) for v in args[1].split(',')]
hi = [int(v) for v in args[2].split(',')]
ref = tuple(int(v) for v in args[3].split(','))
names = {i: n for i, (n, _) in mapping(str(cap)).items()}


def varint(b, p):
    n = sh = 0
    while True:
        c = b[p]; p += 1; n |= (c & 127) << sh; sh += 7
        if c < 128:
            return n, p


rows = [l.split('\t') for l in open(cap / 'index.tsv').read().splitlines() if l[:1].isdigit()]
rows.sort(key=lambda r: int(r[0]))
changes = []
for r in rows:
    seq, pid = int(r[0]), int(r[1])
    if pid not in (140, 141):
        continue
    t = int(r[5]) / 1000
    b = open(glob.glob(str(cap / ('%04d-%d-*.bin' % (seq, pid))))[0], 'rb').read()
    if pid == 140:
        x, y, z, blk = struct.unpack('<iiii', b[:16]); cells = [(x, y, z, blk)]
    else:
        sx, sy, sz = struct.unpack('<iii', b[:12])
        n, p = varint(b, 12)
        cells = []
        for _ in range(n):
            i, blk = struct.unpack('<hi', b[p:p + 6]); p += 9
            cells.append((sx * 32 + (i & 31), sy * 32 + (i >> 10), sz * 32 + ((i >> 5) & 31), blk))
    for c in cells:
        if all(lo[k] <= c[k] <= hi[k] for k in range(3)):
            changes.append((t, c[:3], names.get(c[3], str(c[3]))))
t0 = max((t for t, c, _ in changes if c == ref), default=0)
now = {}
kinds = {}
for t, c, n in changes:
    before = now.get(c)
    now[c] = n
    if t <= t0:
        continue
    if '--list' in sys.argv:
        print('%8.1f %d %d %d %s -> %s' % (t - t0, *c, before, n))
    kinds.setdefault('%s -> %s' % (before, n), []).append(t - t0)
for k, ts in sorted(kinds.items()):
    q = statistics.quantiles(ts, n=4) if len(ts) > 1 else [ts[0]] * 3
    print('%-60s %4d   q1 %6.1f  median %6.1f  q3 %6.1f s' % (k, len(ts), q[0], q[1], q[2]))
final = {}
for c, n in now.items():
    final[n] = final.get(n, 0) + 1
print('final:', ', '.join('%s %d' % kv for kv in sorted(final.items())))
