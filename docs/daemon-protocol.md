# DevinTabAPI Daemon Protocol v0.1

This document is the **single source of truth** for the three-sided contract:
frontend (`window.DevinTabAPI` inside Devin Desktop) ↔ Rust daemon (`devin-tab-cli daemon`) ↔ per-tab backend processes.

## Architecture overview

```
Devin Desktop renderer                    devin-tab-cli daemon               backend process
┌─────────────────────┐   WebSocket    ┌──────────────────────────┐  stdin/stdout  ┌────────────────────┐
│ window.DevinTabAPI  │ ◄════════════► │ WS server + router +     │ ◄════════════► │ subagents-tab.exe  │
│ context.rpc         │  ws://127.0.0.1│ backend process manager  │  NDJSON-RPC    │ (one per tab)      │
└─────────────────────┘     :8793      └──────────────────────────┘                └────────────────────┘
```

- **One WS server**, fixed port **8793** on 127.0.0.1. If the port is occupied the daemon exits with a clear error (v0.1 - no port scanning).
- **One backend child process per installed tab** that declares `backend` in its `devin-tab.json`. Tabs without a backend simply have no rpc target.
- Backends are spawned at daemon startup and restarted on crash with capped exponential backoff (1s → 2s → 4s → … → max 30s).
- Multiple frontend connections (several Devin windows/sessions) are all served by the same daemon.

## Install layout

```
~/.devin/tabs/
  subagents-tab/
    devin-tab.json     ← manifest
    index.js           ← frontend entry (informational for the daemon; bundling is the patcher's job)
    subagents-tab.exe  ← backend binary (path from manifest backend.command)
```

Manifest `devin-tab.json`:

```json
{
  "id": "subagents-tab",
  "title": "Subagents",
  "icon": "<svg …/>",
  "entry": "index.js",
  "backend": {
    "command": "./subagents-tab.exe",
    "args": []
  }
}
```

- `backend.command` is resolved **relative to the manifest directory**; `./` prefix optional.
- `backend` is optional. No `backend` → no process spawned, invokes fail with `-32001 unknown tab backend`.

## Message transport rules

- WS side: each message is a single JSON text frame.
- stdio side: **newline-delimited JSON** (NDJSON) - one complete JSON object per line, UTF-8, `\n` terminated.
- Backends MUST write nothing to stdout except protocol messages. All logging goes to **stderr** (daemon may capture/forward it to its own log).

## Envelope translation (the daemon's core job)

The daemon is a **router**, not a proxy of raw frames: it strips/adds the routing envelope.

### 1. invoke - frontend calls a backend method

Frontend → daemon:

```json
{"jsonrpc":"2.0","id":"fw-7","method":"invoke","params":{"tab":"subagents-tab","method":"subagents.list","params":{"sessionId":"abc"}}}
```

Daemon → backend stdin (envelope stripped, id preserved):

```json
{"jsonrpc":"2.0","id":"fw-7","method":"subagents.list","params":{"sessionId":"abc"}}
```

Backend → daemon stdout:

```json
{"jsonrpc":"2.0","id":"fw-7","result":{"agents":[…]}}
```

Daemon → the frontend connection that sent it (id routes the response back):

```json
{"jsonrpc":"2.0","id":"fw-7","result":{"agents":[…]}}
```

Error responses use standard JSON-RPC shape: `{"jsonrpc":"2.0","id":"fw-7","error":{"code":-32601,"message":"method not found"}}`.

Daemon-generated error codes:
- `-32001` unknown tab backend (no such backend running)
- `-32002` backend unavailable (crashed / restarting)
- `-32000` backend timeout (no response within 30s)

**Id uniqueness rule:** frontend ids are namespaced per-connection by the daemon. Internally the daemon MUST rewrite ids to a globally unique form (e.g. `c<conn>-fw-7`) before forwarding to a backend, and map them back on the response, so two frontends using the same ids never collide.

