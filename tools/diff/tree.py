"""The command list (`CommandTreeSync`, 238) and the suggestion answers
(`ArgValuesResponse`, 247) of two probe runs, side by side (spec 28).

  python3 tools/diff/tree.py tree   RUN_A RUN_B [--all] [--ids]
  python3 tools/diff/tree.py values RUN_A RUN_B

`tree` flattens the last command list of each run to one line per value and
diffs them. Type ids are random on the official server, so each id is shown
as the type names of the arguments that use it (`#name+name`); ids only
options use get the option's command path instead. `--ids` adds a check
that both servers share ids between the same arguments. Without `--all`,
the commands and sub-commands only one run has are listed apart, not
diffed line by line (Aerie advertises only what it runs).

`values` prints each suggestion answer (type, values, completeness) in
order, with the type id turned into the type name the same way."""
import sys, difflib, re
from cap import packets

# --- Rust `{:#?}` text to Python values -------------------------------
TOK = re.compile(r'\s*(?:(?P<s>"(?:[^"\\]|\\.)*")|(?P<n>-?\d+(?:\.\d+)?(?:e-?\d+)?)|(?P<i>[A-Za-z_][A-Za-z0-9_]*)|(?P<p>[{}()\[\],:]))')


def tokens(text):
    pos = 0
    while True:
        m = TOK.match(text, pos)
        if not m:
            if text[pos:].strip():
                raise ValueError('cannot read at ' + text[pos:pos + 40])
            return
        pos = m.end()
        yield m.lastgroup, m.group(m.lastgroup)


def unescape(s):
    s = s[1:-1]
    s = re.sub(r'\\u\{([0-9a-fA-F]+)\}', lambda m: chr(int(m.group(1), 16)), s)
    return s.replace('\\"', '"').replace("\\'", "'").replace('\\n', '\n').replace('\\t', '\t').replace('\\\\', '\\')


def parse(text):
    toks = list(tokens(text))
    i = 0

    def val():
        nonlocal i
        k, t = toks[i]
        i += 1
        if k == 's':
            return unescape(t)
        if k == 'n':
            return float(t) if '.' in t or 'e' in t else int(t)
        if k == 'p' and t == '[':
            out = []
            while toks[i] != ('p', ']'):
                out.append(val())
                if toks[i] == ('p', ','):
                    i += 1
            i += 1
            return out
        if k == 'i':
            if t in ('true', 'false'):
                return t == 'true'
            if t == 'None':
                return None
            if i < len(toks) and toks[i] == ('p', '('):
                i += 1
                v = val()
                if toks[i] == ('p', ','):
                    i += 1
                i += 1
                return v
            if i < len(toks) and toks[i] == ('p', '{'):
                i += 1
                d = {}
                while toks[i] != ('p', '}'):
                    name = toks[i][1]
                    i += 2
                    d[name] = val()
                    if toks[i] == ('p', ','):
                        i += 1
                i += 1
                return d
            return t
        raise ValueError('unexpected ' + t)

    return val()


def snake(name):
    return re.sub(r'(?<!^)([A-Z])', r'_\1', name).lower()


# --- The command list ---------------------------------------------------
def last_tree(run):
    t = None
    for _, _, _, text in packets(run, [238]):
        t = parse(text)
    if t is None:
        raise SystemExit(run + ': no command list (238)')
    return t['commands'] or []


