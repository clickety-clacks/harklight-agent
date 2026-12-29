//! The MCP tools: Hosted's tool names, input schemas and result shapes, each
//! carried out by the matching `harklight-agent` command.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Run, Runner, Wait};

const MAX_WAIT_SECONDS: u64 = 3600;
const DEFAULT_WAIT_SECONDS: u64 = 60;

pub struct Context<'a> {
    pub runner: &'a dyn Runner,
    pub sender: &'a str,
    pub cancel: &'a AtomicBool,
    pub heartbeat: &'a (dyn Fn() + Sync),
}

/// A tool's structured result and any extra content items (a file's bytes).
pub struct Output {
    pub structured: Value,
    pub extra: Vec<Value>,
}

impl From<Value> for Output {
    fn from(structured: Value) -> Self {
        Self {
            structured,
            extra: Vec::new(),
        }
    }
}

/// A refusal, shown to the agent as a tool error with this body.
#[derive(Debug)]
pub struct ToolError(pub Value);

type Result<T> = std::result::Result<T, ToolError>;

fn refuse(message: impl Into<String>, field: &str) -> ToolError {
    ToolError(json!({
        "error":"invalid_field","retryable":false,"message":message.into(),"field":field,
    }))
}

// ---- tool definitions ----

/// The shared tool definitions (`harklight-mcp-tools/1`), vendored from the
/// Server's `docs/mcp-tools.json` at `vendor/harklight/server-ref`. Hosted's MCP
/// serves the same file, so names, descriptions and schemas can't drift.
const TOOL_DEFINITIONS: &str = include_str!("../../vendor/harklight/mcp-tools.json");

/// The shared definitions' tools, in their order.
pub fn tool_list() -> &'static [Value] {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let definitions: Value =
            serde_json::from_str(TOOL_DEFINITIONS).expect("vendored MCP tool definitions are JSON");
        definitions["tools"]
            .as_array()
            .expect("vendored MCP tool definitions list tools")
            .clone()
    })
}

/// The tools as served here: the shared definitions, each with an optional
/// `account` argument naming one of this computer's Harklight accounts.
pub fn with_account_argument(accounts: Option<&str>, tasks: bool) -> Vec<Value> {
    let mut description = "The Harklight account to use, by name. Without it, the account marked \"used when account is omitted\" is used. Pass the same account to every call about a message or session.".to_owned();
    if let Some(accounts) = accounts.filter(|text| !text.is_empty()) {
        description.push_str(" Accounts on this computer: ");
        description.push_str(accounts);
    }
    tool_list()
        .iter()
        .cloned()
        .map(|mut tool| {
            let feed = matches!(tool["name"].as_str(), Some("read" | "listen"));
            if tasks && tool["name"] == "listen" {
                let note = " A client that supports MCP tasks (protocol 2026-07-28) gets a task at once: its status stays working until the person's answer or Chat arrives, then completes with what this call would have returned. You needn't hold the call open, but call listen again after each task completes.";
                if let Some(text) = tool["description"].as_str() {
                    tool["description"] = format!("{text}{note}").into();
                }
            }
            if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
                properties.insert(
                    "account".into(),
                    json!({"type": "string", "description": description}),
                );
                if feed {
                    properties.extend(owner_arguments());
                }
            }
            tool
        })
        .collect()
}

/// The Agent's owner declaration on `read` and `listen`.
fn owner_arguments() -> [(String, Value); 2] {
    let list = |description: &str| json!({"type": "array", "items": {"type": "string"}, "description": description});
    [
        (
            "owner".into(),
            list(
                "Sender IDs whose conversations this reader owns and acknowledges; an ID ending in * is a prefix. Either owner argument reads every connection of the account; rows carry owner and owned.",
            ),
        ),
        (
            "filter_owner".into(),
            list(
                "Hear only conversations started by these sender IDs; an ID ending in * is a prefix.",
            ),
        ),
    ]
}

fn tool(name: &str) -> Option<&'static Value> {
    tool_list().iter().find(|tool| tool["name"] == name)
}

pub fn is_tool(name: &str) -> bool {
    tool(name).is_some()
}

// ---- arguments ----

struct Args<'a>(&'a Map<String, Value>);

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        other => Some(other.to_string()),
    }
}

fn blocked_reason(value: Option<&Value>, field: &str) -> Result<Option<String>> {
    value
        .map(|reason| {
            reason
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| refuse("blocked reason must be a string", field))
        })
        .transpose()
}

fn progress_plan_argument(value: Option<&Value>) -> Result<Option<String>> {
    value
        .map(|plan| {
            if plan.is_object() {
                Ok(plan.to_string())
            } else {
                Err(refuse("progress_plan must be an object", "progress_plan"))
            }
        })
        .transpose()
}

