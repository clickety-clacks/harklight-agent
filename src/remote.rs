use std::{
    collections::BTreeMap,
    env, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{Arg, ArgAction, ArgMatches, CommandFactory, parser::ValueSource};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::Cli;

const PATH: &str = "/v1/operation";

#[derive(Serialize, Deserialize)]
struct Request {
    operation: String,
    account: Option<String>,
    session: Option<String>,
    wake_profile: Option<String>,
    intent: Option<String>,
    options: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct Output {
    code: i32,
    stdout: String,
    stderr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download: Option<String>,
}

/// Remote options describe Server operations; destination paths stay on the caller.
fn allowed(operation: &str, name: &str) -> bool {
    match operation {
        "item-get" => matches!(
            name,
            "item-id"
                | "message-id"
                | "sender-id"
                | "entries"
                | "before"
                | "limit"
                | "shared"
                | "groups"
        ),
        "answer" => matches!(
            name,
            "item-id"
                | "message-id"
                | "sender-id"
                | "request-revision"
                | "choice"
                | "comment"
                | "result"
                | "selections"
                | "op-id"
                | "shared"
                | "groups"
        ),
        "file-get" => matches!(name, "file-id" | "shared" | "groups"),
        "file-use" => matches!(
            name,
            "item-id"
                | "entry-id"
                | "file-id"
                | "transferred"
                | "not-transferred"
                | "used"
                | "unusable"
                | "reason"
                | "op-id"
        ),
        "team" => name == "name",
        "capabilities" | "groups" => false,
        "progress" => matches!(
            name,
            "memento"
                | "clear-mementos"
                | "session"
                | "request"
                | "percent"
                | "stage"
                | "note"
                | "progress-plan-json"
                | "blocked"
                | "next-update-due"
                | "op-id"
        ),
        "revise" => matches!(
            name,
            "item-id"
                | "in-reply-to"
                | "base-revision"
                | "display-name"
                | "importance"
                | "kind"
                | "clear-alarm"
                | "by-when"
                | "stake"
                | "ask"
                | "default"
                | "default-at"
                | "clear-default"
                | "choice-style"
                | "title"
                | "body"
                | "type"
                | "reply"
                | "choice"
                | "clear-choices"
                | "memento"
                | "clear-mementos"
                | "html"
                | "clear-html"
                | "op-id"
                | "shared"
                | "groups"
        ),
        "send" => matches!(
            name,
            "team"
                | "to"
                | "session"
                | "sender-id"
                | "display-name"
                | "type"
                | "title"
                | "body"
                | "choice"
                | "reply"
                | "thread"
                | "memento"
                | "ask"
                | "html"
                | "stake"
                | "by-when"
                | "op-id"
                | "supersedes"
                | "supersedes-local"
                | "importance"
                | "kind"
                | "clear-alarm"
                | "default"
                | "default-at"
                | "choice-style"
                | "progress"
                | "progress-stage"
                | "progress-note"
                | "progress-plan-json"
                | "next-update-due"
                | "blocked"
                | "person-id"
                | "group-id"
                | "group-name"
                | "organization"
                | "decider-id"
        ),
        "read" => matches!(
            name,
            "team"
                | "session"
                | "all-sessions"
                | "after"
                | "snapshot"
                | "pending"
                | "prepare"
                | "resume"
                | "shared"
                | "groups"
                | "continuation"
                | "ack2"
                | "owner"
                | "filter-owner"
        ),
        "reply" => matches!(
            name,
            "item-id" | "in-reply-to" | "body" | "op-id" | "shared" | "groups" | "notify-person-id"
        ),
        "message-get" => matches!(
            name,
            "item-id" | "message-id" | "sender-id" | "revision" | "shared" | "groups"
        ),
        "retract" => matches!(
            name,
            "item-id" | "message-id" | "in-reply-to" | "op-id" | "shared" | "groups"
        ),
        "receipt" => matches!(
            name,
            "item-id"
                | "entry-id"
                | "answer-id"
                | "op-id"
                | "agent"
                | "rerouted"
                | "not-handed"
                | "shared"
                | "groups"
        ),
        "result" => matches!(name, "item-id" | "status" | "op-id"),
        "retry" => matches!(name, "op-id" | "journal-id"),
        _ => false,
    }
}

fn supported(operation: &str) -> bool {
    matches!(
        operation,
        "send"
            | "read"
            | "reply"
            | "message-get"
            | "item-get"
            | "answer"
            | "retract"
            | "receipt"
            | "result"
            | "retry"
            | "journal-id"
            | "accounts"
            | "team"
            | "capabilities"
            | "groups"
            | "revise"
            | "progress"
            | "file-get"
            | "file-use"
    )
}

fn mutate_html(operation: &str) -> bool {
    matches!(operation, "send" | "revise")
}

fn mutate(operation: &str) -> bool {
    matches!(
        operation,
        "send"
            | "reply"
            | "retract"
            | "receipt"
            | "result"
            | "revise"
            | "progress"
            | "file-use"
            | "answer"
    )
}

fn option_value(arg: &Arg, matches: &ArgMatches) -> Result<Vec<String>, String> {
    if matches!(arg.get_action(), ArgAction::SetTrue) {
        return Ok(Vec::new());
    }
    matches
        .get_raw(arg.get_id().as_str())
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{} must be UTF-8 in remote mode", arg.get_id()))
        })
        .collect()
}

