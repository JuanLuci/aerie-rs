"""Lists what a probe capture holds of damage, death and respawn (spec 39)
for the probe's own entity, in order, one line each: chat replies, its
animations, camera shakes, kill feed lines, the death screen (its commands
and bindings; the page key is left out, each server names it its own way),
page closes, voice settings, teleports (where to is left out: each world
has its own spawn) and its stat updates. Run tools/diff/damage.txt on both
servers and diff the two outputs.

    python3 tools/diff/damage.py C
"""
import re,sys,pathlib
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
import cap
d=sys.argv[1]
me=None; started=False; acted=False
def flat(t):
    # One line, without the trailing commas of the debug text.
    return re.sub(r',(?= [)}\]])','',re.sub(r'\s+',' ',t))
for k,i,name,t in cap.packets(d,(100,210,161,162,213,218,216,452,109,281,112)):
    if i==100:
        me=re.search(r'client_id: (-?\d+)',t).group(1); continue
    if i==210:
        m=re.search(r'message_id: Some\(\s*"([^"]+)"',t)
        key=m and m.group(1)
        if key=='server.general.playerJoinedWorld':
            started=True; continue
        if started:
            v=re.findall(r'value: Some\(\s*"([^"]*)"',t)+re.findall(r'value: ([-\d.e]+),',t)
            print('MSG',key,v); acted=True
        continue
    if not started: continue
    f=flat(t)
    if i==162:
        e=re.search(r'entity_id: (-?\d+)',f)
        # A packet the dump cannot read (another entity's) is skipped.
        if not e: continue
        e=e.group(1)
        a=re.search(r'animation_id: (Some\( "([^"]*)" \)|None)',f)
        s=re.search(r'slot: AnimationSlot\( (\d+)',f).group(1)
        # Only the probe's own: creatures around play theirs all the time.
        if e==me: print('ANIM',a.group(2) if a and a.group(2) else None,'slot',s)
    elif i==213:
        print('KILLFEED',re.sub(r'\w+: None, ?','',f)[len('KillFeedMessage '):])
    elif i==218:
        cmds=re.findall(r'type: CustomUICommandType\( (\d+) \), selector: (None|Some\( "[^"]*" \)), data: (None|Some\( "(?:[^"\\]|\\.)*" \)), text: (None|Some\( "[^"]*" \))',f)
        print('PAGE initial=%s clear=%s life=%s'%(re.search(r'is_initial: (\w+)',f).group(1),re.search(r'clear: (\w+)',f).group(1),re.search(r'CustomPageLifetime\( (\d+)',f).group(1)))
        for c in cmds: print('  CMD',*[x[6:-2] if x.startswith('Some( ') else x for x in c])
        for b in re.findall(r'CustomUIEventBinding \{ (.*?) \}',f): print('  BIND',b)
    elif i==216:
        print('SETPAGE',re.search(r'page: Page\( (\d+)',f).group(1))
    elif i==452:
        print('VOICE',re.sub(r'VoiceConfig ','',f))
    elif i==109:
        # Where to is left out, and its id: the join's teleport (before the
        # first reply) comes before or after the join message by timing.
        if acted: print('TELEPORT reset',re.search(r'reset_velocity: (\w+)',f).group(1))
    elif i==281:
        print('SHAKE',f[len('CameraShakeEffect '):])
    elif i==112:
        print('DAMAGEINFO',f[len('DamageInfo '):])
    elif i==161:
        for blk in re.split(r'EntityUpdate \{ network_id: ',f)[1:]:
            nid=blk.split(',')[0]
            if nid!=me: continue
            for part in re.findall(r'EntityStatsUpdate\( EntityStatsUpdate \{ entity_stat_updates: \[ (.*?) \] \}',blk):
                ups=re.findall(r'\( (\d+), \[ (.*?) \] \)',part)
                out=[]
                for s,body in ups:
                    for u in re.findall(r'op: EntityStatOp\( (\d+) \), predictable: (\w+), value: ([-\d.e]+)',body):
                        out.append('%s:op%s%s=%.4g'%(s,u[0],'p' if u[1]=='true' else '',float(u[2])))
                print('STATS',' '.join(out))
            for c in ('CombatTextUpdate','InvulnerableUpdate'):
                if c in blk: print('COMPONENT',c)
