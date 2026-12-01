#!/usr/bin/env python3
"""crosscheck.py — verify marker isolation: applying all patches of a file EXCEPT one
must NOT trigger that one's marker. Also verify full-apply idempotency."""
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


def resolve_base(rule):
    files = [f for f in sorted(glob.glob(os.path.join(ASSETS, rule['file_glob']))) if not f.endswith('.bak')]
    hint = rule.get('file_hint')
    if hint:
        files = [f for f in files if hint in open(f, encoding='utf-8', errors='replace').read()]
    return os.path.basename(files[0]) if len(files) == 1 else None


def apply_rule(data, rule):
    rx = re.compile(rule['pattern'])
    ms = list(rx.finditer(data))
    if len(ms) != 1:
        return data, False
    m = ms[0]
    rendered = render(rule['replacement_template'], m.groupdict())
    return data[:m.start()] + rendered + data[m.end():], True


def main():
    with open(TOML_PATH, 'rb') as f:
        cfg = tomllib.load(f)
    rules = cfg['rule']

    # group rules by resolved file
    by_file = {}
    for rule in rules:
        base = resolve_base(rule)
        by_file.setdefault(base, []).append(rule)

    all_ok = True
    for base, frules in sorted(by_file.items()):
        bak = os.path.join(ASSETS, base + '.bak')
        with open(bak, encoding='utf-8', errors='replace') as f:
            pristine = f.read()
        print(f'=== {base}: {len(frules)} rules ===')

        # 1. full apply: every rule must apply exactly once; second pass must apply none
        data = pristine
        for rule in frules:
            data, applied = apply_rule(data, rule)
            if not applied:
                print(f'  !! {rule["id"]} did not apply on first pass')
                all_ok = False
        # second pass: no pattern may match
        for rule in frules:
            rx = re.compile(rule['pattern'])
            if rx.search(data):
                print(f'  !! {rule["id"]} pattern still matches after full apply — double-apply risk')
                all_ok = False
        # all markers present
        for rule in frules:
            if not re.search(rule['marker'], data):
                print(f'  !! {rule["id"]} marker missing after full apply')
                all_ok = False
        print('  full-apply pass: patterns consumed, markers present — checked')

        # 2. marker isolation: apply all EXCEPT one, its marker must NOT appear
        for skip in frules:
            data2 = pristine
            for rule in frules:
                if rule is skip:
                    continue
                data2, applied = apply_rule(data2, rule)
                if not applied:
                    print(f'  !! {rule["id"]} did not apply when isolating {skip["id"]}')
                    all_ok = False
            if re.search(skip['marker'], data2):
                print(f'  !! MARKER COLLISION: {skip["id"]} marker fires from other patches in same file!')
                all_ok = False
            else:
                print(f'  isolation ok: {skip["id"]} marker absent without its own patch')

    print('=' * 60)
    print('CROSSCHECK ALL OK' if all_ok else 'CROSSCHECK FAILURES — see above')


if __name__ == '__main__':
    main()
