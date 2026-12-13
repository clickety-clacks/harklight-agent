use std::path::PathBuf;

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{JournalError, JournalStore, OperationRecord};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeTarget {
    pub kind: String,
    pub conversation: String,
    pub executable: PathBuf,
    pub home: Option<PathBuf>,
    #[serde(
        default,
        alias = "working_directory",
        skip_serializing_if = "Option::is_none"
    )]
    pub cwd: Option<PathBuf>,
}

pub struct WakeDelivery {
    pub event: String,
    pub session: String,
    pub send_op: String,
    pub sender: Option<String>,
    pub target: WakeTarget,
    pub update: Value,
    pub handoff: Option<Uuid>,
    pub group: bool,
}

impl WakeDelivery {
    /// The Server accepts handoff receipts for Chat and answers.
    pub fn has_receipt(&self) -> bool {
        matches!(self.update["kind"].as_str(), Some("entry" | "answer"))
            || self.update["data"]["terminal"]["state"] == "answered"
    }
}

pub(super) fn bind_send(
    tx: &Transaction<'_>,
    operation: &OperationRecord,
    item: &str,
) -> Result<(), JournalError> {
    let Some(target) = operation
        .prepared_send
        .as_ref()
        .and_then(|send| send.wake_target.as_ref())
    else {
        return Ok(());
    };
    if operation.session_handle.is_nil() {
        return Ok(());
    }
    let session = operation.session_handle.to_string();
    tx.execute(
        "INSERT INTO wake_routes (session, target) VALUES (?1, ?2)
         ON CONFLICT(session) DO UPDATE SET target = excluded.target",
        params![session, serde_json::to_string(target)?],
    )?;
    tx.execute(
        "INSERT INTO wake_items (item, session, op_id) VALUES (?1, ?2, ?3)
         ON CONFLICT(item) DO UPDATE SET session = excluded.session, op_id = excluded.op_id",
        params![item, session, operation.op_id.to_string()],
    )?;
    Ok(())
}

pub(super) fn end_session(tx: &Transaction<'_>, session: Uuid) -> Result<(), JournalError> {
    let session = session.to_string();
    tx.execute(
        "DELETE FROM wake_channel_offers WHERE event IN (
            SELECT u.event FROM wake_updates u JOIN wake_items i ON i.item = u.item
            WHERE i.session = ?1
         )",
        [&session],
    )?;
    tx.execute(
        "DELETE FROM wake_handoffs WHERE event IN (
            SELECT u.event FROM wake_updates u JOIN wake_items i ON i.item = u.item
            WHERE i.session = ?1
         )",
        [&session],
    )?;
    tx.execute(
        "DELETE FROM wake_updates WHERE item IN (SELECT item FROM wake_items WHERE session = ?1)",
        [&session],
    )?;
    tx.execute("DELETE FROM wake_routes WHERE session = ?1", [&session])?;
    tx.execute("DELETE FROM wake_items WHERE session = ?1", [&session])?;
    Ok(())
}

