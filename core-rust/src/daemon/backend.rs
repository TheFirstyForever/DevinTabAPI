//! Backend process supervision: spawn with piped stdio, forward stderr to the
//! daemon log, route stdout NDJSON lines, restart forever on death with
//! capped exponential backoff (1s → 2s → 4s → … → 30s).

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::watch;

use super::manifest::BackendTarget;
use super::router::Router;
use super::{dlog, push_message};

const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// If an incarnation survived at least this long, the backoff resets —
/// the crash loop detector only punishes rapid crashers.
const STABLE_UPTIME: Duration = Duration::from_secs(60);

/// Start one supervisor for a backend unless another supervisor for the same
/// tab is still active or stopping. Returns false in that race case.
pub fn start_supervisor(target: BackendTarget, router: Arc<Router>) -> bool {
    let Some(stop_rx) = router.prepare_backend_start(&target.id) else {
        return false;
    };
    tokio::spawn(supervise(target, router, stop_rx));
    true
}

/// Supervision loop: restart on crash, but exit cleanly when the router asks
/// us to stop (workshop toggle/uninstall). The stop watch also interrupts
/// crash-backoff sleep, so stop requests do not wait up to 30 seconds.
async fn supervise(target: BackendTarget, router: Arc<Router>, mut stop_rx: watch::Receiver<bool>) {
    let tab = target.id.clone();
    let mut backoff = BACKOFF_START;

    loop {
        if *stop_rx.borrow() {
            break;
        }
        let started = Instant::now();
        match spawn_backend(&target) {
            Ok(mut child) => {
                let pid = child.id().unwrap_or(0);
                dlog!("[backend {tab}] spawned pid {pid}");

                // One pipe per incarnation: its tap in-flight accounting
                // must never leak across process restarts.
                let (cmd_tx, cmd_rx) = super::router::backend_pipe();
                router.set_backend_process(&tab, pid, cmd_tx);

                spawn_stdin_writer(tab.clone(), cmd_rx, child.stdin.take().expect("stdin piped"));
                spawn_stdout_reader(tab.clone(), child.stdout.take().expect("stdout piped"), router.clone());
                spawn_stderr_forwarder(tab.clone(), child.stderr.take().expect("stderr piped"), target.workdir.clone());

                let mut stopped_by_request = false;
                tokio::select! {
                    wait_result = child.wait() => {
                        match wait_result {
                            Ok(status) => dlog!("[backend {tab}] exited with {status}"),
                            Err(error) => dlog!("[backend {tab}] wait failed: {error}"),
                        }
                    }
                    changed = stop_rx.changed() => {
                        stopped_by_request = true;
                        if changed.is_err() {
                            dlog!("[backend {tab}] stop channel closed, shutting down");
                        } else {
                            dlog!("[backend {tab}] stop requested, killing pid {pid}");
                        }
                        if let Err(error) = child.kill().await {
                            dlog!("[backend {tab}] kill failed (already dead?): {error}");
                        }
                        match child.wait().await {
                            Ok(status) => dlog!("[backend {tab}] stopped with {status}"),
                            Err(error) => dlog!("[backend {tab}] wait after kill failed: {error}"),
                        }
                    }
                }
                router.clear_backend_process(&tab, pid);
                if stopped_by_request {
                    break;
                }
            }
            Err(error) => {
                dlog!("[backend {tab}] spawn failed: {error}");
            }
        }

        if started.elapsed() >= STABLE_UPTIME {
            backoff = BACKOFF_START;
        }
        dlog!("[backend {tab}] restarting in {}s", backoff.as_secs_f64());
        let stop_during_backoff = tokio::select! {
            _ = tokio::time::sleep(backoff) => false,
            changed = stop_rx.changed() => {
                let _ = changed;
                true
            }
        };
        if stop_during_backoff || *stop_rx.borrow() {
            break;
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }

    router.mark_backend_supervisor_stopped(&tab);
    dlog!("[backend {tab}] supervisor stopped");
}

fn spawn_backend(target: &BackendTarget) -> std::io::Result<Child> {
    let mut command = tokio::process::Command::new(&target.program);
    command
        .args(&target.args)
        .current_dir(&target.workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    // Windows: never let a console window flash for backend processes.
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command.spawn()
}

/// Owns the backend's stdin; writes NDJSON lines queued by the router.
/// Rpc and tap lines are written identically and in queue order — the
/// delivery class only matters for the in-flight accounting, which the
/// receiver side of the pipe maintains on recv.
fn spawn_stdin_writer(tab: String, mut rx: super::router::BackendRx, mut stdin: ChildStdin) {
    tokio::spawn(async move {
        while let Some(item) = rx.recv().await {
            let mut bytes = item.into_line().into_bytes();
            bytes.push(b'\n');
            if let Err(error) = stdin.write_all(&bytes).await {
                dlog!("[backend {tab}] stdin write failed (process died?): {error}");
                break;
            }
        }
        // Dropping stdin closes the pipe — a well-behaved backend exits on EOF.
    });
}

/// Reads backend stdout line by line and routes each NDJSON message:
/// responses (have "id") back to the originating connection, notifications
/// (have "method") broadcast as pushes to subscribers.
fn spawn_stdout_reader(tab: String, stdout: ChildStdout, router: Arc<Router>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => handle_backend_line(&tab, &line, &router),
                Ok(None) => break, // EOF: process exited
                Err(error) => {
                    dlog!("[backend {tab}] stdout read error: {error}");
                    break;
                }
            }
        }
    });
}