impl Args<'_> {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|value| !value.is_null())
    }

    fn str(&self, key: &str) -> Option<String> {
        self.get(key).and_then(scalar)
    }

    fn flag(&self, key: &str) -> bool {
        self.get(key) == Some(&Value::Bool(true))
    }

    fn present(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// A non-empty value (not absent, null, "" or []), as Hosted reads presence.
    fn given(&self, key: &str) -> bool {
        match self.get(key) {
            None => false,
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(items)) => !items.is_empty(),
            Some(_) => true,
        }
    }

    fn strings(&self, key: &str) -> Result<Vec<String>> {
        match self.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    item.as_str().map(str::to_owned).ok_or_else(|| {
                        refuse(format!("{key} are strings"), &format!("{key}[{index}]"))
                    })
                })
                .collect(),
            Some(_) => Err(refuse(format!("{key} must be an array"), key)),
        }
    }
}

/// A command line for one CLI run.
struct Argv(Vec<OsString>);

impl Argv {
    fn new(command: &[&str]) -> Self {
        Self(command.iter().map(OsString::from).collect())
    }

    fn arg(&mut self, value: impl Into<OsString>) -> &mut Self {
        self.0.push(value.into());
        self
    }

    /// `--flag=value`, so a value that starts with "-" stays a value.
    fn opt(&mut self, flag: &str, value: Option<String>) -> &mut Self {
        if let Some(value) = value {
            self.arg(format!("{flag}={value}"));
        }
        self
    }

    fn path(&mut self, flag: &str, path: &Path) -> &mut Self {
        let mut arg = OsString::from(format!("{flag}="));
        arg.push(path.as_os_str());
        self.arg(arg)
    }

    fn flag(&mut self, flag: &str, on: bool) -> &mut Self {
        if on {
            self.arg(flag);
        }
        self
    }

    fn each(&mut self, flag: &str, values: Vec<String>) -> &mut Self {
        for value in values {
            self.opt(flag, Some(value));
        }
        self
    }

    /// `--opt` from the argument named `key`.
    fn field(&mut self, args: &Args<'_>, key: &str, flag: &str) -> &mut Self {
        self.opt(flag, args.str(key))
    }

    fn scope(&mut self, args: &Args<'_>) -> &mut Self {
        self.flag("--shared", args.flag("shared"))
            .flag("--groups", args.flag("groups"))
    }

    fn op_id(&mut self, args: &Args<'_>) -> &mut Self {
        self.field(args, "op_id", "--op-id")
    }
}

/// A private directory for files handed to the CLI, removed after the call.
struct Scratch(Option<PathBuf>);

impl Scratch {
    fn dir(&mut self) -> Result<&Path> {
        if self.0.is_none() {
            let dir = std::env::temp_dir().join(format!("harklight-mcp-{}", Uuid::new_v4()));
            create_private_dir(&dir).map_err(|error| {
                local_error(format!("could not create a scratch directory: {error}"))
            })?;
            self.0 = Some(dir);
        }
        Ok(self.0.as_deref().expect("scratch directory exists"))
    }

    /// Write bytes under `name` in a fresh subdirectory, keeping the file name the CLI reports.
    fn file(&mut self, name: &str, bytes: &[u8]) -> Result<PathBuf> {
        let dir = self.dir()?.join(Uuid::new_v4().to_string());
        create_private_dir(&dir)
            .and_then(|()| fs::write(dir.join(name), bytes))
            .map_err(|error| local_error(format!("could not stage {name}: {error}")))?;
        Ok(dir.join(name))
    }

    fn json(&mut self, name: &str, value: &Value) -> Result<PathBuf> {
        self.file(name, value.to_string().as_bytes())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn local_error(message: String) -> ToolError {
    ToolError(json!({"error":"agent_error","retryable":false,"message":message}))
}

/// The call's operation ID: the caller's, or a new one, so the uploads a write
/// makes can be derived from it and returned with it.
fn call_op_id(args: &Args<'_>) -> Result<Uuid> {
    match args.str("op_id") {
        None => Ok(Uuid::new_v4()),
        Some(text) => Uuid::parse_str(&text)
            .ok()
            .filter(|id| id.get_version_num() == 4)
            .ok_or_else(|| refuse("op_id must be a UUIDv4", "op_id")),
    }
}

/// A UUIDv4-shaped key derived from an operation ID and a label, so repeating
/// a call with the same op_id repeats its uploads and discards exactly.
fn derived_key(op_id: Uuid, label: &str) -> Uuid {
    let digest = Sha256::new()
        .chain_update(op_id.as_bytes())
        .chain_update(label.as_bytes())
        .finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

/// Upload inline files (`{name, content_type?, content_base64}`) with
/// `file-upload`, each keyed from the write's op_id; return their file IDs.
fn upload_inline(call: &mut Call<'_, '_>, key: &str, op_id: Uuid) -> Result<Vec<String>> {
    let Some(value) = call.args.get(key).cloned() else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(refuse(format!("{key} must be an array"), key));
    };
    let mut file_ids = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let path = stage_file(&mut call.scratch, item, &format!("{key}[{index}]."))?;
        let mut argv = Argv::new(&["file-upload"]);
        argv.path("--file", &path)
            .opt("--content-type", item.get("content_type").and_then(scalar))
            .opt(
                "--op-id",
                Some(derived_key(op_id, &format!("file-{index}")).to_string()),
            );
        let uploaded = call.write(&argv).map_err(|ToolError(mut body)| {
            body["op_id"] = op_id.to_string().into();
            ToolError(body)
        })?;
        file_ids.push(scalar(&uploaded["file_id"]).unwrap_or_default());
    }
    Ok(file_ids)
}

fn stage_file(scratch: &mut Scratch, item: &Value, prefix: &str) -> Result<PathBuf> {
    let name = item["name"].as_str().unwrap_or_default();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(refuse(
            "each file needs a name (a file name, not a path)",
            &format!("{prefix}name"),
        ));
    }
    let content = item["content_base64"]
        .as_str()
        .and_then(|text| STANDARD.decode(text).ok())
        .ok_or_else(|| {
            refuse(
                "content_base64 must be base64",
                &format!("{prefix}content_base64"),
            )
        })?;
    scratch.file(name, &content)
}