fn request(cli: &Cli, matches: &ArgMatches) -> Result<Request, String> {
    for (id, flag) in [
        ("identity_dir", "--identity-dir"),
        ("state_dir", "--state-dir"),
        ("ca_file", "--ca-file"),
        ("device_port", "--device-port"),
    ] {
        if matches.value_source(id) == Some(ValueSource::CommandLine) {
            return Err(format!(
                "{flag} applies to a local Agent connection. Use --local."
            ));
        }
    }
    let (operation, args) = matches.subcommand().ok_or("Missing Agent command")?;
    if !supported(operation) {
        return Err(format!(
            "'{operation}' is unavailable through a shared Agent"
        ));
    }
    let schema = Cli::command();
    let schema = schema.find_subcommand(operation).expect("parsed command");
    let mut options = BTreeMap::new();
    for arg in schema.get_arguments() {
        if arg.is_global_set()
            || args.value_source(arg.get_id().as_str()) != Some(ValueSource::CommandLine)
        {
            continue;
        }
        let name = arg
            .get_long()
            .or_else(|| (operation == "team" && arg.get_id() == "name").then_some("name"))
            .ok_or("Unsupported positional argument")?;
        if name == "html-file" && matches!(operation, "send" | "revise") {
            // The file is on this computer, not the shared Agent's: send its text.
            let path = args
                .get_one::<PathBuf>("html_file")
                .ok_or("Missing --html-file path")?;
            let html = std::fs::read_to_string(path).map_err(|error| {
                format!(
                    "--html-file {} could not be read as UTF-8 text: {error}",
                    path.display()
                )
            })?;
            options.insert("html".to_owned(), vec![html]);
            continue;
        }
        if operation == "answer" && matches!(name, "result-json" | "selections-json") {
            // Transfer caller-side JSON text, never a path on the connection host.
            let id = arg.get_id().as_str();
            let path = args.get_one::<PathBuf>(id).ok_or("Missing JSON path")?;
            let text = std::fs::read_to_string(path).map_err(|error| {
                format!(
                    "--{name} {} could not be read as UTF-8 text: {error}",
                    path.display()
                )
            })?;
            options.insert(name.trim_end_matches("-json").to_owned(), vec![text]);
            continue;
        }
        if operation == "file-get" && name == "output" {
            continue;
        }
        if !allowed(operation, name) {
            return Err(format!("--{name} is unavailable through a shared Agent"));
        }
        options.insert(name.to_owned(), option_value(arg, args)?);
    }
    if mutate(operation) && !options.contains_key("op-id") {
        options.insert("op-id".into(), vec![Uuid::new_v4().to_string()]);
    }
    Ok(Request {
        operation: operation.into(),
        account: cli.account.clone(),
        session: env::var("TIGHTBEAM_HARKLIGHT_SESSION")
            .ok()
            .filter(|session| !session.is_empty()),
        wake_profile: cli.remote_wake_profile.clone(),
        intent: cli.intent.clone(),
        options,
    })
}

