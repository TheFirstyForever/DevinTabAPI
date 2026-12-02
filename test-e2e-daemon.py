# E2E test: frontend-side of the daemon protocol against a live daemon.
# Connects to ws://127.0.0.1:8793, expects hello, invokes subagents.list,
# subscribes to the push channel, reports everything.
import json
import sys
import time

import websocket

WS_URL = "ws://127.0.0.1:8793"
SESSION_ID = sys.argv[1] if len(sys.argv) > 1 else "trusted-citizen"

def main():
    print("[1] connecting to", WS_URL)
    try:
        ws = websocket.create_connection(WS_URL, timeout=8, suppress_origin=True)
    except Exception as e:
        print("FAIL: connect:", e)
        return 1

    # 1. hello
    ws.settimeout(5)
    try:
        raw = ws.recv()
        hello = json.loads(raw)
        print("[2] hello:", json.dumps(hello)[:300])
        if hello.get("method") != "hello":
            print("FAIL: first frame is not hello")
            return 1
        tabs = hello.get("params", {}).get("tabs", [])
        print("    tabs with live backends:", tabs)
        if "subagents-tab" not in tabs:
            print("WARN: subagents-tab backend NOT in hello tabs list!")
    except Exception as e:
        print("FAIL: no hello frame:", e)
        return 1

    # 2. invoke subagents.list
    req = {
        "jsonrpc": "2.0",
        "id": "fw-1",
        "method": "invoke",
        "params": {"tab": "subagents-tab", "method": "subagents.list", "params": {"sessionId": SESSION_ID}},
    }
    print("[3] invoke subagents.list sessionId=%s" % SESSION_ID)
    ws.send(json.dumps(req))
    ws.settimeout(15)
    try:
        raw = ws.recv()
        resp = json.loads(raw)
    except Exception as e:
        print("FAIL: no invoke response:", e)
        return 1
    if "error" in resp:
        print("FAIL: invoke error:", json.dumps(resp["error"]))
        return 1
    agents = resp.get("result", {}).get("agents", [])
    print("[4] invoke OK: %d agents" % len(agents))
    for a in agents[:5]:
        print("    - %s status=%s msgs=%s" % (a.get("agent_id", "?")[:20], a.get("status"), a.get("message_count")))

    # 3. subscribe
    sub = {
        "jsonrpc": "2.0",
        "id": "fw-2",
        "method": "subscribe",
        "params": {"tab": "subagents-tab", "channel": "subagents:update"},
    }
    print("[5] subscribe subagents:update")
    ws.send(json.dumps(sub))
    ws.settimeout(8)
    try:
        raw = ws.recv()
        resp = json.loads(raw)
        if resp.get("id") == "fw-2" and resp.get("result", {}).get("ok"):
            print("[6] subscribe OK")
        else:
            print("WARN: unexpected subscribe response:", json.dumps(resp)[:200])
    except Exception as e:
        print("FAIL: no subscribe response:", e)
        return 1

    # 4. listen for pushes briefly (live data changes may or may not happen)
    print("[7] listening for pushes 4s...")
    ws.settimeout(4)
    pushes = 0
    try:
        while True:
            raw = ws.recv()
            frame = json.loads(raw)
            if frame.get("method") == "push":
                pushes += 1
                p = frame.get("params", {})
                print("    PUSH channel=%s changed=%d removed=%d" % (
                    p.get("channel"),
                    len(p.get("payload", {}).get("changed", [])),
                    len(p.get("payload", {}).get("removed", []))))
    except websocket.WebSocketTimeoutException:
        pass
    print("[8] pushes received: %d (0 is fine if no subagent activity)" % pushes)

    ws.close()
    print("E2E-PASS")
    return 0

sys.exit(main())
