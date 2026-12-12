use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::{Result, run_command};

const LABEL: &str = "net.harklight.agent-replies";
const UNIT: &str = "harklight-agent-replies.service";
const ENVIRONMENT: &[&str] = &[
    "HOME",
    "PATH",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];

fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

fn unit() -> Result<PathBuf> {
    if cfg!(target_os = "macos") {
        return Ok(home()?
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist")));
    }
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".config"));
    Ok(config.join("systemd/user").join(UNIT))
}

fn domain() -> Result<String> {
    let user = Command::new("id").arg("-u").output()?;
    if !user.status.success() {
        return Err("Could not determine the user for the LaunchAgent".into());
    }
    Ok(format!("gui/{}", String::from_utf8(user.stdout)?.trim()))
}

fn systemctl() -> Command {
    let mut command = Command::new("systemctl");
    command.arg("--user");
    command
}

fn ignored(command: &mut Command) {
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub(super) fn install(base: &Path) -> Result<()> {
    let version = base.join("agent-version");
    let current = env!("CARGO_PKG_VERSION");
    let updated = !current_version(base);
    install_unit(base, updated)?;
    if updated {
        fs::write(version, current)?;
    }
    Ok(())
}

pub(super) fn current_version(base: &Path) -> bool {
    fs::read_to_string(base.join("agent-version"))
        .ok()
        .as_deref()
        == Some(env!("CARGO_PKG_VERSION"))
}

fn install_unit(base: &Path, updated: bool) -> Result<()> {
    let unit = unit()?;
    let contents = if cfg!(target_os = "macos") {
        launch_agent(base)
    } else {
        systemd_unit()
    };
    let changed = fs::read_to_string(&unit).ok().as_deref() != Some(contents.as_str());
    if changed {
        fs::create_dir_all(unit.parent().expect("unit path has a parent"))?;
        fs::write(&unit, contents)?;
    }
    if cfg!(target_os = "macos") {
        let domain = domain()?;
        let job = format!("{domain}/{LABEL}");
        if changed {
            ignored(Command::new("launchctl").args(["bootout", &job]));
        } else if active(Command::new("launchctl").args(["print", &job])) {
            if updated {
                return run_command(Command::new("launchctl").args(["kickstart", "-k", &job]));
            }
            return Ok(());
        }
        return run_command(
            Command::new("launchctl")
                .args(["bootstrap", &domain])
                .arg(&unit),
        );
    }

    let linger = Command::new("loginctl")
        .args(["show-user", "--property=Linger", "--value"])
        .output();
    if !linger.is_ok_and(|result| result.status.success() && result.stdout == b"yes\n")
        && run_command(Command::new("loginctl").args(["--no-ask-password", "enable-linger"]))
            .is_err()
    {
        eprintln!(
            "Linux could not enable lingering. The Harklight reply service can start at sign-in."
        );
    }
    if changed || updated {
        run_command(systemctl().arg("daemon-reload"))?;
        run_command(systemctl().arg("enable").arg(&unit))?;
        run_command(systemctl().args(["restart", UNIT]))
    } else {
        run_command(systemctl().args(["start", UNIT]))
    }
}

fn active(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) fn status() -> Result<()> {
    if cfg!(target_os = "macos") {
        run_command(Command::new("launchctl").args(["print", &format!("{}/{LABEL}", domain()?)]))
    } else {
        run_command(systemctl().args(["status", UNIT]))
    }
}

pub(super) fn uninstall(base: &Path) -> Result<()> {
    let unit = unit()?;
    if cfg!(target_os = "linux") && unit.is_file() {
        run_command(systemctl().args(["disable", UNIT]))?;
    }
    // Stop can terminate this very process when the last account was removed.
    // Remove its state and registration first.
    if unit.exists() {
        fs::remove_file(&unit)?;
    }
    match fs::remove_dir_all(base) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if cfg!(target_os = "macos") {
        ignored(Command::new("launchctl").args(["bootout", &format!("{}/{LABEL}", domain()?)]));
    } else {
        run_command(systemctl().arg("daemon-reload"))?;
        ignored(systemctl().args(["stop", "--no-block", UNIT]));
    }
    Ok(())
}

fn systemd_arg(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

fn systemd_unit() -> String {
    let executable = crate::invoked_path();
    let env = ENVIRONMENT
        .iter()
        .filter_map(|key| {
            env::var(key)
                .ok()
                .filter(|value| !value.is_empty())
                .map(|value| format!("Environment={}\n", systemd_arg(&format!("{key}={value}"))))
        })
        .collect::<String>();
    format!(
        "[Unit]\nDescription=Harklight Agent reply service\n\n[Service]\nExecStart=:{} service run\nRestart=on-failure\n{env}\n[Install]\nWantedBy=default.target\n",
        systemd_arg(&executable.to_string_lossy())
    )
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn launch_agent(base: &Path) -> String {
    let executable = xml(&crate::invoked_path().to_string_lossy());
    let log = xml(&base.join("service.log").to_string_lossy());
    let environment = ENVIRONMENT
        .iter()
        .filter_map(|key| {
            env::var(key)
                .ok()
                .filter(|value| !value.is_empty())
                .map(|value| format!("<key>{key}</key><string>{}</string>\n", xml(&value)))
        })
        .collect::<String>();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProgramArguments</key>
  <array><string>{executable}</string><string>service</string><string>run</string></array>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
  <key>EnvironmentVariables</key><dict>{environment}</dict>
</dict>
</plist>
"#
    )
}
