// NDJSON JSON-RPC over stdin/stdout, backend side of daemon-protocol.md.
// stdout carries ONLY protocol lines; everything diagnostic goes to stderr.

use crate::{db, watcher};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

fn error_obj(code: i64, message: &str) -> Value {
    json!({ "code": code, "message": message })
}

fn result_line(id: &Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error_line(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": error_obj(code, message) }).to_string()
}

/// Dispatch one parsed request. `subagents.list` is served from the Scanner's
/// merged read model; detail lookups still do blocking sqlite work, so callers
/// run this in spawn_blocking. Returns None for notifications (no id).
fn dispatch(req: &Value, read_model: &watcher::SharedReadModel) -> Option<String> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let respond = |id: Option<Value>, result: Result<Value, (i64, String)>| -> Option<String> {
        let id = id?; // notification: no response
        Some(match result {
            Ok(r) => result_line(&id, r),
            Err((code, msg)) => error_line(&id, code, &msg),
        })
    };

    if method.is_empty() {
        return respond(
            id,
            Err((-32600, "invalid request: missing method".to_string())),
        );
    }

    match method {
        "subagents.list" => {
            let session_filter = params.get("sessionId").and_then(Value::as_str);
            // The Scanner is the single owner of sqlite+live merging. Serving
            // the cached read model here keeps list responses consistent with
            // pushes and avoids repeating per-agent sqlite chain walks.
            let agents = read_model.list_json(session_filter);
            respond(id, Ok(json!({ "agents": agents })))
        }
        "subagents.getDetails" => {
            let sid = params.get("sessionId").and_then(Value::as_str);
            let aid = params.get("subagentId").and_then(Value::as_str);
            let result = match (sid, aid) {
                (None, _) | (_, None) => Err((
                    -32602,
                    "invalid params: sessionId and subagentId are required".to_string(),
                )),
                (Some(s), Some(a)) => match db::chain_detail(s, a) {
                    Ok(Some(messages)) => Ok(json!({ "messages": messages })),
                    Ok(None) => Err((-32602, format!("unknown subagent: {}", a))),
                    Err(e) => {
                        eprintln!("[subagents-tab] getDetails db error: {:#}", e);
                        Err((-32603, "internal db error".to_string()))
                    }
                },
            };
            respond(id, result)
        }
        "subagents.cancel" => respond(
            id,
            Err((
                -32601,
                "cancel not supported by local data layer".to_string(),
            )),
        ),
        _ => respond(id, Err((-32601, "method not found".to_string()))),
    }
}

/// Stdin read loop: one JSON object per line, one response line per request id.
/// Returns when stdin closes — the process should exit promptly after that.
pub async fn stdin_loop(
    out: mpsc::UnboundedSender<String>,
    tap_tx: mpsc::UnboundedSender<Value>,
    read_model: watcher::SharedReadModel,
) {
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(l)) => l,
            Ok(None) => {
                eprintln!("[subagents-tab] stdin closed, shutting down");
                return;
            }
            Err(e) => {
                eprintln!("[subagents-tab] stdin error: {}, shutting down", e);
                return;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Result<Value, _> = serde_json::from_str(trimmed);
        let req = match parsed {
            Ok(v) => v,
            Err(e) => {
                // malformed JSON: no reliable way to recover an id -> ignore, log only
                eprintln!("[subagents-tab] ignoring malformed input line: {}", e);
                continue;
            }
        };
        if !req.is_object() {
            eprintln!("[subagents-tab] ignoring non-object input line");
            continue;
        }

        // daemon->backend push extension (acp-tap-spec.md): a plain control
        // object, not a JSON-RPC request, so it never gets a response.
        if req.get("type").and_then(Value::as_str) == Some("acp-tap") {
            if let Some(frames) = req.get("frames") {
                if tap_tx.send(frames.clone()).is_err() {
                    eprintln!("[subagents-tab] live tap channel closed");
                }
            }
            continue;
        }

        let model = read_model.clone();
        let reply = tokio::task::spawn_blocking(move || dispatch(&req, &model)).await;
        match reply {
            Ok(Some(line)) => {
                if out.send(line).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("[subagents-tab] dispatch task failed: {}", e);
            }
        }
    }
}

/// Single stdout writer: the only place protocol bytes hit stdout, so response
/// and push lines never interleave mid-line. Ends when all senders drop.
pub async fn stdout_loop(mut rx: mpsc::UnboundedReceiver<String>) {
    let mut stdout = tokio::io::stdout();
    while let Some(line) = rx.recv().await {
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        if let Err(e) = stdout.write_all(&bytes).await {
            eprintln!("[subagents-tab] stdout write error: {}", e);
            return;
        }
        if let Err(e) = stdout.flush().await {
            eprintln!("[subagents-tab] stdout flush error: {}", e);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_dispatch_serves_scanner_read_model() {
        let model = watcher::SharedReadModel::new();
        let mut scanner = watcher::Scanner::with_read_model(model.clone());
        scanner.ingest_live(&json!({
            "method": "session/update",
            "params": {
                "sessionId": "s-live",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "text": "live text" },
                    "_meta": {
                        "cognition.ai/subagent_context": { "runId": "a-live", "task": "live task" },
                        "cognition.ai/streamingMessageId": "m1"
                    }
                }
            }
        }));
        assert!(scanner.flush_live().is_some());

        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "subagents.list"});
        let line = dispatch(&req, &model).expect("list response");
        let response: Value = serde_json::from_str(&line).unwrap();
        let agents = response["result"]["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["agent_id"], json!("a-live"));
        assert_eq!(agents[0]["lastMessage"], json!("live text"));

        let filtered_req = json!({
            "jsonrpc": "2.0", "id": 2, "method": "subagents.list",
            "params": {"sessionId": "other"}
        });
        let line = dispatch(&filtered_req, &model).expect("filtered response");
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["agents"].as_array().unwrap().len(), 0);
    }
}
