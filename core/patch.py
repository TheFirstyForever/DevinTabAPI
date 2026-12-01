#!/usr/bin/env python3
"""core/patch.py — DevinTabAPI universal tab-platform patcher for Devin Desktop.

Injects window.DevinTabAPI runtime + plugin files into the client bundle.
Knows NOTHING about specific tabs — all injections work on the `dta_` type prefix.

Usage:
  py core/patch.py --apply     apply patches (idempotent, .bak backups)
  py core/patch.py --restore   restore originals from .bak
  py core/patch.py --status    show patch state + injected plugins
"""
import json
import os
import sys
import shutil

sys.stdout.reconfigure(encoding='utf-8')

ASSETS = (r'C:\Users\1\AppData\Local\Programs\Devin\resources\app'
          r'\out\vs\workbench\devin-webapp-host\assets')
CORE = os.path.dirname(os.path.abspath(__file__))
PROJECT = os.path.dirname(CORE)
RUNTIME_FILE = os.path.join(CORE, 'runtime-inject.js')
PLUGINS_DIR = os.path.join(PROJECT, 'plugins')

WTP = 'chunk-WorkspaceTabPanel-CRA66djp.js'
APPINIT_MENU = 'chunk-app-initial-B5_wt4rw.js'
APPINIT_REG = 'chunk-app-initial-CDrYMU1w.js'
APPINIT_PERSIST = 'chunk-app-initial-Dwto7_XB.js'
EMBEDDED = 'chunk-EmbeddedSession-kA4_l85J.js'
APPINIT_ACP = 'chunk-app-initial-QZ_RPPdq.js'

# ===========================================================================
# ANCHORS — exact strings from pristine client code (recon-validated).
# If Devin updates and re-minifies, some of these break: patcher skips with
# a warning, nothing gets corrupted. Re-probe and update here.
# ===========================================================================

# --- 1. Key serializers: inject prefix rule before the switch --------------
# In both files the serializer is `function NAME(e){switch(e.type){case`worklog`...
# We inject `if(e.type.startsWith(`dta_`))return e.type;` right after `{`.
SER1 = dict(
    file=APPINIT_MENU,
    anchor='function St(e){switch(e.type){case`worklog`',
    replacement='function St(e){if(e.type.startsWith(`dta_`))return e.type;switch(e.type){case`worklog`',
    marker='startsWith(`dta_`))return e.type',
    label='B5: St() prefix rule',
)
SER2 = dict(
    file=APPINIT_REG,
    anchor='function Z(e){switch(e.type){case`worklog`',
    replacement='function Z(e){if(e.type.startsWith(`dta_`))return e.type;switch(e.type){case`worklog`',
    marker='startsWith(`dta_`))',
    label='CDrY: Z() prefix rule',
)

# --- 2b. Ephemeral classifier Cu/hf: dta_ tabs are local-only, never synced ---
# Verified pristine anchor in CDrYMU1w@68818. One prefix patch covers both the
# sync exclusion and the merge-time preservation (both go through Cu).
HF_EPHEMERAL = dict(
    file=APPINIT_REG,
    anchor='function Cu(e){return e.type===`new_tab`',
    replacement='function Cu(e){if(e.type.startsWith(`dta_`))return!0;return e.type===`new_tab`',
    marker='dta_`))return!0;return e.type',
    label='CDrY: Cu() ephemeral for dta_',
)

# --- 2. ER render dispatcher: prefix-dispatch before the switch ------------
# Exact pristine text verified: helper `a` defined then switch starts.
ER_DEFAULT = dict(
    file=WTP,
    anchor='let a=(e,t)=>(0,OR.jsx)(Lm,{tabType:e,children:t});switch(e.type){case`worklog`',
    replacement=('let a=(e,t)=>(0,OR.jsx)(Lm,{tabType:e,children:t});'
                 'if(e.type.startsWith(`dta_`))return a(e.type,(0,OR.jsx)(window.__DTA_HOST,{tabType:e.type,devinId:t}));'
                 'switch(e.type){case`worklog`'),
    marker='__DTA_HOST',
    label='WTP: ER prefix-dispatch → DTA host',
)


