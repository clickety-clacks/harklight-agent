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
}

pub struct WakeDelivery {
    pub event: String,
    pub session: String,
    pub target: WakeTarget,
    pub update: Value,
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
        let Some(item) = data["item_id"].as_str() else {
            return Ok(());
        };
        let event = match update["kind"].as_str() {
            Some("entry") if data["author"] == "person" && data["kind"] == "reply" => {
                let Some(id) = data["entry_id"].as_str() else {
                    return Ok(());
                };
                format!("entry:{id}")
            }
            Some("message") if data["terminal"]["state"] == "answered" => {
                let Some(at) = data["terminal"]["at_ms"].as_u64() else {
                    return Ok(());
                };
                format!("answer:{item}:{at}")
            }
            _ => return Ok(()),
        };
        self.with_transaction(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO wake_updates (event, item, payload)
                 SELECT ?1, ?2, ?3
                 WHERE EXISTS (SELECT 1 FROM wake_items WHERE item = ?2)
                    OR EXISTS (
                        SELECT 1 FROM operations
                        WHERE state IN ('prepared', 'unknown')
                          AND json_type(payload, '$.prepared_send.wake_target') = 'object'
                    )",
                params![event, item, serde_json::to_string(update)?],
            )?;
            Ok(())
        })
    }

    pub fn pending_wakes(&self) -> Result<Vec<WakeDelivery>, JournalError> {
        self.with_read(|db| {
            let mut statement = db.prepare(
                "SELECT u.event, i.session, r.target, u.payload
                 FROM wake_updates u
                 JOIN wake_items i ON i.item = u.item
                 JOIN wake_routes r ON r.session = i.session
                 WHERE u.delivered = 0
                 ORDER BY u.rowid",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            rows.map(|row| {
                let (event, session, target, update) = row?;
                Ok(WakeDelivery {
                    event,
                    session,
                    target: serde_json::from_str(&target)?,
                    update: serde_json::from_str(&update)?,
                })
            })
            .collect()
        })
    }

    pub fn finish_wake(&self, event: &str) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute(
                "UPDATE wake_updates SET delivered = 1 WHERE event = ?1",
                [event],
            )?;
            Ok(())
        })
    }

    pub fn clear_wakes(&self) -> Result<(), JournalError> {
        self.with_transaction(|tx| {
            tx.execute_batch(
                "DELETE FROM wake_routes; DELETE FROM wake_items; DELETE FROM wake_updates;",
            )?;
            Ok(())
        })
    }
}
