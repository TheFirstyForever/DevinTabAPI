// Live ACP fast-path: tolerant parsing of session/update frames carrying
// cognition.ai/subagent_context, plus the per-agent overlay accumulated from them.
// Everything here is deliberately defensive: unknown shapes are ignored, never errors.

use crate::db;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const META_SUBAGENT_CONTEXT: &str = "cognition.ai/subagent_context";
const META_SUBAGENT_COMPLETED: &str = "cognition.ai/subagent_completed";
const META_STREAMING_MESSAGE_ID: &str = "cognition.ai/streamingMessageId";
const MAX_LIVE_MESSAGE_CHARS: usize = 1000;
const MAX_PROMPT_CHARS: usize = 140;

// Live buffers are rolling suffixes: for a streaming preview the newest tail is
// the useful part, while an unbounded prefix would still grow memory without
// bound. The first user prompt is captured separately from the stream head
// before truncation, so prompt semantics keep their natural prefix behavior.

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Agent,
    User,
    Thought,
}

impl TextKind {
    fn key(self) -> &'static str {
        match self {
            TextKind::Agent => "agent",
            TextKind::User => "user",
            TextKind::Thought => "thought",
        }
    }
}

struct TextDelta {
    kind: TextKind,
    text: String,
    full: bool,
    stream_id: Option<String>,
}

pub struct ParsedFrame {
    pub session_id: String,
    pub agent_id: String,
    updated_at: f64,
    prompt_hint: Option<String>,
    text: Option<TextDelta>,
    tool_id: Option<String>,
    tool_label: Option<String>,
    done: bool,
}

fn id_string(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        if !s.is_empty() {
            return Some(s.to_string());
        }
        return None;
    }
    if let Some(i) = v.as_i64() {
        return Some(i.to_string());
    }
    if let Some(u) = v.as_u64() {
        return Some(u.to_string());
    }
    None
}

fn get_string<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn extract_text_depth(v: &Value, depth: usize) -> String {
    if depth > 8 {
        return String::new();
    }
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| extract_text_depth(item, depth + 1))
            .collect::<Vec<_>>()
            .join(""),
        Value::Object(_) => {
            if let Some(s) = v.get("text").and_then(Value::as_str) {
                return s.to_string();
            }
            for key in ["content", "parts", "items"] {
                if let Some(inner) = v.get(key) {
                    let text = extract_text_depth(inner, depth + 1);
                    if !text.is_empty() {
                        return text;
                    }
                }
            }
            if let Some(s) = v.get("value").and_then(Value::as_str) {
                return s.to_string();
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn extract_text(v: Option<&Value>) -> String {
    v.map(|x| extract_text_depth(x, 0)).unwrap_or_default()
}

fn text_delta(update: &Value, meta: &Value) -> Option<TextDelta> {
    let kind = match update.get("sessionUpdate").and_then(Value::as_str)? {
        "agent_message_chunk" => (TextKind::Agent, false),
        "user_message_chunk" => (TextKind::User, false),
        "agent_thought_chunk" => (TextKind::Thought, false),
        "agent_message" => (TextKind::Agent, true),
        "user_message" => (TextKind::User, true),
        "agent_thought" => (TextKind::Thought, true),
        _ => return None,
    };
    let text = extract_text(update.get("content").or_else(|| update.get("text")));
    let stream_id = meta
        .get(META_STREAMING_MESSAGE_ID)
        .and_then(id_string)
        .or_else(|| update.get("messageId").and_then(id_string))
        .or_else(|| update.get("message_id").and_then(id_string));
    Some(TextDelta {
        kind: kind.0,
        text,
        full: kind.1,
        stream_id,
    })
}

fn first_present_string(v: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = get_string(v, key) {
            return Some(s.to_string());
        }
    }
    None
}

fn tool_label(update: &Value) -> Option<String> {
    if let Some(s) = first_present_string(update, &["title", "name", "kind"]) {
        return Some(s);
    }
    if let Some(raw) = update.get("rawInput").or_else(|| update.get("raw_input")) {
        for key in [
            "command",
            "file_path",
            "pattern",
            "query",
            "url",
            "task",
            "path",
        ] {
            if let Some(s) = get_string(raw, key) {
                return Some(s.to_string());
            }
        }
    }
    update
        .get("toolCallId")
        .or_else(|| update.get("tool_call_id"))
        .and_then(id_string)
}

fn terminal_status(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "done"
            | "complete"
            | "completed"
            | "finished"
            | "success"
            | "succeeded"
            | "failed"
            | "cancelled"
            | "canceled"
            | "error"
    )
}