pub(crate) fn run_client(origin: &str, cli: &Cli, matches: &ArgMatches) -> i32 {
    let request = match request(cli, matches) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let result = (|| -> Result<Output, reqwest::Error> {
        reqwest::blocking::Client::builder()
            .timeout(None)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("{}{PATH}", origin.trim_end_matches('/')))
            .json(&request)
            .send()?
            .error_for_status()?
            .json()
    })();
    match result {
        Ok(mut output) => {
            if output.code == 0 && request.operation == "file-get" {
                let crate::Command::FileGet {
                    output: destination,
                    ..
                } = &cli.command
                else {
                    unreachable!("file-get command")
                };
                if let Err(error) = save_download(&mut output, destination) {
                    eprint!("{}", output.stderr);
                    eprintln!("{error}");
                    return 1;
                }
            }
            print!("{}", output.stdout);
            eprint!("{}", output.stderr);
            output.code
        }
        Err(error) => {
            eprintln!("Could not get a response from the shared Agent at {origin}: {error}");
            if let Some(key) = request
                .options
                .get("op-id")
                .and_then(|values| values.first())
            {
                println!("{}", json!({"kind":"outcome_unknown","op_id":key}));
                eprintln!("Keep this operation ID. Retry it on the same shared Agent.");
                7
            } else {
                1
            }
        }
    }
}

fn save_download(output: &mut Output, destination: &Path) -> Result<(), String> {
    let mut saved: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| format!("Invalid shared Agent download result: {error}"))?;
    let bytes = output
        .download
        .take()
        .ok_or("Shared Agent returned no download bytes")?;
    let bytes = STANDARD
        .decode(bytes)
        .map_err(|error| format!("Invalid download bytes: {error}"))?;
    let size = saved["size"].as_u64().ok_or("Missing download size")?;
    let digest = saved["sha256"].as_str().ok_or("Missing download digest")?;
    harklight_agent::files::persist_download(destination, &mut bytes.as_slice(), size, digest)?;
    saved["path"] = json!(destination);
    output.stdout = format!("{saved}\n");
    Ok(())
}

struct WakeProfiles {
    default: Option<PathBuf>,
    named: BTreeMap<String, PathBuf>,
}

impl WakeProfiles {
    fn base(&self, name: Option<&str>) -> Option<&Path> {
        match name {
            Some(name) => self.named.get(name).map(PathBuf::as_path),
            None => self.default.as_deref(),
        }
    }
}

pub(crate) fn serve(
    listen: SocketAddr,
    tightbeam_base: Option<&Path>,
    tightbeam_profiles: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let cwd = env::current_dir()?;
    let mut profiles = WakeProfiles {
        default: tightbeam_base.map(|base| cwd.join(base)),
        named: BTreeMap::new(),
    };
    for profile in tightbeam_profiles {
        let (name, base) = profile
            .split_once('=')
            .filter(|(name, base)| !name.is_empty() && !base.is_empty())
            .ok_or("Use --tightbeam-profile NAME=BASE_DIR")?;
        profiles.named.insert(name.into(), cwd.join(base));
    }
    let profiles = Arc::new(profiles);
    let executable = env::current_exe()?;
    let server = tiny_http::Server::http(listen).map_err(io::Error::other)?;
    eprintln!(
        "Shared Harklight Agent listening on {}",
        server.server_addr()
    );
    let executable = Arc::new(executable);
    for mut request in server.incoming_requests() {
        let executable = Arc::clone(&executable);
        let profiles = Arc::clone(&profiles);
        std::thread::spawn(move || {
            let output = if request.method() == &tiny_http::Method::Post && request.url() == PATH {
                match serde_json::from_reader(request.as_reader()) {
                    Ok(input) => run(&executable, &profiles, input),
                    Err(error) => refusal(format!("Invalid shared Agent request: {error}")),
                }
            } else {
                let _ = request.respond(tiny_http::Response::empty(404));
                return;
            };
            if let Ok(body) = serde_json::to_vec(&output) {
                let header = tiny_http::Header::from_bytes("Content-Type", "application/json")
                    .expect("static content type");
                let _ = request.respond(tiny_http::Response::from_data(body).with_header(header));
            }
        });
    }
    Ok(())
}

