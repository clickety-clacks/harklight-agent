//! Named Harklight accounts on this computer.
//!
//! The computer's first connection, named `default`, is the identity a command
//! uses without `--account` or `HARKLIGHT_ACCOUNT` (the default identity
//! directory, or one named by option or environment). Other accounts live in
//! `accounts/<name>/identity` next to the default identity directory. Each
//! account has a line saying what it is for, which agents read to choose an
//! account.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::config::{ConfigError, default_identity_dir};

/// The name of the computer's first connection.
pub const DEFAULT: &str = "default";

/// The file in an identity directory that keeps its account's description.
const ACCOUNT_FILE: &str = "account.json";

/// The directory that holds named accounts, next to the default identity.
pub fn accounts_dir() -> Result<PathBuf, ConfigError> {
    let identity = default_identity_dir()?;
    Ok(identity
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or(identity)
        .join("accounts"))
}

/// The identity directory of a named account.
pub fn identity_dir(name: &str) -> Result<PathBuf, ConfigError> {
    Ok(accounts_dir()?.join(name).join("identity"))
}

/// An account name is used as a single directory name.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// Whether an identity directory holds a completed enrollment.
pub fn is_enrolled(identity_dir: &Path) -> bool {
    identity_dir.join("enrollment.json").is_file()
}

/// Named accounts on this computer, sorted, including ones still waiting for
/// approval.
pub fn names() -> Vec<String> {
    let Ok(root) = accounts_dir() else {
        return Vec::new();
    };
    let mut names: Vec<String> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("identity").is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_valid_name(name) && name != DEFAULT)
        .collect();
    names.sort();
    names
}

/// The name for a new account: `base`, then `base-2`, `base-3`, ..., skipping
/// names already in use. A name whose enrollment is still waiting for approval
/// is reused when `resumable` accepts its identity directory, so running setup
/// again with the same invitation resumes it.
pub fn free_name(base: &str, resumable: impl Fn(&Path) -> bool) -> Result<String, ConfigError> {
    let root = accounts_dir()?;
    Ok((1..)
        .map(|n| {
            if n == 1 {
                base.to_owned()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|name| {
            let path = root.join(name).join("identity");
            name != DEFAULT && (!path.exists() || (!is_enrolled(&path) && resumable(&path)))
        })
        .expect("an unused name exists"))
}

/// A word for a shell command line: the text itself when it needs no
/// quoting, otherwise single-quoted.
pub fn shell_word(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.,:@%+=/".contains(c))
    {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn is_hosted(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "harklight.net" || host.ends_with(".harklight.net")
}

/// The automatic name for an account on the Server at `host`: `hosted` for
/// Harklight Hosted, otherwise the host's first label.
pub fn automatic_name(host: &str) -> String {
    if is_hosted(host) {
        return "hosted".into();
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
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

/// The Server host a saved identity connects to.
pub fn server_host(identity_dir: &Path) -> Option<String> {
    let server: Value =
        serde_json::from_slice(&fs::read(identity_dir.join("server.json")).ok()?).ok()?;
    server["device_url"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .or_else(|| server["name"].as_str().map(str::to_owned))
}

/// The automatic description of an account on the Server at `host`.
pub fn automatic_purpose(host: Option<&str>) -> String {
    match host {
        Some(host) if is_hosted(host) => format!("Harklight Hosted ({host})"),
        Some(host) => format!("Harklight Server at {host}"),
        None => "Harklight".into(),
    }
}

/// What an account is for: the description saved by `setup --purpose`, or
/// the automatic one from its Server.
pub fn purpose(identity_dir: &Path) -> String {
    fs::read(identity_dir.join(ACCOUNT_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|account| account["purpose"].as_str().map(str::to_owned))
        .filter(|purpose| !purpose.trim().is_empty())
        .unwrap_or_else(|| automatic_purpose(server_host(identity_dir).as_deref()))
}

/// Save what an account is for.
pub fn set_purpose(identity_dir: &Path, purpose: &str) -> std::io::Result<()> {
    let path = identity_dir.join(ACCOUNT_FILE);
    let temporary = identity_dir.join(format!(".{ACCOUNT_FILE}.{}", uuid::Uuid::new_v4()));
    fs::write(&temporary, json!({ "purpose": purpose }).to_string())
        .and_then(|()| fs::rename(&temporary, &path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
}

/// One account in the listing.
pub struct Listed {
    /// `default` for the computer's first connection.
    pub name: String,
    pub identity_dir: PathBuf,
    /// Commands without `--account` use this account.
    pub default: bool,
}

impl Listed {
    pub fn to_json(&self) -> Value {
        let enrolled = is_enrolled(&self.identity_dir);
        json!({
            "account": self.name,
            "default": self.default,
            "purpose": purpose(&self.identity_dir),
            "server": server_host(&self.identity_dir),
            "state": if enrolled { "connected" } else { "waiting_for_approval" },
            "use": format!("harklight-agent --account {} <command>", shell_word(&self.name)),
        })
    }
}

/// This computer's accounts: the first connection (when it is enrolled), then
/// the named accounts. `first` is the first connection's identity and
/// `selected` the account commands use without `--account`, if one is chosen
/// by `HARKLIGHT_ACCOUNT`.
pub fn list(first: &Path, selected: Option<&str>) -> Vec<Listed> {
    let selected = selected.unwrap_or(DEFAULT);
    let mut listed = Vec::new();
    if is_enrolled(first) {
        listed.push(Listed {
            name: DEFAULT.into(),
            identity_dir: first.to_path_buf(),
            default: selected == DEFAULT,
        });
    }
    for name in names() {
        let Ok(identity_dir) = identity_dir(&name) else {
            continue;
        };
        if identity_dir == first {
            continue;
        }
        listed.push(Listed {
            default: selected == name,
            name,
            identity_dir,
        });
    }
    listed
}
