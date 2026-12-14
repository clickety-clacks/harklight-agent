use std::{
    io::{self, Write},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use clap::ValueEnum;
use harklight_agent::enrollment::hosted::HostedAttempt;
use serde_json::{Value, json};

use crate::{Cli, device_identity, fail, identity_dir, setup};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Browser {
    Auto,
    Link,
}

fn emit(value: Value) {
    println!("{value}");
    io::stdout()
        .flush()
        .unwrap_or_else(|error| fail(error.to_string(), 1));
}

fn approval(url: &str, browser: Browser, new_account: bool, json_output: bool) {
    if json_output {
        emit(json!({"event":"approval_required","url":url}));
    } else if new_account {
        println!(
            "Open this link to create your Harklight account, then check the connection name and choose Connect to open your inbox:\n{url}\nWaiting for Connect… (if interrupted, run the same setup command to continue)"
        );
        io::stdout()
            .flush()
            .unwrap_or_else(|error| fail(error.to_string(), 1));
    } else {
        println!(
            "Open this link, sign in, check the connection name and choose Connect:\n{url}\nWaiting for Connect… (if interrupted, run the same setup command to continue)"
        );
        io::stdout()
            .flush()
            .unwrap_or_else(|error| fail(error.to_string(), 1));
    }
    if matches!(browser, Browser::Link) {
        return;
    }
    let mut command = Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            thread::spawn(move || {
                if !child.wait().is_ok_and(|status| status.success()) {
                    eprintln!("The browser could not open. Use the printed link.");
                }
            });
        }
        Err(_) => eprintln!("The browser could not open. Use the printed link."),
    }
}

fn outcome(state: &str, account: Option<&str>, body: &Value, json_output: bool) {
    if json_output {
        let mut event = json!({"event":"enrollment","state":state});
        if let Some(account) = account {
            event["account"] = account.into();
        }
        if let Some(name) = body["account_name"].as_str() {
            event["account_name"] = name.into();
        }
        emit(event);
    } else if state == "approved" {
        println!("Connected.");
    } else {
        println!("Connection state: {state}");
    }
}

pub(crate) fn run(
    cli: &mut Cli,
    origin: &str,
    label: Option<&str>,
    purpose: Option<&str>,
    browser: Browser,
    new_account: bool,
    json_output: bool,
) {
    let directory = identity_dir(cli);
    if cli.account.is_none() && !HostedAttempt::is_saved(&directory) {
        let state = cli
            .state_dir
            .as_ref()
            .expect("explicit Hosted state directory");
        if state.exists()
            && std::fs::read_dir(state).map_or(true, |mut entries| entries.next().is_some())
        {
            fail(
                "Web sign-in needs a fresh --state-dir alongside its fresh --identity-dir.".into(),
                2,
            );
        }
    }
    // A resumed attempt keeps the label it was saved with.
    let label = match (label, HostedAttempt::saved_label(&directory)) {
        (Some(label), _) => label.to_owned(),
        (None, Some(saved)) => saved,
        (None, None) => harklight_agent::connection_name::choose(None, json_output),
    };
    let mut attempt = HostedAttempt::prepare(&directory, origin, &label, cli.ca_file.as_deref())
        .unwrap_or_else(|error| fail(error.message, error.exit_code));
    if matches!(attempt.state(), "declined" | "cancelled" | "expired") {
        outcome(
            attempt.state(),
            cli.account.as_deref(),
            &Value::Null,
            json_output,
        );
        fail("This sign-in attempt has ended. Choose another name with --account, or a fresh identity directory, to start again.".into(), 2);
    }
    if attempt.approval_url().is_none() {
        if let Err(error) = attempt.start() {
            outcome("pending", cli.account.as_deref(), &Value::Null, json_output);
            fail(error.message, error.exit_code);
        }
    }
    if attempt.state() == "pending" {
        if let Some(url) = attempt.approval_url() {
            let mut url = reqwest::Url::parse(url).expect("validated approval URL");
            if new_account {
                url.query_pairs_mut().append_pair("signup", "1");
            }
            approval(url.as_str(), browser, new_account, json_output);
        }
    }
    loop {
        let body = attempt.status().unwrap_or_else(|error| {
            // A cached approval is not a successful current status read.
            // Report pending only while the saved attempt is actually pending;
            // errors otherwise use the normal stderr/exit convention.
            if attempt.state() == "pending" {
                outcome("pending", cli.account.as_deref(), &Value::Null, json_output);
            }
            fail(error.message, error.exit_code);
        });
        let state = body["state"].as_str().expect("validated Hosted state");
        match state {
            "pending" => thread::sleep(Duration::from_secs(2)),
            "approved" => {
                attempt
                    .activate(&body)
                    .unwrap_or_else(|error| fail(error.message, error.exit_code));
                // The HTTPS start override belongs to the Hosted origin, not
                // the approved native listener. Use its configured TLS material.
                cli.ca_file = None;
                cli.device_port = None;
                let _ = device_identity(cli);
                let automatic_replies = setup::finish_hosted(cli, purpose, json_output);
                if automatic_replies || json_output {
                    outcome(state, cli.account.as_deref(), &body, json_output);
                } else {
                    println!("Harklight account connected. Automatic replies are unavailable.");
                }
                return;
            }
            _ => {
                outcome(state, cli.account.as_deref(), &body, json_output);
                fail(
                    format!(
                        "This sign-in attempt ended as {state}. Choose another name with --account, or a fresh identity directory, to start again."
                    ),
                    2,
                );
            }
        }
    }
}
