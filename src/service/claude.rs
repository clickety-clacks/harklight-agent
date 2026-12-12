use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use harklight_agent::journal::{WakeDelivery, WakeTarget};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Result, run_command};

// One active-session scan covers every pending route in the same Claude
// configuration. Only scan while there is a reply that could be delivered.
#[derive(Default)]
pub(super) struct Activity {
    scans: HashMap<(PathBuf, Option<PathBuf>), Scan>,
}

#[derive(Default)]
struct Scan {
    worker: Option<JoinHandle<std::result::Result<HashSet<Uuid>, String>>>,
    last_start: Option<Instant>,
    active: Option<HashSet<Uuid>>,
    last_failure: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    pid: Option<u32>,
    session_id: Option<Uuid>,
}

impl Activity {
    pub(super) fn collect(&mut self) {
        for scan in self.scans.values_mut() {
            // Use an observation only on the dispatch pass that received it.
            scan.active = None;
            if let Some(worker) = scan.worker.take_if(|worker| worker.is_finished()) {
                match worker
                    .join()
                    .unwrap_or_else(|_| Err("session inspection stopped".into()))
                {
                    Ok(active) => {
                        scan.active = Some(active);
                        scan.last_failure = None;
                    }
                    Err(error) => {
                        if scan.last_failure.as_ref() != Some(&error) {
                            eprintln!("Harklight is holding Claude Code replies: {error}");
                        }
                        scan.last_failure = Some(error);
                    }
                }
            }
        }
    }

    pub(super) fn can_resume(&mut self, target: &WakeTarget) -> bool {
        let scan = self
            .scans
            .entry((target.executable.clone(), target.home.clone()))
            .or_default();
        if let Some(active) = &scan.active {
            return target
                .conversation
                .parse::<Uuid>()
                .is_ok_and(|id| !active.contains(&id));
        }
        if scan.worker.is_none()
            && scan
                .last_start
                .is_none_or(|start| start.elapsed() >= Duration::from_secs(5))
        {
            scan.last_start = Some(Instant::now());
            let target = target.clone();
            scan.worker = Some(thread::spawn(move || {
                active_sessions(&target.executable, target.home.as_deref())
                    .map_err(|error| error.to_string())
            }));
        }
        false
    }
}

fn command(executable: &Path, config_dir: Option<&Path>) -> Command {
    let mut command = Command::new(executable);
    command
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_SESSION_ID");
    if let Some(dir) = config_dir {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    command
}

fn active_sessions(executable: &Path, config_dir: Option<&Path>) -> Result<HashSet<Uuid>> {
    let output = command(executable, config_dir)
        .args(["agents", "--json"])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(format!("claude agents --json exited with {}", output.status).into());
    }
    let sessions: Vec<Session> = serde_json::from_slice(&output.stdout)?;
    sessions
        .into_iter()
        .filter(|session| session.pid.is_some())
        .map(|session| {
            session
                .session_id
                .ok_or_else(|| "Claude Code reported a live session without its ID".into())
        })
        .collect()
}

pub(super) fn check(executable: &Path) -> Result<()> {
    let config_dir = env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    active_sessions(executable, config_dir.as_deref())
        .map(|_| ())
        .map_err(|error| {
            format!(
                "update Claude Code to a version that supports `claude agents --json` ({error})"
            )
            .into()
        })
}

fn transcript_contains(target: &WakeTarget, header: &str) -> Result<bool> {
    let projects = match &target.home {
        Some(dir) => dir.join("projects"),
        None => {
            PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".claude/projects")
        }
    };
    let projects = match fs::read_dir(projects) {
        Ok(projects) => projects,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let transcript = format!("{}.jsonl", target.conversation);
    for project in projects {
        let project = project?;
        if !project.file_type()?.is_dir() {
            continue;
        }
        let file = match fs::File::open(project.path().join(&transcript)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for line in BufReader::new(file).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let record: Value = serde_json::from_str(&line)?;
            if record["type"] != "user" || record["message"]["role"] != "user" {
                continue;
            }
            let content = &record["message"]["content"];
            if content
                .as_str()
                .is_some_and(|text| text.starts_with(header))
                || content.as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["type"] == "text"
                            && block["text"]
                                .as_str()
                                .is_some_and(|text| text.starts_with(header))
                    })
                })
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn resume(delivery: &WakeDelivery, device_id: &str) -> Result<()> {
    let target = &delivery.target;
    let mut event = Sha256::new();
    event.update(device_id);
    event.update([0]);
    event.update(&delivery.event);
    let header = format!(
        "Harklight update for session {}:\nHarklight event: {}\n",
        delivery.session,
        hex::encode(event.finalize())
    );
    if transcript_contains(target, &header)? {
        return Ok(());
    }
    let prompt = format!("{header}{}", delivery.update);
    let mut command = command(&target.executable, target.home.as_deref());
    if let Some(cwd) = &target.working_directory {
        command.current_dir(cwd);
    }
    // A manual reopen can overlap the whole headless turn.
    let result = run_command(command.stdout(Stdio::null()).args([
        "--print",
        "--resume",
        &target.conversation,
        &prompt,
    ]));
    if let Err(error) = result {
        if transcript_contains(target, &header)? {
            eprintln!("Claude Code recorded the Harklight reply before its turn failed: {error}");
            return Ok(());
        }
        return Err(error);
    }
    Ok(())
}
