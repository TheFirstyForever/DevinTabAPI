# -*- coding: utf-8 -*-
# Smoke driver for subagents-tab.exe — spawns the backend, writes NDJSON RPC
# requests to its stdin, reads response lines with timeouts, checks the contract.
# Usage: py tests/rpc_smoke.py [path-to-exe]
import sys, os, json, subprocess, threading, queue, time

EXE = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "target", "release", "subagents-tab.exe",
)

failures = []


def check(name, cond, detail=""):
    tag = "PASS" if cond else "FAIL"
    print("[%s] %s%s" % (tag, name, (" — " + detail) if detail and not cond else ""))
    if not cond:
        failures.append(name)


class Backend:
    def __init__(self, exe):
        self.proc = subprocess.Popen(
            [exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, bufsize=0,
        )
        self.q = queue.Queue()
        self.errq = queue.Queue()
        threading.Thread(target=self._pump, args=(self.proc.stdout, self.q), daemon=True).start()
        threading.Thread(target=self._pump, args=(self.proc.stderr, self.errq), daemon=True).start()

    def _pump(self, stream, q):
        for line in iter(stream.readline, b""):
            q.put(line.decode("utf-8", "replace").rstrip("\n"))

    def send(self, obj_or_raw):
        raw = obj_or_raw if isinstance(obj_or_raw, str) else json.dumps(obj_or_raw)
        self.proc.stdin.write((raw + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def read_line(self, timeout=10):
        try:
            return self.q.get(timeout=timeout)
        except queue.Empty:
            return None

    def read_json(self, timeout=10):
        line = self.read_line(timeout)
        return json.loads(line) if line else None

    def stderr_lines(self):
        out = []
        while True:
            try:
                out.append(self.errq.get_nowait())
            except queue.Empty:
                return out

    def close(self):
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def main():
    print("exe:", EXE, "exists:", os.path.exists(EXE))
    b = Backend(EXE)

    # 0. ready handshake must be the first line
    first = b.read_json(10)
    check("ready handshake first",
          first and first.get("method") == "ready"
          and first.get("params", {}).get("name") == "subagents-tab"
          and "id" not in (first or {}),
          repr(first)[:200])

    # 1. subagents.list — full
    b.send({"jsonrpc": "2.0", "id": "l1", "method": "subagents.list"})
    r = b.read_json(15)
    agents = (((r or {}).get("result") or {}).get("agents")) or []
    check("list responds with agents array", r and r.get("id") == "l1" and isinstance(agents, list))
    check("list non-empty on real db", len(agents) > 0, "got %d agents" % len(agents))
    print("       agents total: %d" % len(agents))
    required = {"session_id", "session_title", "agent_id", "head", "updated_at",
                "n_messages", "first_prompt", "status"}
    shape_ok = all(required <= set(a.keys()) for a in agents[:5]) if agents else False
    check("agent summary field names", shape_ok,
          "missing: %s" % (required - set(agents[0].keys()) if agents else "n/a"))
    statuses = {}
    for a in agents:
        statuses[a["status"]] = statuses.get(a["status"], 0) + 1
    print("       statuses: %s" % statuses)
    check("statuses are known values",
          all(s in ("running", "done", "stalled") for s in statuses))
    sample = agents[0] if agents else None

    # 2. subagents.list with sessionId filter
    if sample:
        b.send({"jsonrpc": "2.0", "id": "l2", "method": "subagents.list",
                "params": {"sessionId": sample["session_id"]}})
        r2 = b.read_json(15)
        filtered = (((r2 or {}).get("result") or {}).get("agents")) or []
        check("sessionId filter: all rows match",
              len(filtered) > 0 and all(a["session_id"] == sample["session_id"] for a in filtered),
              "got %d rows" % len(filtered))
        print("       filtered to session %s: %d agents" % (sample["session_id"][:20], len(filtered)))
        b.send({"jsonrpc": "2.0", "id": "l3", "method": "subagents.list",
                "params": {"sessionId": "no-such-session-xyz"}})
        r3 = b.read_json(15)
        check("unknown sessionId -> empty agents",
              (((r3 or {}).get("result") or {}).get("agents")) == [])

    # 3. subagents.getDetails on a real agent
    if sample:
        b.send({"jsonrpc": "2.0", "id": "d1", "method": "subagents.getDetails",
                "params": {"sessionId": sample["session_id"], "subagentId": sample["agent_id"]}})
        rd = b.read_json(15)
        msgs = (((rd or {}).get("result") or {}).get("messages")) or []
        check("getDetails returns messages", len(msgs) > 0, "got %d" % len(msgs))
        mkeys = {"node", "parent", "role", "content", "thinking", "tool_calls",
                 "tool_call_id", "tool_success", "tool_kind", "ts"}
        mok = all(mkeys <= set(m.keys()) for m in msgs[:5]) if msgs else False
        check("message field names", mok,
              "missing: %s" % (mkeys - set(msgs[0].keys()) if msgs else "n/a"))
        if msgs:
            roles = [m.get("role") for m in msgs]
            print("       chain: %d messages, first role=%s, last role=%s" %
                  (len(msgs), roles[0], roles[-1]))
            check("chain starts with user message", roles[0] == "user")
            n_with_thinking = sum(1 for m in msgs if m.get("thinking"))
            n_with_tools = sum(1 for m in msgs if m.get("tool_calls"))
            n_tool_results = sum(1 for m in msgs if m.get("tool_call_id"))
            print("       thinking=%d tool_calls=%d tool_results=%d" %
                  (n_with_thinking, n_with_tools, n_tool_results))

    # 4. getDetails on unknown agent -> -32602
    b.send({"jsonrpc": "2.0", "id": "d2", "method": "subagents.getDetails",
            "params": {"sessionId": "x", "subagentId": "nope"}})
    r4 = b.read_json(15)
    check("unknown agent -> error -32602",
          r4 and (r4.get("error") or {}).get("code") == -32602, repr(r4)[:160])

    # 5. getDetails missing params -> -32602
    b.send({"jsonrpc": "2.0", "id": "d3", "method": "subagents.getDetails", "params": {}})
    r5 = b.read_json(15)
    check("missing params -> error -32602",
          r5 and (r5.get("error") or {}).get("code") == -32602, repr(r5)[:160])

    # 6. cancel -> honest -32601
    b.send({"jsonrpc": "2.0", "id": "c1", "method": "subagents.cancel",
            "params": {"sessionId": "x", "subagentId": "y"}})
    r6 = b.read_json(15)
    check("cancel -> -32601 'not supported'",
          r6 and (r6.get("error") or {}).get("code") == -32601
          and "not supported" in (r6.get("error") or {}).get("message", ""),
          repr(r6)[:160])

    # 7. unknown method -> -32601
    b.send({"jsonrpc": "2.0", "id": "u1", "method": "bogus.method"})
    r7 = b.read_json(15)
    check("unknown method -> -32601",
          r7 and (r7.get("error") or {}).get("code") == -32601, repr(r7)[:160])

    # 8. malformed input lines: must not crash, must not answer garbage
    b.send("this is not json at all")
    b.send("{\"partial\": ")
    b.send(json.dumps(["an", "array"]))
    time.sleep(0.7)
    check("backend survives malformed input", b.proc.poll() is None)
    # a valid request after garbage must still be answered
    b.send({"jsonrpc": "2.0", "id": "after", "method": "subagents.list",
            "params": {"sessionId": "nothing"}})
    rafter = None
    deadline = time.time() + 10
    while time.time() < deadline:
        m = b.read_json(2)
        if m and m.get("id") == "after":
            rafter = m
            break
    check("valid request after garbage answered", rafter is not None)

    # 9. stdout purity: every stdout line so far must be protocol JSON with jsonrpc or method/result/error
    # (indirectly verified — all reads above parsed as JSON)

    # 10. stdin close -> prompt exit
    t0 = time.time()
    b.close()
    rc = b.proc.returncode
    dt = time.time() - t0
    check("prompt exit on stdin close", rc is not None and dt < 5, "rc=%s dt=%.1f" % (rc, dt))

    errs = b.stderr_lines()
    print("       stderr tail:", errs[-3:] if errs else "(none)")

    print()
    if failures:
        print("FAILED: %d check(s): %s" % (len(failures), failures))
        return 1
    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
