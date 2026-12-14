"""Writes the probe script for apply force on creatures (spec 18, "Apply
force"; issue #238): a creature whose own chain pushes it (the development
role Test_ApplyForce by default) spawned 3 blocks +x of the probe on a stone
floor, then 12 s of watching it.

    python3 tools/diff/apply-force-script.py X Y Z [--goto] [--role ROLE] > S

X Y Z is the cell the probe stands in (floor at Y-1), the same on both
servers. `--goto` starts with a movement to the cell (Aerie's test area is
not at its spawn). Then, for each capture:

    python3 tools/diff/npc.py CAPTURE --origin X Y Z --within 12 --new --skip-model

and diff the two outputs: each update of the creature with its position
relative to the origin and its tick. The push is the creature leaving its
cell, the ground check the tick its movement states land.
"""
import sys
a=sys.argv[1:]
goto='--goto' in a
if goto: a.remove('--goto')
role='Test_ApplyForce'
if '--role' in a:
    i=a.index('--role'); role=a[i+1]; del a[i:i+2]
x,y,z=[int(v) for v in a[:3]]
out=[]
if goto: out.append('goto %g %g %g'%(x+0.5,y,z+0.5))
out.append('sleep 3')
for dx in range(7):
    out.append('cmd /block set %d %d %d Rock_Stone'%(x+dx,y-1,z))
out.append('wait block %d %d %d'%(x+6,y-1,z))
# Facing +x, towards the creature.
out.append('look -1.5708 0')
out.append('state ready')
out.append('chat /npc spawn %s --position="%g,%g,%g"'%(role,x+3.5,y,z+0.5))
out.append('sleep 12')
out.append('state end')
print('\n'.join(out))
