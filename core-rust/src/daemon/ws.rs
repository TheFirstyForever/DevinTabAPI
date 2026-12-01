//! WebSocket server on 127.0.0.1:8793 and the frontend-facing protocol:
//! hello, invoke (with id namespacing + 30s timeout), subscribe/unsubscribe,
//! and per-connection cleanup on drop.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use super::router::{InvokeRoute, Router};
use super::{dlog, error_message, workshop};

pub const BIND_ADDR: &str = "127.0.0.1:8793";
const INVOKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum frames accepted in a single `acp.tap` call. The client runtime
/// batches at most 30 frames per flush, so this is 3x+ headroom over the
/// legitimate contract — the daemon cannot trust local clients to stay
/// within it, and every accepted batch is cloned into each backend queue.
pub const ACP_TAP_MAX_FRAMES: usize = 100;
/// Maximum serialized size of the `frames` array in one `acp.tap` call.
/// Legitimate batches are 30 frames of session/update chunks — typically
/// single-digit kilobytes total; even pathologically fat tool-output chunks
/// stay well under 1 MiB per batch. 2 MiB rejects abuse without ever
/// false-positiveing on real streaming, and caps per-call clone/fanout cost.
/// Must stay below router::TAP_INFLIGHT_BUDGET_BYTES so one maximum-size
/// batch always fits an empty backend queue.
pub const ACP_TAP_MAX_BYTES: usize = 2 * 1024 * 1024; // 2 MiB

pub async fn handle_connection(stream: TcpStream, router: Arc<Router>) {
    let ws = match tokio_tungstenite::accept_async(stream).await {
        Ok(ws) => ws,
        Err(error) => {
            dlog!("[ws] handshake failed: {error}");
            return;
        }
    };

    let (conn_tx, mut conn_rx) = tokio::sync::mpsc::unbounded_channel();
    let conn_id = router.add_connection(conn_tx);
    dlog!("[ws] connection #{conn_id} open");

    let (mut sink, mut ws_stream) = ws.split();

    // hello is the first message on every connection.
    let hello = json!({
        "jsonrpc": "2.0",
        "method": "hello",
        "params": {
            "version": "0.1",
            "tabs": router.live_backend_ids(),
        }
    });
    if sink.send(Message::text(hello.to_string())).await.is_err() {
        router.remove_connection(conn_id);
        return;
    }

    loop {
        tokio::select! {
            outbound = conn_rx.recv() => {
                match outbound {
                    Some(text) => {
                        if sink.send(Message::text(text)).await.is_err() {
                            break;
                        }
                    }
                    None => break, // all senders dropped (shouldn't happen)
                }
            }
            inbound = ws_stream.next() => {
                match inbound {
                    Some(Ok(Message::Text(text))) => {
                        handle_frontend_message(conn_id, &text, &router);
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {} // binary / ping / pong: nothing to do
                    Some(Err(error)) => {
                        dlog!("[ws] connection #{conn_id} read error: {error}");
                        break;
                    }
                }
            }
        }
    }

    router.remove_connection(conn_id);
    dlog!("[ws] connection #{conn_id} closed");
}

fn handle_frontend_message(conn_id: u64, text: &str, router: &Arc<Router>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            dlog!("[ws] connection #{conn_id}: malformed JSON frame ({} bytes), ignoring", text.len());
            return;
        }
    };
    let Some(obj) = value.as_object() else {
        return;
    };
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return; // not a request we understand; silently ignore
    };
    let id = obj.get("id").cloned();

    if is_daemon_local_method(method) {
        if let Some(id) = id {
            handle_daemon_local(conn_id, id, method, obj.get("params"), router);
        }
        return;
    }

    match method {
        "invoke" => {
            // An invoke without id can never receive its response — pointless.
            if let Some(id) = id {
                handle_invoke(conn_id, id, obj.get("params"), router);
            }
        }
        "subscribe" | "unsubscribe" => {
            if let Some(id) = id {
                handle_subscription(conn_id, id, obj.get("params"), method == "subscribe", router);
            }
        }
        other => {
            if let Some(id) = id {
                router.send_to_conn(conn_id, error_message(&id, -32601, &format!("method not found: {other}")));
            }
        }
    }
}

fn is_daemon_local_method(method: &str) -> bool {
    workshop::is_workshop_method(method) || method == "acp.tap"
}

fn handle_daemon_local(conn_id: u64, id: Value, method: &str, params: Option<&Value>, router: &Arc<Router>) {
    if method == "acp.tap" {
        handle_acp_tap(conn_id, id, params, router);
    } else {
        workshop::handle_rpc(conn_id, id, method, params, router);
    }
}