# --- 2c. Ru() preview-category isolation: dta_ types must not evict each other ---
# ROOT CAUSE of mutual tab eviction, verified in CDrYMU1w @~71515: the insert
# path replaces an existing ephemeral tab when categories match, and all dta_
# tabs fell into the shared `editor` category. Per-type categories end it.
RU_CATEGORY = dict(
    file=APPINIT_REG,
    anchor='e.type===`new_tab`?`new_tab`:`editor`',
    replacement='e.type===`new_tab`?`new_tab`:e.type.startsWith(`dta_`)?`dta:`+e.type:`editor`',
    marker='startsWith(`dta_`)?`dta:`',
    label='CDrY: Ru() per-type category for dta_',
)

# --- 3. Menu catalog: static plugin types inside Kt + expose array ---------
# CRITICAL: the menu filter is useMemo-cached — runtime push into Kt is invisible
# to it. Plugin types must be inside the array literal from the start.
# Types come from plugins/*/plugin.js (`id:` field), prefixed with dta_.
def plugin_types():
    import re as _re
    types = []
    for name, code in collect_plugins():
        m = _re.search(r"""id\s*:\s*['"]([\w-]+)['"]""", code)
        if m:
            pid = m.group(1)
            types.append(pid if pid.startswith('dta_') else 'dta_' + pid)
    return types


def kt_replacement():
    extra = ''.join(f',`{t}`' for t in plugin_types())
    return ('`campaign`,`migration_plan`,`artifacts`' + extra + '],'
            'window.__dtaKt=Kt,'
            'window.DevinTabAPI&&window.DevinTabAPI.__flushKt&&window.DevinTabAPI.__flushKt()')


KT_EXPOSE = dict(
    file=APPINIT_MENU,
    anchor='`campaign`,`migration_plan`,`artifacts`]',
    replacement=None,  # dynamic — built by kt_replacement() from plugins on disk
    marker='window.__dtaKt=Kt',
    label='B5: Kt static plugin types + expose',
)

# --- 4. EmbeddedSession predefined-check: allow dta_ prefix ----------------
# Exact pristine text verified: function ML(e){return LL.has(e)}
LL_CHECK = dict(
    file=EMBEDDED,
    anchor='function ML(e){return LL.has(e)}',
    replacement='function ML(e){return LL.has(e)||typeof e===`string`&&e.startsWith(`dta_`)}',
    marker='e.startsWith(`dta_`)}',
    label='ES: ML check allows dta_ prefix',
)

# --- 5. yv registry fallback: title/icon from DevinTabAPI ------------------
# Exact pristine text verified inside mv().
YV_FALLBACK = dict(
    file=APPINIT_REG,
    anchor='if(!r)return{label:e,icon:null,contentClassName:vv}',
    replacement=('if(!r){let dd=window.DevinTabAPI&&window.DevinTabAPI.__getDef?window.DevinTabAPI.__getDef(e):null;'
                 'return{label:(dd&&dd.title)||e,icon:window.DevinTabAPI&&window.DevinTabAPI.getIcon?window.DevinTabAPI.getIcon(e):null,contentClassName:vv}}'),
    marker='DevinTabAPI.getIcon',
    label='CDrY: yv fallback reads DevinTabAPI',
)

# --- 6. Menu item label: dynamic title for dta_ types ----------------------
MENU_LABEL = dict(
    file=EMBEDDED,
    anchor=None,  # RECON pending — menu label rendering for predefined types
    replacement=None,
    marker='DevinTabAPI.getTitle',
    label='ES: menu label from DevinTabAPI',
)

# --- 7. Menu type-filter gate: let dta_ types pass -------------------------
# ROOT CAUSE of invisible menu item, verified in live client 2025-12-02:
#   ES.filter(e=>!y&&!yH.has(e)?!1:...)
# Unknown types are dropped by the FIRST ternary unless cloudRecord (y) is
# truthy. yH is a hardcoded Set of 15 built-in types. dta_ types can never be
# in it, so the menu silently filtered them out before any rendering logic.
# Chain after the fix: dta_ types fall through all type-specific ternaries to
# the final branch `e!==`android_emulator`||Se` which evaluates truthy.
MENU_FILTER = dict(
    file=EMBEDDED,
    anchor='ES.filter(e=>!y&&!yH.has(e)?!1:',
    replacement='ES.filter(e=>!y&&!yH.has(e)&&!e.startsWith(`dta_`)?!1:',
    marker='!e.startsWith(`dta_`)?!1:',
    label='ES: menu filter passes dta_ types',
)


