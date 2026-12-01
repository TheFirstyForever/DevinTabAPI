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

    if workshop::is_workshop_method(method) {
        if let Some(id) = id {
            workshop::handle_rpc(conn_id, id, method, obj.get("params"), router);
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

    // Daemon-local methods (workshop.*, plugins.listDynamic) also arrive inside the
    // invoke envelope — frontends wrap every call uniformly. Dispatch them here instead
    // of routing to a backend slot that does not exist for the namespace tab.
    if workshop::is_workshop_method(backend_method) {
        workshop::handle_rpc(conn_id, id, backend_method, inner_params.as_ref(), router);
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