// ---- results ----

const FAILURE_KINDS: &[&str] = &[
    "refused",
    "outcome_unknown",
    "operation_unresolved",
    "operation_absent",
    "unsupported",
    "read_failed",
    "token_invalid",
    "cursor_expired",
];

/// The CLI's refusal or failure as a tool error body.
fn failure(run: &Run) -> ToolError {
    let stderr = run.stderr.trim();
    let line = run.stdout.iter().rev().find(|line| {
        line["kind"]
            .as_str()
            .is_some_and(|kind| FAILURE_KINDS.contains(&kind))
    });
    if let Some(Value::Object(line)) = line {
        let mut body = line.clone();
        let kind = body.remove("kind").unwrap_or_default();
        body.remove("operation");
        if !body.contains_key("error") || body["error"].is_null() {
            body.insert("error".into(), kind.clone());
        }
        match kind.as_str() {
            Some("outcome_unknown" | "operation_unresolved") => {
                body.insert("retryable".into(), true.into());
            }
            Some("cursor_expired") => {
                body.entry("status").or_insert(410.into());
            }
            _ => {}
        }
        body.entry("retryable").or_insert(false.into());
        if !body.contains_key("message") && !stderr.is_empty() {
            body.insert("message".into(), stderr.into());
        }
        return ToolError(Value::Object(body));
    }
    // The journal's refusal of a used op_id with different arguments.
    if stderr.contains("was already used with different content") {
        let op_id = stderr
            .split_whitespace()
            .find(|word| Uuid::parse_str(word).is_ok());
        return ToolError(json!({
            "error":"operation_conflict","retryable":false,"op_id":op_id,"message":stderr,
        }));
    }
    let error = match run.code {
        Some(2) => "invalid_field",
        Some(5) => "unsupported",
        Some(7) => "outcome_unknown",
        _ => "agent_error",
    };
    let message = if stderr.is_empty() {
        "harklight-agent ended without a result"
    } else {
        stderr
    };
    ToolError(json!({"error":error,"retryable":run.code == Some(7),"message":message}))
}

fn warnings(run: &Run) -> Vec<Value> {
    run.stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(Value::from)
        .collect()
}

/// A committed write: the Server's response with the operation ID, as Hosted returns it.
fn committed(run: &Run) -> Result<Value> {
    if run.code == Some(0)
        && let Some(line) = run
            .stdout
            .iter()
            .rev()
            .find(|line| line["kind"] == "committed")
    {
        let mut output = line["response"].as_object().cloned().unwrap_or_default();
        output.insert("op_id".into(), line["op_id"].clone());
        let notes = warnings(run);
        if !notes.is_empty() {
            output.insert("warnings".into(), notes.into());
        }
        return Ok(Value::Object(output));
    }
    Err(failure(run))
}

/// A read's single JSON result.
fn read_result(run: &Run) -> Result<Value> {
    match run.stdout.last() {
        Some(value) if run.code == Some(0) => Ok(value.clone()),
        _ => Err(failure(run)),
    }
}

#[derive(Default)]
struct Feed {
    baseline: Vec<Value>,
    changes: Vec<Value>,
    rev: Option<Value>,
}

/// Feed lines (`baseline`, rows, `baseline_complete`, rows, `caught_up`).
fn feed(run: &Run) -> Feed {
    let mut feed = Feed::default();
    let mut in_baseline = false;
    for line in &run.stdout {
        match line["kind"].as_str() {
            Some("baseline") => in_baseline = true,
            Some("baseline_complete") => {
                in_baseline = false;
                feed.rev = Some(line["rev"].clone());
            }
            Some("caught_up") => feed.rev = Some(line["rev"].clone()),
            _ if super::is_change(line) => {
                if in_baseline {
                    feed.baseline.push(line.clone());
                } else {
                    feed.changes.push(line.clone());
                }
            }
            _ => {}
        }
    }
    feed
}

// ---- tools ----

struct Call<'a, 'c> {
    context: &'a Context<'c>,
    name: &'a str,
    args: Args<'a>,
    scratch: Scratch,
}

impl Call<'_, '_> {
    fn run(&self, argv: &Argv) -> Run {
        self.run_waiting(argv, None)
    }

