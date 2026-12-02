#!/usr/bin/env python3
"""Полный замер цепочки dta-вкладки: probe -> open menu -> click Subagents -> verify."""
import json, sys, time
sys.path.insert(0, r'C:\Users\1\devin-toolkit')
sys.stdout.reconfigure(encoding='utf-8')
from cdp import targets, pick_page, evaluate, mouse_click

ts = targets()
page = pick_page(ts)
ws = page['webSocketDebuggerUrl']

def ev(expr):
    return evaluate(ws, expr)

print('== 1. probe ==')
print(json.dumps(ev('''(() => ({
  api: typeof window.DevinTabAPI,
  host: typeof window.__DTA_HOST,
  kt: (window.__dtaKt||[]).filter(x=>String(x).startsWith("dta_")),
  types: window.DevinTabAPI && window.DevinTabAPI.__listTypes ? window.DevinTabAPI.__listTypes() : null
}))()'''), ensure_ascii=False))

print('== 2. ищем кнопку + (add tab) ==')
r = ev('''(() => {
  const btns = [...document.querySelectorAll('button')];
  const plus = btns.find(b => (b.getAttribute('aria-label')||'').toLowerCase().includes('add') || (b.title||'').toLowerCase().includes('add tab'));
  if (!plus) return {found: false, ariaLabels: btns.map(b=>b.getAttribute('aria-label')).filter(Boolean).slice(0,20)};
  const rc = plus.getBoundingClientRect();
  return {found: true, x: rc.x + rc.width/2, y: rc.y + rc.height/2, label: plus.getAttribute('aria-label') || plus.title};
})()''')
print(json.dumps(r, ensure_ascii=False))
if not r or not r.get('found'):
    print('СТОП: кнопка + не найдена'); sys.exit(1)

print('== 3. клик по + ==')
mouse_click(ws, r['x'], r['y'])
time.sleep(1.2)

print('== 4. ищем пункт Subagents в меню ==')
r2 = ev('''(() => {
  const els = [...document.querySelectorAll('[role="menuitem"],button,li,div')];
  const hit = els.find(b => (b.textContent||'').trim() === 'Subagents');
  if (!hit) return {found:false};
  const rc = hit.getBoundingClientRect();
  return {found:true, x: rc.x + rc.width/2, y: rc.y + rc.height/2, tag: hit.tagName};
})()''')
print(json.dumps(r2, ensure_ascii=False))
if not r2 or not r2.get('found'):
    print('СТОП: пункт Subagents не найден в меню'); sys.exit(1)

print('== 5. strip ДО клика ==')
before = ev('''(() => [...document.querySelectorAll('[role="tab"],button')].map(b=>(b.textContent||'').trim()).filter(t=>t&&t.length<25).slice(0,15))()''')
print(json.dumps(before, ensure_ascii=False))

print('== 6. КЛИК ПО SUBAGENTS ==')
mouse_click(ws, r2['x'], r2['y'])

print('== 7. замеры strip: 0.5s, 2s, 5s, 12s ==')
for delay, label in ((0.5,'t+0.5s'), (1.5,'t+2s'), (3,'t+5s'), (7,'t+12s')):
    time.sleep(delay)
    st = ev('''(() => {
      const tabs = [...document.querySelectorAll('[role="tab"]')].map(b=>(b.textContent||'').trim()).filter(Boolean);
      return {stripTabs: tabs, hostMounted: !!document.querySelector('[data-dta-host]'), hostType: typeof window.__DTA_HOST};
    })()''')
    print(label, json.dumps(st, ensure_ascii=False))

print('== ГОТОВО ==')
