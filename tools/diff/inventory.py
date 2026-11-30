"""Prints every inventory packet (UpdatePlayerInventory) of a probe capture:
the sections it carries and, per section, the slots in packet order. Run it
on the captures of tools/diff/scripts/abilities.txt (or any inventory
script) from the official server and from Aerie and diff the outputs.

    python3 tools/diff/inventory.py CAPTURE
"""
import re,sys,os
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import cap
SECTIONS=['storage','armor','hotbar','utility','tools','backpack','ability_slots','rune_bag']
for n,(seq,pid,name,text) in enumerate(cap.packets(sys.argv[1],[170])):
    out=[]
    for sec in SECTIONS:
        i=text.find('    '+sec+': Some(')
        if i<0: continue
        nxt=[text.find('    '+o+': ',i+1) for o in SECTIONS if o!=sec]
        j=min([k for k in nxt if k>i]+[len(text)])
        items=re.findall(r'\(\s*(\d+),\s*ItemWithAllMetadata \{\s*item_id: "(\w+)",\s*quantity: (\d+)',text[i:j])
        out.append(sec+':'+','.join(f'{s}={it}x{q}' for s,it,q in items))
    print(n,' '.join(out))
