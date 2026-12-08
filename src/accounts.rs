//! Named accounts: which identity a command uses.
//!
//! Order, first match wins:
//! 1. `--identity-dir` or `--account` on the command line (not both);
//! 2. `HARKLIGHT_IDENTITY_DIR`, with the other `HARKLIGHT_*` settings, as before;
//! 3. `HARKLIGHT_ACCOUNT`;
//! 4. the default identity directory.
//!
//! A selected account uses its own saved Server, CA and port. Inherited
//! `HARKLIGHT_CA_FILE`, `HARKLIGHT_DEVICE_PORT` and `HARKLIGHT_AGENT_STATE_DIR`
//! describe another identity, so they don't apply to it; the same options given
//! on the command line still do.

use std::{fs, path::PathBuf};

use clap::{ArgMatches, parser::ValueSource};
use harklight_agent::config::{account_identity_dir, accounts_dir, is_account_name};

use crate::{Cli, Command, fail};

/// Connection options given on the command line rather than inherited.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Explicit {
    ca_file: bool,
    device_port: bool,
    state_dir: bool,
}

pub(crate) fn select(cli: &mut Cli, matches: &ArgMatches) {
    let on_line = |id: &str| matches.value_source(id) == Some(ValueSource::CommandLine);
    cli.explicit = Explicit {
        ca_file: on_line("ca_file"),
        device_port: on_line("device_port"),
        state_dir: on_line("state_dir"),
    };
    let Some(name) = cli.account.clone() else {
        return;
    };
    let account_on_line = on_line("account");
    if account_on_line && on_line("identity_dir") {
        fail(
            "Use either --account or --identity-dir, not both.".into(),
            2,
        );
    }
    if !account_on_line && cli.identity_dir.is_some() {
        // An explicit identity directory in the environment wins over
        // HARKLIGHT_ACCOUNT.
        cli.account = None;
        return;
    }
    use_account(cli, &name);
    let checks_identity = !matches!(
        cli.command,
        Command::Setup { .. } | Command::Enroll { .. } | Command::Capabilities { local: true }
    );
    if checks_identity && !cli.identity_dir.as_ref().is_some_and(|path| path.is_dir()) {
        let known = names();
        fail(
            format!(
                "There is no Harklight account named \"{name}\" on this computer. {}",
                if known.is_empty() {
                    "No named accounts are set up; run `harklight-agent setup <invitation>` to add one.".to_owned()
                } else {
                    format!("Named accounts: {}.", known.join(", "))
                }
            ),
            2,
        );
    }
}

/// Point the command at a named account's identity, dropping inherited
/// settings that belong to another identity.
pub(crate) fn use_account(cli: &mut Cli, name: &str) {
    if !is_account_name(name) {
        fail(
            format!(
                "\"{name}\" is not a valid account name. Use lowercase letters, digits and hyphens."
            ),
            2,
        );
    }
    cli.identity_dir =
        Some(account_identity_dir(name).unwrap_or_else(|error| fail(error.to_string(), 1)));
    cli.account = Some(name.to_owned());
    if !cli.explicit.ca_file {
        cli.ca_file = None;
    }
    if !cli.explicit.device_port {
        cli.device_port = None;
    }
    if !cli.explicit.state_dir {
        cli.state_dir = None;
    }
}

/// Named accounts on this computer, sorted.
pub(crate) fn names() -> Vec<String> {
    let Ok(root) = accounts_dir() else {
        return Vec::new();
    };
    let mut names: Vec<String> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("identity").is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_account_name(name))
        .collect();
    names.sort();
    names
}

/// Whether a named account has a completed enrollment.
pub(crate) fn is_enrolled(name: &str) -> bool {
    account_identity_dir(name).is_ok_and(|path| enrolled(&path))
}

pub(crate) fn enrolled(identity_dir: &std::path::Path) -> bool {
    identity_dir.join("enrollment.json").is_file()
}

/// The first free name for a new account: `base`, then `base-2`, `base-3`, ...
/// A name whose enrollment is still waiting for approval is reused, so running
/// setup again resumes it.
pub(crate) fn free_name(base: &str) -> String {
    (1..)
        .map(|n| {
            if n == 1 {
                base.to_owned()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|name| !is_enrolled(name))
        .expect("an unused name exists")
}

/// The automatic name for an account on the Server at `host`: `hosted` for
/// Harklight Hosted, otherwise the host's first label.
pub(crate) fn automatic_name(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "harklight.net" || host.ends_with(".harklight.net") {
        return "hosted".into();
    }
    let label = if host.parse::<std::net::IpAddr>().is_ok() {
        host.as_str()
    } else {
        host.split('.').next().unwrap_or_default()
    };
    let mut name = String::new();
    for c in label.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if !(c == '-' && (name.is_empty() || name.ends_with('-'))) {
            name.push(c);
        }
    }
    let name = name.trim_end_matches('-').to_owned();
    if name.is_empty() {
        "harklight".into()
    } else {
        name
    }
}

/// The Server a saved identity connects to, for display.
pub(crate) fn server_host(identity_dir: &std::path::Path) -> Option<String> {
    let server: serde_json::Value =
        serde_json::from_slice(&fs::read(identity_dir.join("server.json")).ok()?).ok()?;
    server["device_url"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .or_else(|| server["name"].as_str().map(str::to_owned))
}

pub(crate) fn identity_path(name: &str) -> PathBuf {
    account_identity_dir(name).unwrap_or_else(|error| fail(error.to_string(), 1))
}