    fn run_waiting(&self, argv: &Argv, timeout: Option<Duration>) -> Run {
        let mut args: Vec<OsString> = Vec::new();
        if let Some(account) = self
            .args
            .str("account")
            .filter(|_| self.args.given("account"))
        {
            args.extend(["--account".into(), account.into()]);
        }
        args.extend(["--tool".into(), self.name.into()]);
        if let Some(intent) = self.args.str("intent") {
            args.extend(["--intent".into(), intent.into()]);
        }
        args.extend(argv.0.iter().cloned());
        self.context.runner.run(
            &args,
            &Wait {
                timeout,
                cancel: self.context.cancel,
                heartbeat: self.context.heartbeat,
            },
        )
    }

    fn write(&self, argv: &Argv) -> Result<Value> {
        committed(&self.run(argv))
    }

    fn read(&self, argv: &Argv) -> Result<Value> {
        read_result(&self.run(argv))
    }
}

pub fn call(context: &Context<'_>, name: &str, arguments: &Map<String, Value>) -> Result<Output> {
    let tool = tool(name).expect("the dispatcher checks tool names");
    let args = Args(arguments);
    let required = tool["inputSchema"]["required"].as_array();
    if let Some(missing) = required
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|field| {
            if name == "send_feedback" && *field == "feedback" {
                !args.present(field)
            } else {
                !args.given(field)
            }
        })
    {
        return Err(refuse(format!("{missing} is required"), missing));
    }
    let mut call = Call {
        context,
        name,
        args,
        scratch: Scratch(None),
    };
    let call = &mut call;
    Ok(match name {
        "send_feedback" => {
            let mut argv = Argv::new(&["send-feedback"]);
            argv.field(&call.args, "feedback", "--feedback");
            call.read(&argv)?.into()
        }
        "send" => send(call)?.into(),
        "progress" => {
            let a = &call.args;
            let mut argv = Argv::new(&["progress"]);
            argv.each("--memento", a.strings("mementos")?).flag(
                "--clear-mementos",
                a.present("mementos") && a.strings("mementos")?.is_empty(),
            );
            argv.field(a, "session", "--session")
                .field(a, "request", "--request")
                .field(a, "percent", "--percent")
                .field(a, "stage", "--stage")
                .field(a, "note", "--note")
                .opt(
                    "--progress-plan-json",
                    progress_plan_argument(a.0.get("progress_plan"))?,
                )
                .opt("--blocked", blocked_reason(a.0.get("blocked"), "blocked")?)
                .field(a, "next_update_due", "--next-update-due")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "listen" => listen(call)?.into(),
        "read" => read(call)?.into(),
        "reply" => {
            let op_id = call_op_id(&call.args)?;
            let uploaded = upload_inline(call, "files", op_id)?;
            let a = &call.args;
            let mut argv = Argv::new(&["reply"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "body", "--body")
                .field(a, "in_reply_to", "--in-reply-to")
                .field(a, "notify_person_id", "--notify-person-id")
                .each("--file-id", a.strings("file_ids")?)
                .each("--file-id", uploaded)
                .scope(a)
                .opt("--op-id", Some(op_id.to_string()));
            call.write(&argv)?.into()
        }
        "revise" => revise(call)?.into(),
        "retract" => {
            let a = &call.args;
            let mut argv = Argv::new(&["retract"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "message_id", "--message-id")
                .field(a, "in_reply_to", "--in-reply-to")
                .scope(a)
                .op_id(a);
            call.write(&argv)?.into()
        }
        "chat_close" => {
            let a = &call.args;
            let mut argv = Argv::new(&["chat-close"]);
            argv.field(a, "item_id", "--item-id")
                .flag("--groups", a.flag("groups"))
                .op_id(a);
            call.write(&argv)?.into()
        }
        "lifecycle" => {
            let a = &call.args;
            let mut argv = Argv::new(&["lifecycle"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "action", "--action")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "result" => {
            let a = &call.args;
            let mut argv = Argv::new(&["result"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "status", "--status")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "receipt" => {
            let a = &call.args;
            let mut argv = Argv::new(&["receipt"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "entry_id", "--entry-id")
                .field(a, "answer_id", "--answer-id")
                .field(a, "not_handed", "--not-handed")
                .field(a, "agent", "--agent")
                .flag("--rerouted", a.flag("rerouted"))
                .scope(a)
                .op_id(a);
            call.write(&argv)?.into()
        }
        "file_upload" => {
            let path = stage_file(&mut call.scratch, &Value::Object(arguments.clone()), "")?;
            let mut argv = Argv::new(&["file-upload"]);
            argv.path("--file", &path)
                .field(&call.args, "content_type", "--content-type")
                .op_id(&call.args);
            let mut output = call.write(&argv)?;
            let file_id = output
                .as_object_mut()
                .and_then(|output| output.remove("file_id"))
                .unwrap_or_default();
            json!({"file_ids":[file_id],"op_id":output["op_id"]}).into()
        }
        "file_get" => file_get(call)?,
        "discard_uploads" => {
            // One operation: each discard is keyed from the call's op_id, so
            // repeating the call with that op_id retries only what didn't finish.
            let op_id = call_op_id(&call.args)?;
            let ids = call.args.strings("file_ids")?;
            for (index, id) in ids.iter().enumerate() {
                let mut argv = Argv::new(&["discard-uploads"]);
                argv.opt("--file-id", Some(id.clone())).opt(
                    "--op-id",
                    Some(derived_key(op_id, &format!("discard-{index}")).to_string()),
                );
                call.write(&argv).map_err(|ToolError(mut body)| {
                    body["op_id"] = op_id.to_string().into();
                    body["discarded"] = json!(ids[..index]);
                    ToolError(body)
                })?;
            }
            json!({"discarded":ids,"op_id":op_id.to_string()}).into()
        }
        "file_use" => {
            let a = &call.args;
            let mut argv = Argv::new(&["file-use"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "entry_id", "--entry-id")
                .field(a, "file_id", "--file-id");
            for key in ["transfer", "use"] {
                match a.str(key).as_deref() {
                    None => {}
                    Some(value @ ("transferred" | "not_transferred" | "used" | "unusable"))
                        if (key == "transfer") == value.ends_with("transferred") =>
                    {
                        argv.arg(format!("--{}", value.replace('_', "-")));
                    }
                    Some(value) => {
                        return Err(refuse(format!("{key} has an unknown value {value:?}"), key));
                    }
                }
            }
            argv.field(a, "reason", "--reason").op_id(a);
            call.write(&argv)?.into()
        }
        "message_get" => {
            let a = &call.args;
            let mut argv = Argv::new(&["message-get"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "message_id", "--message-id");
            if !a.given("item_id") {
                argv.field(a, "sender", "--sender-id");
            }
            argv.field(a, "revision", "--revision").scope(a);
            call.read(&argv)?.into()
        }
        "messages" => {
            let a = &call.args;
            let mut argv = Argv::new(&["messages"]);
            argv.field(a, "session", "--session")
                .field(a, "sender", "--sender")
                .field(a, "message_id", "--message-id")
                .field(a, "page", "--page")
                .scope(a);
            call.read(&argv)?.into()
        }
        "message_entries" => {
            let a = &call.args;
            let mut argv = Argv::new(&["message-entries"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "message_id", "--message-id")
                .field(a, "before", "--before")
                .field(a, "limit", "--limit")
                .scope(a);
            call.read(&argv)?.into()
        }
        "search" => {
            let a = &call.args;
            let mut argv = Argv::new(&["search"]);
            argv.field(a, "session", "--session")
                .field(a, "sender", "--sender")
                .field(a, "message_id", "--message-id")
                .field(a, "state", "--state")
                .field(a, "page", "--page")
                .field(a, "q", "--q")
                .field(a, "memento", "--memento")
                .field(a, "limit", "--limit");
            call.read(&argv)?.into()
        }
        "capabilities" => call.read(&Argv::new(&["capabilities"]))?.into(),
        "groups" => call.read(&Argv::new(&["groups"]))?.into(),
        "focus" => call.read(&Argv::new(&["focus"]))?.into(),
        "show" => {
            let a = &call.args;
            let mut argv = Argv::new(&["show"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "url", "--url")
                .flag("--chat", a.flag("chat"))
                .flag("--thread", a.flag("thread"))
                .field(a, "device_id", "--device-id")
                .field(a, "device_name", "--device")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "advisory_ack" => {
            let a = &call.args;
            let mut argv = Argv::new(&["advisory-ack"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "advisory_id", "--advisory-id")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "inbox" => {
            let a = &call.args;
            let mut argv = Argv::new(&["inbox"]);
            argv.field(a, "limit", "--limit")
                .field(a, "page", "--page")
                .scope(a);
            call.read(&argv)?.into()
        }
        "answer" => {
            let mut argv = Argv::new(&["answer"]);
            {
                let a = &call.args;
                argv.field(a, "item_id", "--item-id")
                    .field(a, "request_revision", "--request-revision")
                    .field(a, "choice", "--choice")
                    .field(a, "comment", "--comment");
            }
            // Presence selects a structured answer, so a null result is still sent.
            if let Some(result) = call.args.0.get("result").cloned() {
                let path = call.scratch.json("result.json", &result)?;
                argv.path("--result-json", &path);
            }
            if let Some(selections) = call.args.get("selections").cloned() {
                let path = call.scratch.json("selections.json", &selections)?;
                argv.path("--selections-json", &path);
            }
            argv.scope(&call.args).op_id(&call.args);
            call.write(&argv)?.into()
        }
        "seen" => {
            let a = &call.args;
            let mut argv = Argv::new(&["acknowledge"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "request_revision", "--request-revision")
                .scope(a)
                .op_id(a);
            call.write(&argv)?.into()
        }
        "bulk_seen" => {
            let a = &call.args;
            let Some(items) = a.get("items").and_then(Value::as_array) else {
                return Err(refuse("items must be an array", "items"));
            };
            let mut argv = Argv::new(&["bulk-acknowledge"]);
            for (index, item) in items.iter().enumerate() {
                let (Some(item_id), Some(revision)) =
                    (item["item_id"].as_str(), item["request_revision"].as_u64())
                else {
                    return Err(refuse(
                        "each item needs item_id and request_revision",
                        &format!("items[{index}]"),
                    ));
                };
                argv.opt("--item", Some(format!("{item_id}:{revision}")));
            }
            argv.scope(a).op_id(a);
            call.write(&argv)?.into()
        }
        "dismiss" => {
            let a = &call.args;
            let mut argv = Argv::new(&["dismiss"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "request_revision", "--request-revision")
                .scope(a)
                .op_id(a);
            call.write(&argv)?.into()
        }
        "person_reply" => {
            let a = &call.args;
            let mut argv = Argv::new(&["person-reply"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "text", "--text")
                .each("--file-id", a.strings("file_ids")?)
                .scope(a)
                .op_id(a);
            call.write(&argv)?.into()
        }
        "item_get" => {
            let a = &call.args;
            let mut argv = Argv::new(&["item-get"]);
            argv.field(a, "item_id", "--item-id");
            if !a.given("item_id") {
                argv.field(a, "message_id", "--message-id")
                    .field(a, "sender", "--sender-id");
            }
            argv.flag("--entries", a.flag("entries"))
                .field(a, "before", "--before")
                .field(a, "limit", "--limit")
                .scope(a);
            call.read(&argv)?.into()
        }
        _ => unreachable!("every listed tool has a handler"),
    })
}

/// `choices`: labels as `--choice`, or named `{id, label}` objects as a `--choices-json` file.
fn choice_options(call: &mut Call<'_, '_>, argv: &mut Argv) -> Result<()> {
    let Some(value) = call.args.get("choices") else {
        return Ok(());
    };
    let Some(choices) = value.as_array() else {
        return Err(refuse("choices must be an array", "choices"));
    };
    if !choices.is_empty() && choices.iter().all(Value::is_object) {
        let path = call.scratch.json("choices.json", value)?;
        argv.path("--choices-json", &path);
        return Ok(());
    }
    if !choices.iter().all(Value::is_string) {
        return Err(refuse(
            "choices are all labels or all {id, label} objects",
            "choices",
        ));
    }
    let labels = choices
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    argv.each("--choice", labels);
    Ok(())
}

/// The fields `send` and `revise` share.
fn field_options(call: &mut Call<'_, '_>, argv: &mut Argv) -> Result<()> {
    choice_options(call, argv)?;
    if let Some(groups) = call.args.get("choice_groups") {
        let path = call.scratch.json("choice-groups.json", groups)?;
        argv.path("--choice-groups-json", &path);
    }
    let a = &call.args;
    argv.field(a, "body", "--body")
        .field(a, "kind", "--kind")
        .flag("--reply", a.flag("reply"))
        .field(a, "importance", "--importance")
        .flag("--clear-alarm", a.flag("clear_alarm"))
        .field(a, "by_when", "--by-when")
        .field(a, "stake", "--stake")
        .field(a, "ask", "--ask");
    match a.0.get("html") {
        None => {}
        Some(Value::Null) => {
            argv.flag("--clear-html", true);
        }
        Some(Value::String(html)) => {
            let path = call.scratch.file("message.html", html.as_bytes())?;
            argv.path("--html-file", &path);
        }
        Some(_) => {
            return Err(refuse(
                "message.html must be a string or null",
                "message.html",
            ));
        }
    }
    let a = &call.args;
    if let Some(default) = a.get("default") {
        argv.opt("--default", default.get("choice").and_then(scalar))
            .opt("--default-at", default.get("at").and_then(scalar));
    }
    if let Some(styles) = a.get("choice_styles") {
        let Some(styles) = styles.as_object() else {
            return Err(refuse("choice_styles must be an object", "choice_styles"));
        };
        for (choice, style) in styles {
            let style = scalar(style).unwrap_or_default();
            argv.opt("--choice-style", Some(format!("{choice}={style}")));
        }
    }
    Ok(())
}

fn send(call: &mut Call<'_, '_>) -> Result<Value> {
    if call.args.0.get("html").is_some_and(Value::is_null) {
        return Err(refuse(
            "message.html must be a string on send",
            "message.html",
        ));
    }
    let progress_plan = progress_plan_argument(call.args.0.get("progress_plan"))?;
    let blocked = blocked_reason(
        call.args
            .get("progress")
            .and_then(|progress| progress.get("blocked")),
        "progress.blocked",
    )?;
    let op_id = call_op_id(&call.args)?;
    let mut argv = Argv::new(&["send"]);
    field_options(call, &mut argv)?;
    let uploaded = upload_inline(call, "files", op_id)?;
    if let Some(ui) = call.args.get("answer_ui") {
        let path = call.scratch.json("answer-ui.json", ui)?;
        argv.path("--answer-ui", &path);
    }
    let a = &call.args;
    let sender = a
        .str("sender")
        .filter(|sender| !sender.is_empty())
        .unwrap_or_else(|| call.context.sender.to_owned());
    argv.each("--memento", a.strings("mementos")?);
    argv.field(a, "title", "--title")
        .field(a, "type", "--type")
        .opt("--sender-id", Some(sender))
        .field(a, "display_name", "--display-name")
        .field(a, "thread", "--thread")
        .field(a, "session", "--session")
        .each("--supersedes", a.strings("supersedes")?)
        .each("--person-id", a.strings("person_ids")?)
        .each("--file-id", a.strings("file_ids")?)
        .each("--file-id", uploaded)
        .field(a, "organization_id", "--organization")
        .field(a, "group_id", "--group-id")
        .field(a, "group_name", "--group-name")
        .field(a, "decider_id", "--decider-id")
        .opt("--op-id", Some(op_id.to_string()));
    if let Some(progress) = a.get("progress") {
        argv.opt("--progress", progress.get("percent").and_then(scalar))
            .opt("--progress-stage", progress.get("stage").and_then(scalar))
            .opt("--progress-note", progress.get("note").and_then(scalar));
    }
    argv.opt("--blocked", blocked)
        .opt("--progress-plan-json", progress_plan)
        .field(a, "next_update_due", "--next-update-due");
    let requested = json!({"thread": a.str("thread")});
    let mut result = call.write(&argv)?;
    if let Some(thread) = crate::v2::writes::assigned_thread(&requested, &result).map(str::to_owned)
    {
        result["thread"] = thread.clone().into();
        result["thread_reminder"] =
            format!("auto-assigned; pass thread {thread} on follow-ups about this topic").into();
    }
    Ok(result)
}

fn revise(call: &mut Call<'_, '_>) -> Result<Value> {
    let mut argv = Argv::new(&["revise"]);
    if let Some(message) = call.args.get("message") {
        let path = call.scratch.json("message.json", message)?;
        argv.path("--message-json", &path);
    } else {
        field_options(call, &mut argv)?;
        let title = match call.args.str("title") {
            Some(title) => title,
            None => current_title(call)?,
        };
        let a = &call.args;
        argv.opt("--title", Some(title))
            .field(a, "type", "--type")
            .flag("--clear-choices", a.flag("clear_choices"))
            .flag("--clear-default", a.flag("clear_default"));
    }
    let op_id = call_op_id(&call.args)?;
    let uploaded = upload_inline(call, "files", op_id)?;
    let a = &call.args;
    argv.each("--memento", a.strings("mementos")?).flag(
        "--clear-mementos",
        a.present("mementos") && a.strings("mementos")?.is_empty(),
    );
    argv.field(a, "item_id", "--item-id")
        .field(a, "base_revision", "--base-revision")
        .field(a, "in_reply_to", "--in-reply-to")
        .each("--file-id", a.strings("file_ids")?)
        .each("--file-id", uploaded)
        .flag("--clear-files", a.flag("clear_files"))
        .scope(a)
        .opt("--op-id", Some(op_id.to_string()));
    call.write(&argv)
}

/// The CLI's revise needs a title; Hosted keeps the current one when it's left out.
fn current_title(call: &Call<'_, '_>) -> Result<String> {
    let a = &call.args;
    let mut argv = Argv::new(&["message-get"]);
    argv.field(a, "item_id", "--item-id").scope(a);
    let current = call.read(&argv)?;
    [
        &current["message"]["message"]["title"],
        &current["item"]["message"]["title"],
        &current["message"]["title"],
    ]
    .into_iter()
    .find_map(Value::as_str)
    .map(str::to_owned)
    .ok_or_else(|| {
        refuse(
            "title is required: the current title could not be read",
            "title",
        )
    })
}

fn feed_scope(argv: &mut Argv, args: &Args<'_>) -> Result<()> {
    argv.field(args, "session", "--session")
        .flag("--all-sessions", args.flag("all_sessions"))
        .flag("--ack2", args.flag("ack2"))
        .scope(args)
        .each("--owner", args.strings("owner")?)
        .each("--filter-owner", args.strings("filter_owner")?);
    Ok(())
}

fn shared(args: &Args<'_>) -> bool {
    args.flag("shared") || args.flag("groups")
}

/// A caller-owned pending baseline (`read --pending --prepare`, then `--resume`):
/// the CLI's way to start shared activity. Returns the rows, position and continuation.
fn pending_baseline(call: &Call<'_, '_>) -> Result<(Vec<Value>, Value, Option<String>)> {
    let mut argv = Argv::new(&["read", "--pending", "--prepare"]);
    feed_scope(&mut argv, &call.args)?;
    let run = call.run(&argv);
    let prepared = run
        .stdout
        .iter()
        .find(|line| line["kind"] == "baseline_prepared")
        .filter(|_| run.code == Some(0))
        .ok_or_else(|| failure(&run))?;
    let token = prepared["token"].as_str().unwrap_or_default().to_owned();
    let continuation = prepared["continuation"].as_str().map(str::to_owned);
    let mut argv = Argv::new(&["read", "--pending"]);
    argv.opt("--resume", Some(token));
    feed_scope(&mut argv, &call.args)?;
    let run = call.run(&argv);
    if run.code != Some(0) {
        return Err(failure(&run));
    }
    let served = feed(&run);
    let rev = served.rev.unwrap_or_else(|| prepared["rev"].clone());
    Ok((served.baseline, rev, continuation))
}

fn read(call: &mut Call<'_, '_>) -> Result<Value> {
    let a = &call.args;
    if a.present("after") {
        let mut argv = Argv::new(&["read"]);
        feed_scope(&mut argv, a)?;
        argv.field(a, "after", "--after")
            .field(a, "continuation", "--continuation");
        let run = call.run(&argv);
        if run.code != Some(0) {
            return Err(failure(&run));
        }
        let served = feed(&run);
        return Ok(json!({"changes":served.changes,"rev":served.rev}));
    }
    if shared(a) {
        let (baseline, rev, continuation) = pending_baseline(call)?;
        let mut result = json!({"baseline":baseline,"changes":[],"rev":rev});
        if let Some(continuation) = continuation {
            let mut argv = Argv::new(&["read"]);
            feed_scope(&mut argv, a)?;
            argv.opt("--after", scalar(&rev))
                .opt("--continuation", Some(continuation.clone()));
            let run = call.run(&argv);
            if run.code != Some(0) {
                return Err(failure(&run));
            }
            let served = feed(&run);
            result["changes"] = served.changes.into();
            if let Some(rev) = served.rev {
                result["rev"] = rev;
            }
            result["continuation"] = continuation.into();
        }
        return Ok(result);
    }
    let mut argv = Argv::new(&["read"]);
    feed_scope(&mut argv, a)?;
    let run = call.run(&argv);
    if run.code != Some(0) {
        return Err(failure(&run));
    }
    let served = feed(&run);
    Ok(json!({"baseline":served.baseline,"changes":served.changes,"rev":served.rev}))
}

fn listen(call: &mut Call<'_, '_>) -> Result<Value> {
    let a = &call.args;
    let timeout = match a.get("timeout_seconds") {
        None => DEFAULT_WAIT_SECONDS,
        Some(value) => value
            .as_u64()
            .filter(|seconds| *seconds <= MAX_WAIT_SECONDS)
            .ok_or_else(|| {
                refuse(
                    "timeout_seconds must be a whole number from 0 to 3600",
                    "timeout_seconds",
                )
            })?,
    };
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut argv = Argv::new(&["listen", "--next"]);
    feed_scope(&mut argv, a)?;
    let mut result = json!({"baseline":[],"changes":[]});
    if shared(a) {
        let (baseline, rev, continuation) = pending_baseline(call)?;
        let waiting = !baseline.is_empty();
        result["baseline"] = baseline.into();
        result["rev"] = rev.clone();
        if let Some(continuation) = &continuation {
            result["continuation"] = continuation.clone().into();
        }
        if waiting {
            result["timed_out"] = false.into();
            return Ok(result);
        }
        argv.opt("--after", scalar(&rev))
            .opt("--continuation", continuation);
    }
    let run = call.run_waiting(
        &argv,
        Some(deadline.saturating_duration_since(Instant::now())),
    );
    if run.cancelled {
        return Err(local_error("cancelled".into()));
    }
    if run.code != Some(0) && !run.timed_out {
        return Err(failure(&run));
    }
    let served = feed(&run);
    let arrived = !served.baseline.is_empty() || !served.changes.is_empty();
    if !served.baseline.is_empty() {
        result["baseline"] = served.baseline.into();
    }
    result["changes"] = served.changes.into();
    if let Some(rev) = served.rev {
        result["rev"] = rev;
    }
    result["timed_out"] = (!arrived).into();
    Ok(result)
}

fn file_get(call: &mut Call<'_, '_>) -> Result<Output> {
    let output = call.scratch.dir()?.join("download");
    let mut argv = Argv::new(&["file-get"]);
    argv.field(&call.args, "file_id", "--file-id")
        .path("--output", &output)
        .scope(&call.args);
    let saved = call.read(&argv)?;
    let bytes = fs::read(&output)
        .map_err(|error| local_error(format!("could not read the saved file: {error}")))?;
    let content_type = sniff(&bytes);
    let data = STANDARD.encode(&bytes);
    let file_id = call.args.str("file_id").unwrap_or_default();
    let item = if content_type.starts_with("image/") {
        json!({"type":"image","data":data,"mimeType":content_type})
    } else {
        json!({"type":"resource","resource":{
            "uri":format!("harklight-file:{file_id}"),"mimeType":content_type,"blob":data}})
    };
    Ok(Output {
        structured: json!({
            "kind":"file","file_id":file_id,"content_type":content_type,
            "size":saved["size"],"sha256":saved["sha256"],
        }),
        extra: vec![item],
    })
}

/// The CLI saves bytes without a media type; name the common ones from their content.
fn sniff(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        _ => "application/octet-stream",
    }
}
