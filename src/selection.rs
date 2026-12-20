//! Which identity a command uses.
//!
//! Order, first match wins:
//! 1. `--identity-dir` or `--account` on the command line (not both);
//! 2. `HARKLIGHT_IDENTITY_DIR`, with the other `HARKLIGHT_*` settings, as before;
//! 3. `HARKLIGHT_ACCOUNT`;
//! 4. the default identity directory.
//!
//! `--account default` names the computer's first connection: the identity
//! from 2 or 4, with its inherited settings. Another selected account uses its
//! own saved Server, CA and port. Inherited
//! `HARKLIGHT_CA_FILE`, `HARKLIGHT_DEVICE_PORT` and `HARKLIGHT_AGENT_STATE_DIR`
//! describe another identity, so they don't apply to it; the same options given
//! on the command line still do.

use std::path::PathBuf;

use clap::{ArgMatches, parser::ValueSource};
use harklight_agent::account;

use crate::{Cli, Command, fail};

/// Connection options given on the command line rather than inherited.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Explicit {
    account: bool,
    ca_file: bool,
    device_port: bool,
    state_dir: bool,
}

/// Whether the command line names a saved account and leaves its folders alone.
/// An inherited identity directory then belongs to another connection.
pub(crate) fn names_account(cli: &Cli) -> bool {
    cli.explicit.account
        && !cli.explicit.state_dir
        && cli
            .account
            .as_deref()
            .is_some_and(|name| name != account::DEFAULT)
}

/// The computer's first connection, the account named `default`.
#[derive(Debug, Default, Clone)]
pub(crate) struct First {
    /// `None` for the default identity directory.
    pub(crate) identity_dir: Option<PathBuf>,
    pub(crate) ca_file: Option<PathBuf>,
    pub(crate) device_port: Option<u16>,
    pub(crate) state_dir: Option<PathBuf>,
}

pub(crate) fn select(cli: &mut Cli, matches: &ArgMatches) {
    let on_line = |id: &str| matches.value_source(id) == Some(ValueSource::CommandLine);
    cli.explicit = Explicit {
        account: on_line("account"),
        ca_file: on_line("ca_file"),
        device_port: on_line("device_port"),
        state_dir: on_line("state_dir"),
    };
    // Before an account applies, the options describe the first connection.
    cli.first = First {
        identity_dir: cli.identity_dir.clone(),
        ca_file: cli.ca_file.clone(),
        device_port: cli.device_port,
        state_dir: cli.state_dir.clone(),
    };
    let Some(name) = cli.account.clone() else {
        return;
    };
    if cli.explicit.account && on_line("identity_dir") {
        fail(
            "Use either --account or --identity-dir, not both.".into(),
            2,
        );
    }
    if !cli.explicit.account && cli.identity_dir.is_some() {
        // An explicit identity directory in the environment wins over
        // HARKLIGHT_ACCOUNT.
        cli.account = None;
        return;
    }
    use_account(cli, &name);
    let checks_identity = name != account::DEFAULT
        && !matches!(
            cli.command,
            Command::Setup { .. }
                | Command::Enroll { .. }
                | Command::Accounts
                | Command::Capabilities { local: true }
        );
    if checks_identity && !cli.identity_dir.as_ref().is_some_and(|path| path.is_dir()) {
        let known = account::names();
        fail(
            format!(
                "There is no Harklight account named \"{name}\" on this computer. {}",
                if known.is_empty() {
                    "No named accounts are set up; `harklight-agent accounts` lists this computer's accounts.".to_owned()
                } else {
                    format!("Named accounts: {}.", known.join(", "))
                }
            ),
            2,
        );
    }
}

/// Point the command at an account's identity. For a named account, drop
/// inherited settings that belong to another identity.
pub(crate) fn use_account(cli: &mut Cli, name: &str) {
    if !account::is_valid_name(name) {
        fail(
            format!(
                "\"{name}\" is not a valid account name. An account name is used as a directory name, so it can't be empty, \".\" or \"..\", or contain \"/\" or \"\\\"."
            ),
            2,
        );
    }
    if name == account::DEFAULT {
        let first = cli.first.clone();
        cli.identity_dir = first.identity_dir;
        cli.ca_file = first.ca_file;
        cli.device_port = first.device_port;
        cli.state_dir = first.state_dir;
        cli.account = Some(name.to_owned());
        return;
    }
    cli.identity_dir =
        Some(account::identity_dir(name).unwrap_or_else(|error| fail(error.to_string(), 1)));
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

/// What web sign-in needs when it can't tell which account to connect.
pub(crate) const WEB_NEEDS_ACCOUNT: &str = "Name the account to connect with --account, for example `harklight-agent setup --account claude-code`, or give both --identity-dir and --state-dir.";

// Web sign-in always selects a named standalone account or the wrapper's
// explicitly selected fresh identity/state pair. Inherited self-hosted transport
// settings must not take over either the browser attempt or its new connection.
// `false` when neither was given on the command line.
pub(crate) fn select_web(cli: &mut Cli, matches: &ArgMatches) -> bool {
    let on_line = |id: &str| matches.value_source(id) == Some(ValueSource::CommandLine);
    if !on_line("account") && !(on_line("identity_dir") && on_line("state_dir")) {
        return false;
    }
    if !cli.explicit.ca_file {
        cli.ca_file = None;
    }
    if !cli.explicit.device_port {
        cli.device_port = None;
    }
    true
}