fn refusal(message: String) -> Output {
    Output {
        code: 2,
        stdout: String::new(),
        stderr: format!("{message}\n"),
        download: None,
    }
}

fn run(executable: &Path, profiles: &WakeProfiles, request: Request) -> Output {
    if !supported(&request.operation) {
        return refusal("This command is unavailable through a shared Agent".into());
    }
    let mut command = Command::new(executable);
    command
        .env_remove("HARKLIGHT_REMOTE")
        .env_remove("TIGHTBEAM_HARKLIGHT_SESSION")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("PI_SESSION_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("HARKLIGHT_REMOTE_WAKE_BASE")
        .env("HARKLIGHT_REMOTE_CALL", "1");
    if let Some(session) = request.session {
        command.env("TIGHTBEAM_HARKLIGHT_SESSION", session);
        if let Some(base) = profiles.base(request.wake_profile.as_deref()) {
            command.env("HARKLIGHT_REMOTE_WAKE_BASE", base);
        }
    }
    if let Some(intent) = request.intent {
        command.arg(format!("--intent={intent}"));
    }
    if let Some(account) = request.account {
        command.arg(format!("--account={account}"));
    }
    command.arg(&request.operation);
    // Payload files belong to the caller. Stage their transferred text for the
    // direct command, which retains its normal parsing and journaling.
    let mut options = request.options;
    let mut payloads = Vec::new();
    if mutate_html(&request.operation) {
        if let Some(values) = options.remove("html") {
            payloads.push(("html-file", "message.html", values.concat()));
        }
    }
    if request.operation == "answer" {
        for (name, flag, file) in [
            ("result", "result-json", "result.json"),
            ("selections", "selections-json", "selections.json"),
        ] {
            if let Some(values) = options.remove(name) {
                payloads.push((flag, file, values.concat()));
            }
        }
    }
    let payload_dir = if payloads.is_empty() {
        None
    } else {
        let dir = env::temp_dir().join(format!("harklight-remote-{}", Uuid::new_v4()));
        let staged = (|| -> io::Result<()> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
            }
            #[cfg(not(unix))]
            std::fs::create_dir(&dir)?;
            for (flag, file, text) in payloads {
                let path = dir.join(file);
                std::fs::write(&path, text)?;
                command.arg(format!("--{flag}={}", path.display()));
            }
            Ok(())
        })();
        if let Err(error) = staged {
            let _ = std::fs::remove_dir_all(&dir);
            return refusal(format!("Could not stage the payload: {error}"));
        }
        Some(dir)
    };
    for (name, values) in options {
        if request.operation == "team" && name == "name" {
            command.arg("--").args(values);
            continue;
        }
        if !allowed(&request.operation, &name) {
            return refusal(format!("--{name} is unavailable through a shared Agent"));
        }
        if values.is_empty() {
            command.arg(format!("--{name}"));
        } else {
            for value in values {
                command.arg(format!("--{name}={value}"));
            }
        }
    }
    // The caller's destination is never interpreted on the connection host.
    let download_path = (request.operation == "file-get").then(|| {
        let path = env::temp_dir().join(format!("harklight-remote-download-{}", Uuid::new_v4()));
        command.arg("--output").arg(&path);
        path
    });
    let command_result = command.stdin(Stdio::null()).output();
    if let Some(dir) = payload_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    let mut result = match command_result {
        Ok(output) => Output {
            code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            download: None,
        },
        Err(error) => refusal(format!(
            "Could not start the shared Agent operation: {error}"
        )),
    };
    if let Some(path) = download_path {
        if result.code == 0 {
            result = match std::fs::read(&path) {
                Ok(bytes) => {
                    result.download = Some(STANDARD.encode(bytes));
                    // Only the caller knows the final destination.
                    if let Ok(mut saved) = serde_json::from_str::<serde_json::Value>(&result.stdout)
                    {
                        saved.as_object_mut().map(|saved| saved.remove("path"));
                        result.stdout = format!("{saved}\n");
                    }
                    result
                }
                Err(error) => refusal(format!("Could not read shared Agent download: {error}")),
            };
        }
        let _ = std::fs::remove_file(path);
    }
    result
}
