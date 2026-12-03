# DevinTabAPI

**Русская версия: [README.ru.md](README.ru.md)**

A plugin platform that adds a custom tab system to the Devin Desktop Electron client. Consists of:

- **`DevinTab.exe`** - a zero-config tray app for end users: patches the client on first launch, hosts the daemon, watches for client updates and silently re-applies the patch, and updates its own patch signatures over the air. This is the recommended way to use the platform;
- **`core/patch.py`** - the Python patcher, which rewrites 15 exact spots inside the client's webpack bundle and injects the runtime bridge;
- **`core/runtime-inject.js`** - the injected ES5 runtime (~46 KB, zero dependencies) that creates `window.DevinTabAPI` and renders plugin tabs inside the client's own tab strip - including the built-in system tab **Tabs Workshop** for installing and managing plugins without restarting the client;
- **`core-rust/`** - a Rust crate building two binaries: `DevinTab.exe` (the tray app) and `devin-tab-cli` - the developer binary that can apply/verify/restore patches (a regex signature engine, byte-identical to the Python patcher) and run the **daemon** standalone: a WebSocket router connecting tab frontends to their backend processes in any language;
- **`docs/daemon-protocol.md`** - the wire protocol specification (single source of truth);
- **`devin-tab-api.d.ts`** - TypeScript declarations for the whole SDK.

## Why this exists

Devin Desktop has **no extension API**. The session view offers a fixed set of built-in tabs (Progress, Browser, Files, Terminal, …), and there is no supported way to add your own tool panels. DevinTabAPI closes that gap: after patching, any plugin can register a new tab type that shows up in the **+** menu of the session tab strip, renders its own UI inside the tab panel, and can talk to a local backend process for heavy lifting - file watching, database access, streaming updates - in any programming language.


## ⚠️ Warning - read before use

> **This is an unofficial project, not affiliated with Cognition, not endorsed or supported by it.**
>
> - It works by **patching a proprietary client** on disk. You are modifying files inside the Devin Desktop installation. Use it **entirely at your own risk**.
> - **Any client update can break it.** Patches are tied to exact minified code strings; when Devin re-minifies or restructures the bundle, some anchors will stop matching. The patcher is designed to *safely skip* such cases (it never corrupts files - an unmatched anchor is reported, not forced), but the platform may partially or fully stop working until the signatures are updated.
> - Client updates usually **overwrite the patched files**, silently reverting everything - you will have to re-apply.
> - Backups (`.bak`) are created next to every modified file before the first modification, and `--restore` copies them back. Keep them.
> - Do not report bugs caused by this patching to Cognition support. When in doubt - restore the originals first.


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

1. The **patcher** locates the client's minified chunks and rewrites 14 exact-string anchors plus injects 1 bundle block (runtime and plugin code) - 15 patches total. The injected code is plain ES5 using only CSP-safe DOM APIs (the client enforces TrustedTypes: no `innerHTML`).
2. At runtime every plugin tab type gets the `dta_` prefix (`my-tab` becomes `dta_my-tab`). All patched client paths - key serializers, the menu filter, the tab visibility filter, the persistence whitelist, the render dispatcher - carry one rule: *types starting with `dta_` pass*.
3. The tab's frontend JavaScript runs inside the client's real renderer with full access to `context` - the six SDK modules.
4. When a plugin needs a backend, `context.rpc` talks to the **daemon** over `ws://127.0.0.1:8793`. The daemon spawns one child process per installed tab (from `~/.devin/tabs/<id>/devin-tab.json`) and routes JSON-RPC frames between frontends and backends. Backends speak newline-delimited JSON on stdio - implementable in any language.


## Quick start

### The zero-config path: DevinTab.exe (recommended for users)

1. Download **`DevinTab.exe`** from the [latest release](../../releases) and run it. No installer, no admin rights, no console window - just a small icon in the system tray next to the clock.
2. On first launch the app detects the client is not patched yet and asks to restart Devin Desktop. Confirm - it closes the client, applies all patches, starts it again and settles into the tray.
3. **That is the whole installation.** From then on the tray app hosts the daemon, watches the client installation for updates and silently re-applies the patch every time Devin Desktop updates itself. If a major client update breaks the patch anchors, the app downloads fresh signatures over the air and retries - the status line in the tray menu tells you what is happening.

