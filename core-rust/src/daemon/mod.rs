//! The `daemon` command: WebSocket router between Devin Desktop frontends
//! and per-tab backend processes. Protocol: docs/daemon-protocol.md v0.1.

mod backend;
mod manifest;
mod plugins_watcher;
mod router;
mod workshop;
mod ws;

/// Sidecar marker meaning a plugin is disabled. The author manifest is never mutated.
pub(crate) const DISABLED_MARKER_FILE: &str = "disabled.marker";

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Instant;

use anyhow::Result;
use serde_json::{json, Value};

/// Daemon start time, for compact relative timestamps in the log.
static T0: OnceLock<Instant> = OnceLock::new();

pub fn elapsed_secs() -> f64 {
    T0.get().map(|t0| t0.elapsed().as_secs_f64()).unwrap_or(0.0)
}

/// Daemon log line: `[t+012.345s] message`. stderr only, never payloads.
macro_rules! dlog {
    ($($arg:tt)*) => {
        eprintln!("[t+{:07.3}s] {}", $crate::daemon::elapsed_secs(), format!($($arg)*))
    };
}
pub(crate) use dlog;

/// Serialize a JSON-RPC error frame with the original frontend id.
pub fn error_message(id: &Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
    .to_string()
}

/// Serialize a push broadcast frame for one backend notification.
pub fn push_message(tab: &str, channel: &str, payload: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "push",
        "params": {
            "tab": tab,
            "channel": channel,
            "payload": payload,
        }
    })
    .to_string()
}

/// Entry point for `devin-tab-cli daemon` (called from sync main).
pub fn run() -> Result<()> {
    T0.set(Instant::now()).ok();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("daemon")
        .build()?;
    runtime.block_on(async_main())
}

async fn async_main() -> Result<()> {
    let tabs_dir = tabs_dir();
    dlog!("[daemon] starting, tabs dir: {}", tabs_dir.display());

    let targets: Vec<_> = manifest::scan(&tabs_dir)
        .into_iter()
        .filter(|target| {
            let disabled = target.workdir.join(DISABLED_MARKER_FILE).is_file();
            if disabled {
                dlog!("[daemon] backend '{}' disabled by sidecar marker — not spawning", target.id);
            }
            !disabled
        })
        .collect();
    if targets.is_empty() {
        dlog!("[daemon] no backends found — running with zero tabs");
    }

    let tab_ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
    let router = Arc::new(router::Router::new(&tab_ids));

    // Bind before spawning anything: if the port is taken the daemon must
    // exit cleanly with a clear error instead of orphaning backends.
    let listener = tokio::net::TcpListener::bind(ws::BIND_ADDR).await.map_err(|error| {
        anyhow::anyhow!("cannot bind ws://{}: {error} — is another daemon instance already running?", ws::BIND_ADDR)
    })?;
    dlog!("[ws] listening on ws://{}", ws::BIND_ADDR);

    for target in targets {
        // Slots were just created empty above, so the first start always succeeds.
        backend::start_supervisor(target, router.clone());
    }

    // Hot-reload trigger: edits to installed plugin files broadcast
    // plugins:changed, frontends re-pull and re-evaluate without a client
    // restart. Best-effort — the workshop RPC broadcasts still cover
    // install/toggle/uninstall if watching itself fails.
    let _plugins_watcher = {
        let _ = std::fs::create_dir_all(&tabs_dir);
        let watcher_router = router.clone();
        match plugins_watcher::start(tabs_dir.clone(), move || {
            workshop::broadcast_plugins_changed(&watcher_router, "fs-change", "*");
        }) {
            Ok(watcher) => {
                dlog!("[daemon] plugins watcher active on {}", tabs_dir.display());
                Some(watcher)
            }
            Err(error) => {
                dlog!("[daemon] plugins watcher unavailable: {error} — hot reload on file edits disabled");
                None
            }
        }
    };

    // Accept loop forever.
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                dlog!("[ws] connection from {peer}");
                tokio::spawn(ws::handle_connection(stream, router.clone()));
            }
            Err(error) => {
                dlog!("[ws] accept failed: {error}");
            }
        }
    }
}

/// The tabs directory: `~/.devin/tabs`, overridable with DEVIN_TABS_DIR
/// (used by the integration tests so they don't touch the real home).
pub(crate) fn tabs_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("DEVIN_TABS_DIR") {
        return PathBuf::from(override_dir);
    }
    home_dir().join(".devin").join("tabs")
}

fn home_dir() -> PathBuf {
    // Windows first: USERPROFILE is always set in interactive sessions.
    if let Some(home) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(home);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home);
    }
    // Practically unreachable; relative paths will make the scan fail loudly.
    PathBuf::from(".")
}
