"""Lists what a probe capture holds of sleeping in a bed (spec 39) for the
probe's own entity, in order, one line each: chat replies (key and
values), its sleep states (the night's clock as times of day and its real
seconds), getting on a block (mount type, where and which way it faces)
and off it, its animations, 2D sounds, and jumps of the game time (a
periodic time packet less than a minute of game time from the last is
left out). Run tools/diff/sleep.txt on both servers (the same column) and
diff the two outputs.

    python3 tools/diff/sleep.py C
"""
import re,sys,pathlib
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
import cap
YEAR1=-62135596800
d=sys.argv[1]
me=None; started=False; last=None
def flat(t):
    return re.sub(r',(?= [)}\]])','',re.sub(r'\s+',' ',t))
def tod(sec):
    s=(sec-YEAR1)%86400
    return '%02d:%02d:%02d'%(s//3600,s%3600//60,s%60)
for k,i,name,t in cap.packets(d,(100,210,157,161,162,154,146)):
    if i==100:
        me=re.search(r'client_id: (-?\d+)',t).group(1); continue
    if i==210:
        m=re.search(r'message_id: Some\(\s*"([^"]+)"',t)
        key=m and m.group(1)
        if key=='server.general.playerJoinedWorld':
            started=True; continue
        if started:
            v=re.findall(r'value: Some\(\s*"([^"]*)"',t)+re.findall(r'value: ([-\d.e]+),',t)
            sub=re.findall(r'message_id: Some\(\s*"([^"]+)"',t)[1:]
            print('MSG',key,v,sub)
        continue
    if not started: continue
    f=flat(t)
    if i==157:
        g=re.search(r'gray_fade: (\w+)',f).group(1); u=re.search(r'sleep_ui: (\w+)',f).group(1)
        secs=re.findall(r'seconds: (-?\d+)',f)
        clock='-'
        if secs:
            p=re.search(r'progress: ([-\d.e]+)',f).group(1); dur=re.search(r'duration_seconds: ([-\d.e]+)',f).group(1)
            clock='%s->%s progress %.2f over %s s'%(tod(int(secs[0])),tod(int(secs[1])),float(p),dur)
        mp=re.search(r'SleepMultiplayer \{ (.*?) \}',f)
        print('SLEEP gray=%s ui=%s clock=%s multi=%s'%(g,u,clock,mp.group(1) if mp else '-'))
    elif i==161:
        for u in re.findall(r'EntityUpdate \{ network_id: (-?\d+), (removed: .*?)(?= EntityUpdate \{|$)',f):
            if u[0]!=me: continue
            if 'ComponentUpdateType( 22 )' in u[1]: print('UNMOUNTED')
            m=re.search(r'MountedUpdate\( MountedUpdate \{ (.*?) \} \)',u[1])
            if m: print('MOUNTED',m.group(1))
    elif i==162:
        e=re.search(r'entity_id: (-?\d+)',f)
        if e and e.group(1)==me:
            a=re.search(r'animation_id: (Some\( "([^"]*)" \)|None)',f)
            s=re.search(r'slot: AnimationSlot\( (\d+)',f).group(1)
            print('ANIM',a.group(2) if a and a.group(2) else None,'slot',s)
    elif i==154:
        print('SOUND2D',re.search(r'sound_event_index: (-?\d+)',f).group(1))
    elif i==146:
        s=re.search(r'seconds: (-?\d+)',f)
        if not s: continue
        s=int(s.group(1))
        if last is None or abs(s-last)>60: print('TIME',tod(s))
        last=s