The client works exactly as before - no debug flags, no special shortcuts. What is new in the session tab strip: the **+** menu now contains **Tabs Workshop** (always first) plus every installed plugin tab.

### The developer path: devin-tab-cli

If you want to hack on plugins or the platform itself, use the CLI instead - a single self-contained binary with no external dependencies. Build it once (see *Building core-rust* below) or grab a prebuilt one from the release, then:

```bat
devin-tab-cli.exe apply
```

Expected output: every line says `PATCHED`. If a rule shows neither a clean nor a patched state - the client build has changed since the signatures were written, see *Troubleshooting*. The CLI finds the client installation itself (there is `--path` for non-standard locations), creates `.bak` backups before the first modification, and every apply re-injects the fresh runtime and plugin code - iterating on a plugin is just another `apply`, no manual restore needed.

You can check what *would* happen before touching anything:

```bat
devin-tab-cli.exe verify
```

**Alternative: the Python patcher.** `core/patch.py` is the original reference implementation: useful if you want to read or edit the patching logic itself (it is one short file). Requires Python 3.8 or newer and uses exact string anchors instead of regex signatures:

```bat
py core\patch.py --apply
```

> **Note - installation path.** `core/patch.py` has an absolute path hardcoded at the top of the file (`ASSETS = ...`); adjust it for your machine if your username differs. The Rust CLI does not have this problem - it finds the installation itself.

### Verification

```bat
devin-tab-cli.exe status
```

Every entry should show `PATCHED`, plus `runtime bundle: injected`.

### Full restart of Devin Desktop

A reload (`Ctrl+R`) is **not enough** - Electron caches compiled modules in memory. Fully close the client and start it again - the usual way, no extra flags. Open a session, press **+** in the session tab strip: your plugin tabs will appear in the menu.

### Two places where tabs open

The client has two distinct surfaces for opening tabs, and they look nothing alike:

- **The** **`+`** **button in the session tab strip** - a small dropdown menu next to the open tabs.
- **The Alt+T quick-open window** - a separate floating box with a search field, where you can type either a page URL or a tab type.

Both surfaces are patched and show plugin tabs. If a tab is missing in one of them, try the other - it doubles as a quick check of which side the problem is on.

One peculiarity: the client developers rewrote the **+** menu and are rolling it out gradually, in waves. So its appearance can **change mid-session, with no restart**: one thing today, another an hour later, then back again. That is not a breakage and not the patch acting up - the server hands out different interface variants while the rollout runs. Both variants (old and new) are already covered by the patches, so plugin tabs should be visible in either. If they are not - that is a reason for an issue, noting which exact menu variant was on screen.

### Rollback / restore

```bat
devin-tab-cli.exe restore
```

or use **Restore Original Client (Unpatch)** in the tray menu. This copies every `.bak` back over the patched file, returning the client to its byte-exact original state. Restart the client afterwards.

### Daemon

The tray app hosts the daemon inside itself - if you use `DevinTab.exe`, nothing else needs to run. A standalone run is still possible for development:

```bat
core-rust\target\release\devin-tab-cli.exe daemon
```

The daemon listens on `ws://127.0.0.1:8793` and spawns backends for every tab installed in `%USERPROFILE%\.devin\tabs\`. Tabs without a backend work without the daemon too (their `context.rpc` calls will simply be rejected).


## Tray app (DevinTab.exe)

A background GUI application (`#![windows_subsystem = "windows"]` - no console window) living in the system notification area. It is self-sufficient on a clean machine: everything needed for the first patch is embedded in the binary and unpacked on demand, so users never have to download anything by hand.

Right-clicking the tray icon opens the menu:

