//! Shared routing state: connections, backend liveness, pending invokes,
//! subscriptions. Everything is synchronous and non-blocking; no lock is
//! ever held across an `.await`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{mpsc, watch};

use super::dlog;

/// Outbound text frames towards a frontend connection.
pub type ConnTx = mpsc::UnboundedSender<String>;

/// Maximum tap bytes one backend stdin queue may hold in flight before new
/// tap events are dropped for that backend. Telemetry loss is deliberate
/// here: a backend that stopped reading stdin must never blow up daemon
/// memory. Invoke/RPC lines are NOT accounted and never dropped.
///
/// Sized with headroom over the per-call input cap (`ACP_TAP_MAX_BYTES` in
/// ws.rs = 2 MiB), so one maximum-size batch always fits an empty queue,
/// while a fully stuck backend can cost at most ~4 MiB of queued telemetry.
pub const TAP_INFLIGHT_BUDGET_BYTES: usize = 4 * 1024 * 1024; // 4 MiB

/// One NDJSON line queued for a backend's stdin, tagged by delivery class.
pub enum BackendLine {
    /// Invoke/RPC traffic — never dropped once accepted by the queue.
    Rpc(String),
    /// acp-tap telemetry — accounted in the per-backend in-flight byte
    /// budget; new events are dropped when the backend falls behind.
    Tap(String),
}

impl BackendLine {
    /// The NDJSON payload regardless of delivery class.
    pub fn into_line(self) -> String {
        match self {
            BackendLine::Rpc(line) | BackendLine::Tap(line) => line,
        }
    }
}

/// Result of attempting to queue one tap event for a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapOutcome {
    /// The event is queued for the backend's stdin.
    Accepted,
    /// In-flight byte budget exhausted — the event was dropped, nothing queued.
    Dropped,
    /// The channel is closed (backend incarnation dead).
    Closed,
}

/// Sender half of a backend stdin pipe. Clones share the same channel and
/// the same in-flight tap byte accounting.
#[derive(Clone)]
pub struct BackendTx {
    tx: mpsc::UnboundedSender<BackendLine>,
    tap_in_flight: Arc<AtomicUsize>,
    tap_budget: usize,
}

/// Receiver half of a backend stdin pipe; owned by the stdin writer task.
pub struct BackendRx {
    rx: mpsc::UnboundedReceiver<BackendLine>,
    tap_in_flight: Arc<AtomicUsize>,
}

/// Create the stdin pipe for one backend incarnation with the production
/// tap budget. A fresh pipe must be created per incarnation so the in-flight
/// accounting never leaks across process restarts.
pub fn backend_pipe() -> (BackendTx, BackendRx) {
    backend_pipe_with_budget(TAP_INFLIGHT_BUDGET_BYTES)
}

/// Same as `backend_pipe` with an explicit tap budget — for tests.
pub fn backend_pipe_with_budget(tap_budget: usize) -> (BackendTx, BackendRx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let tap_in_flight = Arc::new(AtomicUsize::new(0));
    (
        BackendTx {
            tx,
            tap_in_flight: tap_in_flight.clone(),
            tap_budget,
        },
        BackendRx { rx, tap_in_flight },
    )
}

impl BackendTx {
    /// Queue an invoke/RPC line. These are never dropped for backpressure
    /// reasons; `Err(())` only means the backend incarnation is already dead.
    pub fn send_rpc(&self, line: String) -> Result<(), ()> {
        self.tx.send(BackendLine::Rpc(line)).map_err(|_| ())
    }

    /// Queue one tap event, or drop it when the backend is behind. Bytes are
    /// accounted before the budget check (fetch-add first) so concurrent
    /// senders can never collectively overshoot by more than one batch each.
    pub fn send_tap(&self, line: String) -> TapOutcome {
        let bytes = line.len();
        let in_flight = self.tap_in_flight.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if in_flight > self.tap_budget {
            self.tap_in_flight.fetch_sub(bytes, Ordering::Relaxed);
            return TapOutcome::Dropped;
        }
        match self.tx.send(BackendLine::Tap(line)) {
            Ok(()) => TapOutcome::Accepted,
            Err(_) => {
                self.tap_in_flight.fetch_sub(bytes, Ordering::Relaxed);
                TapOutcome::Closed
            }
        }
    }
}

