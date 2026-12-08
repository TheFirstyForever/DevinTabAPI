# Changelog

All notable changes to DevinTabAPI are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/), versioning follows [SemVer](https://semver.org/).

## [0.1.5] - 2026-12-08

### Fixed
- First launch no longer silently does nothing when Devin Desktop is not running:
  the bootstrap used to offer patching only with the client already up, so the most
  natural order for a new user — install DevinTab first, open the client later —
  produced neither a dialog nor a patch. A stopped client is now patched immediately
  without any restart prompt, followed by a single setup confirmation.
- Client restart during patching is now a real cold start: instead of a fixed 3s
  sleep, the tray waits until every Devin.exe process has actually exited (up to
  10s) before touching the files, so the patch can no longer race a half-dead
  client still holding the old build in memory.

## [0.1.4] - 2026-12-03

### Fixed
- Plugin tabs visible in the redesigned add-tab dropdown again: the client update
  replaced the menu with a new component that drops any type outside two hardcoded
  Sets before rendering and blocks them in the click handler. New rules 17-19
  append registered plugin types to the menu type list and let them pass both gates.
- Blob-based module loading for plugin code: network-delivered plugin bundles now
  execute as blob module imports, which passes the client security policy that
  silently rejected direct evaluation.

## [0.1.3] - 2026-12-01

### Fixed
- Slim `zip` dependency for portable Windows builds (no bzip2/dlltool linkage issues).

## [0.1.2] - 2026-12-01

### Fixed
- Runtime injection adapted for Devin Desktop 1.141.2: injection target moved into the
  render dispatcher chunk, JSX runtime namespace resolved dynamically instead of hardcoding.
- Signature set updated for the reworked tab system; obsolete rules 06/09 retired
  (new generic tab menu made them unnecessary).

## [0.1.1] - 2026-12-01

### Fixed
- Tabs no longer evict each other: mutual eviction bug in tab persistence resolved.

### Added
- Live subagent streaming: ACP transport tap forwards real-time `session/update`
  frames through the daemon to tab backends, with batching and enforced size limits.
- Subagents tab auto-refresh heartbeat (500 ms) with content fingerprinting.

## [0.1.0] - 2026-11-30

### Added
- Initial public release: regex-signature binary patcher for Devin Desktop,
  `window.DevinTabAPI` runtime, tab type catalog/render/persistence patches,
  system tray daemon with WebSocket backend protocol, Tabs Workshop.
