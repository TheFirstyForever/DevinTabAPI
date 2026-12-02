// subagents-tab backend: reads Devin's local sessions.db and streams subagent
// activity over NDJSON JSON-RPC on stdin/stdout. See docs/daemon-protocol.md.
//
// stdout carries ONLY protocol lines; all logging goes to stderr.

mod db;
mod live;
mod rpc;
mod watcher;

use serde_json::json;
use tokio::sync::mpsc;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    eprintln!(
        "[subagents-tab] starting; db={} (exists={})",
        db::db_path().display(),
        db::db_path().exists()
    );

    // The Scanner owns the sqlite+live merge. Build its initial snapshot before
    // the ready handshake so the first subagents.list RPC cannot observe an
    // empty read model while the suppressed initial diff is still being built.
    let read_model = watcher::SharedReadModel::new();
    let scanner_state = watcher::initial_scanner(read_model.clone()).await;

    // single writer for everything that goes to stdout
    let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(rpc::stdout_loop(out_rx));

    // optional ready handshake: first protocol line, per daemon-protocol.md §5
    let ready = json!({
        "jsonrpc": "2.0",
        "method": "ready",
        "params": { "name": "subagents-tab", "version": "0.1.0" },
    });
    let _ = out_tx.send(ready.to_string());

    // live ACP frames arrive on stdin and are forwarded into the scanner actor,
    // which is the single owner of db state + live overlay merging
    let (tap_tx, tap_rx) = mpsc::unbounded_channel::<serde_json::Value>();

    // fs watcher + scanner: pushes subagents:update notifications
    let scanner = tokio::spawn(watcher::run(out_tx.clone(), tap_rx, scanner_state));

    // stdin request loop in the main task; when it ends (stdin closed) we exit promptly
    rpc::stdin_loop(out_tx, tap_tx, read_model).await;

    scanner.abort();
    writer.abort();
    eprintln!("[subagents-tab] exited");
}
