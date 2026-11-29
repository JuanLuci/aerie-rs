"""Block type ids: prints the id -> name (and item) mapping of the
UpdateBlockTypes packet(s) of a probe capture, or diffs two captures.

    python3 tools/diff/blockids.py CAPTURE            # id<TAB>name<TAB>item
    python3 tools/diff/blockids.py OFFICIAL AERIE     # only the ids that differ
    python3 tools/diff/blockids.py --all OFFICIAL AERIE   # every registry keyed by integer id

`--all` reads each Update* packet of both captures whose entries are
(id, struct) pairs and compares id -> first text of the entry.

Needs the dump example (see cap.py). Exit status 1 when the maps differ.
"""
import re,sys
sys.path.insert(0,__import__('os').path.dirname(__file__))
from cap import packets
ENTRY=re.compile(r'^ {12}\(\n {16}(-?\d+),\n {16}BlockType \{\n(.*?)^ {12}\),?\n',re.M|re.S)
def field(body,name):
    m=re.search(r'^ {20}'+name+r': (?:Some\(\n {24}"([^"]*)"|None)',body,re.M)
    return (m.group(1) or '') if m else '?'
def mapping(capture):
    out={}
    for _,_,_,text in packets(capture,[40]):
        for m in ENTRY.finditer(text):
            out[int(m.group(1))]=(field(m.group(2),'name'),field(m.group(2),'item'))
    return out
ANY=re.compile(r'^ {12}\(\n {16}(-?\d+),\n {16}\w+ \{\n(.*?)^ {16}\},?\n {12}\),?\n',re.M|re.S)
def registries(capture):
    """packet name -> {id: first text of the entry}, for the int-keyed ones."""
    import os,re as _re
    out={}
    names={}
    for f in sorted(os.listdir(capture)):
        m=_re.match(r'\d+-(\d+)-(Update\w+)\.bin$',f)
        if m: names[int(m.group(1))]=m.group(2)
    for pid,name in names.items():
        mp={}
        for _,_,_,text in packets(capture,[pid]):
            for m in ANY.finditer(text):
                t=re.search(r'"([^"]*)"',m.group(2))
                mp[int(m.group(1))]=t.group(1) if t else ''
        if mp: out[name]=mp
    return out
def all_diff(a,b):
    ra,rb=registries(a),registries(b); bad=0
    for name in sorted(set(ra)|set(rb)):
        x,y=ra.get(name,{}),rb.get(name,{})
        d=[i for i in sorted(set(x)|set(y)) if x.get(i)!=y.get(i)]
        print(f"{name}: {len(x)} vs {len(y)} entries, {len(d)} differ")
        for i in d[:5]: print(f"    {i}\t{x.get(i)}\t{y.get(i)}")
        bad+=len(d)
    return bad
if __name__=='__main__':
    if sys.argv[1]=='--all': sys.exit(1 if all_diff(sys.argv[2],sys.argv[3]) else 0)
    a=mapping(sys.argv[1])
    if len(sys.argv)<3:
        for i in sorted(a): print(f"{i}\t{a[i][0]}\t{a[i][1]}")
        sys.exit(0)
    b=mapping(sys.argv[2]); bad=0
    for i in sorted(set(a)|set(b)):
        x,y=a.get(i),b.get(i)
        if x!=y:
            bad+=1; print(f"{i}\t{x}\t{y}")
    print(f"{len(a)} vs {len(b)} entries, {bad} differ")
    sys.exit(1 if bad else 0)
