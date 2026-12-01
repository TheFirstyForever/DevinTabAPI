#!/usr/bin/env python3
"""Mock tab backend for daemon integration tests.

NDJSON protocol on stdin/stdout:
  - responds to method "echo" with its params as result
  - method "die" makes the process exit(1) immediately (crash supervision test)
  - method "slow" is never answered (backend timeout test)
  - any other method gets a -32601 error response
  - emits {"method":"tick","params":{"n":N}} notification every second
  - emits the optional "ready" handshake as its first stdout line

All logging goes to stderr; stdout carries protocol frames only.
Writes are binary + flushed + lock-protected so the tick thread and the
response loop never interleave bytes.
"""

import json
import sys
import threading
import time

write_lock = threading.Lock()


def send(obj):
    data = (json.dumps(obj) + "\n").encode("utf-8")
    with write_lock:
        try:
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
        except (BrokenPipeError, OSError):
            # Daemon is gone — exit promptly.
            sys.exit(0)


def tick_loop():
    n = 0
    while True:
        time.sleep(1.0)
        n += 1
        send({"jsonrpc": "2.0", "method": "tick", "params": {"n": n}})


def main():
    sys.stderr.write("mock backend starting\n")
    sys.stderr.flush()

    # Optional handshake, first stdout line.
    send({"jsonrpc": "2.0", "method": "ready", "params": {"name": "mock-tab", "version": "0.1.0"}})

    threading.Thread(target=tick_loop, daemon=True).start()

    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            # stdin closed — daemon died; exit promptly per spec.
            sys.stderr.write("stdin EOF, exiting\n")
            sys.stderr.flush()
            return
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line.decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            sys.stderr.write("ignoring malformed line\n")
            sys.stderr.flush()
            continue

        if "id" not in msg:
            continue  # we never receive notifications; ignore

        method = msg.get("method")
        if method == "echo":
            send({"jsonrpc": "2.0", "id": msg["id"], "result": msg.get("params")})
        elif method == "die":
            sys.stderr.write("crash requested, dying\n")
            sys.stderr.flush()
            sys.exit(1)
        elif method == "slow":
            pass  # never answered on purpose
        else:
            send({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "error": {"code": -32601, "message": "method not found"},
            })


if __name__ == "__main__":
    main()
