"""Writes the probe script that spawns creatures standing still, for
comparing the official server and Aerie (spec 37):

    python3 tools/diff/npc-script.py X Y Z ROLE[:SCALE] ... [--goto] [--look YAW PITCH]

X Y Z is the cell the player stands in (floor at Y-1); the creatures are
spawned 3 blocks apart along x from there, each on a stone block, frozen,
at the given scale (1 by default: the scale a creature gets without one is
random). `--goto` starts with a movement to the cell (Aerie's test area is
not at its spawn). Then the script waits for the creatures' "new" period and
the first update after it, and writes the state.

    python3 tools/diff/npc.py CAPTURE --origin X Y Z
"""
import sys
a=sys.argv[1:]
goto='--goto' in a
if goto: a.remove('--goto')
look=None
if '--look' in a:
    i=a.index('--look'); look=a[i+1:i+3]; del a[i:i+3]
x,y,z=[float(v) for v in a[:3]]; roles=a[3:]
out=[]
if goto: out.append('goto %g %g %g'%(x+0.5,y,z+0.5))
if look: out.append('look %s %s'%(look[0],look[1]))
out.append('sleep 4')
for i,r in enumerate(roles):
    role,_,scale=r.partition(':')
    px=x+3*(i+1)
    out.append('cmd /block set %d %d %d Rock_Stone'%(px,y-1,z))
    out.append('chat /npc spawn %s --frozen --scale=%s --position="%g,%g,%g"'%(role,scale or '1',px+0.5,y,z+0.5))
    out.append('sleep 0.7')
out.append('sleep 6')
out.append('state end')
print('\n'.join(out))
