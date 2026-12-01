#!/usr/bin/env python3
"""End-to-end integration test for `devin-tab-cli daemon`.

Sets up a mock-tab fixture (python mock backend), spawns the real daemon,
and drives it over ws://127.0.0.1:8793 verifying the protocol contract:

  1. hello greeting with live tab list
  2. invoke echo round-trip
  3. -32001 for unknown tab backend
  4. backend error passthrough (-32601 from the backend itself)
  5. subscribe + push broadcast, payload/tab/channel shape
  6. invoke demuxed correctly while pushes flow
  7. unsubscribe silence
  8. per-connection id namespace isolation (same id on two connections)
  9. broadcast fan-out: two subscribed connections both receive pushes
 10. crash supervision: backend dies, daemon restarts it, echo works again
 11. 30s backend timeout -> -32000

Usage:
  py run_test.py              hermetic run (fixture tabs dir, nothing touches real home)
  py run_test.py --real-home  use the real ~/.devin/tabs/mock-tab (created + removed)
  py run_test.py --fast       skip the 30s timeout test

Requires: pip install websocket-client   (and a built target/debug/devin-tab-cli.exe)
"""

import json
import os
import shutil
import subprocess
import sys
import time

import websocket  # websocket-client

HERE = os.path.dirname(os.path.abspath(__file__))
CORE_RUST = os.path.dirname(HERE)
DAEMON_EXE = os.path.join(CORE_RUST, "target", "debug", "devin-tab-cli.exe")
MOCK_BACKEND = os.path.join(HERE, "mock_backend.py")
FIXTURE_TABS = os.path.join(HERE, "fixture-tabs")
DAEMON_LOG = os.path.join(HERE, "daemon-test.log")
WS_URL = "ws://127.0.0.1:8793"

REAL_HOME = "--real-home" in sys.argv
FAST = "--fast" in sys.argv

passed = []
failed = []


def check(name, condition, detail=""):
    if condition:
        passed.append(name)
        print(f"  PASS  {name}")
    else:
        failed.append((name, detail))
        print(f"  FAIL  {name}  {detail}")


def wait_reply(ws, rid, timeout=10.0):
    """Read frames until the response with id == rid arrives; skip noise."""
    deadline = time.time() + timeout
    while True:
        remaining = deadline - time.time()
        if remaining <= 0:
            raise AssertionError(f"timeout waiting for reply id={rid!r}")
        ws.settimeout(remaining)
        try:
            msg = json.loads(ws.recv())
        except websocket.WebSocketTimeoutException:
            raise AssertionError(f"timeout waiting for reply id={rid!r}")
        if msg.get("id") == rid:
            return msg


def collect_frames(ws, seconds):
    """Collect (recv_time, frame) pairs for everything arriving within `seconds`."""
    end = time.time() + seconds
    frames = []
    while True:
        remaining = end - time.time()
        if remaining <= 0:
            return frames
        ws.settimeout(remaining)
        try:
            frames.append((time.time(), json.loads(ws.recv())))
        except websocket.WebSocketTimeoutException:
            return frames


def fresh_connection():
    ws = websocket.create_connection(WS_URL, timeout=5)
    hello = json.loads(ws.recv())
    return ws, hello


