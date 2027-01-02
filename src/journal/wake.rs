use std::path::PathBuf;

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{JournalError, JournalStore, OperationRecord};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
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

#[derive(Clone)]
pub struct WakeDelivery {
    pub event: String,
    pub session: String,
    pub send_op: String,
    pub sender: Option<String>,
    pub target: WakeTarget,
    pub update: Value,
    pub handoff: Option<Uuid>,
    pub group: bool,
    pub activity: i64,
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
         ON CONFLICT(session) DO UPDATE SET target = excluded.target
         WHERE json_extract(wake_routes.target, '$.kind') NOT IN ('tightbeam', 'tightbeam-wake', 'tightbeam-reference')
            OR (json_extract(wake_routes.target, '$.kind') = 'tightbeam'
                AND json_extract(excluded.target, '$.kind') = 'tightbeam')",
        params![session, serde_json::to_string(target)?],
    )?;
    tx.execute(
        "INSERT INTO wake_items (item, session, op_id) VALUES (?1, ?2, ?3)
         ON CONFLICT(item) DO UPDATE SET session = excluded.session, op_id = excluded.op_id",
        params![item, session, operation.op_id.to_string()],
    )?;
    record_activity(tx, &session)?;
    Ok(())
}

fn record_activity(db: &rusqlite::Connection, session: &str) -> Result<(), JournalError> {
    db.execute(
        "INSERT INTO wake_activity (session, generation)
         SELECT session, 1 FROM wake_routes WHERE session = ?1
         ON CONFLICT(session) DO UPDATE SET generation = generation + 1",
        [session],
    )?;
    Ok(())
}

impl JournalStore {
    /// Sessions with a registered destination for automatic reply delivery.
    pub fn wake_sessions(&self) -> Result<Vec<String>, JournalError> {
        self.with_read(|db| {
            let mut query = db.prepare("SELECT session FROM wake_routes ORDER BY session")?;
            let sessions = query.query_map([], |row| row.get(0))?;
            Ok(sessions.collect::<Result<Vec<String>, _>>()?)
        })
    }

    /// An in-flight closure may reach the feed before its local receipt.
    pub fn own_wake_closure(&self, wake: &WakeDelivery) -> Result<(bool, bool), JournalError> {
        let item = &wake.update["data"]["item_id"];
        let terminal = &wake.update["data"]["terminal"];
        let (Some(item), Some(at)) = (item.as_str(), terminal["at_ms"].as_i64()) else {
            return Ok((false, false));
        };
        let query = match terminal["state"].as_str() {
            Some("retracted") => {
                "SELECT
                     COALESCE(MAX(state = 'committed'
                         AND json_extract(payload, '$.response.message.terminal.at_ms') = ?3), 0),
                     COALESCE(MAX(state = 'unknown'), 0)
                 FROM operations
                 WHERE kind = 'retract'
                   AND json_extract(payload, '$.wake_origin') = ?1
                   AND json_extract(payload, '$.request.path[2]') = ?2"
            }
            Some("superseded") => {
                "SELECT
                     COALESCE(MAX(state = 'committed'
                         AND json_extract(payload, '$.response.message.created_at_ms') = ?3), 0),
                     COALESCE(MAX(state = 'unknown'), 0)
                 FROM operations
                 WHERE kind = 'send'
                   AND json_extract(payload, '$.prepared_send.wake_target.conversation') = ?1
                   AND EXISTS (
                       SELECT 1 FROM json_each(COALESCE(
                           json_extract(payload, '$.request._resolved_supersedes'),
                           json_extract(payload, '$.request.supersedes')))
                       WHERE value = ?2
                   )"
            }
            _ => return Ok((false, false)),
        };
        self.with_read(|db| {
            db.query_row(query, params![wake.target.conversation, item, at], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(Into::into)
        })
    }

    pub fn note_wake_activity(&self, session: Uuid) -> Result<(), JournalError> {
        self.with_transaction(|tx| record_activity(tx, &session.to_string()))
    }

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
                          AND (NOT ?4 OR json_extract(r.target, '$.kind') IN ('tightbeam', 'tightbeam-wake', 'tightbeam-reference'))
                    )
                    OR EXISTS (
                        SELECT 1 FROM operations
                        WHERE state IN ('prepared', 'unknown')
                          AND json_type(payload, '$.prepared_send.wake_target') = 'object'
                          AND (NOT ?4 OR json_extract(payload, '$.prepared_send.wake_target.kind') IN ('tightbeam', 'tightbeam-wake', 'tightbeam-reference'))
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
                        i.op_id, json_extract(o.payload, '$.request.sender'),
                        COALESCE(a.generation, 0),
                        json_extract(o.payload, '$.prepared_send.wake_target.team'),
                        json_extract(o.payload, '$.prepared_send.wake_target.scope')
                 FROM wake_updates u
                 JOIN wake_items i ON i.item = u.item
                 JOIN wake_routes r ON r.session = i.session
                 LEFT JOIN operations o ON o.op_id = i.op_id
                 LEFT JOIN wake_handoffs h ON h.event = u.event
                 LEFT JOIN wake_activity a ON a.session = i.session
                 WHERE (u.delivered = 0 OR h.op_id IS NOT NULL)
                   AND (json_extract(r.target, '$.kind') != 'claude-channel'
                        OR NOT EXISTS (SELECT 1 FROM wake_channel_offers WHERE event = u.event))
                   AND (json_extract(r.target, '$.kind') IN ('tightbeam', 'tightbeam-wake', 'tightbeam-reference')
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
                    row.get::<_, i64>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                ))
            })?;
            rows.map(|row| {
                let (event, session, target, update, handoff, group, send_op, sender, activity, team, scope) = row?;
                let mut target: WakeTarget = serde_json::from_str(&target)?;
                // Destination stays session-owned; audience metadata belongs to the item’s send.
                target.team = team;
                target.scope = scope;
                let mut update: Value = serde_json::from_str(&update)?;
                if !matches!(target.kind.as_str(), "tightbeam" | "tightbeam-reference") && update["kind"] == "entry" {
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
                    activity,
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

    pub fn withdraw_channel_offer(&self, event: &str) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute("DELETE FROM wake_channel_offers WHERE event = ?1", [event])?;
            Ok(())
        })
    }

    pub fn clear_wakes(&self) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute_batch(
                "DELETE FROM wake_routes; DELETE FROM wake_items; DELETE FROM wake_updates;
                 DELETE FROM wake_handoffs; DELETE FROM wake_channel_offers; DELETE FROM wake_activity;",
            )?;
            Ok(())
        })
    }
}
