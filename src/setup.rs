use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::Command,
    thread,
    time::Duration,
};

use harklight_agent::{
    commands::MessageFieldOptions,
    enrollment::{self, EnrollmentError},
    journal::JournalStore,
    v2::{
        AgentClient, feed, sends,
        writes::{self, ControlWrite, WriteFailure},
    },
};
use serde_json::Value;
use uuid::Uuid;

use crate::{Cli, device_identity, device_journal, fail, identity_dir, write_failure};

/// The friendly sender label on setup's test question. The Server accepts any
/// label; it never reads `/v2/me` `sender_names`.
const SETUP_SENDER: &str = "Harklight Agent setup";

pub(super) fn run(cli: &Cli, invitation: Option<&OsStr>, label: Option<&str>) {
    let directory = identity_dir(cli);
    let mut show_code = true;
    let mut waiting = |code: &str| {
        if show_code {
            println!("Approve this connection in Devices:");
            println!("  Code on device:  {code}");
            println!("Waiting for approval…");
            io::stdout()
                .flush()
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            show_code = false;
        }
    };

    let new_enrollment = if directory.join("enrollment.json").is_file() {
        if invitation.is_some() {
            fail(
                "This computer already has an enrollment. Run `harklight-agent setup` to check it."
                    .into(),
                2,
            );
        }
        false
    } else {
        let state = match enrollment_value(enrollment::resume_setup(&directory, &mut waiting)) {
            Some(state) => state,
            None => {
                let Some(invitation) = invitation else {
                    println!(
                        "This computer is not connected. Create an invitation in Devices and run `harklight-agent setup <invitation>`."
                    );
                    return;
                };
                let default_label = label.is_none().then(host_name).flatten();
                enrollment_value(enrollment::start_setup(
                    &directory,
                    invitation,
                    label.or(default_label.as_deref()),
                ))
            }
        };
        let mut state = state;
        while state["state"] == "pending" {
            waiting(
                state["approval_code"]
                    .as_str()
                    .expect("validated approval code"),
            );
            thread::sleep(Duration::from_secs(2));
            state = enrollment_value(enrollment::resume_setup(&directory, &mut waiting))
                .unwrap_or_else(|| fail("The saved enrollment request is missing.".into(), 1));
        }
        if state["state"] != "approved" {
            fail(
                format!(
                    "This enrollment request ended ({}). Move the identity directory at {} aside, create a new invitation in Devices, and run setup again.",
                    state["state"].as_str().unwrap_or("unknown"),
                    directory.display()
                ),
                2,
            );
        }
        true
    };

    let identity = device_identity(cli);
    let client =
        AgentClient::new(identity.clone()).unwrap_or_else(|error| fail(error.to_string(), 1));
    println!("Server: {}:{}", identity.name, identity.port);
    if let Some(person_id) = identity.person_id {
        println!("Account: {person_id}");
    }
    println!("Device: {}", identity.device_id);
    install_skill();
    if new_enrollment {
        let mut journal = device_journal(cli, &identity.device_id);
        test_connection(&client.with_ack2(true), &mut journal);
    }
}

fn enrollment_value<T>(result: Result<T, EnrollmentError>) -> T {
    result.unwrap_or_else(|error| fail(error.message, error.exit_code))
}

fn host_name() -> Option<String> {
    let output = Command::new("hostname").output().ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (output.status.success() && !name.is_empty()).then(|| name.to_owned())
}

/// A Server released before sender names became free labels refuses the
/// test question's label as `forbidden`. From 0.2.42 the refusal lists the
/// granted sender IDs; an older Server's refusal doesn't, so read them from
/// `/v2/me` `sender_names` instead. Pick the first, so setup still works there.
fn granted_sender(client: &AgentClient, refusal: Option<&Value>) -> Option<String> {
    let refusal = refusal?;
    if refusal["error"] != "forbidden"
        || refusal
            .get("reason")
            .is_some_and(|reason| reason != "sender_not_granted")
    {
        return None;
    }
    let grants = match refusal["granted_senders"].as_array() {
        Some(grants) => grants.clone(),
        None => client.read(&["me"], &[]).ok()?["sender_names"]
            .as_array()?
            .clone(),
    };
    let grant = grants.first()?.as_str()?;
    Some(if grant.ends_with('/') {
        format!("{grant}setup")
    } else {
        grant.to_owned()
    })
}

fn install_skill() {
    const SKILL: &str = include_str!("../vendor/harklight/SKILL.md");

    let home = env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            fail(
                "HOME is not set. Set it and run setup again to install the skill.".into(),
                1,
            )
        });
    let claude_home = home.join(".claude");
    let has_codex = home.join(".codex").is_dir()
        || env::var_os("CODEX_HOME").is_some_and(|path| PathBuf::from(path).is_dir());
    let destinations = [
        (claude_home.is_dir(), claude_home.join("skills/harklight")),
        (has_codex, home.join(".agents/skills/harklight")),
    ];
    if !destinations.iter().any(|(present, _)| *present) {
        println!(
            "Claude Code and Codex directories were not found. Run setup again after installing either tool. Skill paths:"
        );
        for (_, directory) in destinations {
            println!("  {}", directory.join("SKILL.md").display());
        }
        return;
    }
    for (present, directory) in destinations {
        if present {
            let path = directory.join("SKILL.md");
            let temporary = directory.join(format!(".SKILL-{}.tmp", Uuid::new_v4()));
            if let Err(error) = fs::create_dir_all(&directory)
                .and_then(|()| fs::write(&temporary, SKILL))
                .and_then(|()| fs::rename(&temporary, &path))
            {
                let _ = fs::remove_file(&temporary);
                fail(
                    format!(
                        "Could not install Harklight skill at {}: {error}",
                        path.display()
                    ),
                    1,
                );
            }
            println!("Installed Harklight skill at {}", path.display());
        }
    }
}

