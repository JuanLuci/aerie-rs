"""The terrain a probe capture received (spec 43): which columns and
sections came, in what order, how fast, and what the server said to
unload. Needs the arrival times the probe writes in `index.tsv`.

    python3 tools/diff/terrain.py CAP                    summary
    python3 tools/diff/terrain.py CAP --rate [MS]        packets per time slice (500 ms)
    python3 tools/diff/terrain.py CAP --events [--origin X,Y,Z] [--from MS] [--to MS]

The summary checks what must hold on any server: each section's packets
come as `SetChunk`, `SetChunkEnvironments`, `SetFluids`; no section comes
before its column's `SetColumn`; unloads name things that were sent.

`--events` prints one line per column, section and unload, with the time
(ms since the probe started). With `--origin` (a block position), sections
are printed as offsets from the origin's section with their squared
distance, so the order two servers send in can be diffed:

    terrain.py run-o --events --origin -5999.5,100,-5999.5 --from 20000 | cut -f2- > o.txt

Run the same walk on both servers, then compare the summaries, the rates
and the event lists (without the times).
"""
import sys, struct, pathlib, collections, signal

signal.signal(signal.SIGPIPE, signal.SIG_DFL)

SET_CHUNK, SET_ENVS, SET_FLUIDS, SET_COLUMN, UNLOAD_CHUNKS = 131, 134, 136, 138, 182


def ints(b, off):
    """A var-length i32 array at `off` (VarInt length, then the values)."""
    n, shift = 0, 0
    while True:
        c = b[off]
        off += 1
        n |= (c & 0x7F) << shift
        shift += 7
        if not c & 0x80:
            break
    return list(struct.unpack_from('<%di' % n, b, off))


def unload(b):
    """(sections as (x, y, z), columns as (x, z)) of an UnloadChunks."""
    bits = b[0]
    so, co = struct.unpack_from('<ii', b, 1)
    s = ints(b, 9 + so) if bits & 1 else []
    c = ints(b, 9 + co) if bits & 2 else []
    return [tuple(s[i:i + 3]) for i in range(0, len(s), 3)], [tuple(c[i:i + 2]) for i in range(0, len(c), 2)]


def events(cap):
    """Yields (ms, kind, data) in arrival order: ('column', (x, z)),
    ('section', (x, y, z)) for each SetChunk, ('envs'|'fluids', (x, y, z)),
    ('unload', (sections, columns))."""
    d = pathlib.Path(cap)
    files = {}
    for f in d.glob('*.bin'):
        files[int(f.name.split('-')[0])] = f
    rows = [l.rstrip('\n').split('\t') for l in open(d / 'index.tsv') if l.strip()]
    if any(len(w) < 6 for w in rows):
        sys.exit('index.tsv has no arrival times: capture made by an older probe')
    # Lines can be written a little out of order: the sequence is the order.
    rows.sort(key=lambda w: int(w[0]))
    for w in rows:
        seq, pid, ms = int(w[0]), int(w[1]), int(w[5])
        if pid not in (SET_CHUNK, SET_ENVS, SET_FLUIDS, SET_COLUMN, UNLOAD_CHUNKS):
            continue
        b = files[seq].read_bytes()
        if pid == SET_COLUMN:
            yield ms, 'column', struct.unpack_from('<ii', b, 0)
        elif pid == SET_CHUNK:
            yield ms, 'section', struct.unpack_from('<iii', b, 1)
        elif pid == SET_ENVS:
            yield ms, 'envs', struct.unpack_from('<iii', b, 0)
        elif pid == SET_FLUIDS:
            yield ms, 'fluids', struct.unpack_from('<iii', b, 1)
        else:
            yield ms, 'unload', unload(b)


