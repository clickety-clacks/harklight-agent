//! The MCP tools: Hosted's tool names, input schemas and result shapes, each
//! carried out by the matching `harklight-agent` command.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Run, Runner, Wait};

pub const MAX_WAIT_SECONDS: u64 = 3600;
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

/// An argument this CLI has no option for.
fn unsupported(field: &str, message: &str) -> ToolError {
    ToolError(json!({
        "error":"unsupported","retryable":false,"field":field,"message":message,
    }))
}

// ---- schemas (Hosted's, one-to-one) ----

fn s() -> Value {
    json!({"type":"string","minLength":1})
}

fn uuid_arg() -> Value {
    json!({"type":"string","description":"A UUIDv4."})
}

fn op_id() -> Value {
    json!({"type":"string","description":"Operation ID (UUIDv4). The first call prepares the exact request; repeating the identical call with the same op_id resends it (the CLI's retry). Omit it and one is chosen and returned."})
}

fn item() -> Value {
    json!({"type":"string","description":"The Server item ID returned by send."})
}

fn files() -> Value {
    json!({"type":"array","description":"Files to attach, uploaded inline.","items":{
        "type":"object","required":["name","content_base64"],"properties":{
            "name":s(),"content_type":s(),"content_base64":{"type":"string"}}}})
}

fn file_ids() -> Value {
    json!({"type":"array","items":s(),"description":"Upload handles from file_upload."})
}

fn shared_flags() -> Map<String, Value> {
    props(json!({
        "shared":{"type":"boolean","description":"Opt in to shared conversations, as the CLI's --shared."},
        "groups":{"type":"boolean","description":"Include group conversations (implies shared), as --groups."},
    }))
}

fn session_scope() -> Map<String, Value> {
    let mut scope = props(json!({
        "session":{"type":"string","description":"Your session (UUIDv4). Required unless all_sessions."},
        "all_sessions":{"type":"boolean","description":"Take every session's waiting work."},
        "ack2":{"type":"boolean","description":"Declare that you issue handoff receipts (--ack2)."},
    }));
    scope.extend(shared_flags());
    scope
}

fn fields() -> Map<String, Value> {
    props(json!({
        "body":{"type":"string"},
        "kind":{"enum":["blocker","success"],"description":"Optional modifier."},
        "reply":{"type":"boolean","description":"Offer a written answer (Reply)."},
        "choices":{"type":"array","description":"Answer choices: labels (choice-1, choice-2, …), or named {id, label} objects (--choices-json).","items":{"anyOf":[s(),{
            "type":"object","required":["id","label"],"properties":{"id":s(),"label":s()}}]}},
        "importance":{"enum":["low","normal","high","now","alarm"],"description":"Your importance estimate; alarm sets the Alarm marker."},
        "clear_alarm":{"type":"boolean"},
        "by_when":{"type":"string","description":"RFC 3339 time."},
        "stake":{"type":"string"},
        "default":{"type":"object","required":["choice","at"],"description":"Answer applied at a time if the person hasn't answered: the choice's label and an RFC 3339 time (--default, --default-at).","properties":{"choice":s(),"at":s()}},
        "choice_styles":{"type":"object","description":"Choice label → primary, secondary or destructive.","additionalProperties":{"enum":["primary","secondary","destructive"]}},
    }))
}

fn props(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("schema properties are objects"),
    }
}

fn with(mut base: Map<String, Value>, more: Value) -> Map<String, Value> {
    base.extend(props(more));
    base
}

struct Tool {
    name: &'static str,
    description: &'static str,
    properties: Map<String, Value>,
    required: &'static [&'static str],
}

/// Hosted's tools, in Hosted's order.
pub const TOOL_NAMES: &[&str] = &[
    "send",
    "progress",
    "listen",
    "read",
    "reply",
    "revise",
    "retract",
    "chat_close",
    "lifecycle",
    "result",
    "session_end",
    "receipt",
    "file_upload",
    "file_get",
    "discard_uploads",
    "file_use",
    "message_get",
    "messages",
    "message_entries",
    "search",
    "capabilities",
    "groups",
    "focus",
    "show",
    "advisory_ack",
];