impl JournalStore {
    /// Save the update before the observation feed advances its checkpoint.
    /// A reply can reach the stream while its send is still settling locally.
    /// An unrouted reply stays pending on the Server and is not handed off here.
    pub fn capture_wake_update(&self, update: &Value) -> Result<(), JournalError> {
        if update["pending"] == false {
            return Ok(());
        }
        let data = &update["data"];
        let delivery = match update["kind"].as_str() {
            Some("entry") => &data["delivery"],
            _ => &data["terminal"]["delivery"],
        };
        if !delivery["outcome"].is_null() || delivery["acted"] == true {
            return Ok(());
        }
        let Some(item) = data["item_id"].as_str() else {
            return Ok(());
        };
        let (event, tightbeam_only) = match update["kind"].as_str() {
            Some("entry") if data["author"] == "person" && data["kind"] == "reply" => {
                let Some(id) = data["entry_id"].as_str() else {
                    return Ok(());
                };
                (format!("entry:{id}"), false)
            }
            Some("message")
                if data["terminal"]["state"] == "answered" && data.get("shared").is_none() =>
            {
                let Some(at) = data["terminal"]["at_ms"].as_u64() else {
                    return Ok(());
                };
                (format!("answer:{item}:{at}"), false)
            }
            Some("answer") if data["terminal"]["state"] == "answered" => {
                let Some(id) = data["answer_id"].as_str() else {
                    return Ok(());
                };
                (format!("shared-answer:{id}"), false)
            }
            Some("message") if data["terminal"].is_null() && data["acknowledged"] == true => {
                // On a personal message the Server exposes Acknowledge on the item revision.
                let Some(revision) = data["revision"].as_u64() else {
                    return Ok(());
                };
                (format!("acknowledged:{item}:{revision}"), true)
            }
            Some("message") => {
                let terminal = &data["terminal"];
                let (Some(state), Some(at)) =
                    (terminal["state"].as_str(), terminal["at_ms"].as_u64())
                else {
                    return Ok(());
                };
                // Shared answers are delivered through their individual answer records.
                if state == "answered" {
                    return Ok(());
                }
                (format!("terminal:{item}:{state}:{at}"), true)
            }
            Some("acknowledged" | "seen") => {
                let Some(id) = data["event_id"].as_str() else {
                    return Ok(());
                };
                (format!("acknowledged:{id}"), true)
            }
            _ => return Ok(()),
        };
        self.with_transaction(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO wake_updates (event, item, payload)
                 SELECT ?1, ?2, ?3
                 WHERE EXISTS (
                        SELECT 1 FROM wake_items i JOIN wake_routes r ON r.session = i.session
                        WHERE i.item = ?2
                          AND (NOT ?4 OR json_extract(r.target, '$.kind') = 'tightbeam')
                    )
                    OR EXISTS (
                        SELECT 1 FROM operations
                        WHERE state IN ('prepared', 'unknown')
                          AND json_type(payload, '$.prepared_send.wake_target') = 'object'
                          AND (NOT ?4 OR json_extract(payload, '$.prepared_send.wake_target.kind') = 'tightbeam')
                    )",
                params![event, item, serde_json::to_string(update)?, tightbeam_only],
            )?;
            Ok(())
        })
    }

    pub fn pending_wakes(&self) -> Result<Vec<WakeDelivery>, JournalError> {
        self.with_read(|db| {
            let mut statement = db.prepare(
                "SELECT u.event, i.session, r.target, u.payload, h.op_id,
                        COALESCE(json_extract(o.payload, '$.prepared_send.request.recipients.kind') = 'group', 0),
                        i.op_id, json_extract(o.payload, '$.request.sender')
                 FROM wake_updates u
                 JOIN wake_items i ON i.item = u.item
                 JOIN wake_routes r ON r.session = i.session
                 LEFT JOIN operations o ON o.op_id = i.op_id
                 LEFT JOIN wake_handoffs h ON h.event = u.event
                 WHERE (u.delivered = 0 OR h.op_id IS NOT NULL)
                   AND (json_extract(r.target, '$.kind') != 'claude-channel'
                        OR NOT EXISTS (SELECT 1 FROM wake_channel_offers WHERE event = u.event))
                   AND (json_extract(r.target, '$.kind') = 'tightbeam'
                        OR (u.event NOT LIKE 'terminal:%' AND u.event NOT LIKE 'acknowledged:%'))
                 ORDER BY u.rowid",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, bool>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                ))
            })?;
            rows.map(|row| {
                let (event, session, target, update, handoff, group, send_op, sender) = row?;
                let target: WakeTarget = serde_json::from_str(&target)?;
                let mut update: Value = serde_json::from_str(&update)?;
                if target.kind != "tightbeam" && update["kind"] == "entry" {
                    update["data"] = crate::v2::with_chat_notice(update["data"].take());
                }
                Ok(WakeDelivery {
                    event,
                    session,
                    send_op,
                    sender,
                    target,
                    update,
                    handoff: handoff
                        .map(|id| Uuid::parse_str(&id).map_err(std::io::Error::other))
                        .transpose()?,
                    group,
                })
            })
            .collect()
        })
    }

    pub fn finish_wake(&self, event: &str, receipt: bool) -> Result<Option<Uuid>, JournalError> {
        self.with_transaction(|tx| {
            let changed = tx.execute(
                "UPDATE wake_updates SET delivered = 1 WHERE event = ?1",
                [event],
            )?;
            if changed == 0 || !receipt {
                return Ok(None);
            }
            let op_id = Uuid::new_v4();
            tx.execute(
                "INSERT INTO wake_handoffs (event, op_id) VALUES (?1, ?2)",
                params![event, op_id.to_string()],
            )?;
            Ok(Some(op_id))
        })
    }

    pub fn finish_handoff(&self, event: &str) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute("DELETE FROM wake_handoffs WHERE event = ?1", [event])?;
            Ok(())
        })
    }

    pub fn record_channel_offer(&self, event: &str) -> Result<bool, JournalError> {
        self.with_transaction(|tx| {
            let changed = tx.execute(
                "INSERT OR IGNORE INTO wake_channel_offers (event)
                 SELECT event FROM wake_updates WHERE event = ?1 AND delivered = 0",
                [event],
            )?;
            Ok(changed != 0)
        })
    }

    pub fn clear_wakes(&self) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute_batch(
                "DELETE FROM wake_routes; DELETE FROM wake_items; DELETE FROM wake_updates;
                 DELETE FROM wake_handoffs; DELETE FROM wake_channel_offers;",
            )?;
            Ok(())
        })
    }
}
