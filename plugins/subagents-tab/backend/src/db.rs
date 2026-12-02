// Data layer: exact Rust port of server/extractor.py.
// Same tables, same SQL, same chain-walking, same status logic, same output shapes.

use anyhow::{Context, Result};
use rusqlite::{types::Value as SqlValue, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Map, Value};
use std::path::PathBuf;

pub const STALL_AFTER_SEC: f64 = 20.0 * 60.0;

/// Path to Devin's sessions.db: %APPDATA%\devin\cli\sessions.db
pub fn db_path() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    PathBuf::from(appdata).join("devin").join("cli").join("sessions.db")
}

/// Directory containing the db (the watcher target): %APPDATA%\devin\cli
pub fn db_dir() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    PathBuf::from(appdata).join("devin").join("cli")
}

/// Connect read-only via URI mode, mirroring extractor.py's connect().
pub fn connect() -> Result<Connection> {
    let path = db_path();
    let slashy = path.to_string_lossy().replace('\\', "/");
    let uri = format!("file:{}?mode=ro", slashy);
    Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("opening {}", uri))
}

/// Convert a sqlite value to a JSON value the same way Python's sqlite3 +
/// json.dumps would pass it through: integers stay integers, floats stay floats.
pub fn sql_to_json(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => json!(*i),
        SqlValue::Real(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        SqlValue::Text(s) => Value::String(s.clone()),
        SqlValue::Blob(_) => Value::Null,
    }
}

/// extractor.py parse_msg: tolerant JSON object parse; anything broken -> {}
fn parse_msg(raw: &str) -> Map<String, Value> {
    if raw.is_empty() {
        return Map::new();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// extractor.py text_of.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut parts: Vec<String> = Vec::new();
            for item in items {
                match item {
                    Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("text") => {
                        parts.push(
                            o.get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        );
                    }
                    Value::String(s) => parts.push(s.clone()),
                    _ => {}
                }
            }
            parts.join("\n")
        }
        Some(Value::Null) | None => String::new(),
        Some(other) => {
            // Python: str(content) if content else ""
            match other {
                Value::Bool(b) => {
                    if *b {
                        "True".to_string()
                    } else {
                        String::new()
                    }
                }
                Value::Number(n) => {
                    if n.as_f64() == Some(0.0) {
                        String::new()
                    } else {
                        n.to_string()
                    }
                }
                _ => String::new(),
            }
        }
    }
}

