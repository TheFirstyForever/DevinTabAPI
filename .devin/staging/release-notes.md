## DevinTabAPI v0.1.0 — first public release

A plugin platform that adds a custom-tab extension system to the Devin Desktop client, plus a zero-config system tray app that keeps everything working across client updates.

### What is in the box

- **`DevinTab.exe`** — the zero-config system tray application. Download, run, confirm one restart of Devin Desktop — done. It patches the client, hosts the daemon, silently re-applies the patch after every client update, and refreshes patch signatures over the air. No console window, no installer, no administrator rights.
- **`devin-tab-cli.exe`** — the developer binary: `apply` / `verify` / `status` / `restore` / `daemon` subcommands for manual control.
- **`signatures.toml`** — the patch signature database, also fetched over the air by the tray app.

### Platform highlights

- **Tabs Workshop** — a built-in system tab inside the client (always first in the **+** menu): install, update, enable, disable and uninstall plugin tabs **without restarting Devin Desktop**. Includes a Discover catalog fed by GitHub search.
- **Dynamic plugin loading** — tab frontends are (re)evaluated hot when the daemon reports plugin changes.
- **Toast notifications** — plugins can surface transient notification cards styled after the host theme.
- **Any-language backends** — one backend process per tab, newline-delimited JSON over stdio, supervised and restarted by the daemon.

### Warning

Unofficial project, not affiliated with Cognition. Works by patching the proprietary client on disk — any client update can break it (the tray app is designed to heal exactly that). Use at your own risk; see the README for the full warning.

### Requirements

Windows 10/11, Devin Desktop installed. Everything else is embedded or downloaded automatically.