def type_names(cmds):
    """id -> label: the type name most of the required arguments using it
    have, else the first (by name) option that uses it."""
    names, where = {}, {}

    def walk(e, path):
        for a in (e.get('required_args') or []) + [a for v in (e.get('variants') or []) for a in (v.get('required_args') or [])]:
            c = names.setdefault(a['arg_type_id'], {})
            c[a.get('arg_type_name') or '?'] = c.get(a.get('arg_type_name') or '?', 0) + 1
        for o in (e.get('optional_args') or []):
            if o.get('arg_type_id'):
                w = where.setdefault(o['arg_type_id'], [])
                w.append(path + ' ' + o['name'])
        for k, f in enumerate([e] + (e.get('variants') or [])):
            for o in (f.get('suggestion_overrides') or []):
                where.setdefault(o['arg_type_id'], []).append(f'{path} override{k}')
        for s in (e.get('subcommands') or []):
            walk(s, path + ' ' + s['name'])

    for c in cmds:
        walk(c, '/' + c['name'])
    out = {}
    for i in set(names) | set(where):
        if i in names:
            out[i] = '#' + sorted(names[i].items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
        else:
            out[i] = '#opt:' + min(where[i])
    return out


def sharing(cmds):
    """The sets of type names that share one id (two or more)."""
    names = {}

    def walk(e):
        for a in (e.get('required_args') or []) + [a for v in (e.get('variants') or []) for a in (v.get('required_args') or [])]:
            names.setdefault(a['arg_type_id'], set()).add(a.get('arg_type_name'))
        for s in (e.get('subcommands') or []):
            walk(s)

    for c in cmds:
        walk(c)
    return sorted(tuple(sorted(v)) for v in names.values() if len(v) > 1)


def flatten(cmds, label, keep=None):
    """One line per value, the path first. `keep`: the set of command paths
    to list (None for all)."""
    lines = []

    def tid(x):
        return label.get(x, '#?') if x else x

    def args(prefix, lst):
        for k, a in enumerate(lst or []):
            lines.append(f'{prefix}.arg[{k}] {a["name"]!r} type={tid(a["arg_type_id"])} name={a.get("arg_type_name")!r} count={a.get("value_count")} desc={a.get("description")!r}')

    def over(prefix, lst):
        if lst is None:
            return
        for o in lst:
            lines.append(f'{prefix}.override start={o["arg_start"]} count={o["arg_count"]} type={tid(o["arg_type_id"])}')

    def walk(e, path):
        if keep is not None and path not in keep:
            return
        lines.append(f'{path} aliases={e.get("aliases")} desc={e.get("description")!r}')
        lines.append(f'{path} usage={e.get("usage_text")!r}')
        args(path, e.get('required_args'))
        over(path, e.get('suggestion_overrides'))
        for k, v in enumerate(e.get('variants') or []):
            p = f'{path} variant[{k}]'
            lines.append(f'{p} pattern={v.get("pattern")!r} usage={v.get("usage_text")!r} desc={v.get("description")!r}')
            args(p, v.get('required_args'))
            over(p, v.get('suggestion_overrides'))
        for o in e.get('optional_args') or []:
            lines.append(f'{path} {o["name"]} hint={o.get("hint")!r} type={tid(o.get("arg_type_id"))} desc={o.get("description")!r}')
        subs = e.get('subcommands') or []
        hints = e.get('subcommand_hints') or []
        shown = [s['name'] for s in subs if keep is None or f'{path} {s["name"]}' in keep]
        lines.append(f'{path} subs={shown}')
        for s, h in zip(subs, hints):
            if keep is None or f'{path} {s["name"]}' in keep:
                lines.append(f'{path} hint[{s["name"]}]={h!r}')
        for s in subs:
            walk(s, f'{path} {s["name"]}')

    for c in cmds:
        walk(c, '/' + c['name'])
    return lines


def paths(cmds):
    out = []

    def walk(e, path):
        out.append(path)
        for s in e.get('subcommands') or []:
            walk(s, f'{path} {s["name"]}')

    for c in cmds:
        walk(c, '/' + c['name'])
    return out


def prune(cmds, keep):
    """The commands and sub-commands whose path is in `keep`."""
    def walk(e, path):
        e = dict(e)
        pairs = [(walk(x, f'{path} {x["name"]}'), h) for x, h in zip(e.get('subcommands') or [], e.get('subcommand_hints') or [])
                 if f'{path} {x["name"]}' in keep]
        e['subcommands'] = [x for x, _ in pairs]
        e['subcommand_hints'] = [h for _, h in pairs]
        return e
    return [walk(c, '/' + c['name']) for c in cmds if '/' + c['name'] in keep]


def cmd_tree(a, b, all_, ids):
    ta, tb = last_tree(a), last_tree(b)
    pa, pb = paths(ta), paths(tb)
    if not all_:
        # Types are named from the commands both runs list only.
        both = set(pa) & set(pb)
        ta, tb = prune(ta, both), prune(tb, both)
    la, lb = type_names(ta), type_names(tb)
    print(f'{a}: {len(ta)} commands, {len(pa)} with sub-commands; {b}: {len(tb)}, {len(pb)}')
    print('top-level order', a, [c['name'] for c in ta])
    print('top-level order', b, [c['name'] for c in tb])
    keep = None if all_ else set(pa) & set(pb)
    if not all_:
        only_a = [p for p in pa if p not in set(pb)]
        only_b = [p for p in pb if p not in set(pa)]
        # A child of a path only one side has is not worth a line.
        top = lambda ps: [p for p in ps if not any(p.startswith(q + ' ') for q in ps)]
        print(f'only in {a}: {len(only_a)} ({len(top(only_a))} roots)')
        for p in top(only_a):
            print('   ', p)
        print(f'only in {b}: {len(only_b)}')
        for p in only_b:
            print('   ', p)
    # Compare each command on its own, so the order of the top level does
    # not hide the rest.
    fa = flatten(sorted(ta, key=lambda c: c['name']), la, keep)
    fb = flatten(sorted(tb, key=lambda c: c['name']), lb, keep)
    d = list(difflib.unified_diff(fa, fb, a, b, lineterm='', n=1))
    print('\n'.join(d) if d else f'same ({len(fa)} lines)')
    if ids:
        print('type names sharing one id:')
        print('  ', a, sharing(ta))
        print('  ', b, sharing(tb))


def values(run):
    label = type_names(last_tree(run))
    out = []
    for _, _, _, text in packets(run, [247]):
        v = parse(text)
        vals = v.get('values') or []
        cont = v.get('continuations') or []
        out.append(f'{label.get(v.get("arg_type_id"), "#?")} complete={v.get("is_complete")} n={len(vals)} {vals[:40]}{" ..." if len(vals) > 40 else ""} cont={sum(1 for c in cont if c)}')
    return out


def cmd_values(a, b):
    va, vb = values(a), values(b)
    for x in va:
        print('A', x)
    for x in vb:
        print('B', x)
    d = list(difflib.unified_diff(va, vb, a, b, lineterm='', n=0))
    print('\n'.join(d) if d else 'same')


if __name__ == '__main__':
    av = sys.argv[1:]
    if not av or av[0] not in ('tree', 'values'):
        raise SystemExit(__doc__)
    if av[0] == 'tree':
        cmd_tree(av[1], av[2], '--all' in av, '--ids' in av)
    else:
        cmd_values(av[1], av[2])