/// extractor.py thinking_of: {"thinking": str, ...} dict, or a plain string.
fn thinking_of(m: &Map<String, Value>) -> String {
    match m.get("thinking") {
        Some(Value::Object(o)) => o
            .get("thinking")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// extractor.py tool_result_meta: metadata.extensions."chisel/tool_result_meta".
fn tool_result_meta(m: &Map<String, Value>) -> (Value, Value) {
    let trm = m
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|md| md.get("extensions"))
        .and_then(Value::as_object)
        .and_then(|ext| ext.get("chisel/tool_result_meta"))
        .and_then(Value::as_object);
    match trm {
        Some(o) => (
            o.get("success").cloned().unwrap_or(Value::Null),
            o.get("kind").cloned().unwrap_or(Value::Null),
        ),
        None => (Value::Null, Value::Null),
    }
}

/// One node of a walked chain — same field order/shape as extractor.py walk_chain.
pub struct ChainNode {
    pub node: Value,
    pub parent: Value,
    pub role: Value,
    pub content: String,
    pub thinking: String,
    pub tool_calls: Value,
    pub tool_call_id: Value,
    pub tool_success: Value,
    pub tool_kind: Value,
    pub ts: Value,
}

impl ChainNode {
    pub fn to_json(&self) -> Value {
        // insertion order mirrors extractor.py's dict literal
        let mut o = Map::new();
        o.insert("node".into(), self.node.clone());
        o.insert("parent".into(), self.parent.clone());
        o.insert("role".into(), self.role.clone());
        o.insert("content".into(), Value::String(self.content.clone()));
        o.insert("thinking".into(), Value::String(self.thinking.clone()));
        o.insert("tool_calls".into(), self.tool_calls.clone());
        o.insert("tool_call_id".into(), self.tool_call_id.clone());
        o.insert("tool_success".into(), self.tool_success.clone());
        o.insert("tool_kind".into(), self.tool_kind.clone());
        o.insert("ts".into(), self.ts.clone());
        Value::Object(o)
    }

    /// Python truthiness of tail.tool_calls for chain_status: empty/absent list is falsy.
    fn has_tool_calls(&self) -> bool {
        match &self.tool_calls {
            Value::Null => false,
            Value::Array(a) => !a.is_empty(),
            _ => true,
        }
    }
}

/// extractor.py walk_chain: backward traversal from head node, oldest-first result.
/// Stops at the first user message (inclusive), a NULL parent, or max_hops.
pub fn walk_chain(
    conn: &Connection,
    session_id: &str,
    head_node: &SqlValue,
    max_hops: usize,
) -> Result<Vec<ChainNode>> {
    let mut nodes = Vec::new();
    let mut nid = head_node.clone();
    let mut stmt = conn.prepare(
        "SELECT node_id, parent_node_id, chat_message, created_at FROM message_nodes \
         WHERE session_id=? AND node_id=?",
    )?;
    for _ in 0..max_hops {
        let row = stmt
            .query_row(rusqlite::params![session_id, nid], |r| {
                Ok((
                    r.get::<_, SqlValue>(0)?,
                    r.get::<_, SqlValue>(1)?,
                    r.get::<_, SqlValue>(2)?,
                    r.get::<_, SqlValue>(3)?,
                ))
            })
            .optional()?;
        let (node_id, parent, raw_msg, created_at) = match row {
            Some(r) => r,
            None => break,
        };
        let raw_text = match &raw_msg {
            SqlValue::Text(s) => s.as_str(),
            _ => "",
        };
        let m = parse_msg(raw_text);
        let (success, kind) = tool_result_meta(&m);
        let role = m.get("role").cloned().unwrap_or(Value::Null);
        let node = ChainNode {
            node: sql_to_json(&node_id),
            parent: sql_to_json(&parent),
            role: role.clone(),
            content: text_of(m.get("content")),
            thinking: thinking_of(&m),
            tool_calls: m.get("tool_calls").cloned().unwrap_or(Value::Null),
            tool_call_id: m.get("tool_call_id").cloned().unwrap_or(Value::Null),
            tool_success: success,
            tool_kind: kind,
            ts: sql_to_json(&created_at),
        };
        let is_user = role.as_str() == Some("user");
        let parent_is_null = matches!(parent, SqlValue::Null);
        nodes.push(node);
        if is_user || parent_is_null {
            break;
        }
        nid = parent;
    }
    nodes.reverse();
    Ok(nodes)
}

/// extractor.py chain_status. `tail_is_final` is the structural fact about the
/// chain tail (assistant message without tool_calls); kept separate so the
/// time-dependent part can be re-evaluated cheaply from cached scans.
pub fn tail_is_final(nodes: &[ChainNode]) -> bool {
    match nodes.last() {
        Some(tail) => tail.role.as_str() == Some("assistant") && !tail.has_tool_calls(),
        None => false,
    }
}

/// Time/structure-dependent status, mirroring chain_status given the structural fact.
/// `updated_at` is the JSON-passed-through sqlite value (integer or real).
pub fn status_from_json(tail_final: bool, updated_at: &Value, now_sec: f64) -> &'static str {
    if tail_final {
        return "done";
    }
    let mut ts = updated_at.as_f64().unwrap_or(0.0);
    if ts > 1e12 {
        ts /= 1000.0;
    }
    if ts != 0.0 && (now_sec - ts) > STALL_AFTER_SEC {
        return "stalled";
    }
    "running"
}

/// Same, taking the raw sqlite value (used on freshly walked chains).
pub fn status_from_parts(tail_final: bool, updated_at: Option<&SqlValue>, now_sec: f64) -> &'static str {
    let j = updated_at.map(sql_to_json).unwrap_or(Value::Null);
    status_from_json(tail_final, &j, now_sec)
}

pub fn now_unix() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// One row of subagent_heads joined with sessions.title.
pub struct HeadRow {
    pub session_id: String,
    pub agent_id: String,
    pub chain_node_id: SqlValue,
    pub updated_at: SqlValue,
    pub session_title: Option<String>,
}

