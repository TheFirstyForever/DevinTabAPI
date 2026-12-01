# DevinTabAPI

**Русская версия: [README.ru.md](README.ru.md)**

A plugin platform that adds a custom-tab extension system to the Devin Desktop Electron client. It consists of:

- **`DevinTab.exe`** — a zero-config system-tray application for end users: patches the client on first run, hosts the daemon, watches for client updates and silently re-applies the patch, and updates its own patch signatures over the air. This is the recommended way to use the platform;
- **`core/patch.py`** — a Python patcher that rewrites 15 precise points inside the client's webpack bundle and injects a runtime bridge;
- **`core/runtime-inject.js`** — the injected ES5 runtime bridge (~46 KB, zero dependencies) that creates `window.DevinTabAPI` and renders plugin tabs inside the client's own tab strip — including the built-in **Tabs Workshop** system tab for installing and managing plugins without restarting the client;
- **`core-rust/`** — a Rust crate producing two binaries: `DevinTab.exe` (the tray app) and `devin-tab-cli`, a developer binary that can apply/verify/restore the patches (regex-signature engine, byte-identical to the Python patcher) and run the **daemon** standalone: a WebSocket router that connects tab frontends to per-tab backend processes written in any language;
- **`docs/daemon-protocol.md`** — the wire protocol specification (single source of truth);
- **`devin-tab-api.d.ts`** — TypeScript ambient declarations for the whole SDK;
- **`examples/hello-world-tab/`** — a minimal working plugin.

## Why this exists

Devin Desktop has **no extension API**. The session view offers a fixed set of built-in tabs (Progress, Browser, Files, Terminal, …) and there is no supported way to add your own tooling panels. DevinTabAPI closes that gap: after patching, any plugin can register a new tab type that appears in the session tab strip's **+** menu, renders its own UI inside the tab panel, and can talk to a local backend process for heavy lifting — file watching, database access, streaming updates — in any programming language.

---

## ⚠️ Warning — read before use

> **This project is unofficial and is not affiliated with, endorsed, or supported by Cognition.**
>
> - It works by **patching the proprietary client** on disk. You are modifying files inside the Devin Desktop installation. Use it **entirely at your own risk**.
> - **Any client update can break it.** The patches anchor on exact strings of minified code; when Devin re-minifies or restructures its bundle, some anchors will stop matching. The patcher is designed to *skip safely* in that case (it never corrupts files — an unmatched anchor is reported, not forced), but the platform may partially or fully stop working until signatures are updated.
> - Client updates will typically **overwrite the patched files**, silently reverting everything — you will need to re-apply.
> - Backups (`.bak`) are created next to every modified file before the first change, and `--restore` brings them back. Keep them.
> - Do not report bugs caused by this patching to Cognition support. If in doubt, restore first.

---

## Architecture

```
┌──────────────────────────────────────────────────────────────────────────┐
│ Devin Desktop (Electron renderer)                                        │
│                                                                          │
│  webpack bundle ──patcher rewrites 15 anchors──► bundle + injections     │
│       │                                              │                   │
│       │    injected runtime bridge (ES5)             ▼                   │
│       │    window.DevinTabAPI  ◄── plugins registerTab({id,title,mount}) │
│       │         │                                                      │
│       ▼         ▼                                                      │
│   tab strip "+ "menu ── user picks the tab ──► DTA host component       │
│        renders plugin DOM in the session panel                         │
│                          │                                             │
│                          ▼ context.rpc                                 │
└──────────────────────────┼─────────────────────────────────────────────┘
                           │ WebSocket  ws://127.0.0.1:8793
┌──────────────────────────┼─────────────────────────────────────────────┐
│ devin-tab-cli daemon     ▼                                             │
│   WS server + router + process manager                                 │
│      │ strips/adds routing envelope, spawns and supervises children    │
│      ▼ NDJSON over stdin/stdout (one JSON object per line)             │
│   backend process per tab (any language: Rust, Python, …)              │
└──────────────────────────────────────────────────────────────────────────┘
```

