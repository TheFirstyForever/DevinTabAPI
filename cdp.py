#!/usr/bin/env python3
"""cdp.py — консоль в живой renderer-процесс Devin Desktop через Chrome DevTools Protocol.

Требует запуска клиента с --remote-debugging-port=9222.

Использование:
  py cdp.py list                      — список отладочных целей (страниц)
  py cdp.py eval "JS-выражение"       — выполнить в основном UI и вернуть результат
  py cdp.py probe                     — стандартный набор диагностических проверок DevinTabAPI
"""
import json
import sys
import urllib.request

sys.stdout.reconfigure(encoding='utf-8')

PORT = 9222


def targets():
    with urllib.request.urlopen(f'http://127.0.0.1:{PORT}/json', timeout=5) as r:
        return json.loads(r.read())


def pick_page(ts):
    """Основной UI — page с url внутри приложения (не devtools, не расширения)."""
    pages = [t for t in ts if t.get('type') == 'page']
    for t in pages:
        url = t.get('url', '')
        if 'devtools' in url:
            continue
        return t
    return pages[0] if pages else None


def evaluate(ws_url, expr, timeout=15):
    import websocket
    ws = websocket.create_connection(ws_url, timeout=timeout, suppress_origin=True)
    try:
        ws.send(json.dumps({
            'id': 1, 'method': 'Runtime.evaluate',
            'params': {'expression': expr, 'returnByValue': True, 'awaitPromise': True},
        }))
        while True:
            msg = json.loads(ws.recv())
            if msg.get('id') == 1:
                res = msg.get('result', {})
                if 'exceptionDetails' in res:
                    return {'error': res['exceptionDetails'].get('text'),
                            'detail': str(res['exceptionDetails'])[:500]}
                return res.get('result', {}).get('value')
    finally:
        ws.close()


def mouse_click(ws_url, x, y, timeout=15):
    """Настоящий trusted-клик через Input.dispatchMouseEvent — срабатывает в React."""
    import websocket
    ws = websocket.create_connection(ws_url, timeout=timeout, suppress_origin=True)
    try:
        mid = 0
        for mtype, kwargs in (('mouseMoved', {}), ('mousePressed', {'button': 'left', 'clickCount': 1}), ('mouseReleased', {'button': 'left', 'clickCount': 1})):
            mid += 1
            params = {'type': mtype, 'x': x, 'y': y}
            params.update(kwargs)
            ws.send(json.dumps({'id': mid, 'method': 'Input.dispatchMouseEvent', 'params': params}))
            while True:
                msg = json.loads(ws.recv())
                if msg.get('id') == mid:
                    break
        return True
    finally:
        ws.close()


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return
    cmd = sys.argv[1]
    if cmd == 'click' and len(sys.argv) >= 4:
        ts = targets()
        page = pick_page(ts)
        if not page:
            print('no page')
            return
        mouse_click(page['webSocketDebuggerUrl'], float(sys.argv[2]), float(sys.argv[3]))
        print('clicked', sys.argv[2], sys.argv[3])
        return
    if cmd == 'list':
        for t in targets():
            print(f"{t.get('type')}: {t.get('title', '')[:60]} | {t.get('url', '')[:80]}")
        return
    ts = targets()
    page = pick_page(ts)
    if not page:
        print('NO PAGE TARGET. Все цели:')
        for t in ts:
            print(' ', t.get('type'), t.get('url', '')[:70])
        return
    ws_url = page['webSocketDebuggerUrl']
    if cmd == 'eval':
        expr = sys.argv[2] if len(sys.argv) > 2 else '1+1'
        print(json.dumps(evaluate(ws_url, expr), ensure_ascii=False, indent=1))
    elif cmd == 'probe':
        probe = '''(() => {
  const out = {};
  out.hasAPI = typeof window.DevinTabAPI;
  try { out.registeredTypes = window.DevinTabAPI ? window.DevinTabAPI.__listTypes() : null; } catch(e) { out.err1 = String(e); }
  try { out.ktIsArray = Array.isArray(window.__dtaKt); out.ktLen = window.__dtaKt ? window.__dtaKt.length : null;
        out.ktHasDta = window.__dtaKt ? window.__dtaKt.filter(x => String(x).startsWith('dta_')) : null;
        out.ktFull = window.__dtaKt ? window.__dtaKt.slice() : null; } catch(e) { out.err2 = String(e); }
  try { out.markInDom = !!document.getElementById('dta-runtime-mark'); } catch(e) {}
  try { out.hostFn = typeof window.__DTA_HOST; } catch(e) {}
  return out;
})()'''
        print(json.dumps(evaluate(ws_url, probe), ensure_ascii=False, indent=1))
    else:
        print('unknown command')


if __name__ == '__main__':
    main()
