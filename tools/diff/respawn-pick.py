"""Lists what a probe capture holds of the respawn point pages and the
respawn markers (spec 39), in order, one line each: chat replies (key and
values), every custom page packet (initial, clear, lifetime, commands and
bindings; the page key left out: each server names its pages its own way),
pages closed, the world map being cleared, and the markers each map update
adds (sorted by id, with what they show) and removes (sorted). Run
tools/diff/respawn-pick.txt on both servers and diff the two outputs.

    python3 tools/diff/respawn-pick.py C
"""
import re,sys,pathlib
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
import cap
d=sys.argv[1]
started=False
def flat(t):
    return re.sub(r',(?= [)}\]])','',re.sub(r'\s+',' ',t))
for k,i,name,t in cap.packets(d,(210,216,218,241,242)):
    f=flat(t)
    if i==210:
        m=re.search(r'message_id: Some\( "([^"]+)"',f)
        key=m and m.group(1)
        if key=='server.general.playerJoinedWorld':
            started=True; continue
        if started:
            v=re.findall(r'value: Some\( "([^"]*)"',f)+re.findall(r'value: ([-\d.e]+)',f)
            sub=re.findall(r'message_id: Some\( "([^"]+)"',f)[1:]
            print('MSG',key,v,sub)
    elif i==216:
        print('SETPAGE',f)
    elif i==218:
        print('PAGE',re.sub(r'key: Some\( "[^"]*" \), ','',f))
    elif i==242:
        print('CLEARMAP')
    elif i==241:
        added=[]
        for part in f.split('MapMarker { ')[1:]:
            m=re.match(r'id: "([^"]*)", (.*)',part)
            rest=re.sub(r' \} \] \).*$','',re.sub(r' \}, $','',m.group(2)))
            added.append((m.group(1),rest))
        removed=re.search(r'removed_markers: Some\( \[ (.*?) \] \)',f)
        removed=sorted(re.findall(r'"([^"]*)"',removed.group(1))) if removed else []
        for mid,rest in sorted(added):
            print('MARKER+',mid,rest)
        for mid in removed:
            print('MARKER-',mid)