1. The **patcher** locates the client's minified chunks and rewrites 14 exact-string anchors plus injects 1 bundle block (runtime + plugin code) — 15 patches total. The injected code is plain ES5 and uses only CSP-safe DOM APIs (the client enforces TrustedTypes: no `innerHTML` anywhere).
2. At runtime, every plugin tab type gets a `dta_` prefix (`my-tab` → `dta_my-tab`). The patched client code paths — key serializers, menu filter, tab visibility filter, persistence whitelist, render dispatcher — all carry a single rule: *types starting with `dta_` pass through*.
3. The tab's frontend JavaScript runs inside the real client renderer with full access to `context` — the six SDK modules.
4. When the plugin needs a backend, `context.rpc` talks to the **daemon** over `ws://127.0.0.1:8793`. The daemon spawns one child process per installed tab (from `~/.devin/tabs/<id>/devin-tab.json`) and routes JSON-RPC frames between frontends and backends. Backends speak newline-delimited JSON on stdio — implementable in any language.

---

## Quick start

### The zero-config way: DevinTab.exe (recommended for users)

1. Download **`DevinTab.exe`** from the [latest release](../../releases) and run it. No installer, no administrator rights, no console window — just a small icon in the system tray next to the clock.
2. On first run the app detects that the client is not patched yet and asks to restart Devin Desktop. Confirm — it closes the client, applies all patches, relaunches it, and settles into the tray.
3. **That is the entire setup.** From now on the tray app hosts the daemon, watches the client installation for updates, and silently re-applies the patch every time Devin Desktop updates itself. If a major client update breaks the patch anchors, the app downloads fresh signatures over the air and retries — the tray menu status line tells you what is happening.

The client runs exactly as before — no debug flags, no special shortcuts. New in the session tab panel: the **+** menu now contains **Tabs Workshop** (always first) plus every installed plugin tab.

### The developer way: devin-tab-cli

If you want to hack on plugins or the platform itself, use the CLI instead — a single self-contained binary, no runtime dependencies. Build it once (see *Building core-rust* below) or grab a release binary, then:

```bat
devin-tab-cli.exe apply
```

Expected output: every line is `PATCHED`. If a rule reports neither pristine nor patched state, the client build has changed since the signatures were written — see *Troubleshooting*. The CLI auto-locates the client install (override with `--path` if you have a non-standard location), creates `.bak` backups before the first modification, and every apply re-injects fresh runtime/plugin code — iterating on a plugin is just `apply` again, no manual restore needed.

You can check what *would* happen before touching anything:

```bat
devin-tab-cli.exe verify
```

**Alternative: the Python patcher.** `core/patch.py` is the original reference implementation — useful if you want to read or hack on the patching logic itself (it is a single short file). It requires Python 3.8+ and uses exact-string anchors instead of regex signatures:

```bat
py core\patch.py --apply
```

> **Note — install path.** `core/patch.py` has a hardcoded absolute path near the top of the file (`ASSETS = ...`); adjust it to your machine if your username differs. The Rust CLI does not have this problem — it auto-locates the install.

### Verify

```bat
devin-tab-cli.exe status
```

Every entry should report `PATCHED`, plus `runtime bundle: injected`.

### Restart Devin Desktop fully

A reload (`Ctrl+R`) is **not** enough — Electron caches compiled modules in memory. Close the client completely and start it again — normally, with no extra flags. Open a session, press **+** in the session tab panel: your plugin tabs appear in the menu.

### Unpatch / restore

```bat
devin-tab-cli.exe restore
```

or use **Restore Original Client (Unpatch)** in the tray menu. This copies every `.bak` back over the patched file, returning the client to a byte-identical pristine state. Restart the client afterwards.

### The daemon

The tray app hosts the daemon internally — if you use `DevinTab.exe`, there is nothing else to run. Standalone operation is still possible for development:

```bat
core-rust\target\release\devin-tab-cli.exe daemon
```

The daemon listens on `ws://127.0.0.1:8793` and spawns backends for every tab installed in `%USERPROFILE%\.devin\tabs\`. Tabs without a backend work fine without the daemon (their `context.rpc` invokes will simply reject).

---

## The tray application (DevinTab.exe)

A background GUI application (`#![windows_subsystem = "windows"]` — no console window) that lives in the system notification area. It is self-sufficient on a clean machine: everything it needs for the first patch is embedded in the binary and unpacked on demand, so users never download anything else by hand.

Right-clicking the tray icon opens the menu:

| Item | What it does |
|---|---|
| `Status: Active (N tabs loaded)` | Non-clickable indicator. Also shows `Needs Signature Update` when the client updated past the known anchors and an over-the-air signature refresh failed, or `Devin Desktop not found` on machines without the client. |
| `Re-apply Patch & Check Signatures` | Forces a full re-verification and re-patch cycle immediately. |
| `Open Tabs Directory` | Opens `%USERPROFILE%\.devin\tabs` in Explorer — the folder where plugin tabs live. |
| `Restore Original Client (Unpatch)` | Full rollback from `.bak` backups — the client returns to byte-identical pristine state. |
| `Start with Windows` | Checkbox — writes/removes the autostart entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. |
| `Restart Daemon & Backends` | Restarts the daemon and all plugin backend processes (useful after manually editing files inside a tab directory). |
| `Exit` | Stops the WebSocket server and every plugin backend process cleanly — a job object guarantees no orphaned children survive even a hard crash of the tray app. |

**Auto-repatch watcher.** The app watches the client's `resources\app` directory. When a client update rewrites the patched bundles, the watcher waits a couple of seconds for the writes to settle and silently re-applies the patch — in most cases you will never notice that an update happened.

**Over-the-air signatures.** If a major client update invalidates anchors, the app downloads the current `signatures.toml` from this repository and retries automatically. Manual updates are never needed in normal operation.

**Single instance.** Launching a second copy does nothing harmful — a system mutex keeps exactly one instance running.

---

## Tabs Workshop — installing tabs without restarting anything

The runtime ships one built-in system tab — **Tabs Workshop** (`dta_workshop`) — which is always the first entry in the session tab panel's **+** menu, above all user plugins. It is the plugin manager living inside the client itself:

- **Installed** — every tab found in `%USERPROFILE%\.devin\tabs` with its version and backend status (`running` / `stopped`), an enable/disable toggle that starts and stops the tab (including its backend process) **without restarting the client**, a backend log viewer, and an **Uninstall** button.
- **Discover** — a catalog fed by the GitHub search API: repositories are shown as cards (name, author, description, stars) with an **Install** button — or **Update** when the installed copy is older than the upstream release.

Installing, updating, enabling, disabling, and uninstalling tabs all happen **hot**: the daemon notifies the runtime about plugin changes, the runtime (re)evaluates the plugin's frontend code on the fly, and the tab appears in — or disappears from — the **+** menu without a Devin Desktop restart. In rare cases the menu needs to be closed and reopened once for a freshly installed type to show up.

A plugin repository is expected to contain a valid `devin-tab.json` manifest at its root (or at the root of its release archive); the workshop validates the manifest before anything is written to disk and rolls back cleanly if a freshly installed backend fails to start.

---

## The Tab API reference

Plugins register once, at file top level:

```js
window.DevinTabAPI.registerTab({
  id: 'my-tab',          // becomes tab type `dta_my-tab`
  title: 'My Tab',       // shown in the strip and the + menu
  icon: '🚀',            // emoji/text, a data:image/... URL, or an https image URL
  mount: function (container, context) {
    // build your UI inside `container` (DOM API only — see CSP notes)
    return function cleanup() { /* optional, runs on unmount */ };
  },
  unmount: function () {} // optional alternative to returning cleanup
});
```

Notes on registration:

- `icon` must **not** contain SVG markup or any string with `<`. The client enforces TrustedTypes CSP: *no HTML parsing of any kind* (`innerHTML`, `DOMParser`, `createContextualFragment`, `template.innerHTML` are all hard-blocked). Icons are rendered either as a text/emoji span or as an `<img>` for `data:image/…`, `http(s)://…` or image-file URLs. For crisp icons use a small inline `data:image/svg+xml;base64,…` URL.
- The same CSP rule applies to your `mount()` code: build UI with `document.createElement`, `textContent`, `appendChild` only.
- `window.DevinTabAPI.unregisterTab(id)` removes a registration at runtime.

The `context` object passed to `mount()` carries the tab identity plus **six API modules**:

| Property      | Contents                                                        |
|---------------|-----------------------------------------------------------------|
| `context.id`      | your plugin id as registered (`my-tab`)                     |
| `context.tabType` | the full internal tab type (`dta_my-tab`)                   |
| `context.devinId` | raw composite id of the session the host window is showing |
| `context.sessionId` | same raw value, kept for compatibility                  |
| `context.chat`     | chat composer interaction                     |
| `context.tab`      | your tab's own strip decorations              |
| `context.session`  | session identity, mode, visibility lifecycle |
| `context.ui`       | host color theme                             |
| `context.rpc`      | JSON-RPC bridge to your backend via the daemon |
| `context.commands` | global keyboard shortcuts                     |