fn tools() -> Vec<Tool> {
    let tool = |name, description, properties, required| Tool {
        name,
        description,
        properties,
        required,
    };
    vec![
        tool(
            "send",
            "Send a message, like `harklight-agent send`: a request (choices and/or Reply), an FYI (the person marks it Seen) or Progress. Get the answer with listen or read.",
            with(
                with(
                    props(json!({"title":s(),"type":{"enum":["request","fyi","progress"]}})),
                    Value::Object(fields()),
                ),
                json!({
                    "answer_ui":{"type":"object","description":"An attention-client.ui/1 answer UI, with images and files (--answer-ui); type request."},
                    "progress":{"type":"object","required":["percent","stage"],"properties":{
                        "percent":{"type":"integer","minimum":0,"maximum":100},"stage":s(),
                        "note":{"type":"string"}}},
                    "thread":{"type":"string"},"display_name":{"type":"string"},
                    "sender":{"type":"string","description":"Friendly sender label; defaults to this connection's name."},
                    "session":{"type":"string","description":"A session UUID to keep a conversation, or new."},
                    "supersedes":{"type":"array","items":s()},
                    "person_ids":{"type":"array","items":s(),"description":"Send to these people (--person)."},
                    "organization_id":s(),
                    "group_id":s(),"group_name":s(),
                    "decider_id":{"type":"string","description":"The one person whose answer decides a shared request."},
                    "file_ids":file_ids(),"files":files(),"op_id":op_id(),
                }),
            ),
            &["title"],
        ),
        tool(
            "progress",
            "Report Progress on a Progress message in your session, like `harklight-agent progress`.",
            props(json!({
                "session":uuid_arg(),"request":{"type":"string","description":"The item ID, or the op_id of its send."},
                "percent":{"type":"integer","minimum":0,"maximum":100},"stage":s(),
                "note":{"type":"string"},"op_id":op_id(),
            })),
            &["session", "request", "percent", "stage"],
        ),
        tool(
            "listen",
            "Wait for the person: like `harklight-agent listen --next`, block until answers, Chat or other changes arrive (or timeout_seconds pass) and return them. Call again to keep listening.",
            with(
                session_scope(),
                json!({"timeout_seconds":{
                    "type":"integer","minimum":0,"maximum":MAX_WAIT_SECONDS,
                    "description":"How long to wait (default 60)."}}),
            ),
            &[],
        ),
        tool(
            "read",
            "Catch up once on answers, Chat and changes, like `harklight-agent read`. With after (and continuation for shared activity), read from your own cursor instead.",
            with(
                session_scope(),
                json!({"after":{"type":"integer","minimum":0},"continuation":s()}),
            ),
            &[],
        ),
        tool(
            "reply",
            "Reply in Chat, like `harklight-agent reply`.",
            with(
                props(json!({
                    "item_id":item(),"body":{"type":"string"},"in_reply_to":s(),"notify_person_id":s(),
                    "file_ids":file_ids(),"files":files(),"op_id":op_id(),
                })),
                Value::Object(shared_flags()),
            ),
            &["item_id"],
        ),
        tool(
            "revise",
            "Revise a message at base_revision, like `harklight-agent revise`. Content you leave out is kept; files are kept unless clear_files or new files are given. message replaces the whole content (--message-json).",
            with(
                with(
                    with(
                        props(json!({
                            "item_id":item(),"base_revision":{"type":"integer","minimum":1},"title":s(),
                            "type":{"enum":["request","fyi"]},
                        })),
                        Value::Object(fields()),
                    ),
                    json!({
                        "clear_choices":{"type":"boolean"},"clear_default":{"type":"boolean"},
                        "message":{"type":"object"},"in_reply_to":s(),
                        "file_ids":file_ids(),"files":files(),"clear_files":{"type":"boolean"},
                        "op_id":op_id(),
                    }),
                ),
                Value::Object(shared_flags()),
            ),
            &["item_id", "base_revision"],
        ),
        tool(
            "retract",
            "Retract a message, like `harklight-agent retract`.",
            with(
                props(json!({"item_id":item(),"message_id":s(),"in_reply_to":s(),"op_id":op_id()})),
                Value::Object(shared_flags()),
            ),
            &[],
        ),
        tool(
            "chat_close",
            "Stop Chat on a message while keeping history, like `chat-close`.",
            props(json!({"item_id":item(),"op_id":op_id(),"groups":shared_flags()["groups"]})),
            &["item_id"],
        ),
        tool(
            "lifecycle",
            "Apply a lifecycle action, like `harklight-agent lifecycle`.",
            props(json!({
                "item_id":item(),"action":{"enum":["answered","cleared","expired","superseded"]},"op_id":op_id(),
            })),
            &["item_id", "action"],
        ),
        tool(
            "result",
            "Record what you did with an answer, like `harklight-agent result`.",
            props(json!({
                "item_id":item(),"status":{"enum":["received","applied","refused"]},"op_id":op_id(),
            })),
            &["item_id", "status"],
        ),
        tool(
            "session_end",
            "End a session, like `harklight-agent session end`.",
            props(json!({"session":uuid_arg(),"op_id":op_id()})),
            &["session"],
        ),
        tool(
            "receipt",
            "Record handoff of an answer or Chat entry, like `harklight-agent receipt`.",
            with(
                props(json!({
                    "item_id":item(),"entry_id":s(),
                    "answer_id":{"type":"string","description":"The exact answer delivered for a shared request."},
                    "not_handed":{"type":"string","description":"Reason, when handoff failed."},
                    "agent":s(),"rerouted":{"type":"boolean"},"op_id":op_id(),
                })),
                Value::Object(shared_flags()),
            ),
            &["item_id"],
        ),
        tool(
            "file_upload",
            "Upload a file for a later write, like `file-upload`.",
            props(json!({
                "name":s(),"content_type":s(),"content_base64":{"type":"string"},"op_id":op_id(),
            })),
            &["name", "content_base64"],
        ),
        tool(
            "file_get",
            "Download a file a person attached, like `file-get`.",
            with(
                props(
                    json!({"file_id":{"type":"string","description":"The download ID from a file reference."}}),
                ),
                Value::Object(shared_flags()),
            ),
            &["file_id"],
        ),
        tool(
            "discard_uploads",
            "Discard unattached uploads, like `discard-uploads`.",
            props(json!({"file_ids":{"type":"array","items":s(),"minItems":1}})),
            &["file_ids"],
        ),
        tool(
            "file_use",
            "Report transfer or use of a file, like `file-use`.",
            props(json!({
                "item_id":item(),"entry_id":s(),"file_id":s(),
                "transfer":{"enum":["transferred","not_transferred"]},"use":{"enum":["used","unusable"]},
                "reason":s(),"op_id":op_id(),
            })),
            &["item_id", "entry_id", "file_id"],
        ),
        tool(
            "message_get",
            "Read a message and its files, like `message-get` (falls back to the account view for another sender's item).",
            with(
                props(json!({
                    "item_id":item(),"message_id":s(),"sender":s(),
                    "revision":{"type":"integer","minimum":1},
                })),
                Value::Object(shared_flags()),
            ),
            &[],
        ),
        tool(
            "messages",
            "List your sent messages, like `harklight-agent messages`.",
            with(
                props(json!({"session":uuid_arg(),"sender":s(),"message_id":s(),"page":s()})),
                Value::Object(shared_flags()),
            ),
            &[],
        ),
        tool(
            "message_entries",
            "Page through a message's entries, like `message-entries`.",
            with(
                props(json!({
                    "item_id":item(),"message_id":s(),"before":s(),"limit":{"type":"integer","minimum":1},
                })),
                Value::Object(shared_flags()),
            ),
            &[],
        ),
        tool(
            "search",
            "Search the account's messages, newest first, like `harklight-agent search`.",
            props(json!({
                "q":s(),"sender":s(),"message_id":s(),"state":s(),"session":uuid_arg(),
                "limit":{"type":"integer","minimum":1},"page":s(),
            })),
            &[],
        ),
        tool(
            "capabilities",
            "What this Server supports, like `harklight-agent capabilities`.",
            Map::new(),
            &[],
        ),
        tool(
            "groups",
            "Groups you can send to, like `harklight-agent groups`.",
            Map::new(),
            &[],
        ),
        tool(
            "focus",
            "Which devices the person is looking at, like `harklight-agent focus`.",
            Map::new(),
            &[],
        ),
        tool(
            "show",
            "Show a message (or its Chat) on a device, like `harklight-agent show`.",
            props(json!({
                "item_id":item(),"chat":{"type":"boolean"},"device_id":s(),"device_name":s(),"op_id":op_id(),
            })),
            &["item_id"],
        ),
        tool(
            "advisory_ack",
            "Record advisory delivery, like `advisory-ack`.",
            props(json!({"item_id":item(),"advisory_id":s(),"op_id":op_id()})),
            &["item_id", "advisory_id"],
        ),
    ]
}