| Item | What it does |
|---|---|
| `Status: Active (N tabs loaded)` | Non-clickable indicator. Also shows `Needs Signature Update` when the client has updated beyond the known anchors and the over-the-air signature update failed, or `Devin Desktop not found` on machines without the client. |
| `Re-apply Patch & Check Signatures` | Immediately runs the full re-check and re-patch cycle. |
| `Open Tabs Directory` | Opens `%USERPROFILE%\.devin\tabs` in Explorer - the folder where plugin tabs live. |
| `Restore Original Client (Unpatch)` | Full rollback from `.bak` backups - the client returns to its byte-exact original state. |
| `Start with Windows` | Checkbox - writes/removes the autostart entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. |
| `Restart Daemon & Backends` | Restarts the daemon and all plugin backend processes (useful after manually editing files inside a tab directory). |
| `Exit` | Cleanly stops the WebSocket server and every plugin backend process - a job object guarantees no orphaned child process survives even a hard crash of the tray app. |

**The auto-repatch watcher.** The app watches the client's `resources\app` directory. When a client update overwrites the patched bundles, the watcher waits a couple of seconds for the writes to settle and silently re-applies the patch - in most cases you will not even notice an update happened.

**Over-the-air signatures.** If a major client update invalidates the anchors, the app downloads the current `signatures.toml` from this repository and retries automatically. In normal operation manual updates are never needed.

**Single instance.** Launching a second copy is harmless - a system mutex keeps exactly one running instance.


## Tabs Workshop - installing tabs without restarting anything

The runtime ships with one built-in system tab - **Tabs Workshop** (`dta_workshop`) - which always sits as the first entry in the **+** menu of the session tab strip, above all user plugins. It is a plugin manager living inside the client itself:

- **Installed** - every tab found in `%USERPROFILE%\.devin\tabs`, with its version and backend status (`running` / `stopped`), an enable/disable toggle that starts and stops the tab (including its backend process) **without restarting the client**, a backend log viewer and an **Uninstall** button.
- **Discover** - a catalog fed by the GitHub search API: repositories are shown as cards (name, author, description, stars) with an **Install** button - or **Update** when the installed copy is older than the upstream release.

Installing, updating, enabling, disabling and removing tabs all happen **hot**: the daemon notifies the runtime about plugin changes, the runtime (re)evaluates the plugin frontend code on the fly, and the tab appears in the **+** menu - or disappears from it - without restarting Devin Desktop. In rare cases the menu needs to be closed and reopened once for a freshly installed type to show up.

A plugin repository is expected to contain a valid `devin-tab.json` manifest in its root (or in the root of the release archive); the workshop validates the manifest before anything is written to disk and cleanly rolls back if the freshly installed backend fails to start.


## Tab API reference

Plugins register once, at the top level of the file:

```js
window.DevinTabAPI.registerTab({
  id: 'my-tab',          // becomes the `dta_my-tab` tab type
  title: 'My Tab',       // shown in the strip and the + menu
  icon: '🚀',            // emoji/text, data:image/... URL or https image URL
  mount: function (container, context) {
    // build your UI inside `container` (DOM APIs only - see the CSP notes)
    return function cleanup() { /* optional, runs on unmount */ };
  },
  unmount: function () {} // optional alternative to returning cleanup
});
```

Registration notes:

- `icon` **must not** contain SVG markup or any string with `<`. The client enforces TrustedTypes CSP: *no HTML parsing at all* (`innerHTML`, `DOMParser`, `createContextualFragment`, `template.innerHTML` - all hard-blocked). Icons render either as a text/emoji span or as `<img>` for `data:image/…`, `http(s)://…` or image file URLs. For crisp icons use a small inline `data:image/svg+xml;base64,…` URL.
- The same CSP rule applies to your `mount()` code: build UI only through `document.createElement`, `textContent`, `appendChild`.
- `window.DevinTabAPI.unregisterTab(id)` removes a registration at runtime.

The `context` object passed to `mount()` carries the tab identity plus **six API modules**:

| Property      | Contents                                                          |
|---------------|-------------------------------------------------------------------|
| `context.id`      | your plugin id as registered (`my-tab`)                       |
| `context.tabType` | the full internal tab type (`dta_my-tab`)                     |
| `context.devinId` | the raw composite id of the session the window is showing     |
| `context.sessionId` | the same raw value, kept for compatibility                  |
| `context.chat`     | interaction with the chat input box                   |
| `context.tab`      | decorations of your tab in the strip                    |
| `context.session`  | session identity, mode, visibility lifecycle        |
| `context.ui`       | host color theme                                      |
| `context.rpc`      | JSON-RPC bridge to your backend through the daemon  |
| `context.commands` | global hotkeys                                        |

