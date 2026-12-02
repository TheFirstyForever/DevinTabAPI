#!/usr/bin/env python3
"""Скриншот живого клиента через CDP."""
import base64, json, sys, time
sys.path.insert(0, r'C:\Users\1\devin-toolkit')
sys.stdout.reconfigure(encoding='utf-8')
from cdp import targets, pick_page

def screenshot(path, clicks=None):
    import websocket
    ts = targets(); page = pick_page(ts)
    ws = websocket.create_connection(page['webSocketDebuggerUrl'], timeout=15, suppress_origin=True)
    mid = 0
    try:
        if clicks:
            for (x, y) in clicks:
                for mtype, kw in (('mouseMoved', {}), ('mousePressed', {'button':'left','clickCount':1}), ('mouseReleased', {'button':'left','clickCount':1})):
                    mid += 1
                    p = {'type': mtype, 'x': x, 'y': y}; p.update(kw)
                    ws.send(json.dumps({'id': mid, 'method': 'Input.dispatchMouseEvent', 'params': p}))
                    while True:
                        msg = json.loads(ws.recv())
                        if msg.get('id') == mid: break
                time.sleep(0.4)
        time.sleep(0.8)
        mid += 1
        ws.send(json.dumps({'id': mid, 'method': 'Page.captureScreenshot', 'params': {'format': 'png'}}))
        while True:
            msg = json.loads(ws.recv())
            if msg.get('id') == mid:
                data = msg['result']['data']
                open(path, 'wb').write(base64.b64decode(data))
                print('saved', path)
                return
    finally:
        ws.close()

if __name__ == '__main__':
    clicks = None
    if len(sys.argv) > 2:
        x, y = float(sys.argv[2]), float(sys.argv[3])
        clicks = [(x, y)]
    screenshot(sys.argv[1] if len(sys.argv) > 1 else r'C:\Users\1\devin-toolkit\test-artifacts\shot.png', clicks)
