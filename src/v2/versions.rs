//! Reading a Server older than this build's API version pin (design §3.4).
//!
//! The CLI's model is the shape at [`API_VERSION_PIN`](super::API_VERSION_PIN):
//! the person's checkmark is Acknowledged. A Server that predates that version
//! answers in the earlier shape, where it was Seen; it says so by sending no
//! `Harklight-Api-Version` reply header, or an older one. Such a reply is
//! mapped here to the pin's shape, so the CLI's output is the same on either
//! Server. When `HARKLIGHT_API_VERSION` asks for a version before the pin,
//! replies pass through unchanged in the version asked for.
//!
//! The mapping mirrors the Server's own translation for this version
//! (`api_versions/seen_acknowledged_split.ex`), run the other way, and walks
//! replies the same way: it stops at a recognised resource, so sender content
//! is never changed. The Seen action stored in messages (`id: "seen"`, value
//! `{"acknowledgment":"seen"}`), the answer `choice: "seen"`,
//! `unseen_interval_elapsed` and `agent_seen` keep their names in every
//! version.

use serde_json::Value;

use super::{API_VERSION_PIN, api_version};

/// Whether a reply with this `Harklight-Api-Version` header came from a Server
/// older than the pin. No header means a Server that predates versioning.
pub(crate) fn older_than_pin(applied: Option<&str>) -> bool {
    applied.is_none_or(|applied| applied < API_VERSION_PIN)
}

/// Whether a reply with this header is mapped to the pin's shape: the CLI asks
/// for the pin (or later) and the Server answered in an older version.
pub(crate) fn maps_reply(applied: Option<&str>) -> bool {
    api_version().as_str() >= API_VERSION_PIN && older_than_pin(applied)
}

/// Whether a write path is one of the Acknowledge routes.
pub(crate) fn acknowledges(path: &[&str]) -> bool {
    matches!(path, ["items", _, "acknowledge"] | ["items", "acknowledge"])
}

/// The path to send a write on, for a Server applying `applied`. Before the
/// pin, Acknowledge was `POST /v2/items/{id}/seen` and `POST /v2/items/seen`.
pub(crate) fn route<'a>(path: &[&'a str], applied: Option<&str>) -> Vec<&'a str> {
    let acknowledge = acknowledges(path);
    path.iter()
        .enumerate()
        .map(|(index, segment)| {
            if acknowledge && index + 1 == path.len() && older_than_pin(applied) {
                "seen"
            } else {
                segment
            }
        })
        .collect()
}

/// Map a whole JSON reply to the pin's shape.
pub(crate) fn reply(mut value: Value) -> Value {
    let me = ["server", "principal", "features"]
        .iter()
        .all(|key| value.get(key).is_some());
    if me {
        if let Some(features) = value.get_mut("features").and_then(Value::as_object_mut)
            && let Some(bulk) = features.remove("bulk_seen")
        {
            features.insert("bulk_acknowledge".into(), bulk);
        }
        return value;
    }
    if value.get("rev").is_some() && value.get("terminal").is_some() && value.get("kind").is_none()
    {
        // The reply to a shared answer.
        outcome(&mut value["terminal"], "answer");
        outcome(&mut value["terminal"], "outcome");
        return value;
    }
    node(&mut value);
    value
}

/// Map one live feed event (`event:` name and its data) to the pin's shape.
pub(crate) fn event(kind: String, rev: u64, data: Value) -> (String, Value) {
    let mut change = serde_json::json!({"rev":rev,"kind":kind,"data":data});
    node(&mut change);
    let Value::Object(mut change) = change else {
        unreachable!("a change is an object")
    };
    let kind = match change.remove("kind") {
        Some(Value::String(kind)) => kind,
        _ => unreachable!("a change keeps its kind"),
    };
    (kind, change.remove("data").unwrap_or_default())
}

const CONTAINERS: [&str; 9] = [
    "item", "items", "entry", "entries", "message", "messages", "changes", "data", "results",
];

fn node(value: &mut Value) {
    let resource = match &*value {
        Value::Array(_) => "array",
        Value::Object(map) => {
            let has = |key: &str| map.contains_key(key);
            if has("rev") && has("kind") && has("data") {
                "change"
            } else if has("item_id") && has("rank") {
                "item"
            } else if has("item_id") && has("revision") && has("message") {
                "sent_message"
            } else if has("entry_id") {
                "entry"
            } else if has("item_id") && has("outcome") {
                "bulk_result"
            } else {
                "container"
            }
        }
        _ => return,
    };
    match resource {
        "array" => value.as_array_mut().into_iter().flatten().for_each(node),
        "change" => {
            node(&mut value["data"]);
            change(value);
        }
        "item" => {
            checkmark(value);
            terminal(value, "answer");
            shared_answers(value, "answer");
        }
        "sent_message" => {
            checkmark(value);
            terminal(value, "outcome");
            shared_answers(value, "outcome");
        }
        "bulk_result" if value["outcome"] == "already_seen" => {
            value["outcome"] = "already_acknowledged".into();
        }
        "container" => {
            for key in CONTAINERS {
                if let Some(inner) = value.get_mut(key) {
                    node(inner);
                }
            }
        }
        _ => {}
    }
}