/// extractor.py cmd_list SQL, verbatim.
pub fn fetch_heads(conn: &Connection) -> Result<Vec<HeadRow>> {
    let mut stmt = conn.prepare(
        "SELECT sh.session_id, sh.agent_id, sh.chain_node_id, sh.updated_at, s.title \
         FROM subagent_heads sh LEFT JOIN sessions s ON s.id = sh.session_id \
         ORDER BY sh.updated_at DESC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(HeadRow {
                session_id: r.get::<_, String>(0)?,
                agent_id: r.get::<_, String>(1)?,
                chain_node_id: r.get::<_, SqlValue>(2)?,
                updated_at: r.get::<_, SqlValue>(3)?,
                session_title: r.get::<_, Option<String>>(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

/// Full agent summary as cmd_list produces it (plus tail_is_final for caching).
/// `last_message` is live-overlay-only: db-derived rows keep it None, so their
/// JSON shape remains byte-for-byte the established one.
#[derive(Clone)]
pub struct AgentSummary {
    pub session_id: String,
    pub session_title: String,
    pub agent_id: String,
    pub head: Value,
    pub updated_at: Value,
    pub n_messages: usize,
    pub first_prompt: String,
    pub status: String,
    pub last_message: Option<String>,
}

impl AgentSummary {
    pub fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("session_id".into(), Value::String(self.session_id.clone()));
        o.insert("session_title".into(), Value::String(self.session_title.clone()));
        o.insert("agent_id".into(), Value::String(self.agent_id.clone()));
        o.insert("head".into(), self.head.clone());
        o.insert("updated_at".into(), self.updated_at.clone());
        o.insert("n_messages".into(), json!(self.n_messages));
        o.insert("first_prompt".into(), Value::String(self.first_prompt.clone()));
        o.insert("status".into(), Value::String(self.status.clone()));
        if let Some(last) = &self.last_message {
            if !last.is_empty() {
                o.insert("lastMessage".into(), Value::String(last.clone()));
            }
        }
        Value::Object(o)
    }

    /// Fingerprint for diffing: updated_at + n_messages + status (per spec).
    pub fn fingerprint(&self) -> (Value, usize, &str) {
        (self.updated_at.clone(), self.n_messages, self.status.as_str())
    }
}

/// Build a summary from freshly walked nodes (cmd_list inner loop).
pub fn summarize(
    row: &HeadRow,
    nodes: &[ChainNode],
    now_sec: f64,
) -> (AgentSummary, bool) {
    let mut first_prompt = String::new();
    for n in nodes {
        if n.role.as_str() == Some("user") && !n.content.is_empty() {
            first_prompt = n.content.chars().take(140).collect();
            break;
        }
    }
    let fin = tail_is_final(nodes);
    let status = status_from_parts(fin, Some(&row.updated_at), now_sec);
    let summary = AgentSummary {
        session_title: row
            .session_title
            .clone()
            .unwrap_or_else(|| row.session_id.clone()),
        session_id: row.session_id.clone(),
        agent_id: row.agent_id.clone(),
        head: sql_to_json(&row.chain_node_id),
        updated_at: sql_to_json(&row.updated_at),
        n_messages: nodes.len(),
        first_prompt,
        status: status.to_string(),
        last_message: None,
    };
    (summary, fin)
}

// subagents.list intentionally has no direct sqlite implementation here: RPC
// must serve the Scanner-published merged snapshot instead of bypassing the
// live overlay with an independent chain walk.

/// extractor.py cmd_chain: full node chain for one agent, or None if unknown.
pub fn chain_detail(session_id: &str, agent_id: &str) -> Result<Option<Vec<Value>>> {
    let conn = connect()?;
    let row = conn
        .query_row(
            "SELECT chain_node_id FROM subagent_heads WHERE session_id=? AND agent_id=?",
            rusqlite::params![session_id, agent_id],
            |r| r.get::<_, SqlValue>(0),
        )
        .optional()?;
    let head = match row {
        Some(h) => h,
        None => return Ok(None),
    };
    let nodes = walk_chain(&conn, session_id, &head, 2000)?;
    Ok(Some(nodes.iter().map(|n| n.to_json()).collect()))
}