def summary(cap):
    ev = list(events(cap))
    cols, secs = set(), set()
    seen_cols, problems = set(), collections.Counter()
    n = collections.Counter()
    expect = None
    unloads = []
    first = last = None
    for ms, kind, data in ev:
        n[kind] += 1
        if kind == 'column':
            seen_cols.add(data)
            cols.add(data)
        elif kind == 'section':
            if expect:
                problems['a section\'s packets were cut short'] += 1
            expect = ['envs', 'fluids']
            if (data[0], data[2]) not in seen_cols:
                problems['section before its SetColumn'] += 1
            secs.add(data)
            first = ms if first is None else first
            last = ms
        elif kind in ('envs', 'fluids'):
            if not expect or expect[0] != kind:
                problems['%s out of order' % kind] += 1
            else:
                expect.pop(0)
        else:
            s, c = data
            unloads.append((ms, len(s), len(c)))
            for x in s:
                if x not in secs:
                    problems['unload of a section not sent'] += 1
                secs.discard(x)
            for x in c:
                if x not in cols:
                    problems['unload of a column not sent'] += 1
                if any((a, b) == x for (a, _, b) in secs):
                    problems['column unloaded before its sections'] += 1
                cols.discard(x)
                seen_cols.discard(x)
    print('SetColumn %d, sections %d, UnloadChunks %d' % (n['column'], n['section'], n['unload']))
    print('kept at the end: %d columns, %d sections' % (len(cols), len(secs)))
    if first is not None:
        print('sections from %d ms to %d ms' % (first, last))
    peak = collections.Counter(ms // 1000 for ms, k, _ in ev if k == 'section')
    if peak:
        print('most sections in one second: %d' % max(peak.values()))
    for ms, s, c in unloads:
        print('  unload at %d ms: %d sections, %d columns' % (ms, s, c))
    for p, k in sorted(problems.items()):
        print('PROBLEM: %s ×%d' % (p, k))
    if not problems:
        print('order: ok')


def rate(cap, bucket):
    b = collections.defaultdict(collections.Counter)
    for ms, kind, data in events(cap):
        if kind == 'unload':
            b[ms // bucket]['unload_s'] += len(data[0])
            b[ms // bucket]['unload_c'] += len(data[1])
        elif kind in ('column', 'section'):
            b[ms // bucket][kind] += 1
    print('ms\tcolumns\tsections\tunloaded sections\tunloaded columns')
    for k in sorted(b):
        c = b[k]
        print('%d\t%d\t%d\t%d\t%d' % (k * bucket, c['column'], c['section'], c['unload_s'], c['unload_c']))


def listing(cap, origin, lo, hi):
    o = None
    if origin:
        x, y, z = (float(v) for v in origin.split(','))
        o = tuple(int(v // 32) for v in (x, y, z))
    for ms, kind, data in events(cap):
        if ms < lo or ms > hi or kind in ('envs', 'fluids'):
            continue
        if kind == 'unload':
            s, c = data
            print('%d\tunload\t%d sections\t%d columns' % (ms, len(s), len(c)))
        elif o and kind == 'section':
            d = (data[0] - o[0], data[1] - o[1], data[2] - o[2])
            print('%d\tsection\t%d %d %d\t%d' % (ms, *d, sum(v * v for v in d)))
        elif o:
            print('%d\tcolumn\t%d %d' % (ms, data[0] - o[0], data[1] - o[2]))
        else:
            print('%d\t%s\t%s' % (ms, kind, ' '.join(map(str, data))))


def main(a):
    if not a:
        sys.exit(__doc__)
    cap = a[0]
    opt = lambda k, d=None: a[a.index(k) + 1] if k in a and a.index(k) + 1 < len(a) else d
    if '--rate' in a:
        v = opt('--rate', '500')
        rate(cap, int(v) if v.isdigit() else 500)
    elif '--events' in a:
        listing(cap, opt('--origin'), int(opt('--from', 0)), int(opt('--to', 1 << 62)))
    else:
        summary(cap)


if __name__ == '__main__':
    main(sys.argv[1:])