/// Daemon-local live ACP tap: validate only the outer `frames` array and fan it
/// out verbatim to every running backend. Individual frames stay opaque — the
/// daemon is a router, not an ACP parser, and must not retain streaming state.
///
/// Size limits are enforced BEFORE anything is cloned or broadcast: frame
/// count and serialized byte budget. Violations are invalid-params rejections
/// (-32602), same class as a missing/malformed array — the client runtime
/// fires and forgets, so telemetry loss on abuse is the correct outcome.
fn handle_acp_tap(conn_id: u64, id: Value, params: Option<&Value>, router: &Arc<Router>) {
    let reject = |message: &str| {
        router.send_to_conn(conn_id, error_message(&id, -32602, message));
    };

    let Some(frames) = params.and_then(|p| p.get("frames")) else {
        return reject("invalid params: missing frames array");
    };
    let Some(frame_list) = frames.as_array() else {
        return reject("invalid params: missing frames array");
    };
    if frame_list.len() > ACP_TAP_MAX_FRAMES {
        return reject("invalid params: too many frames in one call");
    }
    // Serialize once: the output both measures the byte budget and becomes
    // the payload of the broadcast line — the array is never cloned.
    let frames_json = match serde_json::to_string(frames) {
        Ok(text) => text,
        // Unreachable in practice: every map key in parsed JSON is a string.
        Err(_) => return reject("invalid params: frames not serializable"),
    };
    if frames_json.len() > ACP_TAP_MAX_BYTES {
        return reject("invalid params: frames payload too large");
    }

    // The envelope is a fixed daemon-owned shape, so composing it around the
    // already-serialized array is exact and avoids a second serialization pass.
    let event_line = format!("{{\"type\":\"acp-tap\",\"frames\":{frames_json}}}");
    let backends = router.broadcast_tap(event_line);
    let response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "ok": true, "backends": backends }
    });
    router.send_to_conn(conn_id, response.to_string());
}

fn handle_invoke(conn_id: u64, id: Value, params: Option<&Value>, router: &Arc<Router>) {
    let invalid = |field: &str| {
        router.send_to_conn(conn_id, error_message(&id, -32602, &format!("invalid params: missing {field}")));
    };

    let Some(tab) = params.and_then(|p| p.get("tab")).and_then(Value::as_str) else {
        return invalid("tab");
    };
    let Some(backend_method) = params.and_then(|p| p.get("method")).and_then(Value::as_str) else {
        return invalid("method");
    };
    let inner_params = params.and_then(|p| p.get("params")).cloned();

    // Daemon-local methods (workshop.*, plugins.listDynamic, acp.tap) also arrive
    // inside the invoke envelope — frontends wrap every call uniformly. Dispatch
    // them here instead of routing to a backend slot that does not exist for the
    // namespace tab.
    if is_daemon_local_method(backend_method) {
        handle_daemon_local(conn_id, id, backend_method, inner_params.as_ref(), router);
        return;
    }

    match router.begin_invoke(conn_id, &id, tab) {
        InvokeRoute::UnknownBackend => {
            router.send_to_conn(conn_id, error_message(&id, -32001, "unknown tab backend"));
        }
        InvokeRoute::Unavailable => {
            router.send_to_conn(conn_id, error_message(&id, -32002, "backend unavailable"));
        }
        InvokeRoute::Ready { rewritten_id, cmd_tx } => {
            let mut backend_msg = json!({
                "jsonrpc": "2.0",
                "id": rewritten_id,
                "method": backend_method,
            });
            if let Some(inner) = inner_params {
                backend_msg["params"] = inner;
            }
            let line = backend_msg.to_string();

            if cmd_tx.send_rpc(line).is_err() {
                // Channel died between liveness check and send — same as dead.
                router.cancel_invoke(&rewritten_id);
                router.send_to_conn(conn_id, error_message(&id, -32002, "backend unavailable"));
                return;
            }

            // 30s backend-response timeout → -32000.
            let router = router.clone();
            tokio::spawn(async move {
                tokio::time::sleep(INVOKE_TIMEOUT).await;
                if let Some(pending) = router.take_pending(&rewritten_id) {
                    dlog!("[ws] invoke '{rewritten_id}' timed out after 30s");
                    router.send_to_conn(
                        pending.conn_id,
                        error_message(&pending.original_id, -32000, "backend timeout"),
                    );
                }
            });
        }
    }
}

