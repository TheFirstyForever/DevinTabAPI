Patch release: fixes mutual eviction of plugin tabs.

Previously, opening one plugin tab (e.g. Tabs Workshop) would close another open plugin tab (e.g. Subagents) and vice versa — all `dta_` tabs shared the same internal preview category and replaced each other. Each plugin tab type now gets its own category, so any number of plugin tabs coexist in the tab panel.

**Upgrade:** download the new `DevinTab.exe` and run it — the watcher re-patches the client automatically — then fully restart Devin Desktop.

**Assets:**
- `DevinTab.exe` — zero-config system tray app (recommended)
- `devin-tab-cli.exe` — command-line interface for developers
- `signatures.toml` — patch signature database
