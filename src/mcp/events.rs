//! MCP events (`io.modelcontextprotocol/events`, protocol 2026-07-28): the
//! person's activity on a Harklight session as one pushed event, so a client
//! that subscribes (Claude Code with MCP events on) starts a turn when the
//! person answers or chats, without anyone holding `listen` open.
//!
//! The event's payload is what `listen` returns, and delivery is `listen`
//! itself, so the cursor, acknowledgment and delivered marks are `listen`'s.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Runner, Server, tools};

pub const EXTENSION: &str = "io.modelcontextprotocol/events";
pub const NAME: &str = "harklight.activity";
const SUBSCRIPTION: &str = "io.modelcontextprotocol/subscriptionId";
/// How long each wait for the person lasts before a heartbeat.
const HEARTBEAT_SECONDS: u64 = 30;

/// The event as `events/list` describes it.
pub fn descriptor(accounts: Option<&str>) -> Value {
    let listen = tools::with_account_argument(accounts, false)
        .into_iter()
        .find(|tool| tool["name"] == "listen")
        .expect("listen is a tool");
    let mut input = listen["inputSchema"].clone();
    if let Some(properties) = input["properties"].as_object_mut() {
        properties.remove("timeout_seconds");
    }
    json!({
        "name": NAME,
        "description": "The person's answers, Chat and other changes on a Harklight session. The payload is what listen returns for it. Subscribe with the arguments listen takes, such as session.",
        "delivery": ["push"],
        "inputSchema": input,
        "payloadSchema": {"type": "object"},
    })
}

/// Deliver activity for one `events/stream` request until it is cancelled.
pub fn stream<R: Runner>(
    server: &Server<R>,
    id: &Value,
    arguments: &Map<String, Value>,
    cancel: &AtomicBool,
    write: &dyn Fn(Value),
) {
    let tagged = |mut params: Value| {
        params["_meta"] = json!({ SUBSCRIPTION: id });
        params
    };
    let notify = |method: &str, params: Value| {
        write(json!({"jsonrpc":"2.0","method":method,"params":tagged(params)}));
    };
    notify(
        "notifications/events/active",
        json!({"cursor": null, "truncated": false, "heartbeatMs": HEARTBEAT_SECONDS * 1000}),
    );
    let mut arguments = arguments.clone();
    arguments.insert("timeout_seconds".into(), HEARTBEAT_SECONDS.into());
    while !cancel.load(Ordering::SeqCst) {
        let result = server.call_tool("listen", &arguments, cancel, &|| {});
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        if result["isError"] == true {
            let body = &result["structuredContent"];
            let message = body["message"]
                .as_str()
                .or_else(|| body["error"].as_str())
                .map_or_else(|| body.to_string(), str::to_owned);
            notify(
                "notifications/events/terminated",
                json!({"error": {"code": -32602, "message": message}}),
            );
            write(json!({"jsonrpc":"2.0","id":id,"result":{
                "resultType":"complete","_meta":{ SUBSCRIPTION: id },
            }}));
            return;
        }
        let mut data = result["structuredContent"].clone();
        if data["timed_out"] == true {
            notify("notifications/events/heartbeat", json!({"cursor": null}));
            continue;
        }
        if let Some(data) = data.as_object_mut() {
            data.remove("timed_out");
        }
        let event_id = match &data["rev"] {
            Value::Null => Uuid::new_v4().to_string(),
            rev => rev.to_string(),
        };
        notify(
            "notifications/events/event",
            json!({
                "eventId": event_id, "name": NAME, "cursor": null,
                "timestamp": super::super::commands::rfc3339_utc(super::tasks::now_ms()),
                "data": data,
            }),
        );
    }
}
