#!/usr/bin/env python3
"""Live integration check for workshop.* and plugins.listDynamic daemon RPC.

Uses the REAL ~/.devin/tabs directory because the acceptance criterion is that
the production subagents-tab is visible and its backend can be toggled off/on.
The test always attempts to re-enable subagents-tab before exiting.
"""

import json
import os
import subprocess
import sys
import time

import websocket  # websocket-client

HERE = os.path.dirname(os.path.abspath(__file__))
CORE_RUST = os.path.dirname(HERE)
RELEASE_EXE = os.path.join(CORE_RUST, "target", "release", "devin-tab-cli.exe")
DEBUG_EXE = os.path.join(CORE_RUST, "target", "debug", "devin-tab-cli.exe")
DAEMON_EXE = RELEASE_EXE if os.path.isfile(RELEASE_EXE) else DEBUG_EXE
DAEMON_LOG = os.path.join(HERE, "daemon-workshop-test.log")
WS_URL = "ws://127.0.0.1:8793"

passed = []
failed = []
notifications = []


def check(name, condition, detail=""):
    if condition:
        passed.append(name)
        print(f"  PASS  {name}")
    else:
        failed.append((name, detail))
        print(f"  FAIL  {name}  {detail}")


def rpc(ws, method, params, rid, timeout=10):
    ws.send(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}))
    deadline = time.time() + timeout
    while time.time() < deadline:
        ws.settimeout(max(0.1, deadline - time.time()))
        try:
            msg = json.loads(ws.recv())
        except websocket.WebSocketTimeoutException:
            break
        if msg.get("id") == rid:
            return msg
        if msg.get("method") == "push" and (msg.get("params") or {}).get("channel") == "plugins:changed":
            notifications.append(msg)
    raise AssertionError(f"timeout waiting for {method} reply")


def find_tab(items, tab_id):
    for item in items:
        if item.get("id") == tab_id:
            return item
    return None


def pid_alive(pid):
    if not pid:
        return False
    try:
        out = subprocess.run(
            ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"],
            capture_output=True,
            text=True,
            timeout=5,
        ).stdout.strip()
    except Exception:
        return False
    if not out or out.startswith("INFO:"):
        return False
    # CSV: "name.exe","1234",...
    parts = out.split('","')
    return len(parts) > 1 and parts[1].strip().strip('"') == str(pid)


def wait_pid_dead(pid, seconds=5):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if not pid_alive(pid):
            return True
        time.sleep(0.2)
    return False