fn test_connection(client: &AgentClient, journal: &mut JournalStore) {
    let output = send_test_question(client, journal, SETUP_SENDER)
        .or_else(
            |error| match granted_sender(client, error.output.as_ref()) {
                Some(sender) => send_test_question(client, journal, &sender),
                None => Err(error),
            },
        )
        .unwrap_or_else(|error| write_failure(error));
    let item_id = output["item_id"]
        .as_str()
        .expect("committed send has an item ID");
    let session = serde_json::from_value(output["session_handle"].clone())
        .expect("committed send has a session ID");

    println!("Sent a test question. Waiting for your answer…");
    let mut cursor = output["response"]["rev"]
        .as_u64()
        .expect("committed send has a revision");
    let answer = loop {
        let mut terminal = None;
        feed::run(
            client,
            journal,
            Some(session),
            feed::Start::After(cursor),
            feed::Mode::Next,
            |change| {
                if let Some(rev) = change["rev"].as_u64() {
                    cursor = cursor.max(rev);
                }
                if change["kind"] == "message"
                    && change["data"]["item_id"] == item_id
                    && !change["data"]["terminal"].is_null()
                {
                    terminal = Some(change["data"]["terminal"].clone());
                }
                Ok(())
            },
        )
        .unwrap_or_else(|error| fail(error.to_string(), error.exit_code()));
        if let Some(terminal) = terminal {
            if terminal["state"] != "answered" {
                fail("The test question closed before it was answered.".into(), 2);
            }
            break terminal;
        }
    };

    writes::control(
        client,
        journal,
        None,
        ControlWrite::Receipt {
            item_id,
            entry_id: None,
            answer_id: None,
            not_handed: None,
            agent: None,
            rerouted: false,
        },
    )
    .unwrap_or_else(|error| write_failure(error));
    println!("{}", format_test_answer(&answer));
    writes::control(
        client,
        journal,
        None,
        ControlWrite::Result {
            item_id,
            status: "applied",
        },
    )
    .unwrap_or_else(|error| write_failure(error));
    println!("Connected.");
}

fn send_test_question(
    client: &AgentClient,
    journal: &mut JournalStore,
    sender: &str,
) -> Result<Value, WriteFailure> {
    sends::send(
        client,
        journal,
        &sends::SendInput {
            session: Some("new"),
            sender,
            title: "Harklight is connected",
            body: Some("Reply to confirm that this computer can receive your answer."),
            choices: &[],
            supersedes: &[],
            supersedes_local: &[],
            files: &[],
            file_ids: &[],
            fields: &MessageFieldOptions {
                message_type: Some("request".into()),
                reply: true,
                ..MessageFieldOptions::default()
            },
            answer_ui: None,
            choices_json: None,
            shared: None,
        },
        None,
        false,
    )
}

fn format_test_answer(terminal: &Value) -> String {
    let outcome = &terminal["outcome"];
    let answer = &terminal["answer"];
    let label = if outcome["kind"] == "choice" {
        outcome["label"].as_str()
    } else {
        None
    };
    let mut output = format!(
        "Answer: {}",
        label.map(str::to_owned).unwrap_or_else(|| {
            answer
                .as_str()
                .map_or_else(|| answer.to_string(), str::to_owned)
        })
    );
    if outcome["kind"] == "choice"
        && let Some(note) = outcome["note"].as_str()
        && !note.is_empty()
    {
        for line in note.lines() {
            output.push_str("\n  ");
            output.push_str(line);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setup_shows_choice_label_with_note_underneath() {
        assert_eq!(
            format_test_answer(&json!({
                "answer":"approve", "outcome":{"kind":"choice","id":"approve",
                "label":"Ship it", "note":"Looks good\nPlease proceed"}
            })),
            "Answer: Ship it\n  Looks good\n  Please proceed"
        );
        assert_eq!(
            format_test_answer(&json!({
                "answer":"approve", "outcome":{"kind":"choice","id":"approve","label":"Ship it"}
            })),
            "Answer: Ship it"
        );
    }

    #[test]
    fn setup_preserves_open_text_and_legacy_answers() {
        assert_eq!(
            format_test_answer(
                &json!({"answer":"Connected", "outcome":{"kind":"reply","text":"Connected"}})
            ),
            "Answer: Connected"
        );
        assert_eq!(
            format_test_answer(&json!({"answer":{"ok":true}})),
            "Answer: {\"ok\":true}"
        );
    }
}
