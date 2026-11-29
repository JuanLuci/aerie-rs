"""Lists what a probe capture holds of the world clock, in order: the time
settings and tick dilation packets, the game time packets and the chat
replies (the `/time` commands). Game times are shown as a day number
relative to the first time packet and the time of day, so two servers whose
clocks started elsewhere compare; a run of periodic packets (about 30
game seconds apart, one per second of real time) is folded into
`TICKS n (mean game seconds between them)`.

    aerie-server probe --upstream <server> --capture C --name Prober --script tools/diff/time.txt
    python3 tools/diff/time.py C            # compare the output of both servers

`--raw` prints every time packet.
"""
import re,sys,pathlib
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
import cap
YEAR1=-62135596800
base=None
def when(sec,nanos):
    global base
    day=(sec-YEAR1)//86400
    if base is None: base=day
    s=(sec-YEAR1)%86400
    return 'day%+d %02d:%02d:%02d.%09d'%(day-base,s//3600,s%3600//60,s%60,nanos)
def norm_time(text):
    # 0001-01-06T11:36:58.149372468Z -> day offset and time of day
    global base
    m=re.match(r'0001-(\d\d)-(\d\d)T(.*)Z$',text)
    if not m: return text
    mo,d=int(m.group(1)),int(m.group(2))
    days=[0,31,59,90,120,151,181,212,243,273,304,334][mo-1]+d-1
    if base is None: base=days
    return 'day%+d %s'%(days-base,m.group(3))
raw='--raw' in sys.argv
events=[]
for k,i,name,t in cap.packets(sys.argv[1],(30,145,146,210)):
    if i==145:
        v=re.findall(r'(\w+): (-?\w+),',re.sub(r'\s+',' ',t)); events.append(('SETTINGS',' '.join(f'{a}={b}' for a,b in v)))
    elif i==30:
        events.append(('DILATION',re.search(r'time_dilation: ([-\d.e]+)',t).group(1)))
    elif i==146:
        s=int(re.search(r'seconds: (-?\d+)',t).group(1)); n=int(re.search(r'nanos: (\d+)',t).group(1))
        events.append(('TIME',(s,n)))
    else:
        m=re.search(r'message_id: Some\(\s*"([^"]+)"',t)
        if m and ('time' in m.group(1) or 'world.settings' in m.group(1)):
            ps=dict(re.findall(r'\(\s*"(\w+)",\s*\w+\(\s*\w+ \{\s*value: (?:Some\(\s*)?"?([^",\n]*)',t))
            if 'time' in ps: ps['time']=norm_time(ps['time'])
            if '--calendar' not in sys.argv:
                for a in ('dayOfWeek','weekOfMonth','weekOfYear','dayOfYear','moonPhase'): ps.pop(a,None)
            events.append(('MSG',m.group(1)+' '+' '.join(f'{a}={b}' for a,b in sorted(ps.items()))))
        elif not m:
            r=re.search(r'raw_text: Some\(\s*"([^"]*)"',t)
            if r and 'FAIL' in r.group(1): events.append(('MSG',r.group(1).strip()))
# A time packet is "explained" when a command's reply or a settings packet
# is next to it; the others are the periodic ones.
first_msg=next((j for j,e in enumerate(events) if e[0]=='MSG'),len(events))
def explained(j):
    if j<first_msg: return False   # the join's own packets
    for d in (-1,1):
        if 0<=j+d<len(events) and events[j+d][0]!='TIME': return True
    return False
run=[]; prev=None
def flush():
    global run
    if run:
        print('TICKS',len(run),'(mean %.1f game s)'%(sum(run)/len(run)))
        run=[]
for j,(kind,v) in enumerate(events):
    if kind=='TIME':
        now=v[0]+v[1]/1e9
        if explained(j) or raw:
            flush(); print('TIME',when(*v))
        elif prev is not None:
            run.append(now-prev)
        prev=now
    else:
        flush(); print(kind,v)
flush()