def main():
    if not os.path.isfile(DAEMON_EXE):
        print(f"daemon binary not found: {DAEMON_EXE}")
        return 1

    # A previous daemon on the fixed port would be the OLD binary, so testing it
    # would be meaningless. Fail fast instead of silently testing stale code.
    try:
        probe = websocket.create_connection(WS_URL, timeout=0.5)
        probe.close()
        print("port 8793 is already occupied by another daemon; stop it before running this test")
        return 2
    except Exception:
        pass

    log_file = open(DAEMON_LOG, "w", encoding="utf-8")
    daemon = subprocess.Popen([DAEMON_EXE, "daemon"], stdout=log_file, stderr=subprocess.STDOUT)
    print(f"daemon spawned pid {daemon.pid}, binary: {DAEMON_EXE}")
    ws = None
    exit_code = 1
    try:
        for _ in range(50):
            try:
                ws = websocket.create_connection(WS_URL, timeout=5)
                break
            except Exception:
                time.sleep(0.2)
        if ws is None:
            raise AssertionError("daemon never started listening")
        hello = json.loads(ws.recv())
        check("hello first", hello.get("method") == "hello", repr(hello))

        reply = rpc(ws, "workshop.listInstalled", {}, "w-list-1")
        items = reply.get("result")
        check("listInstalled returns array", isinstance(items, list), repr(reply))
        tab = find_tab(items or [], "subagents-tab")
        check("subagents-tab is visible", tab is not None, repr(items))
        if tab is None:
            raise AssertionError("subagents-tab is not installed in the real tabs directory")
        check("subagents backend configured", tab.get("backend", {}).get("configured") is True, repr(tab))
        check("subagents backend initially running", tab.get("backend", {}).get("running") is True, repr(tab))
        old_pid = tab.get("backend", {}).get("pid")
        check("subagents backend exposes pid", isinstance(old_pid, int) and old_pid > 0, repr(tab))

        reply = rpc(ws, "plugins.listDynamic", {}, "w-dyn-1")
        dyn = reply.get("result")
        dyn_tab = find_tab(dyn or [], "subagents-tab")
        check("plugins.listDynamic returns array", isinstance(dyn, list), repr(reply))
        check("dynamic entry present for subagents", dyn_tab is not None, repr(dyn))
        if dyn_tab:
            check("dynamic entry_code non-empty", len(dyn_tab.get("entry_code", "")) > 20, str(len(dyn_tab.get("entry_code", ""))))
            check("dynamic manifest id correct", dyn_tab.get("manifest", {}).get("id") == "subagents-tab", repr(dyn_tab.get("manifest")))

        notifications.clear()
        reply = rpc(ws, "workshop.toggle", {"id": "subagents-tab", "enabled": False}, "w-off")
        check("toggle off accepted", reply.get("result", {}).get("enabled") is False, repr(reply))
        check("toggle off reports backend stopped", reply.get("result", {}).get("backend", {}).get("running") is False, repr(reply))
        check("backend process really died", wait_pid_dead(old_pid), f"pid {old_pid} still alive")
        check("plugins:changed broadcast for disable", any(n.get("params", {}).get("payload", {}).get("action") == "disabled" for n in notifications), repr(notifications))

        reply = rpc(ws, "workshop.listInstalled", {}, "w-list-off")
        tab_off = find_tab(reply.get("result") or [], "subagents-tab")
        check("list shows disabled state", tab_off and tab_off.get("enabled") is False, repr(tab_off))
        check("list shows backend stopped", tab_off and tab_off.get("backend", {}).get("running") is False, repr(tab_off))

        notifications.clear()
        reply = rpc(ws, "workshop.toggle", {"id": "subagents-tab", "enabled": True}, "w-on", timeout=12)
        check("toggle on accepted", reply.get("result", {}).get("enabled") is True, repr(reply))
        new_pid = reply.get("result", {}).get("backend", {}).get("pid")
        check("toggle on reports running backend", reply.get("result", {}).get("backend", {}).get("running") is True, repr(reply))
        check("backend process really resurrected", pid_alive(new_pid), f"pid {new_pid} not alive")
        check("backend pid changed after restart", isinstance(new_pid, int) and new_pid != old_pid, f"old={old_pid} new={new_pid}")
        check("plugins:changed broadcast for enable", any(n.get("params", {}).get("payload", {}).get("action") == "enabled" for n in notifications), repr(notifications))

        exit_code = 0 if not failed else 1
    except Exception as error:
        failed.append(("exception", repr(error)))
        print(f"  FAIL  exception: {error!r}")
    finally:
        # Best effort restoration: never leave the production plugin disabled.
        if ws is not None:
            try:
                rpc(ws, "workshop.toggle", {"id": "subagents-tab", "enabled": True}, "w-restore", timeout=8)
            except Exception:
                pass
            try:
                ws.close()
            except Exception:
                pass
        daemon.kill()
        try:
            daemon.wait(timeout=5)
        except Exception:
            pass
        log_file.close()
        print("\n---- daemon workshop log tail ----")
        try:
            with open(DAEMON_LOG, encoding="utf-8", errors="replace") as f:
                lines = f.readlines()
            sys.stdout.write("".join(lines[-80:]))
        except OSError:
            pass
        print("----------------------------------\n")

    print(f"result: {len(passed)} passed, {len(failed)} failed")
    for name, detail in failed:
        print(f"  failed: {name} — {detail}")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
