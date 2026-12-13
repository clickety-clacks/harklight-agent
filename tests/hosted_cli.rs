#[allow(dead_code)]
#[path = "../src/test_tls.rs"]
mod test_tls;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rcgen::{KeyPair, PublicKeyData};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
use test_tls::{FixtureResponse, SlowServer};
use uuid::Uuid;

struct Fixture {
    root: PathBuf,
    connect_flag: &'static str,
    server: Option<SlowServer>,
    state: Arc<Mutex<State>>,
}
struct State {
    origin: String,
    ca: String,
    directory: PathBuf,
    outcome: String,
    request: Option<Value>,
    starts: usize,
    statuses: usize,
    wrong_key: bool,
    first_pending: bool,
    native_material: Option<(String, String)>,
}

impl Fixture {
    fn new(outcome: &str) -> Self {
        let root = std::env::temp_dir().join(format!("hosted-cli-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join(".claude")).unwrap();
        let state = Arc::new(Mutex::new(State {
            origin: String::new(),
            ca: String::new(),
            directory: root.join("identity"),
            outcome: outcome.into(),
            request: None,
            starts: 0,
            statuses: 0,
            wrong_key: false,
            first_pending: false,
            native_material: None,
        }));
        let shared = state.clone();
        let server = SlowServer::respond_to(move |request| {
            if request.line.contains("/done ") {
                return None;
            }
            if request.line.starts_with("GET /v2/agent/delivery-baseline ") {
                assert!(
                    shared
                        .lock()
                        .unwrap()
                        .directory
                        .join("enrollment.json")
                        .is_file()
                );
                assert!(request.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("harklight-ack2") && value == "observe"
                }));
                return Some(FixtureResponse {
                    headers: &[("Harklight-Ack2", "observe")],
                    ..FixtureResponse::json(json!({"rev":0,"next_page":"fixture"}))
                });
            }
            assert!(!request.headers.iter().any(|(name, _)| name == "cookie"));
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let mut s = shared.lock().unwrap();
            // The whole private intent must predate the first request. Neither
            // browser opening nor a pending state can activate the normal identity.
            let saved: Value =
                serde_json::from_slice(&fs::read(s.directory.join("hosted-connect.json")).unwrap())
                    .unwrap();
            assert!(!saved["private_key"].as_str().unwrap().is_empty());
            if request.line.contains("/start ") && s.outcome == "not_set_up" {
                s.starts += 1;
                return Some(FixtureResponse {
                    status: "400 Bad Request",
                    headers: &[],
                    body: json!({"error":"unsupported","retryable":false}).to_string(),
                    truncate: false,
                });
            }
            if request.line.contains("/start ") && s.outcome == "no_agent_connect" {
                s.starts += 1;
                return Some(FixtureResponse {status:"404 Not Found",headers:&[],
                    body:json!({"error":"not_found","retryable":false,"request_id":"fixture-request"}).to_string(),
                    truncate:false});
            }
            if request.line.contains("/start ") {
                assert!(!s.directory.join("enrollment.json").exists());
                assert!(saved["request_id"] == body["request_id"]);
                assert!(saved["public_certificate"] == body["public_certificate"]);
                assert!(saved["label"] == body["label"]);
                let bytes = hex::decode(saved["status_secret"].as_str().unwrap()).unwrap();
                assert!(body["status_secret_hash"] == hex::encode(Sha256::digest(bytes)));
                if let Some(original) = &s.request {
                    assert!(original == &body);
                }
                s.request = Some(body);
                s.starts += 1;
                return Some(FixtureResponse::json(json!({
                    "attempt_id":"fixture-attempt",
                    "approval_url":format!("{}/account/agents/connect/browser-ref",s.origin),
                    "state":"pending"
                })));
            }
            assert!(body["attempt_id"] == "fixture-attempt");
            assert!(body["status_secret"] == saved["status_secret"]);
            assert!(body.as_object().unwrap().len() == 2);
            s.statuses += 1;
            if s.outcome == "not_found" {
                return Some(FixtureResponse {status:"404 Not Found",headers:&[],
                    body:json!({"error":"not_found","retryable":false,"request_id":"fixture-request"}).to_string(),
                    truncate:false});
            }
            if s.outcome == "unavailable" {
                return Some(FixtureResponse {status:"503 Service Unavailable",headers:&[],
                    body:json!({"error":"retry_later","retryable":true,"request_id":"fixture-request"}).to_string(),
                    truncate:false});
            }
            let outcome = if s.first_pending && s.statuses == 1 {
                "pending"
            } else {
                &s.outcome
            };
            if outcome != "approved" {
                assert!(!s.directory.join("enrollment.json").exists());
                return Some(FixtureResponse::json(json!({"state":outcome})));
            }
            let key = KeyPair::from_pem(saved["private_key"].as_str().unwrap()).unwrap();
            let device = if s.wrong_key {
                "0".repeat(64)
            } else {
                hex::encode(Sha256::digest(key.subject_public_key_info()))
            };
            let (device_url, ca) = s
                .native_material
                .clone()
                .unwrap_or_else(|| (s.origin.clone(), s.ca.clone()));
            let der: String = ca
                .lines()
                .filter(|line| !line.starts_with("-----"))
                .collect();
            Some(FixtureResponse::json(json!({
                "state":"approved", "person_id":"fixture-person", "device_id":device,
                "request_generation":1, "account_name":"Fixture account",
                "device_url":device_url, "server_name":"localhost", "ca_pem":ca,
                "ca_sha256":hex::encode(Sha256::digest(STANDARD.decode(der).unwrap()))
            })))
        });
        fs::write(root.join("ca.pem"), &server.ca_pem).unwrap();
        {
            let mut s = state.lock().unwrap();
            s.origin = format!("https://localhost:{}", server.port);
            s.ca = server.ca_pem.clone();
        }
        Self {
            connect_flag: "--server",
            root,
            server: Some(server),
            state,
        }
    }

