//! Which identity a command uses.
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

use clap::{ArgMatches, parser::ValueSource};
use harklight_agent::account;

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

/// Point the command at a named account's identity, dropping inherited
/// settings that belong to another identity.
pub(crate) fn use_account(cli: &mut Cli, name: &str) {
    if !account::is_valid_name(name) {
        fail(
            format!(
                "\"{name}\" is not a valid account name. Use lowercase letters, digits and hyphens."
            ),
            2,
        );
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