### 2. subscribe / unsubscribe - frontend listens to a push channel

```json
{"jsonrpc":"2.0","id":"fw-8","method":"subscribe","params":{"tab":"subagents-tab","channel":"subagents:update"}}
→ {"jsonrpc":"2.0","id":"fw-8","result":{"ok":true}}
```

`unsubscribe` with the same params shape. Subscriptions belong to the WS connection: when the connection drops, all its subscriptions die with it (auto-cleanup, no orphan state).

### 3. push - backend streams events, daemon broadcasts

Backend → daemon (notification, **no id**):

```json
{"jsonrpc":"2.0","method":"subagents:update","params":{"sessionId":"abc","changed":[…],"removed":[…]}}
```

Daemon → every frontend connection subscribed to (`subagents-tab`, `subagents:update`):

```json
{"jsonrpc":"2.0","method":"push","params":{"tab":"subagents-tab","channel":"subagents:update","payload":{"sessionId":"abc","changed":[…],"removed":[…]}}}
```

The backend method name **is** the channel name. Frontends filter by `payload.sessionId` themselves (one backend serves all sessions).

### 4. hello - daemon greets on connect

First message the daemon sends to a new WS connection:

```json
{"jsonrpc":"2.0","method":"hello","params":{"version":"0.1","tabs":["subagents-tab"]}}
```

`tabs` = list of tab ids with a live backend. Frontends may use it for diagnostics.

### 5. backend handshake (optional)

A backend may emit as its first stdout line:

```json
{"jsonrpc":"2.0","method":"ready","params":{"name":"subagents-tab","version":"0.1.0"}}
```

Daemon treats it as informational (marks backend ready). A backend that never sends it is still considered ready once it responds or pushes anything; the daemon must not block invokes waiting for `ready` - forwards them immediately.

## Frontend runtime requirements (`context.rpc`)

The JS side of the contract inside `runtime-inject.js`:

- Lazy singleton WebSocket to `ws://127.0.0.1:8793`, created on first rpc use.
- **Auto-reconnect** with backoff (500ms → 1s → 2s → … → max 10s), indefinite.
- `invoke(method, params)` - per-tab call; the runtime knows its own tab id, so plugins call `invoke('subagents.list', {…})` and the runtime wraps it in the envelope. Returns a Promise keyed by unique request id (`fw-N` counter). Reject after 30s timeout or if socket is dead and the message can't even be queued.
- Messages sent **while disconnected** are queued and flushed on reconnect (invoke queue). Subscription registrations are remembered and **re-sent automatically after every reconnect** so pushes resume transparently.
- `subscribe(channel, cb)` - registers callback, sends subscribe once connected, returns **unsubscribe function** that removes the callback and sends unsubscribe (if this was the last callback for the channel).
- Multiple callbacks per channel allowed.

## Backend implementation requirements

- Read stdin line by line. A line is either a JSON-RPC request object or a daemon-originated event object with a `type` field.
- Write exactly one response line per request id. Event objects have no id and must never be answered.
- Unknown event types must be ignored; backends opt in only to the daemon events they understand.
- Notifications (pushes) may be written at any time, interleaved with responses.
- Must tolerate the daemon dying - if stdin closes, exit promptly (daemon will respawn when it itself restarts).

## Versioning

`"version":"0.1"` in hello. Breaking changes bump the minor. Frontends should tolerate unknown fields everywhere (forward-compatible JSON).

## Daemon-local workshop RPC (v0.1 extension)

Trusted tab frontends may also call these methods directly on the daemon WebSocket (not through the `invoke` envelope):

