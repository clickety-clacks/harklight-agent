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
    config::default_identity_dir,
    enrollment::{self, EnrollmentError},
    journal::JournalStore,
    v2::{
        AgentClient, feed, sends,
        writes::{self, ControlWrite, WriteFailure},
    },
};
use serde_json::Value;
use uuid::Uuid;

use crate::{Cli, accounts, device_identity, device_journal, fail, identity_dir, write_failure};

/// The friendly sender label on setup's test question. The Server accepts any
/// label; it never reads `/v2/me` `sender_names`.
const SETUP_SENDER: &str = "Harklight Agent setup";

pub(super) fn run(cli: &mut Cli, invitation: Option<&OsStr>, label: Option<&str>) {
    let mut directory = identity_dir(cli);
    if let Some(invitation) = invitation
        && accounts::enrolled(&directory)
    {
        if let Some(account) = &cli.account {
            fail(
                format!(
                    "The Harklight account \"{account}\" is already set up. Run `harklight-agent --account {account} setup` to check it, or choose another name with --account."
                ),
                2,
            );
        }
        // Keep the existing connection and add this one beside it.
        let host = enrollment_value(enrollment::setup_host(invitation));
        let name = accounts::free_name(&accounts::automatic_name(&host));
        println!(
            "This computer already has a Harklight connection ({}). Adding this one beside it as the account \"{name}\".",
            directory.display()
        );
        accounts::use_account(cli, &name);
        directory = identity_dir(cli);
    }
    let mut show_code = true;
    let resume_hint = cli
        .account
        .as_ref()
        .map(|account| format!("harklight-agent --account {account} setup"))
        .unwrap_or_else(|| "harklight-agent setup".into());
    let mut waiting = |code: &str| {
        if show_code {
            println!("Approve this connection in Devices:");
            println!("  Code on device:  {code}");
            println!("Waiting for approval… (if interrupted, run `{resume_hint}` to continue)");
            io::stdout()
                .flush()
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            show_code = false;
        }
    };

    let new_enrollment = if accounts::enrolled(&directory) {
        false
    } else {
        let state = match enrollment_value(enrollment::resume_setup(&directory, &mut waiting)) {
            Some(state) => state,
            None => {
                let Some(invitation) = invitation else {
                    println!(
                        "This computer is not connected. Create an invitation in Devices and run `harklight-agent setup <invitation>`."
                    );
                    list_accounts(cli.account.as_deref());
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
    if let Some(person_id) = &identity.person_id {
        println!("Account: {person_id}");
    }
    println!("Device: {}", identity.device_id);
    let target = match &cli.account {
        Some(account) => Target::Account(account.clone()),
        None if Some(&directory) == default_identity_dir().ok().as_ref() => Target::Default,
        None => Target::Directory(directory.clone()),
    };
    install_skill(&target, &identity.name);
    print_usage(&target);
    // Refresh the skills of this computer's other accounts too.
    for name in accounts::names() {
        if cli.account.as_deref() != Some(name.as_str()) && accounts::is_enrolled(&name) {
            let server = accounts::server_host(&accounts::identity_path(&name))
                .unwrap_or_else(|| "its Server".into());
            install_skill(&Target::Account(name), &server);
        }
    }
    list_accounts(cli.account.as_deref());
    if new_enrollment {
        let mut journal = device_journal(cli, &identity.device_id);
        test_connection(&client.with_ack2(true), &mut journal);
    }
}

/// The connection a skill and MCP entry reach.
enum Target {
    /// The default identity directory: the plain `harklight` skill.
    Default,
    /// An identity directory given by option or environment.
    Directory(PathBuf),
    /// A named account: the `harklight-<name>` skill.
    Account(String),
}

impl Target {
    fn skill_name(&self) -> String {
        match self {
            Target::Account(name) => format!("harklight-{name}"),
            _ => "harklight".into(),
        }
    }

    /// The value of the ownership marker setup writes into its skills.
    fn marker(&self) -> String {
        match self {
            Target::Account(name) => name.clone(),
            _ => "(default)".into(),
        }
    }

    fn mcp_args(&self) -> Vec<String> {
        match self {
            Target::Default => vec!["mcp".into()],
            Target::Directory(path) => vec![
                "--identity-dir".into(),
                path.display().to_string(),
                "mcp".into(),
            ],
            Target::Account(name) => vec!["--account".into(), name.clone(), "mcp".into()],
        }
    }
}

fn print_usage(target: &Target) {
    if let Target::Account(name) = target {
        println!("Account name: {name}");
        println!(
            "Agents reach this account with the skill {} or with `harklight-agent --account {name} …`.",
            target.skill_name()
        );
    }
    let command = env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "harklight-agent".into());
    let entry = serde_json::json!({ "command": command, "args": target.mcp_args() });
    println!("MCP server entry for desktop agents (mcpServers):");
    println!("  \"{}\": {entry}", target.skill_name());
}

/// List this computer's named accounts when there are any.
fn list_accounts(current: Option<&str>) {
    let names = accounts::names();
    if names.is_empty() {
        return;
    }
    println!("Named accounts on this computer:");
    for name in names {
        let path = accounts::identity_path(&name);
        let status = if accounts::enrolled(&path) {
            accounts::server_host(&path).unwrap_or_else(|| "unknown Server".into())
        } else {
            "waiting for approval".into()
        };
        let mark = if current == Some(name.as_str()) {
            " (this one)"
        } else {
            ""
        };
        println!("  {name}: {status}{mark}");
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

/// The frontmatter key that marks a skill as installed by setup for one account.
const SKILL_MARKER: &str = "harklight-agent-account:";

/// The skill text setup installs for a connection.
fn skill_text(target: &Target, server: &str) -> String {
    const SKILL: &str = include_str!("../vendor/harklight/SKILL.md");

    let (frontmatter, body) = SKILL
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .expect("the vendored skill starts with frontmatter");
    let marker = format!("{SKILL_MARKER} \"{}\"", target.marker());
    let Target::Account(name) = target else {
        return format!("---\n{frontmatter}\n{marker}\n---\n{body}");
    };
    let frontmatter = frontmatter
        .replacen("name: harklight\n", &format!("name: harklight-{name}\n"), 1)
        .replacen(
            "description: >-\n",
            &format!("description: >-\n  For the Harklight account \"{name}\" on {server} only.\n"),
            1,
        );
    // Every command in the skill names the account, so it reaches this
    // account whatever connection settings the agent inherited.
    let mut rewritten = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(index) = rest.find("harklight-agent ") {
        let (before, after) = rest.split_at(index + "harklight-agent ".len());
        rewritten.push_str(before);
        if after.starts_with(|c: char| c.is_ascii_lowercase()) {
            rewritten.push_str(&format!("--account {name} "));
        }
        rest = after;
    }
    rewritten.push_str(rest);
    format!(
        "---\n{frontmatter}\n{marker}\n---\n\nThis skill reaches the Harklight account `{name}` on {server}. Run every command as `harklight-agent --account {name} …`, as the examples below do; without `--account` a command may reach a different connection.\n{rewritten}"
    )
}

/// Whether setup may write this skill file: it's missing, or setup installed
/// it for the same connection.
fn owns_skill(path: &std::path::Path, target: &Target) -> bool {
    let Ok(existing) = fs::read_to_string(path) else {
        return !path.exists();
    };
    let expected = format!("{SKILL_MARKER} \"{}\"", target.marker());
    existing
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .is_some_and(|(frontmatter, _)| frontmatter.lines().any(|line| line == expected))
}

fn install_skill(target: &Target, server: &str) {
    let home = env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            fail(
                "HOME is not set. Set it and run setup again to install the skill.".into(),
                1,
            )
        });
    let skill_name = target.skill_name();
    let claude_home = home.join(".claude");
    let has_codex = home.join(".codex").is_dir()
        || env::var_os("CODEX_HOME").is_some_and(|path| PathBuf::from(path).is_dir());
    let destinations = [
        (
            claude_home.is_dir(),
            claude_home.join("skills").join(&skill_name),
        ),
        (has_codex, home.join(".agents/skills").join(&skill_name)),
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
    let text = skill_text(target, server);
    for (present, directory) in destinations {
        if present {
            let path = directory.join("SKILL.md");
            if !owns_skill(&path, target) {
                println!(
                    "Left the Harklight skill at {} unchanged: setup did not install it for this connection.",
                    path.display()
                );
                continue;
            }
            let temporary = directory.join(format!(".SKILL-{}.tmp", Uuid::new_v4()));
            if let Err(error) = fs::create_dir_all(&directory)
                .and_then(|()| fs::write(&temporary, &text))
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
