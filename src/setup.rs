use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::PathBuf,
    thread,
    time::Duration,
};

use harklight_agent::{
    account,
    commands::MessageFieldOptions,
    config::{default_identity_dir, default_state_root},
    enrollment::{self, EnrollmentError},
    journal::JournalStore,
    v2::{
        AgentClient, feed, sends,
        writes::{self, ControlWrite, WriteFailure},
    },
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    Cli, device_identity, device_journal, fail, first_connection_args, first_identity_dir,
    identity_dir, invoked_path, selection, write_failure,
};

/// The friendly sender label on setup's test question. The Server accepts any
/// label; it never reads `/v2/me` `sender_names`.
const SETUP_SENDER: &str = "Harklight Agent setup";

/// The example account name and label for an agent app a person runs.
const EXAMPLE_ACCOUNT: &str = "claude-code";

pub(super) fn run(
    cli: &mut Cli,
    invitation: Option<&OsStr>,
    label: Option<&str>,
    purpose: Option<&str>,
) {
    let mut directory = identity_dir(cli);
    // Set when setup chose a name whose request for this invitation is still
    // waiting, so an ended request can give way to a new one.
    let mut resumed = false;
    if let Some(invitation) = invitation
        && account::is_enrolled(&directory)
    {
        if let Some(account) = &cli.account {
            let account = account::shell_word(account);
            fail(
                format!(
                    "The Harklight account {account} is already set up. Run `harklight-agent --account {account} setup` to check it, or choose another name with --account."
                ),
                2,
            );
        }
        // Keep the existing connection and add this one beside it.
        let base = account::automatic_name(&enrollment_value(enrollment::setup_host(invitation)));
        let name = account::free_name(&base, |path| enrollment::is_saved_setup(path, invitation))
            .unwrap_or_else(|error| fail(error.to_string(), 1));
        println!(
            "This computer already has a Harklight connection ({}). Adding this one beside it as the account \"{name}\".",
            directory.display()
        );
        selection::use_account(cli, &name);
        directory = identity_dir(cli);
        resumed = directory.exists();
    }

    let new_enrollment = if account::is_enrolled(&directory) {
        false
    } else {
        let Some(mut state) = enroll(cli, &directory, invitation, label) else {
            println!(
                "To connect an agent app, run `harklight-agent setup --account {EXAMPLE_ACCOUNT}`. Setup opens a link: sign in, check the connection name and choose Connect. For a self-hosted Server, add its web address, such as `harklight-agent setup --account {EXAMPLE_ACCOUNT} --server https://harklight.example`. Setup names the connection for your app and this computer; add `--label` to choose the name yourself."
            );
            list_accounts(cli);
            return;
        };
        if state["state"] != "approved" && resumed {
            // The waiting request setup made for this invitation ended: remove
            // it and start again with the invitation under the same name.
            let account_dir = directory.parent().unwrap_or(&directory).to_path_buf();
            fs::remove_dir_all(&account_dir).unwrap_or_else(|error| {
                fail(
                    format!("Could not remove {}: {error}", account_dir.display()),
                    1,
                )
            });
            println!(
                "The earlier request with this join link ended ({}). Starting again.",
                state["state"].as_str().unwrap_or("unknown")
            );
            state = enroll(cli, &directory, invitation, label)
                .unwrap_or_else(|| fail("The saved enrollment request is missing.".into(), 1));
        }
        if state["state"] != "approved" {
            fail(
                format!(
                    "This enrollment request ended ({}). Move the identity directory at {} aside and run setup again.",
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
    if let Some(purpose) = purpose {
        account::set_purpose(&directory, purpose).unwrap_or_else(|error| {
            fail(
                format!("Could not save what this account is for: {error}"),
                1,
            )
        });
    }
    install_skill(false, false);
    if let Err(error) = record_skill_version() {
        eprintln!("Could not record the installed Harklight skill version: {error}");
    }
    let automatic_replies = setup_replies(cli, false);
    print_usage(cli, &directory);
    list_accounts(cli);
    if new_enrollment {
        let mut journal = device_journal(cli, &identity.device_id);
        test_connection(&client.with_ack2(true), &mut journal);
        if automatic_replies {
            println!("Connected.");
        } else {
            println!("Harklight account connected. Automatic replies are unavailable.");
        }
        println!(
            "In the app you just connected, ask your agent:\nLast, use the Harklight skill to send me one plain FYI titled \"Harklight is connected: <App> on <computer>\", and ask me to check that it arrived in Harklight. If the send fails, show me the error instead of saying setup worked."
        );
    }
}

/// Resume the request saved in `directory`, or start one with `invitation`,
/// and wait while it is pending. `None` when there is neither.
fn enroll(
    cli: &Cli,
    directory: &std::path::Path,
    invitation: Option<&OsStr>,
    label: Option<&str>,
) -> Option<Value> {
    let mut show_code = true;
    let resume_hint = cli
        .account
        .as_ref()
        .map(|account| {
            format!(
                "harklight-agent --account {} setup",
                account::shell_word(account)
            )
        })
        .unwrap_or_else(|| "harklight-agent setup".into());
    let mut waiting = |code: &str| {
        if show_code {
            println!("Approve this connection in Connections:");
            println!("  Code on device:  {code}");
            println!("Waiting for approval… (if interrupted, run `{resume_hint}` to continue)");
            io::stdout()
                .flush()
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            show_code = false;
        }
    };
    let mut state = match enrollment_value(enrollment::resume_setup(directory, &mut waiting)) {
        Some(state) => state,
        None => {
            let invitation = invitation?;
            enrollment_value(enrollment::start_setup(directory, invitation, label, false))
        }
    };
    while state["state"] == "pending" {
        waiting(
            state["approval_code"]
                .as_str()
                .expect("validated approval code"),
        );
        thread::sleep(Duration::from_secs(2));
        state = enrollment_value(enrollment::resume_setup(directory, &mut waiting))
            .unwrap_or_else(|| fail("The saved enrollment request is missing.".into(), 1));
    }
    Some(state)
}

fn print_usage(cli: &Cli, directory: &std::path::Path) {
    // A connection in folders named by --identity-dir or HARKLIGHT_IDENTITY_DIR
    // belongs to whatever uses them, so don't offer settings to copy.
    if cli.first.identity_dir.is_some()
        && cli
            .account
            .as_deref()
            .is_none_or(|name| name == account::DEFAULT)
    {
        println!(
            "This connection belongs to the system that uses {}. Don't use it for your own agents; give each agent app its own connection. For Claude Code:",
            directory.display()
        );
        println!("  harklight-agent setup --account {EXAMPLE_ACCOUNT}");
        println!("For: {}", account::purpose(directory));
        return;
    }
    let name = cli.account.as_deref().unwrap_or(account::DEFAULT);
    println!("Account name: {name}");
    println!(
        "Agents use this account by adding `--account {}` to harklight-agent commands, or by passing \"{name}\" as the account argument of the MCP tools.",
        account::shell_word(name)
    );
    println!("For: {}", account::purpose(directory));
    let command = invoked_path().display().to_string();
    let first = &cli.first;
    // A named account's entry names only the account, never the first
    // connection's settings.
    let mut args: Vec<String> = if name != account::DEFAULT {
        vec!["--account".into(), name.into()]
    } else if Some(first_identity_dir(cli)) == default_identity_dir().ok()
        && first.ca_file.is_none()
        && first.device_port.is_none()
        && first.state_dir.is_none()
    {
        Vec::new()
    } else {
        first_connection_args(cli)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    };
    args.push("mcp".into());
    let entry = serde_json::json!({ "command": command, "args": args });
    println!("MCP server entry for desktop agents (mcpServers):");
    println!("  \"harklight\": {entry}");
}

/// List this computer's accounts, as `harklight-agent accounts` does.
fn list_accounts(cli: &Cli) {
    let listed = account::list(&first_identity_dir(cli), None);
    if listed.is_empty() {
        return;
    }
    let this_one = cli.account.as_deref().unwrap_or(account::DEFAULT);
    println!("Accounts on this computer (`harklight-agent accounts`):");
    for entry in listed {
        let name = &entry.name;
        let waiting = if account::is_enrolled(&entry.identity_dir) {
            ""
        } else {
            " [waiting for approval]"
        };
        let current = if entry.name == this_one {
            " (this one)"
        } else {
            ""
        };
        println!(
            "  {name}: {}{waiting}{current}",
            account::purpose(&entry.identity_dir)
        );
    }
}

/// The frontmatter line that marks a skill as installed by setup.
const SKILL_MARKER: &str = "installed-by: harklight-agent setup";

fn enrollment_value<T>(result: Result<T, EnrollmentError>) -> T {
    result.unwrap_or_else(|error| fail(error.message, error.exit_code))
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

/// How agents find and choose an account. The same on every computer.
const ACCOUNTS_SECTION: &str = "
## Accounts

This computer may be connected to more than one Harklight account. Run
`harklight-agent accounts` to list them. Each has a name and a line saying what
it is for; the computer's first connection is named `default`. Choose the
account that fits the person and the work, and name it on every command with
`--account <name>`, for example `harklight-agent --account hosted send ...`.
Keep using the same account for every command about the same message or
session. A command without `--account` uses the account listed with
`\"default\": true`. With the MCP tools, pass the account's name as the
`account` argument.

When Tightbeam supplies `TIGHTBEAM_HARKLIGHT_SESSION`, the reply service
delivers Chat and terminal updates to the originating Tightbeam session.
Keep the same Agent account throughout the conversation. The existing
`read --session <handle>` and `listen --follow --session <handle>` JSON
interfaces are available using that account.
";

/// The skill setup installs: the vendored skill, setup's marker and how to
/// choose an account.
fn skill_text() -> String {
    const SKILL: &str = include_str!("../vendor/harklight/SKILL.md");

    let (frontmatter, body) = SKILL
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .expect("the vendored skill starts with frontmatter");
    format!("---\n{frontmatter}\n{SKILL_MARKER}\n---\n{body}{ACCOUNTS_SECTION}")
}

/// Whether setup may write this skill file: it's missing, or setup installed it.
/// SHA-256 of each Harklight skill that setup installed before it marked its
/// skills. Setup replaces these with the current skill.
const EARLIER_SKILLS: &[&str] = &[
    "005a6e4064f14f4bab0bf6eb68543830a2be6508d74c6050410b72b6db539406",
    "0203f9dac4d42ae388707b41bd8c0a6a3005d9167c3f32d999565d067f78d611",
    "14c27b9ec1359609da924964d3921c749367856a67e6d9453258f708cf1bfcaf",
    "605a50edef605d1b11daf23e8f8107a534579244033c7011050ae41655641df8",
    "630f655b2e5cd4cfabbea0d4055a0af4b48b621dc14e1f3e24bc66f9f76e81fe",
    "6ccbd2faf8f837668d77cb661b77332e269829f0ae43a3b916a6c531c6f53631",
    "8a6d23cd49fc0eae6a33900ae35a4c4d161ad7774c64ffbef52fdd6acd2df0b2",
    "8e34b8303dc895fa8d011605fba0cbcfb5f764fb4e43beaf89dd9e526ec9595c",
    "8faa1b84f6c271aad944c54445b7982a712ed75a9eeb4484744f4a2c01d0b9f8",
    "9907645155f62cca8c2f5e6166a373f8bb11459decbd830332dbdac61cbd0c3f",
    "9ef09c754c3977073bc7b9928223b6c842272bf404bf92e0fc59283f48433294",
    "c1d8dd7f0cfd35d65217b3ba5412e703a63947c1ec8581383726323179ff1ec2",
    "ccd364934b5565677a98b1793fa96b4c82916647bd509e31be1eaa4662839a09",
    "faa95ecd91af579d8bf77e90a919103bd7585615ed6bc921c4a4ab9b5fd8ddae",
];

fn owns_skill(path: &std::path::Path) -> bool {
    let Ok(existing) = fs::read_to_string(path) else {
        return !path.exists();
    };
    let digest = hex::encode(Sha256::digest(existing.as_bytes()));
    EARLIER_SKILLS.contains(&digest.as_str())
        || existing
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .is_some_and(|(frontmatter, _)| frontmatter.lines().any(|line| line == SKILL_MARKER))
}

/// Install the skill where it is missing or setup installed it (`setup`), or
/// only refresh the skills setup installed (`refresh`). Setup stops on a
/// failure. A refresh is silent unless it fails: it says what failed on stderr
/// and returns `false`.
fn install_skill(refresh: bool, quiet: bool) -> bool {
    let say = |line: String| {
        if refresh || quiet {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    };
    let Some(home) = env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
    else {
        if refresh {
            say("Could not refresh the Harklight skill: HOME is not set.".into());
            return false;
        }
        fail(
            "HOME is not set. Set it and run setup again to install the skill.".into(),
            1,
        );
    };
    let claude_home = home.join(".claude");
    let has_codex = home.join(".codex").is_dir()
        || env::var_os("CODEX_HOME").is_some_and(|path| PathBuf::from(path).is_dir());
    let has_antigravity = home.join(".gemini/antigravity-cli").is_dir();
    let pi_home = crate::service::pi_profile();
    let destinations = [
        (claude_home.is_dir(), claude_home.join("skills/harklight")),
        (has_codex, home.join(".agents/skills/harklight")),
        (
            pi_home.is_some(),
            pi_home
                .unwrap_or_else(|| home.join(".pi/agent"))
                .join("skills/harklight"),
        ),
        (
            has_antigravity,
            home.join(".gemini/config/skills/harklight"),
        ),
    ];
    if !destinations.iter().any(|(present, _)| *present) {
        if !refresh {
            say("Claude Code, Codex, Pi and Antigravity directories were not found. Run setup again after installing one of them. Skill paths:".into());
            for (_, directory) in destinations {
                say(format!("  {}", directory.join("SKILL.md").display()));
            }
        }
        return true;
    }
    let text = skill_text();
    let mut refreshed = true;
    for (present, directory) in destinations {
        if present {
            let path = directory.join("SKILL.md");
            if refresh && !path.exists() {
                continue;
            }
            if !owns_skill(&path) {
                if !refresh {
                    say(format!(
                        "Left the Harklight skill at {} unchanged: setup did not install it.",
                        path.display()
                    ));
                }
                continue;
            }
            if refresh && fs::read_to_string(&path).is_ok_and(|existing| existing == text) {
                continue;
            }
            let temporary = directory.join(format!(".SKILL-{}.tmp", Uuid::new_v4()));
            if let Err(error) = fs::create_dir_all(&directory)
                .and_then(|()| fs::write(&temporary, &text))
                .and_then(|()| fs::rename(&temporary, &path))
            {
                let _ = fs::remove_file(&temporary);
                if !refresh {
                    fail(
                        format!(
                            "Could not install Harklight skill at {}: {error}",
                            path.display()
                        ),
                        1,
                    );
                }
                say(format!(
                    "Could not refresh the Harklight skill at {} after upgrading to harklight-agent {VERSION}: {error}. Run `harklight-agent setup` to try again.",
                    path.display()
                ));
                refreshed = false;
                continue;
            }
            if !refresh {
                say(format!("Installed Harklight skill at {}", path.display()));
            }
        }
    }
    refreshed
}

/// This build's version, recorded once its skills are refreshed.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where this computer's user records the version whose skills are installed.
fn skill_version_file() -> Result<PathBuf, String> {
    default_state_root()
        .map(|root| root.join("skill-version"))
        .map_err(|error| error.to_string())
}

fn record_skill_version() -> Result<(), String> {
    let path = skill_version_file()?;
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, VERSION))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The release numbers of a version such as `0.2.19`; `None` when it is not one.
fn release(version: &str) -> Option<Vec<u64>> {
    let core = version.trim().split(['-', '+']).next()?;
    core.split('.').map(|part| part.parse().ok()).collect()
}

/// The first time a newer version runs, refresh the skills setup installed, as
/// `harklight-agent setup` does, and record that version. An older copy on the
/// same computer leaves the skill and the record alone. A failure is reported
/// on stderr and the command continues; the next run tries again.
pub(super) fn refresh_after_upgrade(cli: &Cli) {
    let recorded = skill_version_file()
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|version| release(&version));
    if recorded.is_some_and(|recorded| release(VERSION).is_some_and(|this| this <= recorded)) {
        return;
    }
    let service_ready = if account::is_enrolled(&identity_dir(cli)) {
        super::service::setup(cli)
    } else if account::names().iter().any(|name| {
        account::identity_dir(name).is_ok_and(|directory| account::is_enrolled(&directory))
    }) {
        // A command such as "accounts" can run with no selected connection.
        // Defer the refresh until a command uses an enrolled account.
        return;
    } else {
        true
    };
    if install_skill(true, true)
        && service_ready
        && let Err(error) = record_skill_version()
    {
        eprintln!("Could not record the refreshed Harklight skill version: {error}");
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
            wake_target: None,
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
            next_update_due: None,
            progress_plan: None,
            choice_groups_json: None,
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

/// Finish the Hosted Connect path after the approved identity is durable.
/// Browser consent is the completion action; don't add setup's invitation-era
/// test question as another required person action.
pub(super) fn finish_hosted(cli: &Cli, purpose: Option<&str>, json: bool) -> bool {
    let directory = identity_dir(cli);
    if let Some(purpose) = purpose {
        account::set_purpose(&directory, purpose)
            .unwrap_or_else(|error| fail(error.to_string(), 1));
    }
    if cli.account.is_some() {
        install_skill(false, json);
        if let Err(error) = record_skill_version() {
            eprintln!("Could not record the installed Harklight skill version: {error}");
        }
    }
    if !json {
        if let Some(name) = &cli.account {
            println!("Account name: {name}");
            println!(
                "Use --account {} on Agent commands for this connection.",
                account::shell_word(name)
            );
            list_accounts(cli);
        }
    }
    setup_replies(cli, json)
}

fn setup_replies(cli: &Cli, json: bool) -> bool {
    let started = super::service::setup(cli);
    let expects_pi = super::service::expects_pi(cli);
    let expects_codex = !expects_pi && super::service::expects_codex(cli);
    if !expects_pi && !expects_codex {
        return true;
    }
    if expects_codex {
        let program = match super::service::codex_program() {
            Ok(program) => program,
            Err(error) => {
                eprintln!(
                    "Automatic replies are unavailable: {error}. {}",
                    super::service::read_hint(cli)
                );
                return false;
            }
        };
        if !json {
            println!("Codex executable: {}", program.display());
        }
    }
    if !started {
        eprintln!("Automatic replies are unavailable.");
        return false;
    }
    let client =
        AgentClient::new(device_identity(cli)).unwrap_or_else(|error| fail(error.to_string(), 1));
    if let Err(error) = feed::check_observation(&client) {
        eprintln!(
            "Automatic replies are unavailable: {error}. {}",
            super::service::read_hint(cli)
        );
        return false;
    }
    if !json {
        println!("Harklight reply service started. The Server supports automatic replies.");
    }
    true
}