Every registration/subscription API returns an **unsubscribe function** - call it in your cleanup.

### `context.tab` - strip decorations

Decorates your tab's button in the session tab strip. The strip is rendered by the client through React and wipes foreign nodes on re-render, so the runtime re-applies decorations through a MutationObserver plus a periodic check - they survive, but may blink for a frame after heavy re-renders.

| Method | Signature | Description |
|---|---|---|
| `setStatus` | `setStatus(status: 'idle' \| 'running' \| 'error' \| 'done' \| null): void` | Colored status dot in the bottom-left corner of the tab: idle gray, running blue, error red, done green. Pass `null` to clear. |
| `setTitle` | `setTitle(title: string \| null): void` | Overrides the tab label text in the strip. Pass `null` to bring back the original title. |

### `context.chat` - chat input box

The session input box is a Slate.js contenteditable. Insertion uses the browser's native editing pipeline (`execCommand('insertText')`), so the client's React model picks the text up exactly as if the user had typed it.

| Method | Signature | Description |
|---|---|---|
| `insertPrompt` | `insertPrompt(text: string): void` | Insert text into the chat input **without sending**. Append-to-end semantics: the caret is first collapsed to the end of the field, so the user's existing input is preserved and your text lands after it. Does nothing if the field is not visible. |
| `sendMessage` | `sendMessage(text: string): Promise<void>` | Insert text, then send: clicks the send button when it appears, falling back to an Enter key event. The promise resolves after the attempt - it does not confirm delivery. |

### `context.session` - session identity and lifecycle

| Member | Type | Description |
|---|---|---|
| `id` | `string` (readonly) | The current session id. The runtime gets a composite `devinId` like `devin-acp/devin-cli/trusted-citizen` and returns its last segment, matching the session id in the client's local database. |
| `mode` | `'local' \| 'cloud' \| 'acp'` (readonly) | Session type, derived from the composite id prefix: `devin-acp…` gives `'acp'`, `devin-cloud…` gives `'cloud'`, everything else counts as `'local'`. |
| `workspacePath` | `string \| null` (readonly) | Local workspace path. Currently best-effort: always `null` (no reliable source found in the renderer). |
| `onSwitch` | `(cb) => unsubscribe` | Fires when the window switches to another session. The callback gets a snapshot of the new session. Detection is polling-based (1 s) on DOM/URL heuristics - expect up to a second of delay. |
| `onVisibilityChange` | `(cb) => unsubscribe` | Fires when your tab becomes visible or hidden, through an `IntersectionObserver`. The callback gets a boolean and also fires once immediately with the initial state. |

### `context.ui` - theme and notifications