fn handle_subscription(conn_id: u64, id: Value, params: Option<&Value>, subscribe: bool, router: &Arc<Router>) {
    let invalid = |field: &str| {
        router.send_to_conn(conn_id, error_message(&id, -32602, &format!("invalid params: missing {field}")));
    };

    let Some(tab) = params.and_then(|p| p.get("tab")).and_then(Value::as_str) else {
        return invalid("tab");
    };
    let Some(channel) = params.and_then(|p| p.get("channel")).and_then(Value::as_str) else {
        return invalid("channel");
    };

    if subscribe {
        router.subscribe(conn_id, tab, channel);
    } else {
        router.unsubscribe(conn_id, tab, channel);
    }
    let response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "ok": true }
    });
    router.send_to_conn(conn_id, response.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::router::{backend_pipe_with_budget, BackendRx};
    use tokio::sync::mpsc;

    fn router_with_backends(
        tabs: &[&str],
    ) -> (
        Arc<Router>,
        u64,
        mpsc::UnboundedReceiver<String>,
        Vec<BackendRx>,
    ) {
        router_with_backends_and_budget(tabs, crate::daemon::router::TAP_INFLIGHT_BUDGET_BYTES)
    }

    fn router_with_backends_and_budget(
        tabs: &[&str],
        tap_budget: usize,
    ) -> (
        Arc<Router>,
        u64,
        mpsc::UnboundedReceiver<String>,
        Vec<BackendRx>,
    ) {
        let tab_ids: Vec<String> = tabs.iter().map(|tab| (*tab).to_string()).collect();
        let router = Arc::new(Router::new(&tab_ids));
        let mut backend_rxs = Vec::new();
        for (index, tab) in tab_ids.iter().enumerate() {
            let (backend_tx, backend_rx) = backend_pipe_with_budget(tap_budget);
            router.set_backend_process(tab, 100u32 + index as u32, backend_tx);
            backend_rxs.push(backend_rx);
        }
        let (conn_tx, conn_rx) = mpsc::unbounded_channel();
        let conn_id = router.add_connection(conn_tx);
        (router, conn_id, conn_rx, backend_rxs)
    }

    fn recv_json(rx: &mut mpsc::UnboundedReceiver<String>) -> Value {
        let line = rx.try_recv().expect("expected a queued protocol line");
        serde_json::from_str(&line).expect("protocol line must be valid JSON")
    }

    fn recv_backend_json(rx: &mut BackendRx) -> Value {
        let line = rx
            .try_recv()
            .expect("expected a queued backend line")
            .into_line();
        serde_json::from_str(&line).expect("backend line must be valid JSON")
    }

    /// Build an acp.tap request frame for the wire-level handler.
    fn tap_request(id: &str, frames: Value) -> String {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "acp.tap",
            "params": { "frames": frames }
        })
        .to_string()
    }

    #[test]
    fn acp_tap_broadcasts_opaque_frames_to_every_backend() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a", "tab-b"]);
        let frames = json!([
            {"method":"session/update","params":{"sessionId":"abc","update":{"sessionUpdate":"agent_message_chunk"}}},
            {"method":"session/update","params":{"sessionId":"def","opaque":[1,2,3]}}
        ]);
        let request = tap_request("fw-9", frames.clone());

        handle_frontend_message(conn_id, &request, &router);

        for backend_rx in &mut backend_rxs {
            let event = recv_backend_json(backend_rx);
            assert_eq!(event, json!({ "type": "acp-tap", "frames": frames.clone() }));
        }
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["id"], json!("fw-9"));
        assert_eq!(response["result"], json!({ "ok": true, "backends": 2 }));
    }

    #[test]
    fn acp_tap_inside_invoke_envelope_stays_daemon_local() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
        let request = json!({
            "jsonrpc": "2.0",
            "id": "fw-10",
            "method": "invoke",
            "params": {
                "tab": "acp",
                "method": "acp.tap",
                "params": { "frames": [] }
            }
        })
        .to_string();

        handle_frontend_message(conn_id, &request, &router);

        let event = recv_backend_json(&mut backend_rxs[0]);
        assert_eq!(event, json!({ "type": "acp-tap", "frames": [] }));
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["result"], json!({ "ok": true, "backends": 1 }));
    }

    #[test]
    fn acp_tap_rejects_missing_or_non_array_frames_without_broadcast() {
        for params in [json!({}), json!({ "frames": { "not": "an array" } })] {
            let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
            let request = json!({
                "jsonrpc": "2.0",
                "id": "fw-11",
                "method": "acp.tap",
                "params": params,
            })
            .to_string();

            handle_frontend_message(conn_id, &request, &router);

            assert!(backend_rxs[0].try_recv().is_err(), "invalid params must not reach backends");
            let response = recv_json(&mut conn_rx);
            assert_eq!(response["error"]["code"], json!(-32602));
        }
    }

    #[test]
    fn acp_tap_rejects_frame_count_over_limit_without_broadcast() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
        let frames: Vec<Value> = (0..ACP_TAP_MAX_FRAMES + 1).map(|_| json!({"method":"session/update"})).collect();
        let request = tap_request("fw-12", json!(frames));

        handle_frontend_message(conn_id, &request, &router);

        assert!(backend_rxs[0].try_recv().is_err(), "over-limit frames must not reach backends");
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["error"]["code"], json!(-32602));
    }

    #[test]
    fn acp_tap_accepts_exactly_max_frames() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
        let frames: Vec<Value> = (0..ACP_TAP_MAX_FRAMES).map(|index| json!({"method":"session/update","n":index})).collect();
        let request = tap_request("fw-13", json!(frames));

        handle_frontend_message(conn_id, &request, &router);

        let event = recv_backend_json(&mut backend_rxs[0]);
        assert_eq!(event["type"], json!("acp-tap"));
        assert_eq!(event["frames"].as_array().expect("frames array").len(), ACP_TAP_MAX_FRAMES);
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["result"], json!({ "ok": true, "backends": 1 }));
    }

    /// Frames of one ASCII string serialize predictably:
    /// `[` + `"` + content + `"` + `]` = content length + 4 bytes.
    fn frames_of_exact_serialized_len(total: usize) -> Value {
        json!(["a".repeat(total - 4)])
    }

    #[test]
    fn acp_tap_rejects_frames_over_byte_budget_without_broadcast() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
        let frames = frames_of_exact_serialized_len(ACP_TAP_MAX_BYTES + 1);
        assert_eq!(serde_json::to_string(&frames).unwrap().len(), ACP_TAP_MAX_BYTES + 1);
        let request = tap_request("fw-14", frames);

        handle_frontend_message(conn_id, &request, &router);

        assert!(backend_rxs[0].try_recv().is_err(), "oversized frames must not reach backends");
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["error"]["code"], json!(-32602));
    }

    #[test]
    fn acp_tap_accepts_frames_exactly_at_byte_budget() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a"]);
        let frames = frames_of_exact_serialized_len(ACP_TAP_MAX_BYTES);
        assert_eq!(serde_json::to_string(&frames).unwrap().len(), ACP_TAP_MAX_BYTES);
        let request = tap_request("fw-15", frames);

        handle_frontend_message(conn_id, &request, &router);

        let event = recv_backend_json(&mut backend_rxs[0]);
        assert_eq!(event["type"], json!("acp-tap"));
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["result"], json!({ "ok": true, "backends": 1 }));
    }

    // tokio runtime needed: the invoke path spawns the 30s timeout task.
    #[tokio::test]
    async fn acp_tap_drops_when_backend_inflight_budget_exhausted_but_invoke_survives() {
        // Tiny budget: two small batches fill it, the third must drop.
        let (router, conn_id, mut conn_rx, mut backend_rxs) =
            router_with_backends_and_budget(&["tab-a"], 1024);
        // One frame whose serialized tap line is ~600 bytes: envelope overhead
        // plus the padded string; exact size does not matter, only that two
        // batches exceed the 1024-byte budget.
        let frames = json!([{"method":"session/update","params":{"chunk":"x".repeat(500)}}]);
        let request = tap_request("fw-16", frames.clone());

        // First batch: accepted.
        handle_frontend_message(conn_id, &request, &router);
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["result"], json!({ "ok": true, "backends": 1 }));

        // Second batch: pushes in-flight bytes past the budget → dropped for
        // the backend, so zero queues accept it — but the call itself is
        // well-formed and still returns ok with the honest count.
        handle_frontend_message(conn_id, &request, &router);
        let response = recv_json(&mut conn_rx);
        assert_eq!(response["result"], json!({ "ok": true, "backends": 0 }));

        // Only one batch ever reached the backend queue.
        let first = recv_backend_json(&mut backend_rxs[0]);
        assert_eq!(first["type"], json!("acp-tap"));
        assert!(backend_rxs[0].try_recv().is_err(), "dropped tap must not be queued");

        // Invariant under test: invoke/RPC traffic is NOT subject to the tap
        // budget and is never dropped behind a stuck tap consumer.
        let invoke = json!({
            "jsonrpc": "2.0",
            "id": "fw-17",
            "method": "invoke",
            "params": { "tab": "tab-a", "method": "subagents.list", "params": {} }
        })
        .to_string();
        handle_frontend_message(conn_id, &invoke, &router);
        let rpc_line = backend_rxs[0]
            .try_recv()
            .expect("invoke must be queued even with a full tap budget")
            .into_line();
        let rpc_json: Value = serde_json::from_str(&rpc_line).unwrap();
        assert_eq!(rpc_json["method"], json!("subagents.list"));

        // After the consumer drains, tap events are accepted again.
        let frames_json = serde_json::to_string(&frames).unwrap();
        let event_line = format!("{{\"type\":\"acp-tap\",\"frames\":{frames_json}}}");
        assert_eq!(router.broadcast_tap(event_line), 1, "drained budget must accept taps again");
    }
}