# --- 8. Menu item render: dta_ types as CustomTab (not PredefinedTab) -------
# ROOT CAUSE of dead click, verified in chunk-add-tab-menu-DJb4zus7.js:
# PredefinedTab reads X[name] where X is a hardcoded map of only 8 built-in
# types. For dta_ types X[e] is undefined and `s.icon` access throws / renders
# broken. CustomTab takes tabKey/label/icon purely from props and is safe.
# The patched ML() makes dta_ types hit the PredefinedTab branch at line 7908
# of the ES chunk; this patch steers them into the CustomTab branch instead.
MENU_RENDER = dict(
    file=EMBEDDED,
    anchor='):ML(e)?(0,IL.jsx)(xk.PredefinedTab',
    replacement='):ML(e)&&!e.startsWith(`dta_`)?(0,IL.jsx)(xk.PredefinedTab',
    marker='ML(e)&&!e.startsWith(`dta_`)',
    label='ES: menu renders dta_ as CustomTab',
)


# --- 9. Persistence whitelist bv: dta_ tabs survive save/load round-trip ---
# ROOT CAUSE of tab death, verified in chunk-app-initial-Dwto7_XB.js:
# bv is a hardcoded Set of built-in tab types. The saver (_v) strips any tab
# whose type fails bv.has() when writing to localStorage, and the loader (mv)
# strips them again on read. dta_ tabs were filtered out at both ends.
# Two more bv checks validate activeTabId / closedTabIds — patched as well.
BV_LOAD = dict(
    file=APPINIT_PERSIST,
    anchor='||!bv.has(e.type))return!1',
    replacement='||!(bv.has(e.type)||e.type.startsWith(`dta_`)))return!1',
    marker='!(bv.has(e.type)||e.type.startsWith(`dta_`))',
    label='Dwto: mv load filter passes dta_',
)
BV_SAVE = dict(
    file=APPINIT_PERSIST,
    anchor='return bv.has(e.type)})',
    replacement='return bv.has(e.type)||e.type.startsWith(`dta_`)})',
    marker='return bv.has(e.type)||e.type.startsWith',
    label='Dwto: _v save filter passes dta_',
)
BV_ACTIVE = dict(
    file=APPINIT_PERSIST,
    anchor='bv.has(n)||sr(n)',
    replacement='bv.has(n)||n.startsWith(`dta_`)||sr(n)',
    marker='n.startsWith(`dta_`)||sr(n)',
    label='Dwto: activeTabId passes dta_',
)
BV_CLOSED = dict(
    file=APPINIT_PERSIST,
    anchor='(bv.has(e)||e.startsWith',
    replacement='(bv.has(e)||e.startsWith(`dta_`)||e.startsWith',
    marker='bv.has(e)||e.startsWith(`dta_`)',
    label='Dwto: closedTabIds passes dta_',
)


# --- 10. Visibility filter uH: never veto dta_ tab types --------------------
# ROOT CAUSE of invisible tab, verified in ES chunk @248587:
# uH returns true (= drop tab from visible list) whenever the type is not in
# the hardcoded yH whitelist Set. It is consulted in the Re filter as
# `!u && uH(e,{hostEditor:w})` — active in non-cloud (ACP/local) sessions.
# dta_ tabs can never be in yH, so they were filtered out before the strip
# ever saw them — explains zero strip presence despite live state + storage.
UH_VISIBLE = dict(
    file=EMBEDDED,
    anchor='function uH(e,{hostEditor:t}){return t&&_f(e)?!1:!yH.has(e.type)}',
    replacement='function uH(e,{hostEditor:t}){if(e.type.startsWith(`dta_`))return!1;return t&&_f(e)?!1:!yH.has(e.type)}',
    marker='uH(e,{hostEditor:t}){if(e.type.startsWith',
    label='ES: uH visibility passes dta_',
)


# --- 16. ACP live-stream tap in the JSON-RPC transport class ------------------
# STREAMING EPIC: class Np in the ACP chunk funnels EVERY incoming JSON-RPC
# notification (incl. every live session/update) through the method
# handleIncomingNotification(method, params, metadata). Method names are not
# minified; the pristine reference build uses param names (e,t,n) — verified
# count==1 in chunk-app-initial-QZ_RPPdq.js. The tap forwards method+params to
# window.__dtaAcpTap (installed by the injected runtime) BEFORE any client
# processing, fire-and-forget and short-circuit-safe. Patching the class body
# covers all ACP connections of all sessions at once.
ACP_TAP = dict(
    file=APPINIT_ACP,
    anchor='handleIncomingNotification(e,t,n){try{',
    replacement='handleIncomingNotification(e,t,n){try{window.__dtaAcpTap&&window.__dtaAcpTap(e,t);',
    marker='__dtaAcpTap',
    label='QZ: ACP live tap in handleIncomingNotification',
)