fn completion_hint(update: &Value, meta: &Value, ctx: &Value) -> bool {
    if meta
        .get(META_SUBAGENT_COMPLETED)
        .map(|v| !v.is_null())
        .unwrap_or(false)
    {
        return true;
    }
    let update_type = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if update_type.contains("subagent")
        && (update_type.contains("completed")
            || update_type.contains("done")
            || update_type.contains("finished"))
    {
        return true;
    }
    for key in ["status", "state"] {
        if let Some(s) = get_string(ctx, key) {
            if terminal_status(s) {
                return true;
            }
        }
        if update_type.contains("subagent") {
            if let Some(s) = get_string(update, key) {
                if terminal_status(s) {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_frame(frame: &Value, now: f64) -> Option<ParsedFrame> {
    if let Some(method) = frame.get("method").and_then(Value::as_str) {
        if method != "session/update" {
            return None;
        }
    }
    let params = frame.get("params").unwrap_or(frame);
    let update = if params.get("update").map(Value::is_object).unwrap_or(false) {
        params.get("update")?
    } else if params.get("sessionUpdate").is_some() {
        params
    } else {
        return None;
    };
    let meta = update.get("_meta")?;
    let ctx = meta.get(META_SUBAGENT_CONTEXT)?;

    let agent_id = if ctx.is_object() {
        first_present_string(
            ctx,
            &[
                "runId",
                "parentAgentId",
                "agentId",
                "agent_id",
                "subagentId",
                "subagent_id",
                "id",
            ],
        )
        .or_else(|| {
            for key in [
                "runId",
                "parentAgentId",
                "agentId",
                "agent_id",
                "subagentId",
                "subagent_id",
                "id",
            ] {
                if let Some(id) = ctx.get(key).and_then(id_string) {
                    return Some(id);
                }
            }
            None
        })?
    } else {
        id_string(ctx)?
    };
    let session_id = params
        .get("sessionId")
        .or_else(|| params.get("session_id"))
        .and_then(id_string)
        .or_else(|| update.get("sessionId").and_then(id_string))
        .or_else(|| update.get("session_id").and_then(id_string))?;

    let text = text_delta(update, meta);
    let is_tool = matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("tool_call") | Some("tool_call_update")
    );
    let tool_id = if is_tool {
        update
            .get("toolCallId")
            .or_else(|| update.get("tool_call_id"))
            .and_then(id_string)
    } else {
        None
    };
    let label = if is_tool { tool_label(update) } else { None };
    let done = completion_hint(update, meta, ctx);
    if text.is_none() && !is_tool && !done {
        return None;
    }

    let prompt_hint = if ctx.is_object() {
        first_present_string(ctx, &["task", "prompt", "title"])
    } else {
        None
    };
    Some(ParsedFrame {
        session_id,
        agent_id,
        updated_at: now,
        prompt_hint,
        text,
        tool_id,
        tool_label: label,
        done,
    })
}

/// Parse the `frames` member of an acp-tap push. Anything malformed is skipped.
pub fn parse_frames(raw: &Value, now: f64) -> Vec<ParsedFrame> {
    match raw {
        Value::Array(items) => items.iter().filter_map(|f| parse_frame(f, now)).collect(),
        Value::Object(_) => parse_frame(raw, now).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn clip_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Keep only the last `max` Unicode scalar values in-place. Operating on char
/// indices is required here: byte slicing could split a multibyte character.
fn keep_last_chars_in_place(s: &mut String, max: usize) {
    let len = s.chars().count();
    if len <= max {
        return;
    }
    let byte_start = s
        .char_indices()
        .nth(len - max)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());
    s.replace_range(..byte_start, "");
}

/// Per-agent live overlay. It stores only deltas observed after backend startup;
/// sqlite remains the authoritative/backstop source and can replace this overlay.
pub struct LiveEntry {
    updated_at: f64,
    base_n_messages: usize,
    logical_events: usize,
    agent_text: String,
    user_text: String,
    thought_text: String,
    active_streams: HashMap<&'static str, String>,
    seen_tool_keys: HashSet<String>,
    first_prompt: Option<String>,
    last_message: Option<String>,
    done: bool,
    seen_in_db: bool,
}

impl LiveEntry {
    pub fn new(base_n_messages: usize) -> Self {
        LiveEntry {
            updated_at: 0.0,
            base_n_messages,
            logical_events: 0,
            agent_text: String::new(),
            user_text: String::new(),
            thought_text: String::new(),
            active_streams: HashMap::new(),
            seen_tool_keys: HashSet::new(),
            first_prompt: None,
            last_message: None,
            done: false,
            seen_in_db: false,
        }
    }

    pub fn apply(&mut self, frame: ParsedFrame) {
        self.updated_at = self.updated_at.max(frame.updated_at);
        if self.first_prompt.is_none() {
            if let Some(prompt) = frame.prompt_hint {
                self.first_prompt = Some(clip_chars(&prompt, MAX_PROMPT_CHARS));
            }
        }
        if frame.done {
            self.done = true;
        }
        if let Some(delta) = frame.text {
            self.apply_text(delta);
        }
        if frame.tool_id.is_some() || frame.tool_label.is_some() {
            self.apply_tool(frame.tool_id, frame.tool_label);
        }
    }

    fn apply_text(&mut self, delta: TextDelta) {
        if delta.text.is_empty() && !delta.full {
            return;
        }
        let kind_key = delta.kind.key();
        let stream_key = delta.stream_id.unwrap_or_else(|| kind_key.to_string());
        let is_new_stream = self.active_streams.get(kind_key) != Some(&stream_key);
        if is_new_stream {
            self.logical_events += 1;
            self.active_streams.insert(kind_key, stream_key);
        }

        let buf = match delta.kind {
            TextKind::Agent => &mut self.agent_text,
            TextKind::User => &mut self.user_text,
            TextKind::Thought => &mut self.thought_text,
        };
        if is_new_stream || delta.full {
            *buf = delta.text;
        } else {
            buf.push_str(&delta.text);
        }
        // The prompt is a heading/summary, so capture its natural prefix before
        // the live preview buffer is truncated to its rolling suffix below.
        if delta.kind == TextKind::User && self.first_prompt.is_none() {
            self.first_prompt = Some(clip_chars(buf, MAX_PROMPT_CHARS));
        }
        keep_last_chars_in_place(buf, MAX_LIVE_MESSAGE_CHARS);
        self.last_message = Some(buf.clone());
    }

    fn apply_tool(&mut self, tool_id: Option<String>, label: Option<String>) {
        let clean_label = label
            .map(|s| clip_chars(&s, 180))
            .filter(|s| !s.is_empty())
            .or_else(|| tool_id.clone())
            .unwrap_or_else(|| "unknown".to_string());
        let key = tool_id.unwrap_or_else(|| clean_label.clone());
        if self.seen_tool_keys.insert(key) {
            self.logical_events += 1;
        }
        // A tool boundary means the next unmarked chunk belongs to a new logical message.
        self.active_streams.remove(TextKind::Agent.key());
        self.active_streams.remove(TextKind::Thought.key());
        self.last_message = Some(format!("tool: {}", clean_label));
    }

    pub fn updated_at(&self) -> f64 {
        self.updated_at
    }

    pub fn estimated_messages(&self) -> usize {
        self.base_n_messages + self.logical_events
    }

    pub fn first_prompt(&self) -> Option<String> {
        self.first_prompt.clone()
    }

    pub fn last_message(&self) -> Option<String> {
        self.last_message.clone()
    }

    pub fn mark_seen_in_db(&mut self) {
        self.seen_in_db = true;
    }

    pub fn seen_in_db(&self) -> bool {
        self.seen_in_db
    }

    pub fn status(&self, base_status: Option<&str>, now: f64) -> String {
        if self.done || base_status == Some("done") {
            return "done".to_string();
        }
        db::status_from_json(false, &serde_json::json!(self.updated_at), now).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk_frame(text: &str, stream_id: &str) -> Value {
        json!({
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "text": text },
                    "_meta": {
                        META_SUBAGENT_CONTEXT: { "runId": "a1", "task": "task" },
                        META_STREAMING_MESSAGE_ID: stream_id
                    }
                }
            }
        })
    }

    fn apply_frame(entry: &mut LiveEntry, raw: Value) {
        let frame = parse_frames(&raw, 100.0)
            .into_iter()
            .next()
            .expect("valid frame");
        entry.apply(frame);
    }

    #[test]
    fn parses_object_shaped_subagent_context() {
        let frames = parse_frames(&chunk_frame("hello", "m1"), 123.0);
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(frame.session_id, "s1");
        assert_eq!(frame.agent_id, "a1");
        assert_eq!(frame.updated_at, 123.0);
        assert_eq!(frame.prompt_hint.as_deref(), Some("task"));
    }

    #[test]
    fn continuation_chunks_with_same_stream_id_concatenate() {
        let mut entry = LiveEntry::new(0);
        apply_frame(&mut entry, chunk_frame("hello", "m1"));
        apply_frame(&mut entry, chunk_frame(" world", "m1"));
        assert_eq!(entry.logical_events, 1);
        assert_eq!(entry.last_message().as_deref(), Some("hello world"));
    }

    #[test]
    fn stream_id_change_starts_new_logical_message() {
        let mut entry = LiveEntry::new(0);
        apply_frame(&mut entry, chunk_frame("first", "m1"));
        apply_frame(&mut entry, chunk_frame("second", "m2"));
        assert_eq!(entry.logical_events, 2);
        assert_eq!(entry.last_message().as_deref(), Some("second"));
        apply_frame(&mut entry, chunk_frame("+tail", "m2"));
        assert_eq!(entry.logical_events, 2);
        assert_eq!(entry.last_message().as_deref(), Some("second+tail"));
    }

    #[test]
    fn malformed_frames_are_silently_skipped() {
        let valid = chunk_frame("ok", "m1");
        let malformed = json!([
            { "method": "not-session/update" },
            { "params": { "sessionId": "s1", "update": { "sessionUpdate": "agent_message_chunk", "content": "x" } } },
            { "params": { "update": { "sessionUpdate": "agent_message_chunk", "content": "x", "_meta": { META_SUBAGENT_CONTEXT: "a1" } } } },
            { "params": { "sessionId": "s1", "update": { "sessionUpdate": "agent_message_chunk", "content": "x", "_meta": { META_SUBAGENT_CONTEXT: {} } } } },
            valid
        ]);
        let frames = parse_frames(&malformed, 1.0);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].agent_id, "a1");
        assert!(parse_frames(&json!(null), 1.0).is_empty());
        assert!(parse_frames(&json!(42), 1.0).is_empty());
    }

    #[test]
    fn live_message_buffer_is_bounded_to_rolling_suffix() {
        let text = format!("HEAD-{}-TAIL", "x".repeat(1200));
        let mut entry = LiveEntry::new(0);
        entry.apply_text(TextDelta {
            kind: TextKind::Agent,
            text,
            full: false,
            stream_id: Some("m1".to_string()),
        });
        assert_eq!(entry.agent_text.chars().count(), MAX_LIVE_MESSAGE_CHARS);
        assert!(!entry.agent_text.contains("HEAD-"));
        assert!(entry.agent_text.ends_with("-TAIL"));
        assert_eq!(
            entry.last_message().as_deref(),
            Some(entry.agent_text.as_str())
        );

        entry.apply_text(TextDelta {
            kind: TextKind::Agent,
            text: "more".to_string(),
            full: false,
            stream_id: Some("m1".to_string()),
        });
        assert_eq!(entry.agent_text.chars().count(), MAX_LIVE_MESSAGE_CHARS);
        assert!(entry.agent_text.ends_with("more"));
    }

    #[test]
    fn user_prompt_keeps_prefix_even_when_live_preview_rolls() {
        let mut entry = LiveEntry::new(0);
        entry.apply_text(TextDelta {
            kind: TextKind::User,
            text: format!("PROMPT-START{}", "u".repeat(1200)),
            full: false,
            stream_id: Some("u1".to_string()),
        });
        assert!(entry.first_prompt().unwrap().starts_with("PROMPT-START"));
        assert_eq!(
            entry.first_prompt().unwrap().chars().count(),
            MAX_PROMPT_CHARS
        );
        assert!(!entry.user_text.contains("PROMPT-START"));
    }
}
