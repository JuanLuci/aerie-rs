"""Writes the fixed tables the world generator needs from your own copy of the
game's server (spec 40), into `worldgen.tsv` next to the other generated
tables:

    python tools/worldgen_tables.py SERVER_JAR OUT_DIR

The generator's cell noise places one point per grid cell at an offset
taken from two tables of 256 entries (two numbers per entry for flat
noise, three for solid noise). They are not in the assets; the server
builds them from constants when it starts. This script finds them by
their shape, without naming anything: the one class whose static set-up
loads exactly 256 * 2 + 256 * 3 floating point constants into two arrays
of 256. The values are written as the hexadecimal bits of each number, so
they are exact.

`tools/gen.py` runs this too; run it alone to add the tables to tables
generated before.
"""

import struct
import sys
import zipfile
from pathlib import Path

FLAT = 256 * 2
SOLID = 256 * 3


def constant_pool(data):
    """Returns (entries, offset after the pool); entries[i] is (tag, value)."""
    count = struct.unpack_from(">H", data, 8)[0]
    pool = [None] * count
    off = 10
    i = 1
    while i < count:
        tag = data[off]
        if tag == 1:
            n = struct.unpack_from(">H", data, off + 1)[0]
            pool[i] = (1, data[off + 3:off + 3 + n])
            off += 3 + n
        elif tag in (3, 4):
            pool[i] = (tag, data[off + 1:off + 5])
            off += 5
        elif tag in (5, 6):
            pool[i] = (tag, data[off + 1:off + 9])
            off += 9
            i += 1
        elif tag in (7, 8, 16, 19, 20):
            pool[i] = (tag, struct.unpack_from(">H", data, off + 1)[0])
            off += 3
        elif tag in (9, 10, 11, 12, 17, 18):
            pool[i] = (tag, data[off + 1:off + 5])
            off += 5
        elif tag == 15:
            pool[i] = (tag, data[off + 1:off + 4])
            off += 4
        else:
            raise ValueError(f"unknown constant tag {tag}")
        i += 1
    return pool, off


def static_setup_code(data, pool, off):
    """The bytecode of the class's static set-up, or None."""
    off += 6
    n = struct.unpack_from(">H", data, off)[0]
    off += 2 + 2 * n

    def skip_members(off):
        count = struct.unpack_from(">H", data, off)[0]
        off += 2
        members = []
        for _ in range(count):
            name = struct.unpack_from(">H", data, off + 2)[0]
            attrs = struct.unpack_from(">H", data, off + 6)[0]
            off += 8
            alist = []
            for _ in range(attrs):
                an = struct.unpack_from(">H", data, off)[0]
                ln = struct.unpack_from(">I", data, off + 2)[0]
                alist.append((an, data[off + 6:off + 6 + ln]))
                off += 6 + ln
            members.append((name, alist))
        return off, members

    off, _fields = skip_members(off)
    off, methods = skip_members(off)
    for name, attrs in methods:
        if pool[name][1] != b"<clinit>":
            continue
        for an, body in attrs:
            if pool[an][1] == b"Code":
                ln = struct.unpack_from(">I", body, 4)[0]
                return body[8:8 + ln]
    return None


# Lengths of the fixed-size instructions (tableswitch and lookupswitch are
# handled apart; wide is not expected in a static set-up of constants).
LEN = {0x10: 2, 0x11: 3, 0x12: 2, 0x13: 3, 0x14: 3, 0x15: 2, 0x16: 2, 0x17: 2, 0x18: 2,
       0x19: 2, 0x36: 2, 0x37: 2, 0x38: 2, 0x39: 2, 0x3a: 2, 0x84: 3, 0xa9: 2,
       0xb2: 3, 0xb3: 3, 0xb4: 3, 0xb5: 3, 0xb6: 3, 0xb7: 3, 0xb8: 3, 0xb9: 5, 0xba: 5,
       0xbb: 3, 0xbc: 2, 0xbd: 3, 0xc0: 3, 0xc1: 3, 0xc5: 4, 0xc6: 3, 0xc7: 3,
       0xc8: 5, 0xc9: 5}
for op in range(0x99, 0xa9):
    LEN[op] = 3


def doubles_loaded(code, pool):
    """The floating point constants the code loads, in order."""
    out = []
    pc = 0
    while pc < len(code):
        op = code[pc]
        if op == 0x14:
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            tag, raw = pool[idx]
            if tag == 6:
                out.append(raw)
        if op in (0xaa, 0xab):
            pad = (4 - (pc + 1) % 4) % 4
            p = pc + 1 + pad
            if op == 0xaa:
                lo, hi = struct.unpack_from(">ii", code, p + 4)
                pc = p + 12 + 4 * (hi - lo + 1)
            else:
                n = struct.unpack_from(">i", code, p + 4)[0]
                pc = p + 8 + 8 * n
            continue
        pc += LEN.get(op, 1)
    return out


def find_tables(jar):
    found = []
    with zipfile.ZipFile(jar) as z:
        for name in z.namelist():
            if not name.endswith(".class"):
                continue
            data = z.read(name)
            if data.count(b"\x06") < 64:
                continue
            try:
                pool, off = constant_pool(data)
            except (ValueError, struct.error, IndexError):
                continue
            if sum(1 for e in pool if e and e[0] == 6) < 256:
                continue
            code = static_setup_code(data, pool, off)
            if code is None:
                continue
            vals = doubles_loaded(code, pool)
            if len(vals) == FLAT + SOLID and code.count(bytes([0x11, 0x01, 0x00, 0xbd])) == 2:
                found.append(vals)
    if len(found) != 1:
        raise SystemExit(f"worldgen tables: expected one match in the server, found {len(found)}")
    return found[0]


def write(jar, out_dir):
    vals = find_tables(jar)
    hexs = [v.hex() for v in vals]
    lines = ["# kind index bits... (IEEE double bits, big-endian hex)"]
    for i in range(256):
        lines.append("\t".join(["cell2", str(i)] + hexs[2 * i:2 * i + 2]))
    for i in range(256):
        lines.append("\t".join(["cell3", str(i)] + hexs[FLAT + 3 * i:FLAT + 3 * i + 3]))
    Path(out_dir, "worldgen.tsv").write_text("\n".join(lines) + "\n", encoding="utf-8")
    return len(vals)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    n = write(sys.argv[1], sys.argv[2])
    print(f"worldgen.tsv: {n} numbers")