def defined_patches():
    """Only patches whose anchors are filled in. KT replacement is dynamic."""
    KT_EXPOSE['replacement'] = kt_replacement()
    out = []
    for p in (SER1, SER2, HF_EPHEMERAL, RU_CATEGORY, ER_DEFAULT, KT_EXPOSE, LL_CHECK, YV_FALLBACK, MENU_LABEL, MENU_FILTER, MENU_RENDER,
              BV_LOAD, BV_SAVE, BV_ACTIVE, BV_CLOSED, UH_VISIBLE, ACP_TAP):
        if p['anchor'] and p['replacement']:
            out.append(p)
    return out


def load(path):
    with open(path, encoding='utf-8', errors='replace') as f:
        return f.read()


def save(path, data):
    with open(path, 'w', encoding='utf-8') as f:
        f.write(data)


def backup_once(path):
    bak = path + '.bak'
    if not os.path.exists(bak):
        shutil.copy2(path, bak)
        return True
    return False


def collect_plugins():
    """Scan plugins/*/ → [(name, code)]. Entry file: devin-tab.json `entry`
    field when a manifest exists, else the legacy plugin.js."""
    out = []
    if not os.path.isdir(PLUGINS_DIR):
        return out
    for name in sorted(os.listdir(PLUGINS_DIR)):
        pdir = os.path.join(PLUGINS_DIR, name)
        entry = 'plugin.js'
        manifest = os.path.join(pdir, 'devin-tab.json')
        if os.path.isfile(manifest):
            try:
                entry = json.loads(load(manifest)).get('entry') or entry
            except Exception:
                pass
        pj = os.path.join(pdir, entry)
        if os.path.isfile(pj):
            out.append((name, load(pj).strip()))
    return out


def plugin_bundle():
    """Runtime + all plugins wrapped with markers, ready for injection."""
    parts = []
    runtime = load(RUNTIME_FILE).strip() if os.path.exists(RUNTIME_FILE) else ''
    if not runtime:
        return None, 'runtime-inject.js not found'
    parts.append('\n;// ==== DTA-RUNTIME-BEGIN ====\n' + runtime + '\n;// ==== DTA-RUNTIME-END ====\n')
    for name, code in collect_plugins():
        parts.append(f'\n;// ==== DTA-PLUGIN-BEGIN {name} ====\n{code}\n;// ==== DTA-PLUGIN-END {name} ====\n')
    return ''.join(parts), None


def strip_injected(data):
    """Remove everything between DTA markers (runtime + plugins)."""
    while True:
        b = data.find(';// ==== DTA-RUNTIME-BEGIN ====')
        if b == -1:
            break
        e = data.find(';// ==== DTA-RUNTIME-END ====')
        if e == -1:
            break
        e += len(';// ==== DTA-RUNTIME-END ====')
        data = data[:b] + data[e:]
    while True:
        bi = data.find(';// ==== DTA-PLUGIN-BEGIN ')
        if bi == -1:
            break
        name_end = data.find(' ====', bi + len(';// ==== DTA-PLUGIN-BEGIN '))
        if name_end == -1:
            break
        name = data[bi + len(';// ==== DTA-PLUGIN-BEGIN '):name_end]
        end_marker = f';// ==== DTA-PLUGIN-END {name} ===='
        ei = data.find(end_marker, name_end)
        if ei == -1:
            break
        ei += len(end_marker)
        data = data[:bi] + data[ei:]
    return data


def apply_string_patches(check_only=False):
    """Apply anchor-based string patches. Returns stats dict."""
    stats = {'patched': [], 'already': [], 'anchor_missing': [], 'file_missing': [], 'skipped': []}
    for p in defined_patches():
        path = os.path.join(ASSETS, p['file'])
        if not os.path.exists(path):
            stats['file_missing'].append(p['label'])
            continue
        data = load(path)
        if p['marker'] in data:
            stats['already'].append(p['label'])
            continue
        if p['anchor'] not in data:
            stats['anchor_missing'].append(p['label'])
            continue
        if data.count(p['anchor']) > 1:
            stats['anchor_missing'].append(p['label'] + ' (anchor NOT unique!)')
            continue
        if not check_only:
            backup_once(path)
            data = data.replace(p['anchor'], p['replacement'], 1)
            save(path, data)
        stats['patched'].append(p['label'])
    return stats