    fn origin(&self) -> String {
        self.state.lock().unwrap().origin.clone()
    }

    fn base_command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_harklight-agent"));
        // Existing executable fixtures isolate setup's skills and account paths.
        command
            .env("HOME", &self.root)
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("HARKLIGHT_ACCOUNT")
            .env_remove("CODEX_HOME")
            .env(
                "HARKLIGHT_IDENTITY_DIR",
                self.root.join("inherited-identity"),
            )
            .env("HARKLIGHT_CA_FILE", self.root.join("missing-inherited-ca"))
            .env("HARKLIGHT_DEVICE_PORT", "1")
            .env(
                "HARKLIGHT_AGENT_STATE_DIR",
                self.root.join("inherited-state"),
            );
        command
    }

    fn command(&self, browser: &str) -> Command {
        self.command_at(browser, &self.origin())
    }

    fn command_at(&self, browser: &str, origin: &str) -> Command {
        let mut command = self.base_command();
        command
            .arg("--identity-dir")
            .arg(self.root.join("identity"))
            .arg("--state-dir")
            .arg(self.root.join("state"))
            .arg("--ca-file")
            .arg(self.root.join("ca.pem"))
            .arg("setup")
            .args((!self.connect_flag.is_empty()).then_some(self.connect_flag))
            .args([
                origin,
                "--label",
                "Codex on MacBook",
                "--browser",
                browser,
                "--json",
            ]);
        command
    }

    fn finish(mut self) {
        let s = self.state.lock().unwrap();
        let origin = s.origin.clone();
        drop(s);
        let client = reqwest::blocking::Client::builder()
            .add_root_certificate(
                reqwest::Certificate::from_pem(self.server.as_ref().unwrap().ca_pem.as_bytes())
                    .unwrap(),
            )
            .build()
            .unwrap();
        let _ = client
            .post(format!("{origin}/done"))
            .json(&json!({}))
            .send();
        let requests = self.server.take().unwrap().requests();
        assert!(
            requests
                .iter()
                .all(|r| !r.headers.iter().any(|(k, _)| k == "cookie"))
        );
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn events(bytes: &[u8]) -> Vec<Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn hosted_cli_activates_only_after_private_approval_and_ignores_inherited_port() {
    for connect_flag in ["--hosted", "--server", ""] {
        let mut f = Fixture::new("approved");
        f.connect_flag = connect_flag;
        let output = f.command("link").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = events(&output.stdout);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["event"], "approval_required");
        assert_eq!(rows[1]["state"], "approved");
        assert_eq!(rows[1]["account_name"], "Fixture account");
        let identity = f.root.join("identity");
        assert!(identity.join("enrollment.json").is_file());
        let server: Value =
            serde_json::from_slice(&fs::read(identity.join("server.json")).unwrap()).unwrap();
        assert_eq!(server["device_port"], f.server.as_ref().unwrap().port);
        assert!(
            !f.root.join(".claude/skills/harklight/SKILL.md").exists(),
            "an explicit wrapper identity leaves person's skills alone"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["hosted-connect.json", "identity.key", "enrollment.json"] {
                assert_eq!(
                    fs::metadata(identity.join(name))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o077,
                    0
                );
            }
        }
        println!(
            "Hosted JSON stdout sample: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let saved: Value =
            serde_json::from_slice(&fs::read(identity.join("hosted-connect.json")).unwrap())
                .unwrap();
        println!(
            "Persisted metadata sample: {}",
            json!({
                "origin":saved["origin"],"label":saved["label"],"request_id":"<persisted UUIDv4>",
                "public_certificate":"<persisted PEM>","private_key":"<private PEM, redacted>",
                "status_secret":"<private 32 bytes as hex, redacted>",
                "attempt_id":saved["attempt_id"],"approval_url":saved["approval_url"],
                "state":saved["state"],"request_generation":saved["request_generation"]
            })
        );
        let resumed = f.command("link").output().unwrap();
        assert!(resumed.status.success());
        let resumed_rows = events(&resumed.stdout);
        assert_eq!(resumed_rows.len(), 1);
        assert_eq!(resumed_rows[0]["event"], "enrollment");
        assert_eq!(resumed_rows[0]["state"], "approved");
        f.finish();
    }
}

#[test]
fn hosted_cli_flushes_link_and_resumes_the_same_pending_key_and_intent() {
    for connect_flag in ["--hosted", "--server", ""] {
        let mut f = Fixture::new("pending");
        f.connect_flag = connect_flag;
        let mut child = f
            .command("link")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&first).unwrap()["event"],
            "approval_required"
        );
        assert!(!f.root.join("identity/enrollment.json").exists());
        child.kill().unwrap();
        child.wait().unwrap();
        let before = fs::read(f.root.join("identity/hosted-connect.json")).unwrap();
        f.state.lock().unwrap().outcome = "approved".into();
        let output = f.command("link").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let old: Value = serde_json::from_slice(&before).unwrap();
        let new: Value =
            serde_json::from_slice(&fs::read(f.root.join("identity/hosted-connect.json")).unwrap())
                .unwrap();
        for field in [
            "request_id",
            "public_certificate",
            "private_key",
            "status_secret",
        ] {
            assert!(old[field] == new[field], "same private intent must resume");
        }
        assert_eq!(f.state.lock().unwrap().starts, 1);
        f.finish();
    }
}

