//! The person side of the client API: the inbox and the person's own writes
//! (answer, Acknowledge, bulk Acknowledge, Progress dismissal and Chat replies), with the
//! same `op_id` journaling and retry as the agent's writes.

use std::path::PathBuf;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::journal::{JournalStore, PreparedRequest, RequestMethod};

use super::{
    AgentClient, V2Error, mutations,
    writes::{self, WriteFailure},
};

impl AgentClient {
    /// `GET /v2/inbox`: one page of the person's items in rank order.
    pub fn inbox(&self, limit: Option<u64>, page: Option<&str>) -> Result<Value, V2Error> {
        let limit = limit.map(|limit| limit.to_string());
        let query: Vec<_> = [("limit", limit.as_deref()), ("page", page)]
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect();
        self.read(&["inbox"], &query)
    }

    /// `GET /v2/items/{id}`; with `entries`, also its entries page as
    /// `{item, entries}`.
    pub fn person_item(
        &self,
        item_id: &str,
        entries: Option<(Option<&str>, Option<u64>)>,
    ) -> Result<Value, V2Error> {
        let item = self.read(&["items", item_id], &[])?;
        let Some((before, limit)) = entries else {
            return Ok(item);
        };
        let limit = limit.map(|limit| limit.to_string());
        let query: Vec<_> = [("before", before), ("limit", limit.as_deref())]
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect();
        let entries = self.read(&["items", item_id, "entries"], &query)?;
        Ok(json!({"item":item,"entries":entries}))
    }
}

/// What a person answers. At most one of `choice`, `comment` and `result`,
/// except `choice` with `comment` as that choice's note; none is "no comment".
#[derive(Default)]
pub struct Answer<'a> {
    pub item_id: &'a str,
    pub request_revision: u64,
    pub choice: Option<&'a str>,
    pub comment: Option<&'a str>,
    /// Present selects a structured answer, `null` included.
    pub result: Option<Value>,
    pub selections: Option<Value>,
}

/// Refuse a new operation that needs a Server feature the Server doesn't
/// advertise in `GET /v2/me` under any of `names` (the current name first).
/// A journaled operation is resent as saved.
fn require_feature(
    client: &AgentClient,
    journal: &JournalStore,
    op_id: Option<Uuid>,
    operation: &str,
    names: &[&str],
    description: &str,
) -> Result<(), WriteFailure> {
    if let Some(key) = op_id
        && journal.operation(key)?.is_some()
    {
        return Ok(());
    }
    let me = client
        .read(&["me"], &[])
        .map_err(|error| WriteFailure::local(error.to_string()))?;
    if names.iter().any(|name| me["features"][name] == true) {
        return Ok(());
    }
    let feature = names[0];
    Err(WriteFailure::from_saved_refusal(json!({
        "kind":"unsupported","operation":operation,"error":"unsupported","feature":feature,
    }))
    .with_detail(format!("The Server does not advertise {description}.")))
}

pub fn answer(
    client: &AgentClient,
    journal: &mut JournalStore,
    answer: Answer<'_>,
    op_id: Option<Uuid>,
) -> Result<Value, WriteFailure> {
    if answer.result.is_some() && (answer.choice.is_some() || answer.comment.is_some()) {
        return Err(WriteFailure::local_refusal(
            "an answer carries a result or a choice and comment, not both",
        ));
    }
    if answer.selections.is_some() {
        if answer.result.is_none() {
            return Err(WriteFailure::local_refusal("selections need a result"));
        }
        if !answer.selections.as_ref().is_some_and(Value::is_array) {
            return Err(WriteFailure::local_refusal(
                "selections must be a JSON array",
            ));
        }
        require_feature(
            client,
            journal,
            op_id,
            "answer",
            &["ui1_selections"],
            "UI/1 answer selections",
        )?;
    }
    let mut body = json!({"request_revision":answer.request_revision});
    if let Some(choice) = answer.choice {
        body["choice"] = choice.into();
    }
    if let Some(comment) = answer.comment {
        body["comment"] = comment.into();
    }
    if let Some(result) = answer.result {
        body["result"] = result;
    }
    if let Some(selections) = answer.selections {
        body["selections"] = selections;
    }
    writes::post(
        client,
        journal,
        "answer",
        None,
        op_id,
        &["items", answer.item_id, "answer"],
        body,
    )
}

/// Acknowledge an item as the person (`POST /v2/items/{id}/acknowledge`;
/// `/seen` on a Server before the pin).
pub fn acknowledge(
    client: &AgentClient,
    journal: &mut JournalStore,
    item_id: &str,
    request_revision: Option<u64>,
    op_id: Option<Uuid>,
) -> Result<Value, WriteFailure> {
    let body = request_revision.map_or_else(
        || json!({}),
        |revision| json!({"request_revision":revision}),
    );
    writes::post(
        client,
        journal,
        "acknowledge",
        None,
        op_id,
        &["items", item_id, "acknowledge"],
        body,
    )
}

