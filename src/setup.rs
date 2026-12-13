use std::{env, fs, path::PathBuf};

use harklight_agent::{
    account,
    config::{default_identity_dir, default_state_root},
    v2::{AgentClient, feed},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    Cli, device_identity, fail, first_connection_args, first_identity_dir, identity_dir,
    invoked_path,
    skill::{self, Harness, INSTALLED_BY},
};

/// The example account name and label for an agent app a person runs.
const EXAMPLE_ACCOUNT: &str = "claude-code";

pub(super) fn run(cli: &mut Cli, purpose: Option<&str>) {
    let directory = identity_dir(cli);
    if !account::is_enrolled(&directory) {
        println!(
            "To connect an agent app, run `harklight-agent setup --account {EXAMPLE_ACCOUNT}`. Setup opens a link: sign in, check the connection name and choose Connect. For a self-hosted Server, add its web address, such as `harklight-agent setup --account {EXAMPLE_ACCOUNT} --server https://harklight.example`. Setup names the connection for your app and this computer; add `--label` to choose the name yourself."
        );
        list_accounts(cli);
        return;
    }

    let identity = device_identity(cli);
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
    setup_replies(cli, false);
    print_usage(cli, &directory);
    list_accounts(cli);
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
            .is_some_and(|(frontmatter, _)| frontmatter.lines().any(|line| line == INSTALLED_BY))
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
        (
            Harness::ClaudeCode,
            claude_home.is_dir(),
            claude_home.join("skills/harklight"),
        ),
        (
            Harness::Codex,
            has_codex,
            home.join(".agents/skills/harklight"),
        ),
        (
            Harness::Pi,
            pi_home.is_some(),
            pi_home
                .unwrap_or_else(|| home.join(".pi/agent"))
                .join("skills/harklight"),
        ),
        (
            Harness::Antigravity,
            has_antigravity,
            home.join(".gemini/config/skills/harklight"),
        ),
    ];
    if !destinations.iter().any(|(_, present, _)| *present) {
        if !refresh {
            say("Claude Code, Codex, Pi and Antigravity directories were not found. Run setup again after installing one of them. Skill paths:".into());
            for (_, _, directory) in destinations {
                say(format!("  {}", directory.join("SKILL.md").display()));
            }
        }
        return true;
    }
    let mut refreshed = true;
    for (harness, present, directory) in destinations {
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
            let text = skill::text(harness, true);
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

/// Finish the Hosted Connect path after the approved identity is durable.
/// Browser consent is the completion action; don't add setup's earlier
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
