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
fn handle_acp_tap(conn_id: u64, id: Value, params: Option<&Value>, router: &Arc<Router>) {
    let invalid = || {
        router.send_to_conn(conn_id, error_message(&id, -32602, "invalid params: missing frames array"));
    };

    let Some(frames) = params.and_then(|p| p.get("frames")).cloned() else {
        return invalid();
    };
    if !frames.is_array() {
        return invalid();
    }

    let event = json!({
        "type": "acp-tap",
        "frames": frames,
    });
    let backends = router.broadcast_to_backends(event.to_string());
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

            if cmd_tx.send(line).is_err() {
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
    use tokio::sync::mpsc;

    fn router_with_backends(
        tabs: &[&str],
    ) -> (
        Arc<Router>,
        u64,
        mpsc::UnboundedReceiver<String>,
        Vec<mpsc::UnboundedReceiver<String>>,
    ) {
        let tab_ids: Vec<String> = tabs.iter().map(|tab| (*tab).to_string()).collect();
        let router = Arc::new(Router::new(&tab_ids));
        let mut backend_rxs = Vec::new();
        for (index, tab) in tab_ids.iter().enumerate() {
            let (backend_tx, backend_rx) = mpsc::unbounded_channel();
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

    #[test]
    fn acp_tap_broadcasts_opaque_frames_to_every_backend() {
        let (router, conn_id, mut conn_rx, mut backend_rxs) = router_with_backends(&["tab-a", "tab-b"]);
        let frames = json!([
            {"method":"session/update","params":{"sessionId":"abc","update":{"sessionUpdate":"agent_message_chunk"}}},
            {"method":"session/update","params":{"sessionId":"def","opaque":[1,2,3]}}
        ]);
        let request = json!({
            "jsonrpc": "2.0",
            "id": "fw-9",
            "method": "acp.tap",
            "params": { "frames": frames.clone() }
        })
        .to_string();

        handle_frontend_message(conn_id, &request, &router);

        for backend_rx in &mut backend_rxs {
            let event = recv_json(backend_rx);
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

        let event = recv_json(&mut backend_rxs[0]);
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
}