/// Acknowledge an exact snapshot of FYIs (`POST /v2/items/acknowledge`;
/// `/v2/items/seen` on a Server before the pin). A retry resends the same
/// ordered snapshot, as the bulk Acknowledge contract requires.
pub fn bulk_acknowledge(
    client: &AgentClient,
    journal: &mut JournalStore,
    items: &[(String, u64)],
    op_id: Option<Uuid>,
) -> Result<Value, WriteFailure> {
    require_feature(
        client,
        journal,
        op_id,
        "bulk-acknowledge",
        // `bulk_seen` when HARKLIGHT_API_VERSION asks for an earlier version.
        &["bulk_acknowledge", "bulk_seen"],
        "bulk Acknowledge",
    )?;
    let items: Vec<_> = items
        .iter()
        .map(|(item_id, revision)| json!({"item_id":item_id,"request_revision":revision}))
        .collect();
    writes::post(
        client,
        journal,
        "bulk-acknowledge",
        None,
        op_id,
        &["items", "acknowledge"],
        json!({"items":items}),
    )
}

pub fn dismiss(
    client: &AgentClient,
    journal: &mut JournalStore,
    item_id: &str,
    request_revision: u64,
    op_id: Option<Uuid>,
) -> Result<Value, WriteFailure> {
    require_feature(
        client,
        journal,
        op_id,
        "dismiss",
        &["progress_dismissal"],
        "Progress dismissal",
    )?;
    writes::post(
        client,
        journal,
        "dismiss",
        None,
        op_id,
        &["items", item_id, "dismiss"],
        json!({"request_revision":request_revision}),
    )
}

/// A Chat reply written as the person (`POST /v2/items/{id}/replies`),
/// distinct from the agent's own reply on its sent message.
pub fn person_reply(
    client: &AgentClient,
    journal: &mut JournalStore,
    item_id: &str,
    text: &str,
    file_ids: &[String],
    files: &[PathBuf],
    op_id: Option<Uuid>,
) -> Result<Value, WriteFailure> {
    let mut body = json!({"text":text});
    if !file_ids.is_empty() {
        body["file_ids"] = json!(file_ids);
    }
    mutations::submit(
        client,
        journal,
        op_id,
        mutations::Mutation {
            operation: "person-reply",
            item_id,
            session: None,
            draft: PreparedRequest {
                method: RequestMethod::Post,
                path: vec!["items".into(), item_id.into(), "replies".into()],
                if_match: None,
                body: body.to_string(),
            },
            files,
        },
    )
}

/// Whether a person write's response matches its request. `None` for other kinds.
pub(super) fn valid_response(
    kind: &str,
    path: &[String],
    request: &Value,
    response: &Value,
) -> Option<bool> {
    if kind == "bulk-acknowledge" {
        let (Some(sent), Some(results)) =
            (request["items"].as_array(), response["results"].as_array())
        else {
            return Some(false);
        };
        return Some(
            sent.len() == results.len()
                && sent.iter().zip(results).all(|(sent, result)| {
                    result["item_id"] == sent["item_id"]
                        && result["request_revision"] == sent["request_revision"]
                        && matches!(
                            result["outcome"].as_str(),
                            Some(
                                "marked"
                                    | "already_acknowledged"
                                    | "already_seen"
                                    | "stale"
                                    | "ineligible"
                                    | "retryable"
                            )
                        )
                }),
        );
    }
    if !matches!(kind, "answer" | "acknowledge" | "dismiss" | "person-reply") {
        return None;
    }
    let Some(item_id) = path.get(1) else {
        return Some(false);
    };
    let Some(rev) = response["rev"].as_u64() else {
        return Some(false);
    };
    let item = &response["item"];
    let entry = &response["entry"];
    Some(match kind {
        "answer" | "acknowledge" => item["item_id"] == *item_id,
        "dismiss" => item["item_id"] == *item_id && item["progress_dismissed"] == true,
        _ => {
            entry["item_id"] == *item_id
                && entry["entry_id"].as_str().is_some_and(|id| !id.is_empty())
                && entry["rev"]
                    .as_u64()
                    .is_some_and(|entry_rev| entry_rev <= rev)
                && entry["kind"] == "reply"
                && entry["author"] == "person"
                && (entry["text"] == request["text"]
                    || (request["text"] == "" && entry["text"].is_null()))
        }
    })
}