def inject_bundle(check_only=False):
    """Inject runtime+plugins bundle before export{ in WorkspaceTabPanel chunk."""
    path = os.path.join(ASSETS, WTP)
    label = 'WTP: runtime+plugins bundle'
    if not os.path.exists(path):
        return 'file_missing', label
    bundle, err = plugin_bundle()
    if err:
        return 'anchor_missing', label + f' ({err})'
    data = load(path)
    if not check_only:
        backup_once(path)
        data = strip_injected(data)  # refresh: drop previous injection
        idx = data.rfind('export{')
        if idx == -1:
            return 'anchor_missing', label + ' (no export{ found)'
        data = data[:idx] + bundle + '\n' + data[idx:]
        save(path, data)
        return 'patched', label
    # dry run
    return ('already' if 'DTA-RUNTIME-BEGIN' in data else 'patched'), label


def restore():
    print('== RESTORE from .bak ==')
    files = sorted({p['file'] for p in (SER1, SER2, HF_EPHEMERAL, RU_CATEGORY, ER_DEFAULT, KT_EXPOSE, LL_CHECK, YV_FALLBACK, MENU_LABEL, MENU_FILTER, MENU_RENDER, BV_LOAD, BV_SAVE, BV_ACTIVE, BV_CLOSED, UH_VISIBLE, ACP_TAP)})
    restored, missing = [], []
    for f in files:
        path = os.path.join(ASSETS, f)
        bak = path + '.bak'
        if os.path.exists(bak):
            shutil.copy2(bak, path)
            restored.append(f)
        else:
            missing.append(f)
    for f in restored:
        print(f'  restored: {f}')
    for f in missing:
        print(f'  no .bak (untouched?): {f}')
    print('Done. Fully restart Devin Desktop.')


def status():
    print('== DevinTabAPI patch status ==')
    for p in (SER1, SER2, HF_EPHEMERAL, RU_CATEGORY, ER_DEFAULT, KT_EXPOSE, LL_CHECK, YV_FALLBACK, MENU_LABEL, MENU_FILTER, MENU_RENDER, ACP_TAP):
        path = os.path.join(ASSETS, p['file'])
        if not os.path.exists(path):
            state = 'FILE MISSING'
        elif not p['anchor']:
            state = 'not configured (anchor pending)'
        else:
            data = load(path)
            state = 'PATCHED' if p['marker'] in data else 'pristine'
        print(f'  {p["label"]}: {state}')
    path = os.path.join(ASSETS, WTP)
    if os.path.exists(path):
        data = load(path)
        print(f'  runtime bundle: {"injected" if "DTA-RUNTIME-BEGIN" in data else "not injected"}')
        for name, _ in collect_plugins():
            print(f'  plugin available on disk: {name}')


def apply():
    print('== DevinTabAPI patcher ==')
    if not os.path.isdir(ASSETS):
        print(f'ERROR: assets dir not found:\n  {ASSETS}')
        sys.exit(1)
    patches = defined_patches()
    pending = [p['label'] for p in (SER1, SER2, HF_EPHEMERAL, RU_CATEGORY, ER_DEFAULT, KT_EXPOSE, LL_CHECK, YV_FALLBACK, MENU_LABEL, MENU_FILTER, MENU_RENDER) if not p['anchor']]
    if pending:
        print('NOTE: anchors still pending for:')
        for x in pending:
            print(f'  - {x}')
    stats = apply_string_patches()
    res, lbl = inject_bundle()
    stats.setdefault(res, []).append(lbl)
    print()
    for label in stats.get('patched', []):
        print('PATCHED: ' + label)
    for label in stats.get('already', []):
        print('already (skip): ' + label)
    for label in stats.get('anchor_missing', []):
        print('!! ANCHOR NOT FOUND: ' + label)
    for label in stats.get('file_missing', []):
        print('!! FILE NOT FOUND: ' + label)
    if stats.get('anchor_missing') or stats.get('file_missing'):
        print('\nSome anchors missing — Devin likely updated and re-minified.')
        print('Applied parts are fine; missing ones need re-recon (see PLAN.md).')
    print('\nDone. Fully restart Devin Desktop to test.')


def main():
    if '--restore' in sys.argv:
        restore()
    elif '--status' in sys.argv:
        status()
    else:
        apply()


if __name__ == '__main__':
    main()