#[test]
fn hosted_cli_terminal_states_and_wrong_approval_never_activate_an_identity() {
    for connect_flag in ["--hosted", "--server", ""] {
        for outcome in ["declined", "cancelled", "expired"] {
            let mut f = Fixture::new(outcome);
            f.connect_flag = connect_flag;
            let output = f.command("link").output().unwrap();
            assert_eq!(output.status.code(), Some(2));
            let rows = events(&output.stdout);
            assert_eq!(rows.last().unwrap()["state"], outcome);
            assert!(!f.root.join("identity/enrollment.json").exists());
            let resumed = f.command("link").output().unwrap();
            assert_eq!(resumed.status.code(), Some(2));
            assert_eq!(f.state.lock().unwrap().starts, 1);
            f.finish();
        }
        let mut f = Fixture::new("approved");
        f.connect_flag = connect_flag;
        f.state.lock().unwrap().wrong_key = true;
        let output = f.command("link").output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!f.root.join("identity/enrollment.json").exists());
        f.finish();
    }
}

#[test]
fn hosted_cli_changed_intent_is_refused_without_replacing_pending_files() {
    let f = Fixture::new("declined");
    let output = f.command("link").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let before = fs::read(f.root.join("identity/hosted-connect.json")).unwrap();
    let output = f
        .command_at("link", "https://other.example")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("already waiting to connect to"));
    assert_eq!(output.status.code(), Some(2));
    assert!(before == fs::read(f.root.join("identity/hosted-connect.json")).unwrap());
    assert_eq!(f.state.lock().unwrap().starts, 1);
    f.finish();
}