fn change(change: &mut Value) {
    if change["kind"] == "seen" {
        change["kind"] = "acknowledged".into();
    } else if change["kind"] == "answer" {
        if let Some(data) = change.get_mut("data") {
            terminal(data, "outcome");
        }
    }
}

/// Before the pin, `seen` was the checkmark (and viewed state did not exist).
fn checkmark(resource: &mut Value) {
    if let Some(map) = resource.as_object_mut()
        && !map.contains_key("acknowledged")
        && let Some(seen) = map.remove("seen")
    {
        map.insert("acknowledged".into(), seen);
    }
}

fn terminal(resource: &mut Value, member: &str) {
    if let Some(terminal) = resource.get_mut("terminal") {
        outcome(terminal, member);
    }
}

fn outcome(terminal: &mut Value, member: &str) {
    if let Some(outcome) = terminal.get_mut(member)
        && outcome["kind"] == "seen"
    {
        outcome["kind"] = "acknowledged".into();
    }
}

fn shared_answers(resource: &mut Value, member: &str) {
    if let Some(answers) = resource
        .get_mut("shared")
        .and_then(|shared| shared.get_mut("answers"))
        .and_then(Value::as_array_mut)
    {
        for answer in answers {
            terminal(answer, member);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn maps_each_baseline_name_and_leaves_message_content_alone() {
        let content = json!({"answer_ui":{"actions":[{"id":"seen","label":"Seen","kind":"value",
            "value":{"acknowledgment":"seen"}}]}});
        let sent = |checkmark: &str, kind: &str| {
            json!({"item_id":"a","revision":1,"rev":2,"sender":"app:x","message":content,
                "files":[],checkmark:true,"terminal":{"state":"answered",
                "answer":{"acknowledgment":"seen"},"outcome":{"kind":kind}}})
        };
        assert_eq!(
            reply(json!({"rev":2,"message":sent("seen","seen")})),
            json!({"rev":2,"message":sent("acknowledged","acknowledged")})
        );
        assert_eq!(
            reply(json!({"rev":3,"more":false,"changes":[
                {"rev":3,"kind":"seen","data":{"item_id":"s","event_id":"e"}},
                {"rev":3,"kind":"answer","data":{"answer_id":"x","terminal":{"outcome":{"kind":"seen"}}}},
                {"rev":3,"kind":"advisory","data":{"advisory":{"kind":"unseen_interval_elapsed"}}}]})),
            json!({"rev":3,"more":false,"changes":[
                {"rev":3,"kind":"acknowledged","data":{"item_id":"s","event_id":"e"}},
                {"rev":3,"kind":"answer","data":{"answer_id":"x","terminal":{"outcome":{"kind":"acknowledged"}}}},
                {"rev":3,"kind":"advisory","data":{"advisory":{"kind":"unseen_interval_elapsed"}}}]})
        );
        assert_eq!(
            reply(
                json!({"results":[{"item_id":"a","request_revision":1,"outcome":"already_seen"}]})
            ),
            json!({"results":[{"item_id":"a","request_revision":1,"outcome":"already_acknowledged"}]})
        );
        assert_eq!(
            reply(json!({"server":{},"principal":{},"features":{"bulk_seen":true}})),
            json!({"server":{},"principal":{},"features":{"bulk_acknowledge":true}})
        );
        assert_eq!(
            reply(json!({"rev":1,"item":{"item_id":"a","rank":1,"seen":true,
                "terminal":{"answer":{"kind":"seen"}}}})),
            json!({"rev":1,"item":{"item_id":"a","rank":1,"acknowledged":true,
                "terminal":{"answer":{"kind":"acknowledged"}}}})
        );
        assert_eq!(
            event("seen".into(), 4, json!({"event_id":"e"})),
            ("acknowledged".into(), json!({"event_id":"e"}))
        );
    }

    #[test]
    fn acknowledge_routes_to_seen_only_on_an_older_server() {
        assert_eq!(
            route(&["items", "a", "acknowledge"], None),
            ["items", "a", "seen"]
        );
        assert_eq!(
            route(&["items", "acknowledge"], Some("2026-12-09")),
            ["items", "seen"]
        );
        assert_eq!(
            route(&["items", "a", "acknowledge"], Some(API_VERSION_PIN)),
            ["items", "a", "acknowledge"]
        );
        assert_eq!(
            route(&["items", "a", "answer"], None),
            ["items", "a", "answer"]
        );
    }
}
