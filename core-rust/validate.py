#!/usr/bin/env python3
"""validate.py — full validation of signatures.toml against pristine .bak and live patched files."""
import os
import re
import sys
import glob
import tomllib

sys.stdout.reconfigure(encoding='utf-8')

ASSETS = (r'C:\Users\1\AppData\Local\Programs\Devin\resources\app'
          r'\out\vs\workbench\devin-webapp-host\assets')
TOML_PATH = r'C:\Users\1\devin-toolkit\core-rust\signatures.toml'
PLUGINS_DIR = r'C:\Users\1\devin-toolkit\plugins'


def plugin_types():
    """Mirror of patch.py kt_replacement() plugin scan."""
    types = []
    if os.path.isdir(PLUGINS_DIR):
        for name in sorted(os.listdir(PLUGINS_DIR)):
            pj = os.path.join(PLUGINS_DIR, name, 'plugin.js')
            if os.path.isfile(pj):
                with open(pj, encoding='utf-8', errors='replace') as f:
                    code = f.read()
                m = re.search(r"""id\s*:\s*['"]([\w-]+)['"]""", code)
                if m:
                    pid = m.group(1)
                    types.append(pid if pid.startswith('dta_') else 'dta_' + pid)
    return ''.join(f',`{t}`' for t in types)


def render(template, groups):
    out = template
    for k, v in groups.items():
        out = out.replace('${' + k + '}', v if v is not None else '')
    out = out.replace('${plugin_types}', plugin_types())
    return out


def resolve_file(rule):
    """Emulate engine: glob + hint -> single file base name (without .bak)."""
    pat = os.path.join(ASSETS, rule['file_glob'])
    files = sorted(glob.glob(pat))
    # exclude .bak matches just in case glob catches them
    files = [f for f in files if not f.endswith('.bak')]
    hint = rule.get('file_hint')
    if hint:
        kept = []
        for f in files:
            with open(f, encoding='utf-8', errors='replace') as fh:
                if hint in fh.read():
                    kept.append(f)
        files = kept
    return [os.path.basename(f) for f in files]


def main():
    with open(TOML_PATH, 'rb') as f:
        cfg = tomllib.load(f)
    rules = cfg['rule']
    print(f'loaded {len(rules)} rules\n')

    all_ok = True
    for rule in rules:
        rid = rule['id']
        print(f'=== {rid} ===')
        ok = True

        # 1. compile pattern + marker
        try:
            rx = re.compile(rule['pattern'])
        except re.error as ex:
            print(f'  !! pattern compile error: {ex}')
            all_ok = False
            continue
        try:
            rmark = re.compile(rule['marker'])
        except re.error as ex:
            print(f'  !! marker compile error: {ex}')
            all_ok = False
            continue

        # 2. resolve file via glob+hint
        cands = resolve_file(rule)
        print(f'  file resolution: {len(cands)} candidate(s): {cands}')
        if len(cands) != 1:
            print('  !! file resolution NOT unique — FAIL')
            all_ok = False
            continue
        base = cands[0]
        bak = os.path.join(ASSETS, base + '.bak')
        live = os.path.join(ASSETS, base)
        if not os.path.exists(bak):
            print(f'  !! no .bak for {base} (cannot validate pristine)')
            all_ok = False
            continue
        with open(bak, encoding='utf-8', errors='replace') as f:
            bakdata = f.read()
        with open(live, encoding='utf-8', errors='replace') as f:
            livedata = f.read()

        # 3. count matches in pristine
        ms = list(rx.finditer(bakdata))
        print(f'  pristine matches: {len(ms)}')
        if len(ms) != 1:
            ok = False
            print('  !! NOT exactly 1 — FAIL')
        else:
            m = ms[0]
            groups = m.groupdict()
            print(f'  groups: {groups}')

            # 4. render template and check it exists in live file
            rendered = render(rule['replacement_template'], groups)
            in_live = rendered in livedata
            print(f'  rendered replacement present in live patched file: {in_live}')
            if not in_live:
                ok = False
                print('  !! template render mismatch vs live — inspect!')
                # show a fragment for debugging
                print(f'    render head: {rendered[:160]!r}')

        # 5. pattern against live patched file
        live_ms = list(rx.finditer(livedata))
        print(f'  live (patched) matches: {len(live_ms)}  (0 = self-destroying, >0 = marker must protect)')

        # 6. marker: must match live, must NOT match pristine
        mark_live = bool(rmark.search(livedata))
        mark_bak = bool(rmark.search(bakdata))
        print(f'  marker: in live={mark_live} (want True), in pristine={mark_bak} (want False)')
        if not mark_live or mark_bak:
            ok = False
            print('  !! marker logic broken — FAIL')

        print(f'  verdict: {"OK" if ok else "FAIL"}\n')
        all_ok = all_ok and ok

    print('=' * 60)
    print('ALL RULES OK' if all_ok else 'SOME RULES FAILED')


if __name__ == '__main__':
    main()