impl BackendRx {
    /// Receive the next queued line. Tap bytes leave the in-flight accounting
    /// here: the queue no longer holds them, so the budget is released even
    /// though the writer task briefly owns the string.
    pub async fn recv(&mut self) -> Option<BackendLine> {
        let item = self.rx.recv().await?;
        if let BackendLine::Tap(line) = &item {
            self.tap_in_flight.fetch_sub(line.len(), Ordering::Relaxed);
        }
        Some(item)
    }

    /// Non-blocking receive, same accounting as `recv`. Used in tests.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Result<BackendLine, mpsc::error::TryRecvError> {
        let item = self.rx.try_recv()?;
        if let BackendLine::Tap(line) = &item {
            self.tap_in_flight.fetch_sub(line.len(), Ordering::Relaxed);
        }
        Ok(item)
    }
}

pub struct PendingInvoke {
    pub conn_id: u64,
    pub original_id: Value,
}

pub enum InvokeRoute {
    /// Backend exists and is alive; forward this line to its stdin channel.
    Ready { rewritten_id: String, cmd_tx: BackendTx },
    /// No backend configured for this tab at all (-32001).
    UnknownBackend,
    /// Backend configured but crashed / restarting (-32002).
    Unavailable,
}

struct BackendSlot {
    cmd_tx: Option<BackendTx>,
    pid: Option<u32>,
    supervisor_active: bool,
    stop_tx: Option<watch::Sender<bool>>,
    /// True once an overflow drop was logged for the current incident;
    /// cleared when a tap is accepted again, so recovery re-arms the log.
    tap_overflow_logged: bool,
}

impl BackendSlot {
    fn new() -> Self {
        Self {
            cmd_tx: None,
            pid: None,
            supervisor_active: false,
            stop_tx: None,
            tap_overflow_logged: false,
        }
    }
}

/// Point-in-time backend process state exposed to daemon-local RPC methods.
#[derive(Clone, Debug)]
pub struct BackendStatus {
    /// A child process is currently owned by the supervisor.
    pub running: bool,
    /// OS process id while running.
    pub pid: Option<u32>,
    /// Supervisor task exists (including crash-backoff periods).
    pub supervisor_active: bool,
}

#[derive(Default)]
struct RouterState {
    next_conn_id: u64,
    connections: HashMap<u64, ConnTx>,
    backends: HashMap<String, BackendSlot>,
    /// rewritten id -> invoke awaiting a backend response
    pending: HashMap<String, PendingInvoke>,
    /// (tab, channel) -> subscribed connection ids
    subscriptions: HashMap<(String, String), HashSet<u64>>,
}

pub struct Router {
    state: Mutex<RouterState>,
}