def write_manifest(tabs_dir):
    tab_dir = os.path.join(tabs_dir, "mock-tab")
    os.makedirs(tab_dir, exist_ok=True)
    manifest = {
        "id": "mock-tab",
        "title": "Mock Tab",
        "entry": "index.js",
        "backend": {
            "command": sys.executable,
            "args": ["-u", MOCK_BACKEND],
        },
    }
    with open(os.path.join(tab_dir, "devin-tab.json"), "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2)
    return tab_dir


def main():
    if not os.path.isfile(DAEMON_EXE):
        print(f"daemon binary not found: {DAEMON_EXE}")
        print("run `cargo build` in core-rust first")
        return 1

    # ---- fixture setup ------------------------------------------------
    created_tabs_dir = False
    tabs_dir = None
    if REAL_HOME:
        tabs_dir = os.path.join(os.path.expanduser("~"), ".devin", "tabs")
        created_tabs_dir = not os.path.isdir(tabs_dir)
        write_manifest(tabs_dir)
        env_extra = {}
        print(f"fixture: real home manifest at {os.path.join(tabs_dir, 'mock-tab')}")
    else:
        shutil.rmtree(FIXTURE_TABS, ignore_errors=True)
        write_manifest(FIXTURE_TABS)
        env_extra = {"DEVIN_TABS_DIR": FIXTURE_TABS}
        print(f"fixture: hermetic tabs dir at {FIXTURE_TABS}")

    # ---- spawn daemon -------------------------------------------------
    env = dict(os.environ)
    env.update(env_extra)
    log_file = open(DAEMON_LOG, "w", encoding="utf-8")
    daemon = subprocess.Popen(
        [DAEMON_EXE, "daemon"],
        stdout=log_file,
        stderr=subprocess.STDOUT,
        env=env,
    )
    print(f"daemon spawned pid {daemon.pid}, log: {DAEMON_LOG}")

    exit_code = 1
    try:
        # wait for the ws port
        ws = None
        for _ in range(50):
            try:
                ws = websocket.create_connection(WS_URL, timeout=5)
                break
            except Exception:
                time.sleep(0.2)
        if ws is None:
            print("daemon never started listening")
            return 1

        test_start = time.time()
        try:
            run_protocol_tests(ws)
        finally:
            try:
                ws.close()
            except Exception:
                pass
        print(f"protocol tests done in {time.time() - test_start:.1f}s")
        exit_code = 0 if not failed else 1
    except AssertionError as error:
        failed.append(("exception", str(error)))
        print(f"  FAIL  exception: {error}")
    except Exception as error:
        failed.append(("error", repr(error)))
        print(f"  FAIL  unexpected: {error!r}")
    finally:
        daemon.kill()
        try:
            daemon.wait(timeout=5)
        except Exception:
            pass
        log_file.close()

        print("\n---- daemon log ----")
        try:
            with open(DAEMON_LOG, encoding="utf-8", errors="replace") as f:
                sys.stdout.write(f.read())
        except OSError:
            pass
        print("--------------------\n")

        # cleanup fixtures — backend processes may still hold their working
        # directory for a moment after the daemon dies (they exit on stdin
        # EOF asynchronously), so retry removal instead of giving up silently
        def rmtree_retry(path):
            for _ in range(20):
                try:
                    shutil.rmtree(path)
                    return
                except OSError:
                    time.sleep(0.25)
            shutil.rmtree(path, ignore_errors=True)

        if REAL_HOME:
            rmtree_retry(os.path.join(tabs_dir, "mock-tab"))
            if created_tabs_dir:
                try:
                    os.rmdir(tabs_dir)  # only removes if empty
                except OSError:
                    pass
        else:
            rmtree_retry(FIXTURE_TABS)

    print(f"result: {len(passed)} passed, {len(failed)} failed")
    for name, detail in failed:
        print(f"  failed: {name} — {detail}")
    return exit_code


def run_protocol_tests(ws):
    # 1. hello is the very first frame --------------------------------
    msg = json.loads(ws.recv())
    check("hello is first frame", msg.get("method") == "hello", repr(msg))
    params = msg.get("params", {})
    check("hello version 0.1", params.get("version") == "0.1", repr(params))
    check("hello lists mock-tab", "mock-tab" in params.get("tabs", []), repr(params))

    # 2. fire the slow invoke early — its -32000 arrives ~30s later ---
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-slow", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "slow", "params": {}},
    }))
    slow_sent_at = time.time()

    # 3. echo round-trip -----------------------------------------------
    echo_params = {"hello": "world", "n": 42, "nested": {"a": [1, 2, 3]}}
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-1", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "echo", "params": echo_params},
    }))
    msg = wait_reply(ws, "fw-1")
    check("echo round-trip result verbatim", msg.get("result") == echo_params, repr(msg))
    check("echo response has no error", "error" not in msg, repr(msg))

    # 4. unknown tab -> -32001 ------------------------------------------
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-2", "method": "invoke",
        "params": {"tab": "no-such-tab", "method": "echo", "params": {}},
    }))
    msg = wait_reply(ws, "fw-2")
    check("unknown tab -> -32001", msg.get("error", {}).get("code") == -32001, repr(msg))

    # 5. backend-generated error passes through verbatim ----------------
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-3", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "bogus.method", "params": {}},
    }))
    msg = wait_reply(ws, "fw-3")
    check("backend -32601 passthrough", msg.get("error", {}).get("code") == -32601, repr(msg))

    # 6. subscribe -> ok; pushes ~1Hz with correct envelope -------------
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-4", "method": "subscribe",
        "params": {"tab": "mock-tab", "channel": "tick"},
    }))
    msg = wait_reply(ws, "fw-4")
    check("subscribe ack ok", msg.get("result", {}).get("ok") is True, repr(msg))

    frames = collect_frames(ws, 2.6)
    pushes = [f for _, f in frames if f.get("method") == "push"]
    check("push broadcast arrives (>=2 in 2.6s)", len(pushes) >= 2, f"got {len(pushes)}")
    if pushes:
        p = pushes[0]["params"]
        check(
            "push envelope shape",
            p.get("tab") == "mock-tab" and p.get("channel") == "tick" and isinstance(p.get("payload"), dict),
            repr(pushes[0]),
        )
        ns = [x["params"]["payload"]["n"] for x in pushes]
        check("push payload n increments", ns == sorted(ns) and len(set(ns)) == len(ns), repr(ns))

    # 7. invoke while pushes flow — response demuxed correctly ----------
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-5", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "echo", "params": {"during": "pushes"}},
    }))
    msg = wait_reply(ws, "fw-5")
    check("invoke demuxed among pushes", msg.get("result") == {"during": "pushes"}, repr(msg))

    # 8. unsubscribe -> silence ------------------------------------------
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-6", "method": "unsubscribe",
        "params": {"tab": "mock-tab", "channel": "tick"},
    }))
    msg = wait_reply(ws, "fw-6")
    check("unsubscribe ack ok", msg.get("result", {}).get("ok") is True, repr(msg))
    ack_at = time.time()
    frames = collect_frames(ws, 2.6)
    # One push may race in right after the ack (broadcast already in flight);
    # anything arriving >0.6s after the ack means the subscription survived.
    late = [f for t, f in frames if f.get("method") == "push" and t - ack_at > 0.6]
    check("no pushes after unsubscribe", not late, f"{len(late)} late pushes")

    # 9. per-connection id namespace isolation ----------------------------
    ws2, hello2 = fresh_connection()
    check("second connection gets hello", hello2.get("method") == "hello", repr(hello2))
    # both connections invoke echo with the SAME original id at the same time
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-same", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "echo", "params": {"who": "one"}},
    }))
    ws2.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-same", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "echo", "params": {"who": "two"}},
    }))
    r1 = wait_reply(ws, "fw-same")
    r2 = wait_reply(ws2, "fw-same")
    check("id isolation: conn1 gets its own echo", r1.get("result") == {"who": "one"}, repr(r1))
    check("id isolation: conn2 gets its own echo", r2.get("result") == {"who": "two"}, repr(r2))
    check(
        "responses restored original id",
        r1.get("id") == "fw-same" and r2.get("id") == "fw-same",
        f"{r1.get('id')!r} {r2.get('id')!r}",
    )

    # 10. broadcast fan-out: both subscribed connections receive pushes ---
    for w, rid in ((ws, "fw-8"), (ws2, "fw-8")):
        w.send(json.dumps({
            "jsonrpc": "2.0", "id": rid, "method": "subscribe",
            "params": {"tab": "mock-tab", "channel": "tick"},
        }))
    a1 = wait_reply(ws, "fw-8")
    a2 = wait_reply(ws2, "fw-8")
    check("fanout subscribe acks", a1.get("result", {}).get("ok") is True and a2.get("result", {}).get("ok") is True)
    f1 = collect_frames(ws, 2.2)
    f2 = collect_frames(ws2, 0.4)  # drain whatever accumulated meanwhile
    p1 = [f for _, f in f1 if f.get("method") == "push"]
    p2 = [f for _, f in f2 if f.get("method") == "push"]
    check("fanout: conn1 receives pushes", len(p1) >= 1, f"conn1 {len(p1)}")
    check("fanout: conn2 receives pushes", len(p2) >= 1, f"conn2 {len(p2)}")
    # unsubscribe both again so later steps see no noise on ws2 (ws stays subscribed — harmless)
    for w, rid in ((ws, "fw-9"), (ws2, "fw-9")):
        w.send(json.dumps({
            "jsonrpc": "2.0", "id": rid, "method": "unsubscribe",
            "params": {"tab": "mock-tab", "channel": "tick"},
        }))
    wait_reply(ws, "fw-9")
    wait_reply(ws2, "fw-9")
    ws2.close()

    # 11. crash supervision: die, then echo works again after restart -----
    ws3, _ = fresh_connection()
    ws3.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-die", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "die", "params": {}},
    }))
    ws3.close()  # dropping the connection purges the doomed pending invoke
    print("  ... backend killed, waiting for backoff restart (~4s)")
    time.sleep(4.0)  # 1s backoff + process startup, generous margin
    # ws is still subscribed to tick from step 10 — drain any pushes first
    ws.send(json.dumps({
        "jsonrpc": "2.0", "id": "fw-10", "method": "invoke",
        "params": {"tab": "mock-tab", "method": "echo", "params": {"after": "restart"}},
    }))
    msg = wait_reply(ws, "fw-10", timeout=10)
    check("echo works after crash restart", msg.get("result") == {"after": "restart"}, repr(msg))

    # 12. 30s backend timeout -> -32000 -----------------------------------
    if FAST:
        print("  ... skipping 30s timeout test (--fast)")
    else:
        remaining = slow_sent_at + 30 - time.time()
        if remaining > 0:
            print(f"  ... waiting up to {remaining + 5:.0f}s for the backend timeout frame")
        msg = wait_reply(ws, "fw-slow", timeout=max(10.0, remaining + 5))
        check("backend timeout -> -32000", msg.get("error", {}).get("code") == -32000, repr(msg))
        elapsed = time.time() - slow_sent_at
        check("timeout fired at ~30s", 28.0 <= elapsed <= 36.0, f"{elapsed:.1f}s")


if __name__ == "__main__":
    sys.exit(main())
