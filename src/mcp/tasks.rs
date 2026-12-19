//! MCP tasks (`io.modelcontextprotocol/tasks`, protocol 2026-07-28) for
//! `listen`: a client that supports tasks gets a task at once and is told when
//! the person's answer or Chat arrives, without holding the call open.
//!
//! Each task is one JSON row in the state directory, so a task id stays
//! answerable on a new connection and after the client resumes. The worker that
//! waits for the person holds an exclusive lock on the task's lock file; a
//! `tasks/get` on a new connection starts a worker only when nobody holds it.

use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use fs2::FileExt;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Runner, Server};

pub const EXTENSION: &str = "io.modelcontextprotocol/tasks";
/// The client tracks a task for seven days.
const TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const POLL_INTERVAL_MS: u64 = 10_000;

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// Task rows on disk, and the workers this process runs.
pub struct Tasks {
    dir: PathBuf,
    write: Mutex<()>,
    running: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Tasks {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            write: Mutex::default(),
            running: Mutex::default(),
        }
    }

    fn row_path(&self, id: &str) -> Option<PathBuf> {
        // Only ids this server minted name a row.
        Uuid::parse_str(id)
            .ok()
            .map(|id| self.dir.join(format!("{}.json", id.hyphenated())))
    }

    fn read(&self, id: &str) -> Option<Map<String, Value>> {
        let text = fs::read_to_string(self.row_path(id)?).ok()?;
        match serde_json::from_str(&text).ok()? {
            Value::Object(row) => Some(row),
            _ => None,
        }
    }

    fn save(&self, id: &str, row: &Map<String, Value>) -> io::Result<()> {
        let path = self
            .row_path(id)
            .ok_or_else(|| io::Error::other("bad task id"))?;
        fs::create_dir_all(&self.dir)?;
        let staged = path.with_extension("tmp");
        fs::write(&staged, serde_json::to_vec(row)?)?;
        fs::rename(staged, path)
    }

    /// Start a task for these `listen` arguments. Returns the task as
    /// `tools/call` answers it.
    pub fn create(&self, arguments: &Map<String, Value>) -> io::Result<Value> {
        let _write = self.write.lock().unwrap();
        self.prune();
        let id = Uuid::new_v4().to_string();
        let now = now_ms();
        let mut row = Map::new();
        row.insert("taskId".into(), id.clone().into());
        row.insert("status".into(), "working".into());
        row.insert("createdMs".into(), now.into());
        row.insert("lastUpdatedMs".into(), now.into());
        row.insert("arguments".into(), arguments.clone().into());
        self.save(&id, &row)?;
        let mut task = task_json(&row);
        task["resultType"] = "task".into();
        Ok(task)
    }

    /// Rows past their time to live are gone.
    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let created = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|row| row["createdMs"].as_u64());
            if created.is_some_and(|created| created + TTL_MS < now_ms()) {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(path.with_extension("lock"));
            }
        }
    }

    /// The task as `tasks/get` answers it, and whether it still needs a worker
    /// in this process.
    pub fn get(&self, id: &str) -> Option<(Value, bool)> {
        let row = self.read(id)?;
        let waiting = row["status"] == "working" && !self.running.lock().unwrap().contains_key(id);
        let mut task = task_json(&row);
        task["resultType"] = "complete".into();
        Some((task, waiting))
    }

    pub fn cancel(&self, id: &str) -> bool {
        let _write = self.write.lock().unwrap();
        let Some(mut row) = self.read(id) else {
            return false;
        };
        if row["status"] == "working" {
            row.insert("status".into(), "cancelled".into());
            row.insert("lastUpdatedMs".into(), now_ms().into());
            let _ = self.save(id, &row);
        }
        if let Some(flag) = self.running.lock().unwrap().get(id) {
            flag.store(true, Ordering::SeqCst);
        }
        true
    }

    /// The client closed the connection: stop this process's workers without
    /// ending their tasks.
    pub fn stop_all(&self) {
        for flag in self.running.lock().unwrap().values() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Begin the worker for a task: `Some` flag when this process should run it.
    pub fn begin(&self, id: &str) -> Option<Arc<AtomicBool>> {
        let mut running = self.running.lock().unwrap();
        if running.contains_key(id) {
            return None;
        }
        let flag = Arc::new(AtomicBool::new(false));
        running.insert(id.to_owned(), flag.clone());
        Some(flag)
    }

    fn finish(&self, id: &str, outcome: Outcome) {
        let _write = self.write.lock().unwrap();
        let Some(mut row) = self.read(id) else { return };
        if row["status"] != "working" {
            return;
        }
        match outcome {
            Outcome::Completed(result) => {
                row.insert("status".into(), "completed".into());
                row.insert("result".into(), result);
            }
            Outcome::Failed(message) => {
                row.insert("status".into(), "failed".into());
                row.insert("error".into(), json!({"code": -32603, "message": message}));
            }
        }
        row.insert("lastUpdatedMs".into(), now_ms().into());
        let _ = self.save(id, &row);
    }
}

enum Outcome {
    Completed(Value),
    Failed(String),
}

fn task_json(row: &Map<String, Value>) -> Value {
    let at = |key: &str| super::super::commands::rfc3339_utc(row[key].as_u64().unwrap_or_default());
    let mut task = json!({
        "taskId": row["taskId"],
        "status": row["status"],
        "createdAt": at("createdMs"),
        "lastUpdatedAt": at("lastUpdatedMs"),
        "ttlMs": TTL_MS,
        "pollIntervalMs": POLL_INTERVAL_MS,
    });
    for key in ["result", "error"] {
        if let Some(value) = row.get(key) {
            task[key] = value.clone();
        }
    }
    task
}

/// Wait for the person as `listen` does, again and again until something
/// arrives or `listen` fails, and record what it returned.
pub fn work<R: Runner>(server: &Server<R>, tasks: &Tasks, id: &str, stop: &AtomicBool) {
    let lock = tasks
        .row_path(id)
        .and_then(|path| File::create(path.with_extension("lock")).ok());
    // Another connection's worker already waits for this task.
    let held = lock
        .as_ref()
        .is_none_or(|lock| lock.try_lock_exclusive().is_err());
    while !held {
        let Some(row) = tasks.read(id) else { break };
        if row["status"] != "working" || stop.load(Ordering::SeqCst) {
            break;
        }
        let arguments = row["arguments"].as_object().cloned().unwrap_or_default();
        let result = server.call_tool("listen", &arguments, stop, &|| {});
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if result["isError"] == true {
            let body = &result["structuredContent"];
            let message = body["message"]
                .as_str()
                .or_else(|| body["error"].as_str())
                .map_or_else(|| body.to_string(), str::to_owned);
            tasks.finish(id, Outcome::Failed(message));
            break;
        }
        // `timeout_seconds` lapsing doesn't end the task.
        if result["structuredContent"]["timed_out"] == true {
            continue;
        }
        let mut result = result;
        result["resultType"] = "complete".into();
        tasks.finish(id, Outcome::Completed(result));
        break;
    }
    tasks.running.lock().unwrap().remove(id);
}