impl Router {
    pub fn new(configured_tab_ids: &[String]) -> Self {
        let mut backends = HashMap::new();
        for id in configured_tab_ids {
            backends.insert(id.clone(), BackendSlot::new());
        }
        Self {
            state: Mutex::new(RouterState {
                backends,
                ..RouterState::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RouterState> {
        // Poisoning cannot happen in practice: no panics while holding the
        // lock (all operations are plain map edits). Recovering is correct
        // anyway — the state itself is never logically inconsistent.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    // ---- connections -------------------------------------------------

    /// Register a new frontend connection, returns its id.
    pub fn add_connection(&self, tx: ConnTx) -> u64 {
        let mut state = self.lock();
        state.next_conn_id += 1;
        let conn_id = state.next_conn_id;
        state.connections.insert(conn_id, tx);
        conn_id
    }

    /// Drop a connection: its subscriptions die with it and its pending
    /// invokes are purged (they time out client-side, per spec).
    pub fn remove_connection(&self, conn_id: u64) {
        let mut state = self.lock();
        state.connections.remove(&conn_id);
        for subs in state.subscriptions.values_mut() {
            subs.remove(&conn_id);
        }
        state.subscriptions.retain(|_, subs| !subs.is_empty());
        state.pending.retain(|_, pending| pending.conn_id != conn_id);
    }

    /// Queue a pre-serialized JSON text frame for one connection.
    /// Failure just means the connection is already gone — fine.
    pub fn send_to_conn(&self, conn_id: u64, message: String) {
        let tx = self.lock().connections.get(&conn_id).cloned();
        if let Some(tx) = tx {
            let _ = tx.send(message);
        }
    }

    /// Queue a pre-serialized JSON text frame for every connected frontend.
    /// Returns the number of connection queues that accepted it.
    pub fn broadcast(&self, message: String) -> usize {
        let txs: Vec<ConnTx> = self.lock().connections.values().cloned().collect();
        let mut sent = 0;
        for tx in txs {
            if tx.send(message.clone()).is_ok() {
                sent += 1;
            }
        }
        sent
    }

    // ---- backends ----------------------------------------------------

    /// Reserve the backend slot for one new supervisor and return its stop
    /// channel. `None` means another supervisor is still active/stopping.
    pub fn prepare_backend_start(&self, tab: &str) -> Option<watch::Receiver<bool>> {
        let mut state = self.lock();
        let slot = state.backends.entry(tab.to_string()).or_insert_with(BackendSlot::new);
        if slot.supervisor_active {
            return None;
        }
        let (stop_tx, stop_rx) = watch::channel(false);
        slot.stop_tx = Some(stop_tx);
        slot.supervisor_active = true;
        slot.cmd_tx = None;
        slot.pid = None;
        Some(stop_rx)
    }

    /// Mark a backend incarnation alive by installing its stdin channel and pid.
    pub fn set_backend_process(&self, tab: &str, pid: u32, cmd_tx: BackendTx) {
        if let Some(slot) = self.lock().backends.get_mut(tab) {
            slot.cmd_tx = Some(cmd_tx);
            slot.pid = Some(pid);
            // A fresh incarnation starts with an empty queue and a fresh pipe —
            // any overflow incident of the previous process is irrelevant.
            slot.tap_overflow_logged = false;
        }
    }

    /// Mark one backend incarnation dead. The pid guard prevents an old
    /// supervisor from erasing state of a newer incarnation.
    pub fn clear_backend_process(&self, tab: &str, pid: u32) {
        if let Some(slot) = self.lock().backends.get_mut(tab) {
            if slot.pid == Some(pid) {
                slot.cmd_tx = None;
                slot.pid = None;
            }
        }
    }

    /// Ask the active supervisor to kill the child and exit. Returns false
    /// when no active supervisor control exists.
    pub fn request_backend_stop(&self, tab: &str) -> bool {
        let stop_tx = self
            .lock()
            .backends
            .get(tab)
            .and_then(|slot| slot.stop_tx.clone());
        stop_tx.map(|tx| tx.send(true).is_ok()).unwrap_or(false)
    }

    /// Mark the supervisor task itself finished. Called exactly once by that task.
    pub fn mark_backend_supervisor_stopped(&self, tab: &str) {
        if let Some(slot) = self.lock().backends.get_mut(tab) {
            slot.cmd_tx = None;
            slot.pid = None;
            slot.supervisor_active = false;
            slot.stop_tx = None;
        }
    }

    /// Remove a backend slot after its supervisor has fully stopped.
    /// Returns false when removal would race a live/stopping supervisor.
    pub fn remove_backend_slot(&self, tab: &str) -> bool {
        let mut state = self.lock();
        let can_remove = state
            .backends
            .get(tab)
            .map(|slot| !slot.supervisor_active && slot.cmd_tx.is_none())
            .unwrap_or(true);
        if can_remove {
            state.backends.remove(tab);
        }
        can_remove
    }

    /// Status of one backend slot; absent means no configured/known backend.
    pub fn backend_status(&self, tab: &str) -> BackendStatus {
        let state = self.lock();
        state
            .backends
            .get(tab)
            .map(|slot| BackendStatus {
                running: slot.cmd_tx.is_some() && slot.pid.is_some(),
                pid: slot.pid,
                supervisor_active: slot.supervisor_active,
            })
            .unwrap_or(BackendStatus {
                running: false,
                pid: None,
                supervisor_active: false,
            })
    }

    /// Snapshot of all known backend slots keyed by tab id.
    pub fn backend_statuses(&self) -> HashMap<String, BackendStatus> {
        self.lock()
            .backends
            .iter()
            .map(|(tab, slot)| {
                (
                    tab.clone(),
                    BackendStatus {
                        running: slot.cmd_tx.is_some() && slot.pid.is_some(),
                        pid: slot.pid,
                        supervisor_active: slot.supervisor_active,
                    },
                )
            })
            .collect()
    }

    /// Tab ids with a currently running backend process (for hello).
    pub fn live_backend_ids(&self) -> Vec<String> {
        let state = self.lock();
        let mut ids: Vec<String> = state
            .backends
            .iter()
            .filter(|(_, slot)| slot.cmd_tx.is_some() && slot.pid.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Queue one pre-serialized tap event line for every currently running
    /// backend. Returns the number of backend stdin queues that accepted it.
    ///
    /// This path is telemetry-only (acp-tap): crashed or restarting backends
    /// are skipped without buffering, and backends whose in-flight tap byte
    /// budget is exhausted drop the event — losing telemetry is always better
    /// than unbounded memory growth behind a stuck consumer. The overflow is
    /// logged once per incident per backend and re-arms after the queue
    /// drains enough to accept again. Invoke/RPC traffic never uses this path.
    pub fn broadcast_tap(&self, line: String) -> usize {
        // Sends into the unbounded channels are O(1) and non-blocking, so
        // holding the lock across them is cheap — and it keeps the per-slot
        // overflow flag consistent with the outcome of each send.
        let mut state = self.lock();
        let mut sent = 0;
        for (tab, slot) in state.backends.iter_mut() {
            let Some(cmd_tx) = slot.cmd_tx.clone() else {
                continue;
            };
            match cmd_tx.send_tap(line.clone()) {
                TapOutcome::Accepted => {
                    slot.tap_overflow_logged = false;
                    sent += 1;
                }
                TapOutcome::Dropped => {
                    if !slot.tap_overflow_logged {
                        slot.tap_overflow_logged = true;
                        dlog!("[router] backend '{tab}' is behind on acp-tap — dropping tap events until its stdin queue drains");
                    }
                }
                TapOutcome::Closed => {} // incarnation died; same as skipped
            }
        }
        sent
    }

    // ---- invokes -----------------------------------------------------

    /// Begin routing an invoke: validate the backend, rewrite the id to the
    /// globally unique `c<conn>-<original>` form and record the mapping.
    pub fn begin_invoke(&self, conn_id: u64, original_id: &Value, tab: &str) -> InvokeRoute {
        let mut state = self.lock();
        let Some(slot) = state.backends.get(tab) else {
            return InvokeRoute::UnknownBackend;
        };
        let Some(cmd_tx) = slot.cmd_tx.clone() else {
            return InvokeRoute::Unavailable;
        };
        let rewritten_id = format!("c{conn_id}-{}", id_as_string(original_id));
        state.pending.insert(
            rewritten_id.clone(),
            PendingInvoke {
                conn_id,
                original_id: original_id.clone(),
            },
        );
        InvokeRoute::Ready { rewritten_id, cmd_tx }
    }

    /// Undo `begin_invoke` (the stdin channel turned out to be dead).
    pub fn cancel_invoke(&self, rewritten_id: &str) {
        self.lock().pending.remove(rewritten_id);
    }

    /// Consume a pending invoke when its backend response arrives, or when
    /// it expires. Returns the entry if it was still pending.
    pub fn take_pending(&self, rewritten_id: &str) -> Option<PendingInvoke> {
        self.lock().pending.remove(rewritten_id)
    }

    // ---- subscriptions -----------------------------------------------

    pub fn subscribe(&self, conn_id: u64, tab: &str, channel: &str) {
        self.lock()
            .subscriptions
            .entry((tab.to_string(), channel.to_string()))
            .or_default()
            .insert(conn_id);
    }

    pub fn unsubscribe(&self, conn_id: u64, tab: &str, channel: &str) {
        let mut state = self.lock();
        let key = (tab.to_string(), channel.to_string());
        if let Some(subs) = state.subscriptions.get_mut(&key) {
            subs.remove(&conn_id);
            if subs.is_empty() {
                state.subscriptions.remove(&key);
            }
        }
    }

    /// Connection ids subscribed to (tab, channel).
    pub fn subscribers(&self, tab: &str, channel: &str) -> Vec<u64> {
        let state = self.lock();
        state
            .subscriptions
            .get(&(tab.to_string(), channel.to_string()))
            .map(|subs| subs.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// Render a JSON-RPC id as the string fragment used in rewritten ids.
fn id_as_string(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_within_budget_is_accepted_and_accounted() {
        let (tx, _rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(60)), TapOutcome::Accepted);
        assert_eq!(tx.send_tap("x".repeat(40)), TapOutcome::Accepted, "exactly at budget must pass");
    }

    #[test]
    fn tap_over_budget_is_dropped_not_queued() {
        let (tx, mut rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(60)), TapOutcome::Accepted);
        assert_eq!(tx.send_tap("y".repeat(50)), TapOutcome::Dropped, "60+50 exceeds 100");
        // The dropped batch left no residue: budget is exactly the first batch.
        assert_eq!(tx.send_tap("z".repeat(40)), TapOutcome::Accepted);
        // And only the two accepted lines were ever queued.
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn tap_single_line_larger_than_budget_is_dropped() {
        let (tx, _rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(101)), TapOutcome::Dropped);
    }

    #[test]
    fn draining_releases_budget() {
        let (tx, mut rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(90)), TapOutcome::Accepted);
        assert_eq!(tx.send_tap("y".repeat(90)), TapOutcome::Dropped);
        let item = rx.try_recv().expect("first batch queued");
        assert_eq!(item.into_line().len(), 90);
        assert_eq!(tx.send_tap("y".repeat(90)), TapOutcome::Accepted, "drained bytes must free budget");
    }

    #[test]
    fn rpc_lines_ignore_tap_budget_entirely() {
        let (tx, mut rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(100)), TapOutcome::Accepted);
        // Tap budget is now exhausted; rpc must still go through.
        assert!(tx.send_rpc("rpc-line".to_string()).is_ok());
        // Order across classes is preserved: tap first, rpc second.
        assert_eq!(rx.try_recv().unwrap().into_line(), "x".repeat(100));
        assert_eq!(rx.try_recv().unwrap().into_line(), "rpc-line");
    }

    #[test]
    fn closed_channel_reports_closed_and_restores_accounting() {
        let (tx, rx) = backend_pipe_with_budget(100);
        assert_eq!(tx.send_tap("x".repeat(60)), TapOutcome::Accepted);
        drop(rx); // backend incarnation died
        assert_eq!(tx.send_tap("y".repeat(10)), TapOutcome::Closed);
        // Closed sends must not leak the in-flight accounting.
        assert_eq!(tx.tap_in_flight.load(Ordering::Relaxed), 60);
    }
}