- `workshop.listInstalled` → array of `{id,name,version,enabled,backend:{configured,running,pid?}}`.
- `workshop.install` with `{repo,releaseUrl}` → downloads a zip release, validates `devin-tab.json` (`id` and `entry` required; `backend` optional), extracts it into `~/.devin/tabs/<id>/`, starts its backend when present, and returns `{ok,id,action,version,previousVersion,enabled,backend}`. Existing installations are replaced after version comparison (`update`, `reinstall`, or `downgrade`); failed backend startup rolls the installation back.
- `workshop.toggle` with `{id,enabled}` → stops/starts the backend without a daemon restart.
- `workshop.uninstall` with `{id}` → fully stops the backend first, then deletes the tab directory.
- `plugins.listDynamic` → array of `{id,entry_code,manifest}` for every enabled tab; `entry_code` is the current contents of the manifest's `entry` file.

Enabled state is stored as a sidecar file `disabled.marker` in the tab directory. Presence means disabled; absence means enabled. The daemon never mutates the plugin author's `devin-tab.json` for this flag.

After install/toggle/uninstall the daemon broadcasts a JSON-RPC notification to every connected frontend:

```json
{"jsonrpc":"2.0","method":"plugins:changed","params":{"action":"enabled","id":"subagents-tab"}}
```

`action` is one of `install`, `update`, `reinstall`, `downgrade`, `enabled`, `disabled`, `uninstalled`.

## Daemon-local ACP tap RPC (v0.1 extension)

`acp.tap` is a daemon-local fanout method for live ACP `session/update` frames. It may be called directly on the daemon WebSocket:

```json
{"jsonrpc":"2.0","id":"fw-9","method":"acp.tap","params":{"frames":[{"method":"session/update","params":{"sessionId":"abc","update":{"sessionUpdate":"agent_message_chunk"}}}]}}
```

Because the frontend runtime wraps daemon-level calls uniformly, the same call may also arrive inside the `invoke` envelope with the namespace as the tab:

```json
{"jsonrpc":"2.0","id":"fw-9","method":"invoke","params":{"tab":"acp","method":"acp.tap","params":{"frames":[{"method":"session/update","params":{"sessionId":"abc"}}]}}}
```

`params.frames` must be an array. Its elements are opaque to the daemon: it validates only the outer array, never parses ACP payloads, never stores frames, and never replays them later.

For every currently running backend the daemon writes one NDJSON event line to that backend's stdin:

```json
{"type":"acp-tap","frames":[{"method":"session/update","params":{"sessionId":"abc"}}]}
```

This is a daemon-originated event, not a JSON-RPC request: it has no id and must not be answered. Backends that do not implement ACP tapping ignore the `acp-tap` type. Crashed or restarting backends are skipped; there is no buffering or catch-up delivery.

The response reports how many live backend stdin queues accepted the event:

```json
{"jsonrpc":"2.0","id":"fw-9","result":{"ok":true,"backends":1}}
```

Invalid params (missing or non-array `frames`) are rejected with `-32602` and nothing is broadcast.

**Input limits, enforced before anything is cloned or broadcast.** One call may carry at most **100 frames** and at most **2 MiB** of serialized `frames` JSON. Exceeding either limit is rejected with `-32602` (`too many frames in one call` / `frames payload too large`) - the same class as a malformed array - and the batch never reaches any backend. The client runtime batches at most 30 frames per flush, so both caps are abuse protection with wide headroom over the legitimate contract; since the tap is fire-and-forget telemetry, rejecting an abusive call outright is the correct outcome.

**Per-backend in-flight budget.** Each backend stdin queue accounts undelivered tap bytes against a **4 MiB budget**. While a backend is over budget, new tap events are **dropped for that backend only**; the overflow is logged once per incident and re-arms once the queue drains enough to accept again. Invoke/RPC lines are never accounted against the budget and never dropped - only telemetry is sacrificial, so a backend that stops reading stdin cannot grow daemon memory without bound. A backend that drains its queue resumes receiving tap events automatically.

**What `backends` counts.** The count in the response is the number of backend stdin queues that actually accepted the event: crashed/restarting backends (skipped, no buffering) and over-budget backends (dropped) are not included. A well-formed call may therefore legitimately return `{"ok":true,"backends":0}` - this is not an error.
