"""Lists what one probe was told about the creatures made from NPC roles
(spec 37): for each creature near the test origin, every update it got,
whole (the model too) as the decoder prints it, with the network id turned
into an ordinal, positions relative to the origin and the time of each
update counted in ticks since the creature first appeared.

    python3 tools/diff/npc.py CAPTURE [--origin X Y Z] [--within R] [--roles A,B] [--new] [--short] [--skip-model]

The official world has creatures of its own (and its spawner makes more
anywhere): only the ones that first show up within R blocks (default 60) of
the origin, horizontally, are listed, and never a `Player` model. `--short`
prints one line per update (its component kinds); `--skip-model` leaves out
the model's body. `--new` lists only creatures sent with the new-spawn marker (made while the probe was there). `--roles A,B` lists only creatures with those model ids.

Compare the output of the same script on both servers with diff.
"""
import re,sys,os
sys.path.insert(0,os.path.dirname(__file__))
import cap
a=sys.argv[1:]
origin=[0.0,0.0,0.0]
if '--origin' in a:
    i=a.index('--origin'); origin=[float(x) for x in a[i+1:i+4]]; del a[i:i+4]
within=60.0
if '--within' in a:
    i=a.index('--within'); within=float(a[i+1]); del a[i:i+2]
roles=None
if '--roles' in a:
    i=a.index('--roles'); roles=a[i+1].split(','); del a[i:i+2]
only_new='--new' in a
if only_new: a.remove('--new')
short='--short' in a
if short: a.remove('--short')
skip_model='--skip-model' in a
if skip_model: a.remove('--skip-model')
capture=a[0]
POS=re.compile(r'(Position \{\s*x: )([-\d.e]+)(,\s*y: )([-\d.e]+)(,\s*z: )([-\d.e]+)')
def rebase(t):
    def f(m):
        return '%s%s%s%s%s%s'%(m.group(1),fmt(float(m.group(2))-origin[0]),m.group(3),fmt(float(m.group(4))-origin[1]),m.group(5),fmt(float(m.group(6))-origin[2]))
    return POS.sub(f,t)
def fmt(v):
    return ('%.6f'%v).rstrip('0').rstrip('.') if abs(v)>1e-9 else '0'
tick=0; known={}; first_tick={}; chosen=set(); order=[]
for seq,pid,name,text in cap.packets(capture,[5,161]):
    if pid==5: tick+=1; continue
    rem=re.search(r'removed: Some\(\s*\[([^\]]*)\]',text)
    rids=[int(x) for x in re.findall(r'-?\d+',rem.group(1))] if rem else []
    for r in rids:
        if r in chosen: print('t+%d removed %s'%(tick-first_tick[r],known[r]))
    for blk in re.split(r'\n            EntityUpdate \{',text)[1:]:
        nid=int(re.search(r'network_id: (-?\d+)',blk).group(1))
        if nid not in known:
            m=re.search(r'ModelUpdate\(.*?asset_id: Some\(\s*"([^"]+)"',blk,re.S)
            p=POS.search(blk)
            if not m or not p or m.group(1)=='Player': continue
            if roles and m.group(1) not in roles: continue
            if only_new and 'NewSpawnUpdate' not in blk: continue
            d=[float(p.group(2))-origin[0],float(p.group(6))-origin[2]]
            if (d[0]**2+d[1]**2)**0.5>within: continue
            known[nid]='e%d:%s'%(len(known)+1,m.group(1)); first_tick[nid]=tick; chosen.add(nid)
        elif nid not in chosen: continue
        blk=blk[:blk.rindex('\n            },')+len('\n            },')]
        body=blk.replace('network_id: %d,'%nid,'network_id: %s,'%known[nid])
        kinds=re.findall(r'^ {24}([A-Za-z]+)Update\(',body,re.M)
        print('t+%d %s %s'%(tick-first_tick[nid],known[nid],','.join(kinds)))
        if short: continue
        if skip_model and 'ModelUpdate(' in body:
            i=body.index('ModelUpdate('); j=body.index('entity_scale')
            body=body[:i]+'ModelUpdate(... model body left out ...\n'+body[j:]
        print(rebase(body))
