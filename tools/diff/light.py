"""Reads the light a probe capture's `SetChunk` packets carry (spec 37)
and prints it, so two captures can be diffed.

    python3 tools/diff/light.py C ox,oy,oz [radius]      cells near an origin
    python3 tools/diff/light.py C --sections             one line per section

First form: every cell within `radius` (8 by default) of the origin that
has any light, as `dx dy dz sky red green blue`, sorted; cells without
light are left out. When a section was sent more than once, the last
`SetChunk` counts. Run the same scene on both servers around the same
origin and diff the two outputs. The origin must be at the same place
inside its section on both servers (same coordinates modulo 32), because
light is local to a section.

Second form: `x y z` of each section, its state (`none` when the packet
had no light, `empty` for a flag without light data, `tree` otherwise),
the number of bytes and, for a tree, the count of distinct values.

The reader needs no registry: it decodes only the light, not the blocks.
"""
import sys,struct,pathlib,collections
def sections(cap):
    """Yields (x, y, z, light bytes or None) for each SetChunk, in order."""
    d=pathlib.Path(cap); out={}
    for f in sorted(d.glob('*-131-SetChunk.bin')):
        b=f.read_bytes(); bits=b[0]
        x,y,z=struct.unpack_from('<iii',b,1)
        offs=struct.unpack_from('<iii',b,13)
        light=None
        if bits&1:
            p=25+offs[0]; n=0; s=0
            while True:
                c=b[p]; p+=1; n|=(c&127)<<s; s+=7
                if c<128: break
            light=b[p:p+n]
        out[(x,y,z)]=light
    for k,v in out.items(): yield k+(v,)
def tree(light):
    """The 32768 values of a section's light (index y<<10|z<<5|x), or
    None for a section without light."""
    if not light or light[0]==0: return None
    vals=[0]*32768
    def node(p,base,depth):
        mask=light[p]; p+=1; shift=12-depth
        for i in range(8):
            at=base|i<<shift
            if mask>>i&1: p=node(p,at,depth+3)
            else:
                v=light[p]|light[p+1]<<8; p+=2
                vals[at:at+(1<<shift)]=[v]*(1<<shift)
        return p
    end=node(1,0,0)
    assert end==len(light),(end,len(light))
    return vals
def cell(v): return (v>>12&15,v&15,v>>4&15,v>>8&15)
if __name__=='__main__':
    cap=sys.argv[1]
    if sys.argv[2]=='--sections':
        for x,y,z,l in sections(cap):
            if l is None: st='none'; n=0; k=0
            elif l[0]==0: st='empty'; n=len(l); k=0
            else: st='tree'; n=len(l); k=len(set(tree(l)))
            print(x,y,z,st,n,k)
        sys.exit()
    o=[int(v) for v in sys.argv[2].split(',')]; R=int(sys.argv[3]) if len(sys.argv)>3 else 8
    lit={}
    for x,y,z,l in sections(cap):
        if abs(x*32+16-o[0])>R+16 or abs(y*32+16-o[1])>R+16 or abs(z*32+16-o[2])>R+16: continue
        v=tree(l)
        miss=l is None or v is None
        for i in range(32768):
            c=(x*32+(i&31)-o[0],y*32+(i>>10)-o[1],z*32+((i>>5)&31)-o[2])
            if max(abs(c[0]),abs(c[1]),abs(c[2]))>R: continue
            if miss: lit[c]=None
            elif v[i]: lit[c]=cell(v[i])
    for c in sorted(lit):
        print(*c,*(lit[c] if lit[c] else ('none',)))
