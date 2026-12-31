//! The name a new connection shows in Connections. It is a label only.
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::Command;

/// The agent app that is running this command, when it can be told.
/// `HARKLIGHT_HARNESS` is set by a launcher that knows its own name
/// (Tightbeam sets `tightbeam`); Claude Code and Codex are recognised from the
/// variables they set for the commands they run.
fn harness() -> Option<String> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    if let Some(name) = set("HARKLIGHT_HARNESS") {
        let name = name.trim();
        return Some(if name.eq_ignore_ascii_case("tightbeam") {
            "Tightbeam".into()
        } else {
            name.to_owned()
        });
    }
    if std::env::var("CLAUDECODE").is_ok_and(|v| v == "1") {
        return Some("Claude Code".into());
    }
    if set("CODEX_THREAD_ID").is_some() || std::env::var("CODEX_CI").is_ok_and(|v| v == "1") {
        return Some("Codex".into());
    }
    None
}

/// This computer's name: the friendly computer name on macOS, else the host
/// name without any domain suffix.
fn short_host() -> Option<String> {
    if cfg!(target_os = "macos")
        && let Ok(output) = Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
        && output.status.success()
        && let Ok(name) = String::from_utf8(output.stdout)
        && !name.trim().is_empty()
    {
        return Some(name.trim().to_owned());
    }
    let output = Command::new("hostname").output().ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    let short = name.trim().split('.').next().unwrap_or("").to_owned();
    (output.status.success() && !short.is_empty()).then_some(short)
}

/// "Claude Code on YOUR-COMPUTER", else "YOUR-COMPUTER", else "Agent".
pub fn default_label() -> String {
    match (harness(), short_host()) {
        (Some(harness), Some(host)) => format!("{harness} on {host}"),
        (None, Some(host)) => host,
        (Some(harness), None) => harness,
        (None, None) => "Agent".into(),
    }
}

/// The label to submit. An explicit `--label` wins. Otherwise ask on a
/// terminal, or take the default and say how to rename it. `to_stderr` keeps
/// the notice off stdout for commands whose stdout is machine-read.
pub fn choose(explicit: Option<&str>, to_stderr: bool) -> String {
    if let Some(label) = explicit {
        return label.to_owned();
    }
    let default = default_label();
    if io::stdin().is_terminal() && io::stderr().is_terminal() {
        eprint!("Name this connection [{default}]: ");
        let _ = io::stderr().flush();
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line).is_ok() && !line.trim().is_empty() {
            return line.trim().to_owned();
        }
        return default;
    }
    let notice = format!(
        "Named this connection \"{default}\". Rename it on the Connections page, or choose a name with --label."
    );
    if to_stderr {
        eprintln!("{notice}");
    } else {
        println!("{notice}");
    }
    default
}
