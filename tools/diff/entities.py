"""Lists what one probe was told about entities (spec 33): per tick, the
entities removed and the entities that got updates, with their component
kinds and the position they carry. Entity ids differ between servers, so
entities are numbered in order of first appearance (own id: `self`) and
positions are printed relative to --origin X Z.

    python3 tools/diff/entities.py CAPTURE [--origin X Z] [--ticks] [--quiet] [--events] [--kinds item,block] [--within R] [--only NAME=CAPTURE]...

With --only, only the entities of the players that other probe captures
belong to are listed (the official server's world also holds creatures),
under the given names. --within R leaves out entities that first show up\nfarther than R blocks from the origin (the official world has some). --kinds lists only entities of those kinds (player,\nitem, block; a removal only when that entity was listed before). --quiet leaves out entries that only change stats, --events only spawns and\nremovals.

Compare the output of the same script on both servers with diff.
"""
import re,sys,os
sys.path.insert(0,os.path.dirname(__file__))
import cap
a=sys.argv[1:]
origin=[0.0,0.0]
if '--origin' in a:
    i=a.index('--origin'); origin=[float(a[i+1]),float(a[i+2])]; del a[i:i+3]
within=None
if '--within' in a:
    i=a.index('--within'); within=float(a[i+1]); del a[i:i+2]
show_ticks='--ticks' in a
if show_ticks: a.remove('--ticks')
kinds=None
if '--kinds' in a:
    i=a.index('--kinds'); kinds=a[i+1].split(','); del a[i:i+2]
events='--events' in a
if events: a.remove('--events')
quiet='--quiet' in a
if quiet: a.remove('--quiet')
only={}
while '--only' in a:
    i=a.index('--only'); nm,_,cp=a[i+1].partition('='); del a[i:i+2]
    for _,_,_,t in cap.packets(cp,[100]):
        only[int(re.search(r'client_id: (-?\d+)',t).group(1))]=nm
        break
capture=a[0]
far=set(); kind_of_seen={}; names={}; kind_of={}; me=None; tick=0
def label(n):
    if n in only: return only[n]
    if n==me: return 'self'
    if n not in names: names[n]='e%d'%(len(names)+1)
    return names[n]
for seq,pid,name,text in cap.packets(capture,[5,100,161]):
    if pid==100:
        m=re.search(r'client_id: (-?\d+)',text); me=int(m.group(1)) if m else None
    elif pid==5:
        tick+=1
    else:
        rem=re.search(r'removed: Some\(\s*\[([^\]]*)\]',text)
        rids=[int(x) for x in re.findall(r'-?\d+',rem.group(1))] if rem else []
        rids=[x for x in rids if x not in far]
        if kinds is not None: rids=[x for x in rids if kind_of.get(x) in kinds]
        removed=[label(x) for x in rids]
        ents=[]
        for blk in re.split(r'\n            EntityUpdate \{',text)[1:]:
            nid=int(re.search(r'network_id: (-?\d+)',blk).group(1))
            if only and nid not in only: continue
            comps=re.findall(r'\n                        (\w+)\(',blk)
            pos=re.search(r'position: Some\(\s*Position \{\s*x: ([-\d.e]+),\s*y: ([-\d.e]+),\s*z: ([-\d.e]+)',blk)
            p='' if not pos else ' @(%.1f, %.1f, %.1f)'%(float(pos.group(1))-origin[0],float(pos.group(2)),float(pos.group(3))-origin[1])
            kind=''
            if 'ModelUpdate' in comps: kind='player'
            elif 'ItemUpdate' in comps: kind='item'
            elif 'BlockUpdate' in comps: kind='block'
            if within is not None and pos and nid not in kind_of_seen:
                if ((float(pos.group(1))-origin[0])**2+(float(pos.group(3))-origin[1])**2)**.5>within: far.add(nid)
            kind_of_seen[nid]=1
            if nid in far: continue
            if quiet and comps==['EntityStatsUpdate']: continue
            if events and not kind: continue
            if kinds is not None:
                if kind: kind_of.setdefault(nid,kind)
                if kind_of.get(nid) not in kinds: continue
            ents.append('%s%s%s %s%s'%(label(nid),'/'+kind if kind else '','',','.join(c.replace('Update','') for c in comps),p))
        when='tick %d '%tick if show_ticks else ''
        if only: removed=[r for r in removed if r in only.values()]
        if (only or quiet or kinds or events) and not removed and not ents: continue
        print(f"{when}removed={removed} updates:")
        for e in ents: print('   ',e)