#[test]
fn hosted_cli_auto_opener_failure_keeps_the_same_flushed_usable_link() {
    for connect_flag in ["--hosted", "--server", ""] {
        let mut f = Fixture::new("approved");
        f.connect_flag = connect_flag;
        f.state.lock().unwrap().first_pending = true;
        let bin = f.root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let opener = bin.join(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        });
        fs::write(
            &opener,
            "#!/bin/sh\nprintf '%s' \"$1\" > \"$OPENER_CAPTURE\"\nexit 9\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let capture = f.root.join("opened-url");
        let output = f
            .command("auto")
            .env("PATH", &bin)
            .env("OPENER_CAPTURE", &capture)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = events(&output.stdout);
        assert_eq!(fs::read_to_string(capture).unwrap(), rows[0]["url"]);
        assert!(String::from_utf8_lossy(&output.stderr).contains("Use the printed link"));
        println!(
            "Opener fallback stderr sample: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        f.finish();
    }
}

#[test]
fn hosted_cli_named_account_preserves_the_default_and_other_connections() {
    for connect_flag in ["--hosted", "--server"] {
        let mut f = Fixture::new("approved");
        f.connect_flag = connect_flag;
        #[cfg(target_os = "linux")]
        let data = f.root.join(".local/share/harklight-agent");
        #[cfg(target_os = "macos")]
        let data = f.root.join("Library/Application Support/Harklight/Agent");
        let directory = data.join("accounts/claude-code/identity");
        f.state.lock().unwrap().directory = directory.clone();
        for path in [
            data.join("identity"),
            data.join("accounts/other/identity"),
            f.root.join("inherited-identity"),
        ] {
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("sentinel"), "unchanged").unwrap();
        }
        let mut command = f.base_command();
        command
            .arg("--account")
            .arg("claude-code")
            .arg("--ca-file")
            .arg(f.root.join("ca.pem"))
            .args([
                "setup",
                connect_flag,
                &f.origin(),
                "--label",
                "Claude Code on MacBook",
                "--browser",
                "link",
                "--json",
            ]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = events(&output.stdout);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["account"], "claude-code");
        assert!(directory.join("enrollment.json").is_file());
        assert!(f.root.join(".claude/skills/harklight/SKILL.md").is_file());
        for path in [
            data.join("identity"),
            data.join("accounts/other/identity"),
            f.root.join("inherited-identity"),
        ] {
            assert_eq!(
                fs::read_to_string(path.join("sentinel")).unwrap(),
                "unchanged"
            );
        }
        assert!(!f.root.join("inherited-state").exists());
        println!(
            "Named account JSON stdout sample: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        f.finish();
    }
}

#[test]
fn personal_browser_setup_installs_the_codex_reply_service() {
    use std::os::unix::fs::PermissionsExt;

    for (connect_flag, resume) in [
        ("--hosted", false),
        ("--server", false),
        ("", false),
        ("--server", true),
    ] {
        let f = Fixture::new(if resume { "unavailable" } else { "approved" });
        #[cfg(target_os = "linux")]
        let (data, state) = (
            f.root.join("data/harklight-agent"),
            f.root.join("state/harklight-agent"),
        );
        #[cfg(target_os = "macos")]
        let (data, state) = {
            let root = f.root.join("Library/Application Support/Harklight/Agent");
            (root.clone(), root)
        };
        let identity = data.join("accounts/codex/identity");
        f.state.lock().unwrap().directory = identity.clone();

        let bin = f.root.join("bin");
        fs::create_dir(&bin).unwrap();
        for executable in ["codex", "systemctl", "launchctl", "loginctl"] {
            let script = bin.join(executable);
            fs::write(&script, "#!/bin/sh\nprintf 'yes\\n'\n").unwrap();
            fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let setup = |origin: bool| {
            let mut command = f.base_command();
            command
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("XDG_DATA_HOME", f.root.join("data"))
                .env("XDG_STATE_HOME", f.root.join("state"))
                .env("XDG_CONFIG_HOME", f.root.join("config"))
                .env_remove("HARKLIGHT_IDENTITY_DIR")
                .env_remove("HARKLIGHT_AGENT_STATE_DIR")
                .arg("--ca-file")
                .arg(f.root.join("ca.pem"))
                .args([
                    "--account",
                    "codex",
                    "setup",
                    "--label",
                    "Codex fixture",
                    "--browser",
                    "link",
                ]);
            if origin {
                command
                    .args((!connect_flag.is_empty()).then_some(connect_flag))
                    .arg(f.origin());
            }
            command.output().unwrap()
        };
        let output = if resume {
            assert_eq!(setup(true).status.code(), Some(7));
            f.state.lock().unwrap().outcome = "approved".into();
            setup(false)
        } else {
            setup(true)
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        assert!(
            stdout.contains("Harklight reply service started."),
            "{output:?}"
        );
        assert!(stdout.ends_with("Connected.\n"), "{output:?}");
        assert!(identity.join("enrollment.json").is_file());
        assert!(state.join("reply-service/connections/codex").is_file());
        f.finish();
    }
}

#[test]
fn hosted_cli_unavailable_status_retains_the_same_private_attempt_for_retry() {
    let f = Fixture::new("unavailable");
    let output = f.command("link").output().unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(events(&output.stdout).last().unwrap()["state"], "pending");
    assert!(!f.root.join("identity/enrollment.json").exists());
    println!(
        "Retryable error stderr sample: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    f.state.lock().unwrap().outcome = "approved".into();
    let output = f.command("link").output().unwrap();
    assert!(output.status.success());
    assert_eq!(f.state.lock().unwrap().starts, 1);
    f.finish();
}

#[test]
fn hosted_cli_drops_inherited_ca_before_the_first_network_request() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let root = std::env::temp_dir().join(format!("hosted-ca-{}", Uuid::new_v4()));
    let output = Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
        .env("HARKLIGHT_CA_FILE", root.join("missing-ca"))
        .env("HARKLIGHT_DEVICE_PORT", "1")
        .env_remove("HARKLIGHT_ACCOUNT")
        .arg("--identity-dir")
        .arg(root.join("identity"))
        .arg("--state-dir")
        .arg(root.join("state"))
        .args([
            "setup",
            "--hosted",
            &format!("https://localhost:{port}"),
            "--label",
            "Remote Codex",
            "--browser",
            "link",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Could not reach the Harklight Server")
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains("read the CA file"));
    assert!(!root.join("identity/enrollment.json").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn hosted_cli_human_link_finishes_at_connect_without_an_invitation_or_second_question() {
    let f = Fixture::new("approved");
    let mut command = f.base_command();
    command
        .arg("--identity-dir")
        .arg(f.root.join("identity"))
        .arg("--state-dir")
        .arg(f.root.join("state"))
        .arg("--ca-file")
        .arg(f.root.join("ca.pem"))
        .args([
            "setup",
            "--hosted",
            &f.origin(),
            "--label",
            "Codex on MacBook",
            "--browser",
            "link",
        ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(&format!(
        "{}/account/agents/connect/browser-ref",
        f.origin()
    )));
    assert!(text.ends_with("Connected.\n"));
    assert!(!text.contains("invitation"));
    assert!(!text.contains("test question"));
    println!("Human remote link stdout sample: {text}");
    f.finish();
}

#[test]
fn hosted_cli_uses_approved_native_tls_material_instead_of_start_overrides() {
    for connect_flag in ["--hosted", "--server", ""] {
        let mut f = Fixture::new("approved");
        f.connect_flag = connect_flag;
        let native = Fixture::new("approved");
        f.state.lock().unwrap().native_material = Some((
            native.origin(),
            native.server.as_ref().unwrap().ca_pem.clone(),
        ));
        let output = f
            .command("link")
            .args(["--device-port", "1"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let server: Value =
            serde_json::from_slice(&fs::read(f.root.join("identity/server.json")).unwrap())
                .unwrap();
        assert_eq!(server["device_url"], native.origin());
        assert_eq!(server["device_port"], native.server.as_ref().unwrap().port);
        assert!(
            fs::read(f.root.join("identity/invitation-ca.pem")).unwrap()
                == native.server.as_ref().unwrap().ca_pem.as_bytes()
        );
        f.finish();
        native.finish();
    }
}

#[test]
fn hosted_cli_revoked_status_never_replays_a_cached_approved_event() {
    let f = Fixture::new("approved");
    let approved = f.command("link").output().unwrap();
    assert!(approved.status.success());
    f.state.lock().unwrap().outcome = "not_found".into();
    let revoked = f.command("link").output().unwrap();
    assert_eq!(revoked.status.code(), Some(2));
    assert!(
        revoked.stdout.is_empty(),
        "status errors must not claim the cached approval"
    );
    assert!(String::from_utf8_lossy(&revoked.stderr).contains("HTTP 404: not_found"));
    assert_eq!(f.state.lock().unwrap().starts, 1);
    println!(
        "Revoked retry stderr sample: {}",
        String::from_utf8_lossy(&revoked.stderr)
    );
    f.finish();
}

#[test]
fn hosted_cli_saved_approval_status_errors_never_report_success_in_human_or_json() {
    for connect_flag in ["--hosted", "--server", ""] {
        for activated in [false, true] {
            for json_output in [false, true] {
                for failure in ["not_found", "unavailable"] {
                    let mut f = Fixture::new("approved");
                    f.connect_flag = connect_flag;
                    f.state.lock().unwrap().wrong_key = !activated;
                    let initial = f.command("link").output().unwrap();
                    assert_eq!(initial.status.success(), activated);
                    let marker = f.root.join("identity/enrollment.json");
                    assert_eq!(marker.exists(), activated);
                    let saved = f.root.join("identity/hosted-connect.json");
                    let before = fs::read(&saved).unwrap();
                    f.state.lock().unwrap().outcome = failure.into();
                    let template = f.command("link");
                    let args: Vec<_> = template
                        .get_args()
                        .filter(|arg| json_output || *arg != std::ffi::OsStr::new("--json"))
                        .map(std::ffi::OsStr::to_os_string)
                        .collect();
                    let failed = f.base_command().args(args).output().unwrap();
                    assert_eq!(
                        failed.status.code(),
                        Some(if failure == "not_found" { 2 } else { 7 })
                    );
                    assert!(!String::from_utf8_lossy(&failed.stdout).contains("Connected."));
                    if json_output {
                        assert!(
                            !events(&failed.stdout)
                                .iter()
                                .any(|e| e["event"] == "enrollment" && e["state"] == "approved")
                        );
                    }
                    assert!(
                        before == fs::read(&saved).unwrap(),
                        "failed status preserves exact private resume intent"
                    );
                    assert_eq!(marker.exists(), activated);
                    assert_eq!(f.state.lock().unwrap().starts, 1);
                    if failure == "unavailable" {
                        {
                            let mut state = f.state.lock().unwrap();
                            state.outcome = "approved".into();
                            state.wrong_key = false;
                        }
                        let retry = f.command("link").output().unwrap();
                        assert!(
                            retry.status.success(),
                            "{}",
                            String::from_utf8_lossy(&retry.stderr)
                        );
                        assert!(marker.is_file());
                        assert_eq!(f.state.lock().unwrap().starts, 1);
                    }
                    f.finish();
                }
            }
        }
    }
}

#[test]
fn setup_on_a_server_without_web_sign_in_says_to_update_it_and_forgets_the_attempt() {
    let f = Fixture::new("no_agent_connect");
    let output = f.command("link").output().unwrap();
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("doesn't support connecting agents through web sign-in"),
        "{stderr}"
    );
    assert!(stderr.contains("Update the Server"), "{stderr}");
    assert!(!stderr.to_lowercase().contains("invitation"), "{stderr}");
    assert!(!f.root.join("identity/hosted-connect.json").exists());
    assert!(!f.root.join("identity/enrollment.json").exists());
    assert_eq!(f.state.lock().unwrap().starts, 1);
    // Nothing is left waiting, so setup can be run again for another Server.
    let output = f
        .command_at("link", "https://other.example.invalid")
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("already waiting"),
        "{output:?}"
    );
    f.finish();
}

#[test]
fn standalone_requires_explicit_origin_trust_and_preserves_pending_intent_on_tls_failure() {
    let mut f = Fixture::new("approved");
    f.connect_flag = "--server";
    let template = f.command("link");
    let mut args = Vec::new();
    let mut skip = false;
    for arg in template.get_args() {
        if skip {
            skip = false;
            continue;
        }
        if arg == "--ca-file" {
            skip = true;
            continue;
        }
        args.push(arg.to_os_string());
    }
    let untrusted = f.base_command().args(args).output().unwrap();
    assert_eq!(untrusted.status.code(), Some(7));
    assert!(!f.root.join("identity/enrollment.json").exists());
    let before: Value =
        serde_json::from_slice(&fs::read(f.root.join("identity/hosted-connect.json")).unwrap())
            .unwrap();
    assert!(
        f.state.lock().unwrap().request.is_none(),
        "untrusted TLS must not submit an attempt"
    );
    let trusted = f.command("link").output().unwrap();
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );
    let after: Value =
        serde_json::from_slice(&fs::read(f.root.join("identity/hosted-connect.json")).unwrap())
            .unwrap();
    for field in [
        "request_id",
        "public_certificate",
        "private_key",
        "status_secret",
    ] {
        assert_eq!(before[field], after[field]);
    }
    f.finish();
}

#[test]
fn plain_setup_continues_a_saved_attempt_at_its_own_server() {
    let f = Fixture::new("declined");
    let output = f.command("link").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    // No Server address: setup continues the saved attempt, so it reads the
    // fixture's outcome again instead of starting another one elsewhere.
    let mut command = f.base_command();
    command
        .arg("--identity-dir")
        .arg(f.root.join("identity"))
        .arg("--state-dir")
        .arg(f.root.join("state"))
        .arg("--ca-file")
        .arg(f.root.join("ca.pem"))
        .args(["setup", "--browser", "link", "--json"]);
    let resumed = command.output().unwrap();
    assert_eq!(resumed.status.code(), Some(2), "{resumed:?}");
    let rows = events(&resumed.stdout);
    assert_eq!(rows.last().unwrap()["state"], "declined");
    assert_eq!(f.state.lock().unwrap().starts, 1);
    f.finish();
}

#[test]
fn plain_setup_with_an_account_signs_in_to_hosted() {
    // A proxy that refuses connections stands in for the network, so the
    // test never reaches Hosted; the failure names where setup went.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let root = std::env::temp_dir().join(format!("hosted-default-{}", Uuid::new_v4()));
    fs::create_dir_all(root.join(".claude")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
        .env("HOME", &root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("HTTPS_PROXY", format!("http://127.0.0.1:{port}"))
        .env_remove("HARKLIGHT_IDENTITY_DIR")
        .env_remove("HARKLIGHT_CA_FILE")
        .env_remove("HARKLIGHT_DEVICE_PORT")
        .env_remove("HARKLIGHT_AGENT_STATE_DIR")
        .env_remove("HARKLIGHT_ACCOUNT")
        .args([
            "--account",
            "claude-code",
            "setup",
            "--label",
            "Claude Code on test",
            "--browser",
            "link",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Could not reach the Harklight Server at https://app.harklight.net"),
        "{stderr}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn plain_setup_without_an_account_says_how_to_connect_without_invitations() {
    let root = std::env::temp_dir().join(format!("setup-guidance-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
        .env("HOME", &root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env_remove("HARKLIGHT_IDENTITY_DIR")
        .env_remove("HARKLIGHT_CA_FILE")
        .env_remove("HARKLIGHT_DEVICE_PORT")
        .env_remove("HARKLIGHT_AGENT_STATE_DIR")
        .env_remove("HARKLIGHT_ACCOUNT")
        .arg("setup")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("run `harklight-agent setup --account claude-code`"),
        "{stdout}"
    );
    assert!(stdout.contains("choose Connect"), "{stdout}");
    assert!(!stdout.to_lowercase().contains("invitation"), "{stdout}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn standalone_origin_selectors_and_browser_options_are_explicit() {
    let f = Fixture::new("approved");
    for args in [
        vec![
            "setup",
            "--server",
            "https://localhost:9",
            "--label",
            "Agent",
        ],
        vec![
            "setup",
            "--server",
            "https://localhost:9",
            "--hosted",
            "https://localhost:9",
            "--label",
            "Agent",
        ],
        vec![
            "setup",
            "--server",
            "https://localhost:9",
            "invitation",
            "--label",
            "Agent",
        ],
    ] {
        let output = f.base_command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!f.root.join("identity").exists());
    }
    f.finish();
}

#[test]
fn setup_on_a_server_not_set_up_to_connect_agents_says_what_its_owner_sets() {
    let f = Fixture::new("not_set_up");
    let output = f.command("link").output().unwrap();
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("isn't set up to connect agents"),
        "{stderr}"
    );
    assert!(stderr.contains("ATTENTION_SERVER_JOIN_NAME"), "{stderr}");
    assert!(!f.root.join("identity/hosted-connect.json").exists());
    f.finish();
}