| Member | Type | Description |
|---|---|---|
| `theme` | `'dark' \| 'light'` (readonly getter) | The current client theme. Detection order: `body.dark`/`body.light` class (the client's real mechanism), then `documentElement` classes and `data-theme` attributes, then the OS `prefers-color-scheme` media query. Computed live on every read. |
| `onThemeChange` | `(cb) => unsubscribe` | Fires when the detected theme changes. Tracked through a MutationObserver on `body`/`html` classes plus the OS media query. |
| `showToast` | `showToast(message: string, type?: 'info' \| 'success' \| 'warning' \| 'error'): void` | Shows a temporary notification card (toast) inside the client UI, styled after the host theme. Use sparingly - for events the user would otherwise miss, not as a logging channel. |

### `context.rpc` - bridge to the daemon

A JSON-RPC bridge to your tab's backend process, routed through the daemon at `ws://127.0.0.1:8793`. The runtime knows your tab id automatically, so you call short method names. The socket is a lazy singleton shared by all tabs: connects on first use, reconnects endlessly with exponential backoff (from 500 ms to 10 s), queues calls while offline and transparently re-sends all subscription registrations after every reconnect.

| Method | Signature | Description |
|---|---|---|
| `invoke` | `invoke(method: string, params?: any): Promise<any>` | Call a backend method. Resolves with the backend's `result` payload; rejects on daemon/backend errors, on the 30 s timeout, or if the connection dropped after the frame was sent. Frames sent while disconnected are queued and flushed on reconnect. Request ids are `fw-N` per connection. |
| `subscribe` | `subscribe(channel: string, cb: (payload) => void): unsubscribe` | Listen to a backend push channel (e.g. `'subagents:update'`). Multiple callbacks per channel are allowed. The returned function unsubscribes; when the last callback of a channel is removed, an `unsubscribe` frame is sent. |

Error objects carry `.code` / `.message` / `.data`. Daemon-generated codes: `-32001` unknown tab backend, `-32002` backend unavailable (crashed/restarting), `-32000` backend timeout. Exact frames see the *Daemon protocol* section below.

### `context.commands` - hotkeys

| Method | Signature | Description |
|---|---|---|
| `register` | `register(shortcut: string, title: string, handler: () => void): unregister` | Register a global shortcut, e.g. `'Alt+S'`, `'Ctrl+Shift+K'`. Modifiers must match **exactly** (pressing `Ctrl+Alt+S` does *not* trigger the `Alt+S` handler). Matching is done by a single capture-phase keydown listener; `preventDefault`/`stopPropagation` are applied to the handler automatically. On conflicts the first registration wins. Friendly aliases: `esc`, `space`, `del`, `enter`/`return`, arrows, `ctrl`/`control`, `alt`/`option`, `meta`/`cmd`/`win`. |

Example:

```js
var unregister = context.commands.register('Alt+S', 'Focus subagents tab', function () {
  context.chat.insertPrompt('Summarize this session');
});
// later, in cleanup: unregister();
```

### Notes on session and window lifecycle

There is no separate window-management module - windows belong to the client. What plugins get is *visibility* into the lifecycle: use `session.onVisibilityChange` to pause expensive rendering or polling while your tab is hidden, and `session.onSwitch` to reload data when the user switches sessions. The mount/unmount contract handles the rest: your cleanup from `mount()` runs when the tab panel is destroyed, and the client may remount you when the tab is reopened - so write `mount()` to be repeatable and idempotent.


## Daemon protocol

The daemon is a **router**, not a dumb proxy: frontends wrap calls in an envelope with the target tab id, the daemon strips the envelope before writing to the backend's stdin and relays responses back by request id. The full normative specification lives in [docs/daemon-protocol.md](docs/daemon-protocol.md); the essential frames:

**invoke** - frontend sends to the daemon:

```json
{"jsonrpc":"2.0","id":"fw-7","method":"invoke","params":{"tab":"subagents-tab","method":"subagents.list","params":{"sessionId":"abc"}}}
```

daemon writes to the backend's stdin (envelope stripped, id rewritten to a globally unique one across connections):

```json
{"jsonrpc":"2.0","id":"c0-fw-7","method":"subagents.list","params":{"sessionId":"abc"}}
```

backend answers the daemon, which forwards to the originating frontend:

```json
{"jsonrpc":"2.0","id":"fw-7","result":{"agents":[]}}
```

**subscribe** - registers the connection on a push channel:

```json
{"jsonrpc":"2.0","id":"fw-8","method":"subscribe","params":{"tab":"subagents-tab","channel":"subagents:update"}}
```

**push** - the backend emits a notification (no `id`); the daemon broadcasts it to every subscribed frontend:

```json
{"jsonrpc":"2.0","method":"push","params":{"tab":"subagents-tab","channel":"subagents:update","payload":{"sessionId":"abc","changed":[]}}}
```

**hello** - the first frame the daemon sends on connect:

```json
{"jsonrpc":"2.0","method":"hello","params":{"version":"0.1","tabs":["subagents-tab"]}}
```

Backend-side rules: newline-delimited JSON on stdout - one complete object per line, UTF-8; write exactly one response line per request `id`; notifications may interleave at any time; **never write anything to stdout except protocol frames** (logs go to stderr); exit promptly when stdin closes. The daemon restarts crashed backends with capped exponential backoff (from 1 s to 30 s).

### Installing a tab with a backend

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

`backend` is optional; `command` resolves relative to the manifest directory. The patcher reads the `entry` field when bundling frontends (falling back to `plugin.js` when there is no manifest).


## TypeScript types

[`devin-tab-api.d.ts`](devin-tab-api.d.ts) in the repository root is an ambient declarations file for the whole SDK. Drop it anywhere in your TypeScript project - no import needed - and `window.DevinTabAPI`, the `TabContext` interface and all module types become fully typed:

```ts
window.DevinTabAPI.registerTab({
  id: 'my-tab',
  title: 'My Tab',
  mount(container, context) {
    const theme = context.ui.theme;   // 'dark' | 'light'
    const id: string = context.session.id;
    context.rpc.invoke<{ agents: any[] }>('subagents.list', { sessionId: id })
      .then(r => r.agents.length);      // generic typing of the result
    return () => {};
  },
});
```

All SDK modules are typed as required in the declarations, but host versions may omit individual modules - do runtime checks (`if (context.rpc) …`) when writing defensive plugins.


## Building core-rust

The Rust crate builds the `devin-tab-cli` binary - the patcher engine plus the daemon:

```bat
cd core-rust
cargo build --release
```

The binary lands in `core-rust/target/release/devin-tab-cli.exe` with subcommands `apply`, `restore`, `status`, `verify`, `daemon` (see `--help`). `verify` checks every signature regex against the live client files without changing anything; `apply` produces output equivalent to the reference Python patcher - verified byte-for-byte on a live client installation: without injected sections the files are identical up to whitespace, and the injected runtime/plugin payloads match exactly. Repeated applies are byte-idempotent, so iterating on plugin code is just another `apply`.

Windows build notes:

- The project builds with the **GNU toolchain** (`rust-toolchain.toml` pins it). When building on Windows without MSVC, make sure the MinGW bin directory is in `PATH`, e.g. `PATH="/c/Users/<you>/mingw64/bin:$PATH"` in Git Bash, so the linker and `dlltool` are found.
- **`tokio-tungstenite` is pinned exactly to `=0.26.0` - do not upgrade it and do not run `cargo update` blindly.** Versions starting with 0.26.2 pull in `rand 0.9`, which pulls in `getrandom 0.3`, which uses raw-dylib linking that needs tools missing on plain Windows machines with the GNU toolchain; the build breaks. `tungstenite =0.26.0` is pinned for the same reason. Treat the pin as load-bearing.

Development helpers in the crate: `validate.py` (signature regression checks against the original backups) and `tests-daemon/` (end-to-end daemon tests with a mock backend - see `tests-daemon/README.md`).


## Writing your own tab

A complete minimal plugin:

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

Step by step:

1. **Create the plugin folder** `plugins/hello-world-tab/` next to the patcher and put the file there as `plugin.js` (or use a `devin-tab.json` manifest with an `entry` field).
2. **Remember the CSP.** Everything is DOM APIs: `createElement`/`textContent`/`appendChild`. Never use `innerHTML`: the client's TrustedTypes policy will throw, and your tab will not render.
3. **Re-apply the patches.** The patcher bundles plugin code into the client at patch time: `devin-tab-cli.exe apply` strips the previous injection and injects fresh plugin code in its place (byte-idempotent - repeated applies do not bloat the file). Then **fully restart** the client.
4. **Open your tab** from the **+** menu of any session tab strip. The patcher statically weaves your `dta_<id>` type into the client's menu catalog at patch time, so the menu sees it from the first frame - no runtime race.
5. **Iterate.** There are two workflows. For a tab installed in `~/.devin/tabs/` (the Tabs Workshop layout), edit the frontend file in place and toggle the tab off/on in the workshop - the runtime will re-evaluate the plugin hot, without restarting the client. For a statically bundled plugin (the `plugins/` folder next to the patcher), re-apply the patches and fully restart the client - the static copy is baked into the bundle at patch time.
6. **Add a backend** when you need one: drop a manifest plus an executable into `~/.devin/tabs/<id>/`, run `devin-tab-cli daemon` and use `context.rpc.invoke` / `context.rpc.subscribe`. Your backend can be written in anything that can read stdin and write stdout - the protocol is newline-delimited JSON.

Styling tips: adapt to the host by reading `context.ui.theme` once and subscribing to `onThemeChange`; prefer the client's own CSS variables (`--popover`, `--foreground`, `--border`, …) with hard fallback values - then your tab restyles automatically when the user switches themes.


## Troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| `!! ANCHOR NOT FOUND` lines during apply | The client updated; minified names/structure changed | The patcher safely skips such spots - nothing is corrupted. Restore the originals, update the signatures (by re-scouting the client chunks) or pin the client version. |
| Tab missing from the **+** menu | Client not fully restarted; plugin was not in `plugins/` at patch time | Fully close and restart the client (a window reload is not enough). Re-run `--apply` with the plugin in place. |
| Tab opens but shows `no plugin registered` | Stale frontend bundle - plugin added after patching | Re-apply and restart. |
| Tab renders once and dies / content is empty | Plugin used `innerHTML`/SVG strings - TrustedTypes CSP violation | Rewrite rendering to DOM APIs only; use emoji or `data:image/` icons. |
| `rpc` calls always reject | Daemon not running, or the tab has no backend installed | Start `devin-tab-cli daemon`; check that `%USERPROFILE%\.devin\tabs\<id>\devin-tab.json` exists with a correct `backend.command`. |
| Backend push messages not arriving | Subscription race or daemon restart | Nothing to fix in your code - the runtime re-sends subscriptions on every reconnect. Check that the backend writes NDJSON frames **with no garbage in stdout** (any non-JSON line breaks the stream). |
| Backend method returns `-32001` | No backend registered for this tab id | Check that the manifest `id` matches the plugin `id` exactly. |
| Patching worked, then everything reverted | The client auto-updated and overwrote its files | With the tray app this heals itself within seconds. With the CLI, re-run `--apply`. |
| Tab shows «daemon unavailable» though the daemon is clearly running | The tab is *disabled* - its backend is stopped, so the daemon has nowhere to route | Open the Installed section in Tabs Workshop and flip the toggle on. The disabled state persists across restarts by design. |
| A disabled tab never re-enables itself | Enabling is an explicit action: either the workshop toggle or deleting `disabled.marker` inside the tab folder | Same as above; if enabling fails, the tab backend most likely exits instantly on startup - check its log from the workshop. |
| Tray status stuck on `Needs Signature Update` | A major client update invalidated the anchors and the over-the-air signature update failed | Check connectivity to GitHub, then `Re-apply Patch & Check Signatures`. If that does not help - the signatures in the repository need an update, open an issue. |
| Hot-installed tab missing from the **+** menu | The client's menu cache sometimes lags behind dynamic registrations | Close and reopen the **+** menu once; if it is still missing - use `Restart Daemon & Backends` in the tray menu. |
| The **+** menu appearance changes on its own, mid-session | Server-side gradual rollout of the redesigned menu: the client is flipped between the old and new variant remotely | Not a breakage - nothing to do. Both variants are covered by the patches, plugin tabs are visible in either. You can also check via the Alt+T window - it reads the shared catalog and always works. |
| Tabs missing from the new variant of the **+** menu (with Search/Changes/Previews items), but present in Alt+T | Signatures too old - the new menu is only covered starting with v0.1.4 | Update the signatures (`Re-apply Patch & Check Signatures` in the tray) or install the latest release, then fully restart the client. |
| `cargo build` fails on Windows in `getrandom`/`raw-dylib` | `tokio-tungstenite` was raised above `=0.26.0` | Restore the exact pin, `cargo update -p tokio-tungstenite --precise 0.26.0`, rebuild. |


## Contributing

Issues and pull requests are welcome. Ground rules:

- **Comments, documentation and commit messages are in English.**
- Never commit client chunks, `.bak` files or any proprietary Devin Desktop code - this repository contains only our patches and tooling.
- When a client update breaks anchors: re-scout the chunk, update the anchor in `core/patch.py` **and** the corresponding regex in `core-rust/signatures.toml`, and keep the golden-test invariant (Rust output byte-identical to Python output).
- The daemon protocol is versioned (`"version":"0.1"` in the hello frame). Breaking changes bump the version and must be documented in `docs/daemon-protocol.md` first - it is the single source of truth.

## License

[GPL-3.0](LICENSE) - Copyright (C) 2025 TheFirstyForever.
