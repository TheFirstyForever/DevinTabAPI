// Scanner: watches the db directory with notify, debounces write bursts,
// rescans subagent_heads with a per-agent walk cache, diffs snapshots and
// produces push payloads for the `subagents:update` channel.

use crate::{db, live};
use anyhow::Result;
use notify::{RecursiveMode, Watcher};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::mpsc;

const DEBOUNCE_QUIET_MS: u64 = 100;
/// Live ACP pushes are coalesced on a much shorter window: the UI should feel
/// immediate, but a chunk stream must not produce one websocket push per token.
const LIVE_DEBOUNCE_QUIET_MS: u64 = 50;
const LIVE_MAX_BATCH_MS: u64 = 250;
/// Slow tick: re-evaluates time-dependent statuses (stalled transitions need no
/// db writes) and re-establishes the fs watch if the directory appears late.
const TICK_SEC: u64 = 60;
/// Live-only rows are a speculative fast path: if sqlite never confirms them,
/// they must not become permanent ghosts. Ten minutes without a fresh frame is
/// far beyond the live debounce window, yet short enough to bound UI clutter.
const LIVE_ONLY_MAX_AGE_SEC: f64 = 10.0 * 60.0;
/// Hard memory bound for the fast-path overlay. The oldest entries are evicted
/// first; sqlite-backed rows still remain available through the base snapshot.
const MAX_LIVE_ENTRIES: usize = 256;

fn is_db_file(p: &Path) -> bool {
    match p.file_name().and_then(|n| n.to_str()) {
        Some("sessions.db") | Some("sessions.db-wal") | Some("sessions.db-shm") => true,
        _ => false,
    }
}

/// Per-agent cache entry: everything needed to rebuild a summary without
/// re-walking the chain. Valid only while (chain_node_id, updated_at) are unchanged.
struct CacheEntry {
    head: Value,
    updated_at: Value,
    session_title: String,
    n_messages: usize,
    first_prompt: String,
    tail_is_final: bool,
}

fn rebuild(sid: &str, aid: &str, c: &CacheEntry, now: f64) -> db::AgentSummary {
    db::AgentSummary {
        session_id: sid.to_string(),
        session_title: c.session_title.clone(),
        agent_id: aid.to_string(),
        head: c.head.clone(),
        updated_at: c.updated_at.clone(),
        n_messages: c.n_messages,
        first_prompt: c.first_prompt.clone(),
        status: db::status_from_json(c.tail_is_final, &c.updated_at, now).to_string(),
        last_message: None,
    }
}

/// Shared read model published by the Scanner actor. RPC reads this already
/// merged sqlite+live snapshot instead of walking sqlite chains itself.
///
/// The lock is held only long enough to clone or replace one Arc; it is never
/// held across an await or while serializing rows, so RPC readers cannot stall
/// the scanner loop behind user-facing JSON work.
#[derive(Clone)]
pub struct SharedReadModel {
    rows: Arc<RwLock<Arc<Vec<db::AgentSummary>>>>,
}

impl SharedReadModel {
    pub fn new() -> Self {
        SharedReadModel {
            rows: Arc::new(RwLock::new(Arc::new(Vec::new()))),
        }
    }

    fn publish(&self, rows: Vec<db::AgentSummary>) {
        let rows = Arc::new(rows);
        match self.rows.write() {
            Ok(mut slot) => *slot = rows,
            Err(poisoned) => {
                let mut slot = poisoned.into_inner();
                *slot = rows;
            }
        }
    }

    fn snapshot(&self) -> Arc<Vec<db::AgentSummary>> {
        match self.rows.read() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Serve `subagents.list` from the cached merged rows. Filtering happens
    /// after cloning the Arc, outside the lock, and never touches sqlite.
    pub fn list_json(&self, session_filter: Option<&str>) -> Vec<Value> {
        let rows = self.snapshot();
        rows.iter()
            .filter(|row| session_filter.map(|f| row.session_id == f).unwrap_or(true))
            .map(db::AgentSummary::to_json)
            .collect()
    }
}

pub struct Scanner {
    cache: HashMap<(String, String), CacheEntry>,
    /// Last pushed, live-merged rows.
    snapshot: HashMap<(String, String), db::AgentSummary>,
    /// Last rows as sqlite described them, before applying the live overlay.
    base_snapshot: HashMap<(String, String), db::AgentSummary>,
    /// Fast-path state accumulated from acp-tap frames.
    live: HashMap<(String, String), live::LiveEntry>,
    /// Publication point for the exact merged rows represented by `snapshot`.
    read_model: SharedReadModel,
    live_dirty: bool,
    first_scan_done: bool,
}

impl Scanner {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_read_model(SharedReadModel::new())
    }

