use std::{
    env,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

use serde_json::{Value, json};

use super::{Connection, Delivery, Result, WakeDelivery, WakeTarget, find_program};

pub(super) fn target(conversation: String, home: Option<PathBuf>) -> WakeTarget {
    let mut target = WakeTarget {
        team: None,
        scope: None,
        kind: "tightbeam".into(),
        conversation,
        executable: PathBuf::from("tightbeam"),
        home,
        cwd: None,
    };
    if let Some(executable) = find_program("tightbeam") {
        target.executable = executable;
        if supports_wake(&target) {
            target.kind = "tightbeam-wake".into();
        }
    }
    target
}

pub(super) fn reference_target(conversation: String, home: PathBuf) -> Option<WakeTarget> {
    let mut target = target(conversation, Some(home));
    if target.kind != "tightbeam-wake" {
        eprintln!(
            "Automatic Tightbeam replies are unavailable for this remote send. Read the conversation through the same Agent."
        );
        return None;
    }
    target.kind = "tightbeam-reference".into();
    Some(target)
}

fn command(target: &WakeTarget) -> Command {
    let mut command = Command::new(&target.executable);
    if let Some(home) = &target.home {
        command.env("TIGHTBEAM_BASE_DIR", home);
    }
    // Use the reply service's configured gateway, independent of the worktree
    // where the send happened. Tightbeam reads its own connection settings.
    command
        .env_remove("TIGHTBEAM_URL")
        .env_remove("TIGHTBEAM_TOKEN");
    if let Some(home) = env::var_os("HOME") {
        command.current_dir(home);
    }
    command
}

fn supports_wake(target: &WakeTarget) -> bool {
    let Ok(output) = command(target).arg("gateway-version").output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    serde_json::from_slice::<Value>(&output.stdout).is_ok_and(|version| {
        version["features"].as_array().is_some_and(|features| {
            features
                .iter()
                .any(|feature| feature == "wake-successor-v1")
        })
    })
}

pub(super) fn wake(
    connection: &Connection,
    account: &str,
    delivery: &WakeDelivery,
) -> Result<Delivery> {
    let target = &delivery.target;
    let key = serde_json::to_string(&(&connection.device_id, &delivery.event))?;
    let prompt = if target.kind == "tightbeam-reference" {
        let reference = json!({
            "account": account,
            "session_handle": delivery.session,
            "team": target.team,
            "scope": target.scope.as_deref().unwrap_or("account"),
        });
        format!(
            "A Harklight update is ready. Read it from the same remote Agent using this reference: {reference}"
        )
    } else {
        let update = json!({
            "account": account,
            "session_handle": delivery.session,
            "sender_id": delivery.sender,
            "send_op": delivery.send_op,
            "event": delivery.event,
            "update": delivery.update,
        });
        format!(
            "Harklight update for conversation {}:\n{}",
            delivery.session, update
        )
    };
    let mut child = command(target)
        .args([
            "wake",
            "--session",
            &target.conversation,
            "--prompt-stdin",
            "--key",
            &key,
            "--as-process",
            "harklight-agent",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let written = writeln!(child.stdin.take().expect("piped wake stdin"), "{prompt}",);
    let output = child.wait_with_output()?;
    if output.status.success() {
        written?;
        let receipt: Value = serde_json::from_slice(&output.stdout)?;
        if receipt["wakeId"].as_str().is_some_and(|id| !id.is_empty()) {
            return Ok(Delivery::Done);
        }
        return Err("Tightbeam did not return a wake ID".into());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr
        .lines()
        .last()
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .is_some_and(|receipt| receipt["error"]["code"] == "session_retired")
    {
        return Ok(Delivery::Skipped);
    }
    Err(format!(
        "Tightbeam wake exited with {}: {}",
        output.status,
        stderr.trim()
    )
    .into())
}