Every registration/subscription API returns an **unsubscribe function** — call it in your cleanup.

### `context.tab` — strip decorations

Decorates your tab's button in the session tab strip. The strip is React-rendered by the client and wipes foreign nodes on re-render, so the runtime re-applies decorations through a MutationObserver plus a periodic sweep — they survive but may flicker for a frame after heavy re-renders.

| Method | Signature | Description |
|---|---|---|
| `setStatus` | `setStatus(status: 'idle' \| 'running' \| 'error' \| 'done' \| null): void` | Colored status dot in the tab's bottom-left corner: idle grey, running blue, error red, done green. Pass `null` to clear. |
| `setTitle` | `setTitle(title: string \| null): void` | Override the tab strip label text. Pass `null` to restore the original title. |

### `context.chat` — chat composer

The session composer is a Slate.js contenteditable. Insertion uses the browser-native editing pipeline (`execCommand('insertText')`), so the client's React model picks the text up exactly as if the user typed it.

| Method | Signature | Description |
|---|---|---|
| `insertPrompt` | `insertPrompt(text: string): void` | Insert text into the chat input **without sending**. Append-at-end semantics: the caret is collapsed to the end of the composer first, so existing user input is preserved and your text lands after it. No-op if no composer is visible. |
| `sendMessage` | `sendMessage(text: string): Promise<void>` | Insert text, then submit: clicks the send button when it appears, falling back to an Enter key event. The promise resolves after the attempt — it does not confirm delivery. |

### `context.session` — session identity and lifecycle

| Member | Type | Description |
|---|---|---|
| `id` | `string` (readonly) | Current session id. The runtime receives a composite `devinId` such as `devin-acp/devin-cli/trusted-citizen` and exposes its final segment, which matches the session id in the client's local database. |
| `mode` | `'local' \| 'cloud' \| 'acp'` (readonly) | Session kind, derived from the composite id prefix: `devin-acp…` → `'acp'`, `devin-cloud…` → `'cloud'`, anything else → `'local'`. |
| `workspacePath` | `string \| null` (readonly) | Local workspace path. Currently best-effort: always `null` (no reliable in-renderer source has been identified). |
| `onSwitch` | `(cb) => unsubscribe` | Fires when the host window switches to a different session. Callback receives the new session snapshot. Detection is polling-based (1 s) over DOM/URL heuristics — expect up to a second of latency. |
| `onVisibilityChange` | `(cb) => unsubscribe` | Fires when your tab becomes visible or hidden, via `IntersectionObserver`. The callback receives a boolean and also fires once immediately with the initial state. |

### `context.ui` — theme and notifications