fn handle_backend_line(tab: &str, line: &str, router: &Arc<Router>) {
    let line = line.trim_end_matches('\r');
    if line.trim().is_empty() {
        return;
    }

    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            // Never log the payload itself — it may be huge or sensitive.
            dlog!("[backend {tab}] malformed JSON line ({} bytes), ignoring", line.len());
            return;
        }
    };
    let Value::Object(mut obj) = value else {
        dlog!("[backend {tab}] non-object message, ignoring");
        return;
    };

    if obj.contains_key("id") {
        // Response: the id is the rewritten one; map it back and deliver
        // only to the originating connection.
        let rewritten = obj.get("id").and_then(Value::as_str).map(str::to_string);
        let Some(rewritten) = rewritten else {
            dlog!("[backend {tab}] response with non-string id, dropping");
            return;
        };
        match router.take_pending(&rewritten) {
            Some(pending) => {
                obj.insert("id".to_string(), pending.original_id);
                match serde_json::to_string(&Value::Object(obj)) {
                    Ok(text) => router.send_to_conn(pending.conn_id, text),
                    Err(error) => dlog!("[router] failed to re-serialize response: {error}"),
                }
            }
            None => {
                dlog!("[backend {tab}] response for unknown/expired id '{rewritten}', dropping");
            }
        }
    } else if let Some(method) = obj.get("method").and_then(Value::as_str).map(str::to_string) {
        if method == "ready" {
            // Optional backend handshake — informational only, never a push.
            dlog!("[backend {tab}] ready handshake received");
            return;
        }
        // Notification: the method name IS the channel name.
        let payload = obj.get("params").cloned().unwrap_or(Value::Null);
        let subscribers = router.subscribers(tab, &method);
        if subscribers.is_empty() {
            return;
        }
        let message = push_message(tab, &method, payload);
        for conn_id in subscribers {
            router.send_to_conn(conn_id, message.clone());
        }
    } else {
        dlog!("[backend {tab}] message with neither id nor method, ignoring");
    }
}

/// Name of the per-backend log file inside the plugin directory.
pub(crate) const BACKEND_LOG_FILE: &str = "backend.log";
/// Cap for the on-disk log: past this size the file is recreated —
/// backends may log forever, the disk may not.
const BACKEND_LOG_CAP_BYTES: u64 = 256 * 1024;

/// Forward backend stderr lines into the daemon log (length-capped) and tee
/// them into `<workdir>/backend.log` so the workshop can show them on demand.
/// The file survives incarnations — crash output lands before the restart.
fn spawn_stderr_forwarder(tab: String, stderr: ChildStderr, workdir: std::path::PathBuf) {
    tokio::spawn(async move {
        let log_path = workdir.join(BACKEND_LOG_FILE);
        let mut written = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
        let mut lines = BufReader::new(stderr).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    let capped: String = line.chars().take(500).collect();
                    dlog!("[backend {tab} stderr] {capped}");
                    if written > BACKEND_LOG_CAP_BYTES {
                        let _ = std::fs::remove_file(&log_path);
                        written = 0;
                    }
                    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
                        use std::io::Write;
                        let _ = writeln!(file, "{capped}");
                        written += capped.len() as u64 + 1;
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
    });
}