/// The `tools/list` result's tools.
pub fn tool_list() -> Vec<Value> {
    tools()
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name, "description": tool.description,
                "inputSchema": {"type":"object","properties":tool.properties,"required":tool.required},
            })
        })
        .collect()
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

    fn opt(&mut self, flag: &str, value: Option<String>) -> &mut Self {
        if let Some(value) = value {
            self.arg(flag).arg(value);
        }
        self
    }

    fn path(&mut self, flag: &str, path: &Path) -> &mut Self {
        self.arg(flag).arg(path.as_os_str())
    }

    fn flag(&mut self, flag: &str, on: bool) -> &mut Self {
        if on {
            self.arg(flag);
        }
        self
    }

    fn each(&mut self, flag: &str, values: Vec<String>) -> &mut Self {
        for value in values {
            self.arg(flag).arg(value);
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

/// Inline files (`{name, content_base64}`) staged as files for `--file`.
fn stage_files(scratch: &mut Scratch, args: &Args<'_>, key: &str) -> Result<Vec<PathBuf>> {
    let Some(value) = args.get(key) else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(refuse(format!("{key} must be an array"), key));
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| stage_file(scratch, item, &format!("{key}[{index}].")))
        .collect()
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
    args: Args<'a>,
    scratch: Scratch,
}

impl Call<'_, '_> {
    fn run(&self, argv: &Argv) -> Run {
        self.run_waiting(argv, None)
    }

    fn run_waiting(&self, argv: &Argv, timeout: Option<Duration>) -> Run {
        self.context.runner.run(
            &argv.0,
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
    let tool = tools()
        .into_iter()
        .find(|tool| tool.name == name)
        .expect("the dispatcher checks tool names");
    let args = Args(arguments);
    if let Some(missing) = tool.required.iter().find(|field| !args.given(field)) {
        return Err(refuse(format!("{missing} is required"), missing));
    }
    let mut call = Call {
        context,
        args,
        scratch: Scratch(None),
    };
    let call = &mut call;
    Ok(match name {
        "send" => send(call)?.into(),
        "progress" => {
            let a = &call.args;
            let mut argv = Argv::new(&["progress"]);
            argv.field(a, "session", "--session")
                .field(a, "request", "--request")
                .field(a, "percent", "--percent")
                .field(a, "stage", "--stage")
                .field(a, "note", "--note")
                .op_id(a);
            call.write(&argv)?.into()
        }
        "listen" => listen(call)?.into(),
        "read" => read(call)?.into(),
        "reply" => {
            let paths = stage_files(&mut call.scratch, &call.args, "files")?;
            let a = &call.args;
            let mut argv = Argv::new(&["reply"]);
            argv.field(a, "item_id", "--item-id")
                .field(a, "body", "--body")
                .field(a, "in_reply_to", "--in-reply-to")
                .field(a, "notify_person_id", "--notify-person-id")
                .each("--file-id", a.strings("file_ids")?)
                .scope(a)
                .op_id(a);
            for path in &paths {
                argv.path("--file", path);
            }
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
        "session_end" => {
            let a = &call.args;
            let mut argv = Argv::new(&["session", "end"]);
            argv.field(a, "session", "--session").op_id(a);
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
            argv.path("--file", &path).op_id(&call.args);
            let mut output = call.write(&argv)?;
            let file_id = output
                .as_object_mut()
                .and_then(|output| output.remove("file_id"))
                .unwrap_or_default();
            json!({"file_ids":[file_id],"op_id":output["op_id"]}).into()
        }
        "file_get" => file_get(call)?,
        "discard_uploads" => {
            let ids = call.args.strings("file_ids")?;
            for id in &ids {
                let mut argv = Argv::new(&["discard-uploads"]);
                argv.opt("--file-id", Some(id.clone()));
                call.write(&argv)?;
            }
            json!({"discarded":ids}).into()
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
            for field in ["sender", "message_id"] {
                if a.present(field) {
                    return Err(unsupported(
                        field,
                        "harklight-agent messages has no filter for this; use search",
                    ));
                }
            }
            let mut argv = Argv::new(&["messages"]);
            argv.field(a, "session", "--session")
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
            for field in ["q", "limit"] {
                if a.present(field) {
                    return Err(unsupported(
                        field,
                        "harklight-agent search has no option for this",
                    ));
                }
            }
            let mut argv = Argv::new(&["search"]);
            argv.field(a, "session", "--session")
                .field(a, "sender", "--sender")
                .field(a, "message_id", "--message-id")
                .field(a, "state", "--state")
                .field(a, "page", "--page");
            call.read(&argv)?.into()
        }
        "capabilities" => call.read(&Argv::new(&["capabilities"]))?.into(),
        "groups" => call.read(&Argv::new(&["groups"]))?.into(),
        "focus" => call.read(&Argv::new(&["focus"]))?.into(),
        "show" => {
            let a = &call.args;
            let mut argv = Argv::new(&["show"]);
            argv.field(a, "item_id", "--item-id")
                .flag("--chat", a.flag("chat"))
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
        _ => unreachable!("every listed tool has a handler"),
    })
}

/// `choices`: labels as `--choice`, or named `{id, label}` objects as a `--choices-json` file.
fn choice_options(call: &mut Call<'_, '_>, argv: &mut Argv, named_allowed: bool) -> Result<()> {
    let Some(value) = call.args.get("choices") else {
        return Ok(());
    };
    let Some(choices) = value.as_array() else {
        return Err(refuse("choices must be an array", "choices"));
    };
    if !choices.is_empty() && choices.iter().all(Value::is_object) {
        if !named_allowed {
            return Err(unsupported(
                "choices",
                "harklight-agent revise takes choice labels; give the whole content as message to use named choices",
            ));
        }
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
fn field_options(call: &mut Call<'_, '_>, argv: &mut Argv, named_choices: bool) -> Result<()> {
    choice_options(call, argv, named_choices)?;
    let a = &call.args;
    argv.field(a, "body", "--body")
        .field(a, "kind", "--kind")
        .flag("--reply", a.flag("reply"))
        .field(a, "importance", "--importance")
        .field(a, "by_when", "--by-when")
        .field(a, "stake", "--stake");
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
            argv.arg("--choice-style").arg(format!("{choice}={style}"));
        }
    }
    Ok(())
}

fn send(call: &mut Call<'_, '_>) -> Result<Value> {
    if call.args.given("file_ids") {
        return Err(unsupported(
            "file_ids",
            "harklight-agent send attaches files itself; give them as files",
        ));
    }
    let mut argv = Argv::new(&["send"]);
    field_options(call, &mut argv, true)?;
    let paths = stage_files(&mut call.scratch, &call.args, "files")?;
    if let Some(ui) = call.args.get("answer_ui") {
        let path = call.scratch.json("answer-ui.json", ui)?;
        argv.path("--answer-ui", &path);
    }
    let a = &call.args;
    let sender = a
        .str("sender")
        .filter(|sender| !sender.is_empty())
        .unwrap_or_else(|| call.context.sender.to_owned());
    argv.field(a, "title", "--title")
        .field(a, "type", "--type")
        .opt("--sender-id", Some(sender))
        .field(a, "display_name", "--display-name")
        .field(a, "thread", "--thread")
        .field(a, "session", "--session")
        .each("--supersedes", a.strings("supersedes")?)
        .each("--person-id", a.strings("person_ids")?)
        .field(a, "organization_id", "--organization")
        .field(a, "group_id", "--group-id")
        .field(a, "group_name", "--group-name")
        .field(a, "decider_id", "--decider-id")
        .op_id(a);
    if let Some(progress) = a.get("progress") {
        argv.opt("--progress", progress.get("percent").and_then(scalar))
            .opt("--progress-stage", progress.get("stage").and_then(scalar))
            .opt("--progress-note", progress.get("note").and_then(scalar));
    }
    for path in &paths {
        argv.path("--file", path);
    }
    call.write(&argv)
}

fn revise(call: &mut Call<'_, '_>) -> Result<Value> {
    let mut argv = Argv::new(&["revise"]);
    if let Some(message) = call.args.get("message") {
        let path = call.scratch.json("message.json", message)?;
        argv.path("--message-json", &path);
    } else {
        field_options(call, &mut argv, false)?;
        let title = match call.args.str("title") {
            Some(title) => title,
            None => current_title(call)?,
        };
        let a = &call.args;
        argv.opt("--title", Some(title))
            .field(a, "type", "--type")
            .flag("--clear-choices", a.flag("clear_choices"))
            .flag("--clear-default", a.flag("clear_default"))
            .flag("--clear-alarm", a.flag("clear_alarm"));
    }
    let paths = stage_files(&mut call.scratch, &call.args, "files")?;
    let a = &call.args;
    argv.field(a, "item_id", "--item-id")
        .field(a, "base_revision", "--base-revision")
        .field(a, "in_reply_to", "--in-reply-to")
        .each("--file-id", a.strings("file_ids")?)
        .flag("--clear-files", a.flag("clear_files"))
        .scope(a)
        .op_id(a);
    for path in &paths {
        argv.path("--file", path);
    }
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

fn feed_scope(argv: &mut Argv, args: &Args<'_>) {
    argv.field(args, "session", "--session")
        .flag("--all-sessions", args.flag("all_sessions"))
        .flag("--ack2", args.flag("ack2"))
        .scope(args);
}

fn shared(args: &Args<'_>) -> bool {
    args.flag("shared") || args.flag("groups")
}

/// A caller-owned pending baseline (`read --pending --prepare`, then `--resume`):
/// the CLI's way to start shared activity. Returns the rows, position and continuation.
fn pending_baseline(call: &Call<'_, '_>) -> Result<(Vec<Value>, Value, Option<String>)> {
    let mut argv = Argv::new(&["read", "--pending", "--prepare"]);
    feed_scope(&mut argv, &call.args);
    let run = call.run(&argv);
    let prepared = run
        .stdout
        .iter()
        .find(|line| line["kind"] == "baseline_prepared")
        .filter(|_| run.code == Some(0))
        .ok_or_else(|| failure(&run))?;
    let token = prepared["token"].as_str().unwrap_or_default().to_owned();
    let continuation = prepared["continuation"].as_str().map(str::to_owned);
    let mut argv = Argv::new(&["read", "--pending", "--resume"]);
    argv.arg(token);
    feed_scope(&mut argv, &call.args);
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
        feed_scope(&mut argv, a);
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
            feed_scope(&mut argv, a);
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
    feed_scope(&mut argv, a);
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
    feed_scope(&mut argv, a);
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
        .path("--output", &output);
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