| Member | Type | Description |
|---|---|---|
| `theme` | `'dark' \| 'light'` (readonly getter) | Current client theme. Detection order: `body.dark`/`body.light` class (the client's real mechanism), then `documentElement` classes and `data-theme` attributes, then the OS-level `prefers-color-scheme` media query. Evaluated live on every read. |
| `onThemeChange` | `(cb) => unsubscribe` | Fires when the detected theme changes. Watched through a MutationObserver on `body`/`html` class attributes plus the OS media query. |
| `showToast` | `showToast(message: string, type?: 'info' \| 'success' \| 'warning' \| 'error'): void` | Shows a transient toast notification card inside the client's UI, styled after the host theme. Use sparingly — for events the user would otherwise miss, not as a logging channel. |

### `context.rpc` — daemon bridge

JSON-RPC bridge to your tab's backend process, routed through the daemon at `ws://127.0.0.1:8793`. The runtime knows your tab id automatically, so you call bare method names. The socket is a lazy singleton shared by all tabs: it connects on first use, reconnects indefinitely with exponential backoff (500 ms → 10 s), queues invokes while offline, and transparently re-sends all subscription registrations after every reconnect.

| Method | Signature | Description |
|---|---|---|
| `invoke` | `invoke(method: string, params?: any): Promise<any>` | Call a backend method. Resolves with the backend's `result` payload; rejects on daemon/backend errors, on a 30 s timeout, or if the connection drops after the frame was sent. Frames sent while disconnected are queued and flushed on reconnect. Request ids are `fw-N` per-connection. |
| `subscribe` | `subscribe(channel: string, cb: (payload) => void): unsubscribe` | Listen to a backend push channel (e.g. `'subagents:update'`). Multiple callbacks per channel are allowed. The returned function unsubscribes; when the last callback for a channel is removed, an `unsubscribe` frame is sent. |

Error objects carry `.code` / `.message` / `.data`. Daemon-generated codes: `-32001` unknown tab backend, `-32002` backend unavailable (crashed/restarting), `-32000` backend timeout. See *Daemon protocol* below for the exact frames.

### `context.commands` — keyboard shortcuts

| Method | Signature | Description |
|---|---|---|
| `register` | `register(shortcut: string, title: string, handler: () => void): unregister` | Register a global shortcut, e.g. `'Alt+S'`, `'Ctrl+Shift+K'`. Modifiers must match **exactly** (a `Ctrl+Alt+S` press will *not* fire an `Alt+S` handler). Matching happens on a single capture-phase keydown listener; the handler gets `preventDefault`/`stopPropagation` applied automatically. First registration wins on conflicts. Aliases understood: `esc`, `space`, `del`, `enter`/`return`, arrows, `ctrl`/`control`, `alt`/`option`, `meta`/`cmd`/`win`. |

Example:

```js
var unregister = context.commands.register('Alt+S', 'Focus subagents tab', function () {
  context.chat.insertPrompt('Summarize this session');
});
// later, in cleanup: unregister();
```

### Session & window lifecycle notes

There is no separate window-management module — the client owns its windows. What plugins get is lifecycle *visibility*: use `session.onVisibilityChange` to pause expensive rendering or polling while your tab is hidden, and `session.onSwitch` to reload data when the user switches sessions. The mount/unmount contract handles the rest: your `mount()` cleanup runs when the tab panel is dropped, and the client may remount you when the user reopens the tab — so `mount()` must be written to be repeatable and idempotent.

---

## Daemon protocol

The daemon is a **router**, not a raw proxy: frontends wrap calls in an envelope with the target tab id, the daemon strips the envelope before writing to the backend's stdin, and re-addresses responses back by request id. The full normative specification lives in [docs/daemon-protocol.md](docs/daemon-protocol.md); the essential frames:

**invoke** — frontend → daemon:

```json
{"jsonrpc":"2.0","id":"fw-7","method":"invoke","params":{"tab":"subagents-tab","method":"subagents.list","params":{"sessionId":"abc"}}}
```

daemon → backend stdin (envelope stripped, id rewritten to be globally unique across connections):

```json
{"jsonrpc":"2.0","id":"c0-fw-7","method":"subagents.list","params":{"sessionId":"abc"}}
```

backend → daemon → the originating frontend:

```json
{"jsonrpc":"2.0","id":"fw-7","result":{"agents":[]}}
```

**subscribe** — registers the connection for a push channel:

```json
{"jsonrpc":"2.0","id":"fw-8","method":"subscribe","params":{"tab":"subagents-tab","channel":"subagents:update"}}
```

**push** — backend emits a notification (no `id`); the daemon broadcasts it to every subscribed frontend:

```json
{"jsonrpc":"2.0","method":"push","params":{"tab":"subagents-tab","channel":"subagents:update","payload":{"sessionId":"abc","changed":[]}}}
```

**hello** — first frame the daemon sends on connect:

```json
{"jsonrpc":"2.0","method":"hello","params":{"version":"0.1","tabs":["subagents-tab"]}}
```

Backend side rules: newline-delimited JSON on stdout — one complete object per line, UTF-8; write exactly one response line per request `id`; notifications may be interleaved at any time; **never write anything but protocol frames to stdout** (log to stderr); exit promptly when stdin closes. The daemon restarts crashed backends with capped exponential backoff (1 s → 30 s).

### Installing a backend-capable tab

```
~/.devin/tabs/
  my-tab/
    devin-tab.json     ← manifest
    index.js           ← frontend entry
    my-tab-backend.exe ← backend binary, any language
```

```json
{
  "id": "my-tab",
  "title": "My Tab",
  "icon": "🚀",
  "entry": "index.js",
  "backend": { "command": "./my-tab-backend.exe", "args": [] }
}
```

`backend` is optional; `command` resolves relative to the manifest directory. The patcher reads the `entry` field when bundling frontends (falling back to `plugin.js` when no manifest exists).

---

## TypeScript types

[`devin-tab-api.d.ts`](devin-tab-api.d.ts) at the repository root is an ambient declaration file for the entire SDK. Drop it anywhere into your TypeScript project — no import needed — and `window.DevinTabAPI`, the `TabContext` interface and all module types become fully typed:

```ts
window.DevinTabAPI.registerTab({
  id: 'my-tab',
  title: 'My Tab',
  mount(container, context) {
    const theme = context.ui.theme;   // 'dark' | 'light'
    const id: string = context.session.id;
    context.rpc.invoke<{ agents: any[] }>('subagents.list', { sessionId: id })
      .then(r => r.agents.length);      // generic result typing
    return () => {};
  },
});
```

All SDK modules are typed as required in the declarations, but host versions may omit individual modules — feature-check at runtime (`if (context.rpc) …`) when writing defensive plugins.

---

## Building core-rust

The Rust crate builds the `devin-tab-cli` binary — patcher engine plus daemon:

```bat
cd core-rust
cargo build --release
```

The binary lands at `core-rust/target/release/devin-tab-cli.exe` with subcommands `apply`, `restore`, `status`, `verify`, `daemon` (see `--help`). `verify` checks every signature regex against the live client files without changing anything; `apply` produces output equivalent to the Python reference patcher — validated byte for byte on a live client install: with injected sections stripped, the patched files are identical modulo whitespace, and the injected runtime/plugin payloads match exactly. Repeat applies are byte-idempotent, so iterating on plugin code is just `apply` again.

Windows build notes:

- This project builds with the **GNU toolchain** (`rust-toolchain.toml` pins it). If you build on Windows without MSVC, make sure the MinGW bin directory is on `PATH`, e.g. `PATH="/c/Users/<you>/mingw64/bin:$PATH"` in Git Bash, so the linker and `dlltool` are resolvable.
- **`tokio-tungstenite` is pinned to exactly `=0.26.0` — do not update it and do not run `cargo update` blindly.** Versions 0.26.2+/0.27+ pull in `rand 0.9` → `getrandom 0.3`, which uses raw-dylib linking that requires tooling absent from plain GNU-toolchain Windows machines; the build breaks. `tungstenite =0.26.0` is pinned for the same reason. Treat the pin as load-bearing.

Development helpers in the crate: `validate.py` (signature regression checks against pristine backups) and `tests-daemon/` (end-to-end daemon tests with a mock backend — see `tests-daemon/README.md`).

---

## Writing your own tab

A complete minimal plugin — [`examples/hello-world-tab/plugin.js`](examples/hello-world-tab/plugin.js):

```js
(function () {
  window.DevinTabAPI.registerTab({
    id: 'hello',
    title: 'Hello Tab',

    mount: function (container, context) {
      var el = document.createElement('div');
      el.style.cssText = 'padding:24px;font-size:14px;line-height:1.6';

      var head = document.createElement('b');
      head.textContent = 'Hello from DevinTabAPI!';
      el.appendChild(head);
      el.appendChild(document.createElement('br'));

      var info = document.createElement('span');
      info.textContent = 'session: ' + (context.session.id || '?') +
        ' · mode: ' + context.session.mode;
      el.appendChild(info);
      el.appendChild(document.createElement('br'));

      var themeLine = document.createElement('span');
      themeLine.textContent = 'theme: ' + context.ui.theme;
      el.appendChild(themeLine);
      container.appendChild(el);

      var offTheme = context.ui.onThemeChange(function (theme) {
        themeLine.textContent = 'theme: ' + theme;
      });
      context.tab.setStatus('running');
      context.ui.showToast('Hello tab mounted', 'success');

      return function () {          // cleanup on unmount
        offTheme();
        el.remove();
      };
    },
  });
})();
```

Walkthrough:

1. **Create the plugin folder** `plugins/hello-world-tab/` next to the patcher and put the file in it as `plugin.js` (or use a `devin-tab.json` manifest with an `entry` field).
2. **Mind the CSP.** Everything is DOM API — `createElement`/`textContent`/`appendChild`. Never `innerHTML`: the client's TrustedTypes policy will throw and your tab will fail to render.
3. **Re-apply the patches.** The patcher bundles plugin code into the client at patch time: `devin-tab-cli.exe apply` strips the previous injection and re-injects fresh plugin code in place (byte-idempotent — repeat applies don't grow the file). Then **fully restart** the client.
4. **Open your tab** from the **+** menu of any session tab panel. The patcher statically injects your `dta_<id>` type into the client's menu catalog at patch time, so the menu sees it from the first frame — no runtime race.
5. **Iterate.** Two workflows exist. For a tab installed in `~/.devin/tabs/` (the Tabs Workshop layout), edit the frontend file in place and toggle the tab off and on in the workshop — the runtime re-evaluates the plugin hot, no client restart. For a statically bundled plugin (the `plugins/` folder next to the patcher), re-apply the patches and fully restart the client — the static copy is baked into the bundle at patch time.
6. **Add a backend** when you need one: drop a manifest plus executable into `~/.devin/tabs/<id>/`, run `devin-tab-cli daemon`, and use `context.rpc.invoke` / `context.rpc.subscribe`. Your backend can be written in anything that can read stdin and write stdout — the protocol is newline-delimited JSON.

Styling tips: match the host by reading `context.ui.theme` once and subscribing to `onThemeChange`; prefer the client's own CSS variables (`--popover`, `--foreground`, `--border`, …) with hard fallbacks — then your tab restyles itself automatically when the user flips themes.

---

## Troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| `!! ANCHOR NOT FOUND` lines during apply | Client updated; minified names/structure changed | The patcher skips those points safely — nothing is corrupted. Restore, update signatures (re-recon the client chunks), or pin the client version. |
| Tab missing from the **+** menu | Client not fully restarted; plugin not in `plugins/` at patch time | Fully quit and restart the client (window reload is not enough). Re-run `--apply` with the plugin present. |
| Tab opens but shows `no plugin registered` | Frontend bundle is stale — plugin added after patching | Re-apply and restart. |
| Tab renders once then dies / content blank | Plugin used `innerHTML`/SVG strings — TrustedTypes CSP violation | Rewrite rendering with DOM API only; use emoji or `data:image/` icons. |
| `rpc` invokes always reject | Daemon not running, or tab has no backend installed | Start `devin-tab-cli daemon`; check `%USERPROFILE%\.devin\tabs\<id>\devin-tab.json` exists with a correct `backend.command`. |
| Backend pushes never arrive | Subscription race or daemon restart | Nothing to fix in your code — the runtime re-sends subscriptions on every reconnect. Check the backend writes NDJSON frames with **no stdout noise** (any non-JSON line corrupts the stream). |
| Backend method returns `-32001` | No backend registered for that tab id | Verify manifest `id` matches the plugin `id` exactly. |
| Patching worked, then everything reverted | Client auto-updated and overwrote its files | With the tray app this heals itself within seconds. With the CLI, re-run `--apply`. |
| Tab shows "daemon unavailable" while the daemon is clearly running | The tab is *disabled* — its backend is stopped, so the daemon has nothing to route to | Open Tabs Workshop → Installed and flip the toggle on. The disabled state persists across restarts by design. |
| A disabled tab never re-enables itself | Enabling writes are explicit — either the workshop toggle or deleting `disabled.marker` inside the tab's folder | Same as above; if enabling fails, the tab's backend most likely exits immediately at startup — check its log from the workshop. |
| Tray status stuck at `Needs Signature Update` | A major client update invalidated anchors and the over-the-air signature refresh failed | Check connectivity to GitHub, then `Re-apply Patch & Check Signatures`. If it persists, the repository signatures need an update — open an issue. |
| Hot-installed tab missing from the **+** menu | The client's menu cache occasionally lags dynamic registrations | Close and reopen the **+** menu once; if still missing, use `Restart Daemon & Backends` in the tray menu. |
| `cargo build` fails on Windows in `getrandom`/`raw-dylib` | `tokio-tungstenite` got bumped past `=0.26.0` | Restore the exact pin, `cargo update -p tokio-tungstenite --precise 0.26.0`, rebuild. |

---

## Contributing

Issues and pull requests are welcome. Ground rules:

- **Comments, docs, and commit messages in English.**
- Never commit client chunks, `.bak` files, or any proprietary Devin Desktop code — this repo contains only our patches and tooling.
- When a client update breaks anchors: re-recon the chunk, update the anchor in `core/patch.py` **and** the corresponding regex in `core-rust/signatures.toml`, and keep the golden-test invariant (Rust output byte-identical to Python output).
- The daemon protocol is versioned (`"version":"0.1"` in the hello frame). Breaking changes bump the version and must be documented in `docs/daemon-protocol.md` first — it is the single source of truth.

## License

[GPL-3.0](LICENSE) — Copyright (C) 2025 TheFirstyForever.
