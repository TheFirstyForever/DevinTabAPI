//! Shared routing state: connections, backend liveness, pending invokes,
//! subscriptions. Everything is synchronous and non-blocking; no lock is
//! ever held across an `.await`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::Value;
use tokio::sync::{mpsc, watch};

/// Outbound text frames towards a frontend connection.
pub type ConnTx = mpsc::UnboundedSender<String>;
/// NDJSON lines towards a backend's stdin.
pub type BackendTx = mpsc::UnboundedSender<String>;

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
}

impl BackendSlot {
    fn new() -> Self {
        Self {
            cmd_tx: None,
            pid: None,
            supervisor_active: false,
            stop_tx: None,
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

    /// Queue a pre-serialized NDJSON line for every currently running backend.
    /// Returns the number of backend stdin queues that accepted it. Crashed or
    /// restarting backends have no `cmd_tx` and are skipped without buffering.
    pub fn broadcast_to_backends(&self, message: String) -> usize {
        let txs: Vec<BackendTx> = self
            .lock()
            .backends
            .values()
            .filter_map(|slot| slot.cmd_tx.clone())
            .collect();
        let mut sent = 0;
        for tx in txs {
            if tx.send(message.clone()).is_ok() {
                sent += 1;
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