    pub fn with_read_model(read_model: SharedReadModel) -> Self {
        Scanner {
            cache: HashMap::new(),
            snapshot: HashMap::new(),
            base_snapshot: HashMap::new(),
            live: HashMap::new(),
            read_model,
            live_dirty: false,
            first_scan_done: false,
        }
    }

    /// One full scan cycle. Returns Some(payload) when a push should be emitted
    /// (never on the first scan after startup), None on db errors or no change.
    pub fn scan(&mut self) -> Option<Value> {
        let summaries = match self.collect_summaries() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[subagents-tab] scan skipped: {:#}", e);
                return None;
            }
        };
        self.set_base_rows(summaries);
        let diff = self.diff_and_swap(self.merged_summaries());
        if self.first_scan_done {
            diff
        } else {
            self.first_scan_done = true;
            None
        }
    }

    /// Time-only re-evaluation: rebuild summaries purely from the cache, so a
    /// running-but-silent agent flips to "stalled" even when nothing writes to
    /// the db. Cheap: no db access at all.
    pub fn retick(&mut self) -> Option<Value> {
        // Even when the initial sqlite scan failed (or the db has no rows yet),
        // live-only entries still need the periodic TTL pass. With neither a
        // completed scan nor live state there is simply nothing to re-evaluate.
        if !self.first_scan_done && self.live.is_empty() {
            return None;
        }
        let now = db::now_unix();
        let summaries: Vec<db::AgentSummary> = self
            .cache
            .iter()
            .map(|((sid, aid), c)| rebuild(sid, aid, c, now))
            .collect();
        self.set_base_rows(summaries);
        self.diff_and_swap(self.merged_summaries())
    }

    fn set_base_rows(&mut self, summaries: Vec<db::AgentSummary>) {
        let mut base = HashMap::new();
        for s in summaries {
            let key = (s.session_id.clone(), s.agent_id.clone());
            if let Some(entry) = self.live.get_mut(&key) {
                entry.mark_seen_in_db();
            }
            base.insert(key, s);
        }
        self.base_snapshot = base;
        self.prune_live();
    }

    /// Once sqlite proves a row finished, it is authoritative again. A live-only
    /// row that never reached sqlite is kept only for a bounded time; a row
    /// removed from sqlite after being seen there is dropped immediately so it
    /// cannot become a ghost. The overlay as a whole is capped, evicting the
    /// stalest entries by their last frame timestamp first.
    fn prune_live(&mut self) {
        let now = db::now_unix();
        let terminal: HashMap<(String, String), bool> = self
            .base_snapshot
            .iter()
            .map(|(k, s)| (k.clone(), s.status == "done"))
            .collect();
        self.live.retain(|key, entry| match terminal.get(key) {
            Some(true) => false,
            Some(false) => true,
            None => {
                if entry.seen_in_db() {
                    false
                } else {
                    now - entry.updated_at() < LIVE_ONLY_MAX_AGE_SEC
                }
            }
        });

        if self.live.len() > MAX_LIVE_ENTRIES {
            let mut by_age: Vec<((String, String), f64)> = self
                .live
                .iter()
                .map(|(key, entry)| (key.clone(), entry.updated_at()))
                .collect();
            by_age.sort_by(|(key_a, ts_a), (key_b, ts_b)| {
                ts_a.partial_cmp(ts_b)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| key_a.cmp(key_b))
            });
            let excess = self.live.len() - MAX_LIVE_ENTRIES;
            for (key, _) in by_age.into_iter().take(excess) {
                self.live.remove(&key);
            }
        }
    }

    fn timestamp_seconds(v: &Value) -> f64 {
        let mut ts = v.as_f64().unwrap_or(0.0);
        if ts > 1e12 {
            ts /= 1000.0;
        }
        ts
    }

    fn merged_summaries(&self) -> Vec<db::AgentSummary> {
        let now = db::now_unix();
        let mut keys = std::collections::HashSet::new();
        keys.extend(self.base_snapshot.keys().cloned());
        keys.extend(self.live.keys().cloned());
        let mut rows: Vec<db::AgentSummary> = keys
            .into_iter()
            .filter_map(|key| {
                let base = self.base_snapshot.get(&key);
                let overlay = self.live.get(&key);
                match (base, overlay) {
                    (None, None) => None,
                    (b, o) => Some(self.merged_row(&key, b, o, now)),
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            Self::timestamp_seconds(&b.updated_at)
                .partial_cmp(&Self::timestamp_seconds(&a.updated_at))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        rows
    }

    fn merged_row(
        &self,
        key: &(String, String),
        base: Option<&db::AgentSummary>,
        overlay: Option<&live::LiveEntry>,
        now: f64,
    ) -> db::AgentSummary {
        let mut row = base.cloned().unwrap_or_else(|| db::AgentSummary {
            session_id: key.0.clone(),
            session_title: key.0.clone(),
            agent_id: key.1.clone(),
            head: Value::Null,
            updated_at: json!(0),
            n_messages: 0,
            first_prompt: String::new(),
            status: "running".to_string(),
            last_message: None,
        });
        if let Some(o) = overlay {
            row.updated_at = json!(o.updated_at());
            row.n_messages = row.n_messages.max(o.estimated_messages());
            if row.first_prompt.is_empty() {
                if let Some(prompt) = o.first_prompt() {
                    row.first_prompt = prompt;
                }
            }
            row.status = o.status(base.map(|b| b.status.as_str()), now);
            row.last_message = o.last_message();
        }
        row
    }

    /// Merge one acp-tap `frames` payload into the live overlay. Parsing is
    /// isolated in live.rs and is deliberately total: bad frames simply vanish.
    pub fn ingest_live(&mut self, raw: &Value) {
        let now = db::now_unix();
        for frame in live::parse_frames(raw, now) {
            let key = (frame.session_id.clone(), frame.agent_id.clone());
            let base_n = self
                .base_snapshot
                .get(&key)
                .map(|s| s.n_messages)
                .unwrap_or(0);
            self.live
                .entry(key)
                .or_insert_with(|| live::LiveEntry::new(base_n))
                .apply(frame);
            self.live_dirty = true;
        }
    }

    /// Emit one merged snapshot diff after the live debounce window.
    pub fn flush_live(&mut self) -> Option<Value> {
        if !self.live_dirty {
            return None;
        }
        self.live_dirty = false;
        self.prune_live();
        self.diff_and_swap(self.merged_summaries())
    }

    /// Query the db and build all summaries, walking only chains whose
    /// (chain_node_id, updated_at) changed since the previous scan.
    fn collect_summaries(&mut self) -> Result<Vec<db::AgentSummary>> {
        let conn = db::connect()?;
        let rows = db::fetch_heads(&conn)?;
        let now = db::now_unix();
        let mut out = Vec::with_capacity(rows.len());
        let mut seen_keys = std::collections::HashSet::new();
        for row in &rows {
            let key = (row.session_id.clone(), row.agent_id.clone());
            seen_keys.insert(key.clone());
            let head_json = db::sql_to_json(&row.chain_node_id);
            let updated_json = db::sql_to_json(&row.updated_at);
            let cache_hit = self
                .cache
                .get(&key)
                .map(|c| c.head == head_json && c.updated_at == updated_json)
                .unwrap_or(false);
            if cache_hit {
                out.push(rebuild(
                    &row.session_id,
                    &row.agent_id,
                    &self.cache[&key],
                    now,
                ));
                continue;
            }
            // cache miss: full chain walk, bounded at 400 hops like cmd_list
            let nodes = match db::walk_chain(&conn, &row.session_id, &row.chain_node_id, 400) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!(
                        "[subagents-tab] walk_chain failed for {}: {:#}",
                        row.agent_id, e
                    );
                    Vec::new()
                }
            };
            let (summary, fin) = db::summarize(row, &nodes, now);
            self.cache.insert(
                key,
                CacheEntry {
                    head: head_json,
                    updated_at: updated_json,
                    session_title: summary.session_title.clone(),
                    n_messages: summary.n_messages,
                    first_prompt: summary.first_prompt.clone(),
                    tail_is_final: fin,
                },
            );
            out.push(summary);
        }
        // drop cache entries for agents that no longer exist
        self.cache.retain(|k, _| seen_keys.contains(k));
        Ok(out)
    }

    /// Diff a fresh set of summaries against the stored snapshot, then replace it.
    /// Publishes the complete merged rows to the read model even when the diff
    /// itself is empty, so RPC `subagents.list` observes exactly the same state
    /// that push notifications are derived from. Returns the push payload if
    /// anything changed.
    fn diff_and_swap(&mut self, summaries: Vec<db::AgentSummary>) -> Option<Value> {
        let mut changed: Vec<Value> = Vec::new();
        let mut new_snapshot: HashMap<(String, String), db::AgentSummary> = HashMap::new();
        for s in &summaries {
            let key = (s.session_id.clone(), s.agent_id.clone());
            let is_new_or_diff = match self.snapshot.get(&key) {
                None => true,
                Some(old) => old.fingerprint() != s.fingerprint(),
            };
            if is_new_or_diff {
                changed.push(s.to_json());
            }
            new_snapshot.insert(key, s.clone());
        }
        let mut removed: Vec<Value> = Vec::new();
        for key in self.snapshot.keys() {
            if !new_snapshot.contains_key(key) {
                let mut o = Map::new();
                o.insert("session_id".into(), Value::String(key.0.clone()));
                o.insert("agent_id".into(), Value::String(key.1.clone()));
                removed.push(Value::Object(o));
            }
        }
        self.snapshot = new_snapshot;
        self.read_model.publish(summaries);
        if changed.is_empty() && removed.is_empty() {
            return None;
        }
        Some(json!({ "changed": changed, "removed": removed }))
    }
}

