//! DevinTab.exe — the zero-config system tray companion for Devin Desktop.
//!
//! This binary shares the patcher/daemon codebase with devin-tab-cli by
//! pulling the same module files in through #[path] includes (the crate has
//! no lib target, and the CLI binary must stay untouched by the tray work).

#![windows_subsystem = "windows"]

#[path = "../autostart.rs"]
mod autostart;
#[path = "../backup.rs"]
mod backup;
#[path = "../bundle.rs"]
mod bundle;
#[path = "../daemon/mod.rs"]
mod daemon;
#[path = "../locate.rs"]
mod locate;
#[path = "../patcher.rs"]
mod patcher;
#[path = "../signatures.rs"]
mod signatures;
#[path = "../tray.rs"]
mod tray;
#[path = "../watcher.rs"]
mod watcher;

fn main() {
    tray::run();
}