async fn do_scan(scanner: &mut Scanner) -> Option<Value> {
    // scanning does blocking sqlite IO; run it off the async executor.
    // Scanner is small state — move it in and out of the blocking task. The
    // placeholder keeps the same read-model handle so even a join failure cannot
    // silently disconnect later scans from RPC readers.
    let replacement = Scanner::with_read_model(scanner.read_model.clone());
    let mut sc = std::mem::replace(scanner, replacement);
    let res = tokio::task::spawn_blocking(move || {
        let payload = sc.scan();
        (sc, payload)
    })
    .await;
    match res {
        Ok((sc_back, payload)) => {
            *scanner = sc_back;
            payload
        }
        Err(e) => {
            eprintln!("[subagents-tab] scan task join error: {}", e);
            None
        }
    }
}

fn push(out: &mpsc::UnboundedSender<String>, params: &Value) {
    let msg = json!({
        "jsonrpc": "2.0",
        "method": "subagents:update",
        "params": params,
    });
    let _ = out.send(msg.to_string());
}

fn establish_watch(events_tx: &mpsc::UnboundedSender<()>) -> Option<notify::RecommendedWatcher> {
    let dir = db::db_dir();
    let tx = events_tx.clone();
    let mut watcher =
        match notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(event) => {
                if event.paths.iter().any(|p| is_db_file(p)) {
                    let _ = tx.send(());
                }
            }
            Err(e) => eprintln!("[subagents-tab] fs watch error: {:?}", e),
        }) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("[subagents-tab] cannot create fs watcher: {:?}", e);
                return None;
            }
        };
    match watcher.watch(&dir, RecursiveMode::NonRecursive) {
        Ok(()) => Some(watcher),
        Err(e) => {
            eprintln!(
                "[subagents-tab] cannot watch {} (will retry): {:?}",
                dir.display(),
                e
            );
            None
        }
    }
}

/// Build the initial scanner state off the async executor. Awaiting this before
/// the ready handshake closes the startup race in which `subagents.list` could
/// otherwise serve an empty cache and never receive the suppressed initial diff.
pub async fn initial_scanner(read_model: SharedReadModel) -> Scanner {
    let task_model = read_model.clone();
    match tokio::task::spawn_blocking(move || {
        let mut sc = Scanner::with_read_model(task_model);
        let _ = sc.scan();
        sc
    })
    .await
    {
        Ok(sc) => sc,
        Err(e) => {
            eprintln!("[subagents-tab] initial scan task join error: {}", e);
            Scanner::with_read_model(read_model)
        }
    }
}

/// Run the scanner loop: notify-driven scans with debounce, live acp-tap
/// overlays with a shorter debounce, plus the slow tick.
/// Pushes are forwarded as JSON strings into `out`.
pub async fn run(
    out: mpsc::UnboundedSender<String>,
    mut tap_rx: mpsc::UnboundedReceiver<Value>,
    scanner: Scanner,
) {
    let mut scanner = scanner;

    // fs event bridge: notify callback (sync thread) -> tokio channel
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<()>();
    let mut watcher = establish_watch(&events_tx);

    let mut tick = tokio::time::interval(Duration::from_secs(TICK_SEC));
    tick.tick().await; // consume the immediate first tick
    let mut tap_open = true;

    loop {
        tokio::select! {
            ev = events_rx.recv() => {
                match ev {
                    Some(()) => {
                        // debounce: wait for a 100ms quiet window, draining bursts
                        loop {
                            match tokio::time::timeout(
                                Duration::from_millis(DEBOUNCE_QUIET_MS),
                                events_rx.recv(),
                            )
                            .await
                            {
                                Ok(Some(())) => continue,
                                Ok(None) | Err(_) => break,
                            }
                        }
                        if let Some(p) = do_scan(&mut scanner).await {
                            push(&out, &p);
                        }
                    }
                    None => {
                        eprintln!("[subagents-tab] fs event channel closed");
                        // the sender side is rebuilt on tick if the watch is re-established
                        return;
                    }
                }
            }
            tap = tap_rx.recv(), if tap_open => {
                match tap {
                    Some(frames) => {
                        scanner.ingest_live(&frames);
                        // Trailing debounce: keep absorbing live batches while they
                        // arrive closer than 50ms, but never starve the scanner for
                        // longer than a quarter second under a continuous stream.
                        let started = tokio::time::Instant::now();
                        loop {
                            match tokio::time::timeout(
                                Duration::from_millis(LIVE_DEBOUNCE_QUIET_MS),
                                tap_rx.recv(),
                            )
                            .await
                            {
                                Ok(Some(next)) => {
                                    scanner.ingest_live(&next);
                                    if started.elapsed() >= Duration::from_millis(LIVE_MAX_BATCH_MS) {
                                        break;
                                    }
                                }
                                Ok(None) => {
                                    tap_open = false;
                                    break;
                                }
                                Err(_) => break,
                            }
                        }
                        if let Some(p) = scanner.flush_live() {
                            push(&out, &p);
                        }
                    }
                    None => tap_open = false,
                }
            }
            _ = tick.tick() => {
                // re-establish the watch if it was never set up or the dir appeared late
                if watcher.is_none() {
                    watcher = establish_watch(&events_tx);
                    if watcher.is_some() {
                        eprintln!("[subagents-tab] fs watch established");
                    }
                }
                if let Some(p) = scanner.retick() {
                    push(&out, &p);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn summary(sid: &str, aid: &str, updated: i64, n: usize, status: &str) -> db::AgentSummary {
        db::AgentSummary {
            session_id: sid.to_string(),
            session_title: sid.to_string(),
            agent_id: aid.to_string(),
            head: json!(1),
            updated_at: json!(updated),
            n_messages: n,
            first_prompt: "p".to_string(),
            status: status.to_string(),
            last_message: None,
        }
    }

    fn tap_frame(sid: &str, aid: &str, stream: &str, text: &str, task: &str) -> Value {
        json!({
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "text": text },
                    "_meta": {
                        "cognition.ai/subagent_context": { "runId": aid, "task": task },
                        "cognition.ai/streamingMessageId": stream
                    }
                }
            }
        })
    }

    fn entry_at(ts: f64) -> live::LiveEntry {
        let raw = tap_frame("s", "a", "m", "x", "task");
        let frame = live::parse_frames(&raw, ts).into_iter().next().unwrap();
        let mut entry = live::LiveEntry::new(0);
        entry.apply(frame);
        entry
    }

    #[test]
    fn diff_detects_new_changed_removed() {
        let mut sc = Scanner::new();
        // initial population is a diff payload internally (the no-push-on-first-scan
        // suppression lives in scan(), tested by behavior)
        let first = vec![summary("s1", "a1", 100, 5, "running")];
        assert!(sc.diff_and_swap(first).is_some());

        // identical rescan -> no diff
        let same = vec![summary("s1", "a1", 100, 5, "running")];
        assert!(sc.diff_and_swap(same).is_none());

        // updated_at bump -> changed
        let bumped = vec![summary("s1", "a1", 200, 5, "running")];
        let p = sc.diff_and_swap(bumped).expect("must diff");
        assert_eq!(p["changed"].as_array().unwrap().len(), 1);
        assert_eq!(p["removed"].as_array().unwrap().len(), 0);

        // n_messages bump -> changed
        let more = vec![summary("s1", "a1", 200, 6, "running")];
        assert!(sc.diff_and_swap(more).is_some());

        // status flip only -> changed
        let flipped = vec![summary("s1", "a1", 200, 6, "done")];
        let p = sc.diff_and_swap(flipped).expect("status flip must diff");
        assert_eq!(p["changed"][0]["status"], json!("done"));

        // agent disappears -> removed with key shape
        let p = sc.diff_and_swap(vec![]).expect("removal must diff");
        assert_eq!(p["changed"].as_array().unwrap().len(), 0);
        assert_eq!(
            p["removed"][0],
            json!({"session_id": "s1", "agent_id": "a1"})
        );

        // empty vs empty -> no diff
        assert!(sc.diff_and_swap(vec![]).is_none());
    }

    #[test]
    fn status_transitions() {
        let now = db::now_unix();
        // tail final -> done regardless of age
        assert_eq!(
            db::status_from_json(true, &json!(now - 99999.0), now),
            "done"
        );
        // fresh non-final -> running
        assert_eq!(
            db::status_from_json(false, &json!(now - 60.0), now),
            "running"
        );
        // silent > 20min -> stalled
        assert_eq!(
            db::status_from_json(false, &json!(now - (db::STALL_AFTER_SEC + 1.0)), now),
            "stalled"
        );
        // millisecond timestamps are normalized
        assert_eq!(
            db::status_from_json(false, &json!((now - 60.0) * 1000.0), now),
            "running"
        );
        // missing ts -> running (python: ts=0 -> running)
        assert_eq!(db::status_from_json(false, &Value::Null, now), "running");
    }

    #[test]
    fn live_only_row_merges_into_snapshot() {
        let mut sc = Scanner::new();
        sc.ingest_live(&json!([tap_frame(
            "s-live",
            "a-live",
            "m1",
            "live text",
            "live task"
        )]));
        assert!(sc.flush_live().is_some());
        let rows = sc.merged_summaries();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.session_id, "s-live");
        assert_eq!(row.agent_id, "a-live");
        assert_eq!(row.status, "running");
        assert_eq!(row.n_messages, 1);
        assert_eq!(row.first_prompt, "live task");
        assert_eq!(row.last_message.as_deref(), Some("live text"));
    }

    #[test]
    fn sqlite_terminal_done_removes_overlay() {
        let mut sc = Scanner::new();
        sc.ingest_live(&json!([tap_frame("s1", "a1", "m1", "live", "task")]));
        assert!(sc.flush_live().is_some());
        assert_eq!(sc.live.len(), 1);

        sc.set_base_rows(vec![summary("s1", "a1", 200, 5, "done")]);
        assert!(sc.live.is_empty());
        let rows = sc.merged_summaries();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].last_message, None);
    }

    #[test]
    fn live_only_entries_expire_after_ttl() {
        let now = db::now_unix();
        let mut sc = Scanner::new();
        sc.live.insert(
            ("s".into(), "old".into()),
            entry_at(now - LIVE_ONLY_MAX_AGE_SEC - 1.0),
        );
        sc.live.insert(("s".into(), "fresh".into()), entry_at(now));
        sc.prune_live();
        assert!(!sc.live.contains_key(&("s".into(), "old".into())));
        assert!(sc.live.contains_key(&("s".into(), "fresh".into())));
    }

    #[test]
    fn live_entries_are_cap_evicted_oldest_first() {
        let now = db::now_unix();
        let mut sc = Scanner::new();
        for i in 0..(MAX_LIVE_ENTRIES + 4) {
            sc.live
                .insert(("s".into(), format!("a{:03}", i)), entry_at(now - i as f64));
        }
        sc.prune_live();
        assert_eq!(sc.live.len(), MAX_LIVE_ENTRIES);
        assert!(sc.live.contains_key(&("s".into(), "a000".into())));
        assert!(sc.live.contains_key(&("s".into(), "a255".into())));
        for i in MAX_LIVE_ENTRIES..(MAX_LIVE_ENTRIES + 4) {
            assert!(!sc.live.contains_key(&("s".into(), format!("a{:03}", i))));
        }
    }

    #[test]
    fn retick_expires_live_only_rows_and_emits_removal() {
        let now = db::now_unix();
        let key = ("s".to_string(), "ghost".to_string());
        let mut sc = Scanner::new();
        sc.snapshot
            .insert(key.clone(), summary("s", "ghost", 100, 1, "running"));
        sc.live
            .insert(key.clone(), entry_at(now - LIVE_ONLY_MAX_AGE_SEC - 1.0));
        let payload = sc.retick().expect("expiry must produce a removal diff");
        assert_eq!(
            payload["removed"][0],
            json!({"session_id": "s", "agent_id": "ghost"})
        );
        assert!(sc.live.is_empty());
    }

    #[test]
    fn merged_read_model_includes_live_only_and_live_overlay_rows() {
        let model = SharedReadModel::new();
        let mut sc = Scanner::with_read_model(model.clone());
        sc.set_base_rows(vec![summary("s1", "a1", 100, 3, "running")]);
        let initial = sc.merged_summaries();
        sc.diff_and_swap(initial);

        sc.ingest_live(&json!([
            tap_frame("s1", "a1", "m1", "sqlite plus live", "ignored"),
            tap_frame("s2", "a2", "m2", "live only text", "live only task")
        ]));
        let push = sc.flush_live().expect("live rows must diff");
        let rows = model.list_json(None);
        assert_eq!(rows.len(), 2);

        let a1 = rows.iter().find(|r| r["agent_id"] == json!("a1")).unwrap();
        assert_eq!(a1["session_id"], json!("s1"));
        assert_eq!(a1["n_messages"], json!(4));
        assert_eq!(a1["first_prompt"], json!("p"));
        assert_eq!(a1["lastMessage"], json!("sqlite plus live"));
        assert_eq!(a1["status"], json!("running"));
        assert!(a1["updated_at"].as_f64().unwrap() > 100.0);

        let a2 = rows.iter().find(|r| r["agent_id"] == json!("a2")).unwrap();
        assert_eq!(a2["session_id"], json!("s2"));
        assert_eq!(a2["n_messages"], json!(1));
        assert_eq!(a2["first_prompt"], json!("live only task"));
        assert_eq!(a2["lastMessage"], json!("live only text"));
        assert_eq!(a2["status"], json!("running"));

        // The read model is not a parallel implementation: its rows are the
        // same JSON rows that the push diff emitted for these agents.
        let changed = push["changed"].as_array().unwrap();
        assert!(changed.iter().any(|row| row == a1));
        assert!(changed.iter().any(|row| row == a2));

        let filtered = model.list_json(Some("s2"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0]["agent_id"], json!("a2"));
    }

    #[test]
    fn db_file_filter() {
        assert!(is_db_file(Path::new(r"C:\x\cli\sessions.db")));
        assert!(is_db_file(Path::new(r"C:\x\cli\sessions.db-wal")));
        assert!(is_db_file(Path::new(r"C:\x\cli\sessions.db-shm")));
        assert!(!is_db_file(Path::new(r"C:\x\cli\sessions.db.bak")));
        assert!(!is_db_file(Path::new(r"C:\x\cli\other.db")));
    }
}
