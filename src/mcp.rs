//! `harklight-agent mcp`: this computer's Agent CLI connection as an MCP server
//! over stdio, for desktop agents that launch local MCP servers.
//!
//! Each tool runs the matching CLI command in this same binary, with the same
//! identity, state directory and journal, and translates its JSON output into
//! the result shape of Hosted's MCP tools. Behaviour, refusals, idempotency
//! (`op_id`) and file handling are the CLI's own.

mod events;
mod tasks;
mod tools;

use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};

pub use tasks::Tasks;
pub use tools::tool_list;

/// Protocol versions this server speaks, newest first.
pub const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The revision that has no `initialize` handshake: each request carries its
/// version and the client's capabilities in `_meta`. Served only with tasks on.
pub const MODERN: &str = "2026-07-28";
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_META: &str = "io.modelcontextprotocol/clientCapabilities";

const INSTRUCTIONS: &str = "Harklight reaches the person who connected you. send asks or informs them; listen waits for their answer or Chat and returns it. After you send anything you want an answer to, call listen with that message's session: send does not return the answer. Each listen returns once, so call it again every time it returns, even if it timed out or only repeated the answer marked delivered or your own reply: that does not mean the person is done. An answer closes the request: act on it, then keep calling listen, because the person can still Chat about it until chat.closes_at_ms, normally 10 minutes later. Answer Chat with reply. After Chat closes, send a new message to continue. If your client runs listen as a background task, you can end your turn: the answer or Chat is brought to you when it arrives. Then call listen again. This computer may have more than one Harklight account: the account argument's description lists them. Pass the same account to every tool call about a message or session; omit it for the default account.";

/// How often a waiting `listen` reports progress when the client gave a token.
const HEARTBEAT: Duration = Duration::from_secs(10);
/// How long a `listen` may run past its deadline while the CLI is still
/// catching up (for example while it retries an unreachable Server).
const CATCH_UP_GRACE: Duration = Duration::from_secs(30);

/// What a CLI run printed and how it ended.
#[derive(Debug, Default)]
pub struct Run {
    /// JSON lines printed on stdout, in order.
    pub stdout: Vec<Value>,
    pub stderr: String,
    /// Exit code; `None` when the process ended by a signal (including our kill).
    pub code: Option<i32>,
    /// The wait reached its deadline with no change and the CLI was stopped.
    pub timed_out: bool,
    pub cancelled: bool,
}

/// Bounds on one CLI run.
pub struct Wait<'a> {
    /// For `listen --next`: stop the CLI once this passes, if it has caught up
    /// and printed no change.
    pub timeout: Option<Duration>,
    pub cancel: &'a AtomicBool,
    pub heartbeat: &'a (dyn Fn() + Sync),
}

pub trait Runner: Sync {
    fn run(&self, args: &[OsString], wait: &Wait<'_>) -> Run;
}

/// Runs this binary's own CLI commands with the `mcp` command's global options.
pub struct CliRunner {
    exe: PathBuf,
    global: Vec<OsString>,
    first: Vec<OsString>,
    intent: Option<String>,
}

impl CliRunner {
    pub fn new(exe: PathBuf, global: Vec<OsString>) -> Self {
        Self {
            exe,
            first: global.clone(),
            global,
            intent: None,
        }
    }

    pub fn with_intent(mut self, intent: Option<String>) -> Self {
        self.intent = intent;
        self
    }

    /// The global options that select the computer's first connection, the
    /// account named `default`.
    pub fn with_first(mut self, first: Vec<OsString>) -> Self {
        self.first = first;
        self
    }
}

fn is_change(value: &Value) -> bool {
    value.get("rev").is_some() && value.get("data").is_some() && value["kind"] != "focus"
}

impl Runner for CliRunner {
    fn run(&self, args: &[OsString], wait: &Wait<'_>) -> Run {
        // A call for an account selects it instead of the server's own
        // connection: the first connection by its options, another account by
        // name.
        let (global, args): (&[OsString], &[OsString]) = match args {
            [flag, name, rest @ ..] if flag == "--account" && name == crate::account::DEFAULT => {
                (self.first.as_slice(), rest)
            }
            [flag, ..] if flag == "--account" => (&[][..], args),
            _ => (self.global.as_slice(), args),
        };
        let mut command = Command::new(&self.exe);
        if !args.iter().any(|arg| arg == "--intent") {
            if let Some(intent) = &self.intent {
                command.args(["--intent", intent]);
            }
        }
        let mut child = match command
            .args(global)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                return Run {
                    stderr: format!("could not start harklight-agent: {error}"),
                    code: Some(1),
                    ..Run::default()
                };
            }
        };
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (lines, received) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        let (error_text, errors) = mpsc::channel();
        thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut text);
            let _ = error_text.send(text);
        });
        let record = |run: &mut Run, caught_up: &mut bool, changed: &mut bool, line: String| {
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                *changed |= is_change(&value);
                *caught_up |= value["kind"] == "caught_up";
                run.stdout.push(value);
            }
        };

        let started = Instant::now();
        let mut beat = started;
        let mut run = Run::default();
        let (mut caught_up, mut changed, mut killed) = (false, false, false);
        loop {
            match received.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    record(&mut run, &mut caught_up, &mut changed, line);
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if killed {
                // A process the command started can keep its output open after
                // the command itself has stopped; don't wait for it.
                if let Ok(Some(_)) = child.try_wait() {
                    while let Ok(line) = received.try_recv() {
                        record(&mut run, &mut caught_up, &mut changed, line);
                    }
                    break;
                }
                continue;
            }
            if wait.cancel.load(Ordering::SeqCst) {
                run.cancelled = true;
                killed = child.kill().is_ok();
            } else if let Some(timeout) = wait.timeout {
                let elapsed = started.elapsed();
                if !changed
                    && elapsed >= timeout
                    && (caught_up || elapsed >= timeout + CATCH_UP_GRACE)
                {
                    run.timed_out = caught_up;
                    killed = child.kill().is_ok();
                }
            }
            if beat.elapsed() >= HEARTBEAT {
                beat = Instant::now();
                (wait.heartbeat)();
            }
        }
        run.code = child.wait().ok().and_then(|status| status.code());
        if killed {
            run.stderr = errors
                .recv_timeout(Duration::from_millis(500))
                .unwrap_or_default();
        } else {
            let _ = reader.join();
            run.stderr = errors.recv().unwrap_or_default();
        }
        if killed && !run.timed_out && !run.cancelled {
            run.stderr
                .push_str("\nlisten: stopped after timeout_seconds before catching up");
        }
        run
    }
}

/// Reads a connection's name (`GET /v2/me` `principal.connection_name`): the
/// default connection's, or a named account's. `Err` when it couldn't be read;
/// `Ok(None)` when the Server doesn't report it.
pub type ConnectionName = Box<dyn Fn(Option<&str>) -> Result<Option<String>, String> + Send + Sync>;

/// Describes this computer's accounts for the tools' `account` argument.
pub type AccountsNote = Box<dyn Fn() -> String + Send + Sync>;

/// The MCP server: protocol handling over a CLI runner.
pub struct Server<R: Runner> {
    runner: R,
    /// The default sender label is the connection's name, as on Hosted.
    connection_name: ConnectionName,
    /// Each connection's name once a read succeeded, including "not reported".
    known_connection_names: Mutex<HashMap<Option<String>, Option<String>>>,
    /// This computer's accounts, for the `account` argument's description.
    accounts_note: Option<AccountsNote>,
    /// The client's name from `initialize`, for Servers that don't report
    /// the connection name.
    client_name: Mutex<Option<String>>,
    /// `listen` as an MCP task and the activity event, and the 2026-07-28
    /// revision they need. Unit tests that don't exercise them leave it unset.
    tasks: Option<Arc<Tasks>>,
}

/// What to do with one incoming frame.
#[derive(Debug, PartialEq)]
pub enum Action {
    Reply(Value),
    Call {
        id: Value,
        name: String,
        arguments: Map<String, Value>,
        progress_token: Option<Value>,
        /// The request carried 2026-07-28 metadata: its result takes `resultType`.
        modern: bool,
    },
    /// Answer `tools/call` for `listen` with a new task.
    StartTask {
        id: Value,
        arguments: Map<String, Value>,
    },
    /// Deliver the person's activity as `harklight.activity` events.
    EventStream {
        id: Value,
        arguments: Map<String, Value>,
    },
    TaskGet {
        id: Value,
        task_id: String,
    },
    TaskCancel {
        id: Value,
        task_id: String,
    },
    Cancel(Value),
    Ignore,
}

/// A result with the `resultType` every 2026-07-28 result carries.
fn complete(id: Value, mut result: Value) -> Value {
    result["resultType"] = "complete".into();
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

impl<R: Runner> Server<R> {
    pub fn new(runner: R, connection_name: ConnectionName) -> Self {
        Self {
            runner,
            connection_name,
            known_connection_names: Mutex::default(),
            accounts_note: None,
            client_name: Mutex::new(None),
            tasks: None,
        }
    }

    /// Answer `listen` as an MCP task for clients that support tasks.
    pub fn with_tasks(mut self, tasks: Arc<Tasks>) -> Self {
        self.tasks = Some(tasks);
        self
    }

    /// Describe this computer's accounts in the tools' `account` argument.
    pub fn with_accounts(mut self, note: AccountsNote) -> Self {
        self.accounts_note = Some(note);
        self
    }

    /// The connection's name, read once per account; then the desktop
    /// client's name.
    fn default_sender(&self, account: Option<&str>) -> String {
        let key = account.map(str::to_owned);
        let cached = self
            .known_connection_names
            .lock()
            .unwrap()
            .get(&key)
            .cloned();
        let known = match cached {
            Some(known) => known,
            // A failed read isn't kept, so the next send asks again.
            None => (self.connection_name)(account)
                .ok()
                .map(|name| {
                    self.known_connection_names
                        .lock()
                        .unwrap()
                        .entry(key)
                        .or_insert(name)
                        .clone()
                })
                .unwrap_or_default(),
        };
        known
            .or_else(|| self.client_name.lock().unwrap().clone())
            .unwrap_or_else(|| "Desktop agent".to_owned())
    }

    pub fn handle(&self, frame: Value) -> Action {
        let Some(frame) = frame.as_object() else {
            return Action::Reply(rpc_error(Value::Null, -32600, "Invalid request"));
        };
        if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Action::Reply(rpc_error(Value::Null, -32600, "Invalid request"));
        }
        let Some(method) = frame.get("method").and_then(Value::as_str) else {
            // A response to a request we never send.
            return Action::Ignore;
        };
        let empty = Value::Object(Map::new());
        let params = frame.get("params").unwrap_or(&empty);
        let Some(id) = frame.get("id").cloned() else {
            if method == "notifications/cancelled" {
                if let Some(request) = params.get("requestId") {
                    return Action::Cancel(request.clone());
                }
            }
            return Action::Ignore;
        };
        if !(id.is_string() || id.is_number()) {
            return Action::Reply(rpc_error(Value::Null, -32600, "Invalid request"));
        }
        let Some(params) = params.as_object() else {
            return Action::Reply(rpc_error(id, -32602, "Invalid parameters"));
        };
        let meta = params.get("_meta").and_then(Value::as_object);
        let requested = meta
            .and_then(|meta| meta.get(VERSION_META))
            .and_then(Value::as_str);
        let modern = self.tasks.is_some() && method != "initialize" && requested.is_some();
        if modern && requested != Some(MODERN) {
            let supported: Vec<&str> = [MODERN]
                .into_iter()
                .chain(PROTOCOLS.iter().copied())
                .collect();
            return Action::Reply(json!({"jsonrpc":"2.0","id":id,"error":{
                "code":-32022,"message":"Unsupported protocol version",
                "data":{"supported":supported,"requested":requested},
            }}));
        }
        if self.tasks.is_some() {
            let task_id = params
                .get("taskId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match method {
                "tasks/get" => {
                    return Action::TaskGet {
                        id,
                        task_id: task_id.to_owned(),
                    };
                }
                "tasks/cancel" => {
                    return Action::TaskCancel {
                        id,
                        task_id: task_id.to_owned(),
                    };
                }
                // Nothing a task asks for needs input from the client.
                "events/list" => {
                    let note = self.accounts_note.as_ref().map(|note| note());
                    return Action::Reply(complete(
                        id,
                        json!({"events": [events::descriptor(note.as_deref())]}),
                    ));
                }
                "events/stream" => {
                    let arguments = params.get("arguments").and_then(Value::as_object);
                    if params.get("name").and_then(Value::as_str) != Some(events::NAME) {
                        return Action::Reply(rpc_error(id, -32602, "Unknown event"));
                    }
                    return Action::EventStream {
                        id,
                        arguments: arguments.cloned().unwrap_or_default(),
                    };
                }
                "tasks/update" => return Action::Reply(complete(id, json!({}))),
                "server/discover" => {
                    let supported: Vec<&str> = [MODERN]
                        .into_iter()
                        .chain(PROTOCOLS.iter().copied())
                        .collect();
                    return Action::Reply(complete(
                        id,
                        json!({
                            "supportedVersions": supported,
                            "capabilities": {"tools": {}, "extensions": {
                            tasks::EXTENSION: {}, events::EXTENSION: {},
                        }},
                            "_meta": {"io.modelcontextprotocol/serverInfo": {
                                "name": "harklight", "title": "Harklight",
                                "version": env!("CARGO_PKG_VERSION"),
                            }},
                            "instructions": INSTRUCTIONS,
                            "ttlMs": 0, "cacheScope": "private",
                        }),
                    ));
                }
                _ => {}
            }
        }
        let result = match method {
            "ping" if modern => return Action::Reply(rpc_error(id, -32601, "Method not found")),
            "initialize" => {
                let client = params.get("clientInfo").unwrap_or(&Value::Null);
                let name = [&client["title"], &client["name"]]
                    .into_iter()
                    .filter_map(Value::as_str)
                    .find(|name| !name.trim().is_empty());
                *self.client_name.lock().unwrap() = name.map(str::to_owned);
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = requested
                    .filter(|version| PROTOCOLS.contains(version))
                    .unwrap_or(PROTOCOLS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {
                        "name": "harklight", "title": "Harklight",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => {
                let note = self.accounts_note.as_ref().map(|note| note());
                let tools = tools::with_account_argument(note.as_deref(), self.tasks.is_some());
                if modern {
                    return Action::Reply(complete(
                        id,
                        json!({"tools": tools, "ttlMs": 0, "cacheScope": "private"}),
                    ));
                }
                json!({"tools": tools})
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str);
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                return match (name, arguments) {
                    (Some(name), Value::Object(arguments)) if tools::is_tool(name) => {
                        let tasks = meta
                            .and_then(|meta| meta.get(CAPABILITIES_META))
                            .is_some_and(|capabilities| {
                                capabilities["extensions"][tasks::EXTENSION].is_object()
                            });
                        if modern && tasks && name == "listen" {
                            return Action::StartTask { id, arguments };
                        }
                        let token = meta
                            .and_then(|meta| meta.get("progressToken"))
                            .filter(|token| token.is_string() || token.is_number())
                            .cloned();
                        Action::Call {
                            id,
                            name: name.to_owned(),
                            arguments,
                            progress_token: token,
                            modern,
                        }
                    }
                    _ => Action::Reply(rpc_error(id, -32602, "Invalid tool arguments")),
                };
            }
            _ => return Action::Reply(rpc_error(id, -32601, "Method not found")),
        };
        Action::Reply(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }

    /// Run one tool and return its MCP CallToolResult.
    pub fn call_tool(
        &self,
        name: &str,
        arguments: &Map<String, Value>,
        cancel: &AtomicBool,
        heartbeat: &(dyn Fn() + Sync),
    ) -> Value {
        let given = arguments
            .get("sender")
            .and_then(Value::as_str)
            .is_some_and(|sender| !sender.is_empty());
        let account = arguments
            .get("account")
            .and_then(Value::as_str)
            .filter(|account| !account.is_empty());
        let sender = if name == "send" && !given {
            self.default_sender(account)
        } else {
            String::new()
        };
        let context = tools::Context {
            runner: &self.runner,
            sender: &sender,
            cancel,
            heartbeat,
        };
        match tools::call(&context, name, arguments) {
            Ok(tools::Output { structured, extra }) => {
                let mut content = vec![json!({"type":"text","text":structured.to_string()})];
                content.extend(extra);
                json!({"structuredContent": structured, "content": content})
            }
            Err(tools::ToolError(body)) => json!({
                "isError": true, "structuredContent": body,
                "content": [{"type":"text","text":body.to_string()}],
            }),
        }
    }
}

type Out = Arc<Mutex<io::Stdout>>;

fn write_frame(out: &Out, frame: &Value) {
    let mut out = out.lock().unwrap();
    let _ = writeln!(out, "{frame}").and_then(|()| out.flush());
}

fn listen_error(result: &Value) -> Option<String> {
    if result["isError"] != true {
        return None;
    }
    let body = &result["structuredContent"];
    Some(
        body["message"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .map_or_else(|| body.to_string(), str::to_owned),
    )
}

/// Serve MCP on stdin and stdout until stdin closes. Returns the exit code.
pub fn serve<R: Runner + Send + 'static>(
    runner: R,
    connection_name: ConnectionName,
    accounts: AccountsNote,
    tasks: Option<Arc<Tasks>>,
) -> i32 {
    let mut server = Server::new(runner, connection_name).with_accounts(accounts);
    if let Some(tasks) = &tasks {
        server = server.with_tasks(tasks.clone());
    }
    let server = Arc::new(server);
    let out: Out = Arc::new(Mutex::new(io::stdout()));
    let inflight: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> = Arc::default();
    let begin_call = |id: &Value| {
        let cancel = Arc::new(AtomicBool::new(false));
        inflight
            .lock()
            .unwrap()
            .insert(id.to_string(), cancel.clone());
        cancel
    };
    let mut calls = Vec::new();

    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let frame = match serde_json::from_str::<Value>(&line) {
            Ok(frame) => frame,
            Err(_) => {
                write_frame(&out, &rpc_error(Value::Null, -32700, "Parse error"));
                continue;
            }
        };
        match server.handle(frame) {
            Action::Reply(reply) => write_frame(&out, &reply),
            Action::Ignore => {}
            Action::StartTask { id, arguments } => {
                let Some(tasks) = &tasks else { continue };
                let reply = match tasks.create(&arguments) {
                    Ok(task) => {
                        let started = task["taskId"].as_str().unwrap_or_default().to_owned();
                        spawn_worker(&server, tasks, &started, &mut calls);
                        json!({"jsonrpc":"2.0","id":id,"result":task})
                    }
                    Err(error) => {
                        rpc_error(id, -32603, &format!("could not create the task: {error}"))
                    }
                };
                write_frame(&out, &reply);
            }
            Action::EventStream { id, arguments } => {
                let cancel = begin_call(&id);
                let (server, out, inflight) = (server.clone(), out.clone(), inflight.clone());
                calls.push(thread::spawn(move || {
                    events::stream(&server, &id, &arguments, &cancel, &|frame| {
                        write_frame(&out, &frame)
                    });
                    inflight.lock().unwrap().remove(&id.to_string());
                }));
                calls.retain(|call| !call.is_finished());
            }
            Action::TaskGet { id, task_id } => {
                let Some(tasks) = &tasks else { continue };
                let reply = match tasks.get(&task_id) {
                    Some((task, waiting)) => {
                        // A task from an earlier connection: wait for it here.
                        if waiting {
                            spawn_worker(&server, tasks, &task_id, &mut calls);
                        }
                        complete(id, task)
                    }
                    None => rpc_error(id, -32602, "Unknown task"),
                };
                write_frame(&out, &reply);
            }
            Action::TaskCancel { id, task_id } => {
                let Some(tasks) = &tasks else { continue };
                let reply = if tasks.cancel(&task_id) {
                    complete(id, json!({}))
                } else {
                    rpc_error(id, -32602, "Unknown task")
                };
                write_frame(&out, &reply);
            }
            Action::Cancel(id) => {
                if let Some(flag) = inflight.lock().unwrap().get(&id.to_string()) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            Action::Call {
                id,
                name,
                arguments,
                progress_token,
                modern,
            } => {
                let cancel = begin_call(&id);
                let (server, out, inflight) = (server.clone(), out.clone(), inflight.clone());
                calls.push(thread::spawn(move || {
                    let beats = std::sync::atomic::AtomicU64::new(0);
                    let heartbeat = || {
                        if let Some(token) = &progress_token {
                            let progress = beats.fetch_add(1, Ordering::SeqCst) + 1;
                            write_frame(
                                &out,
                                &json!({"jsonrpc":"2.0","method":"notifications/progress","params":{
                                    "progressToken":token,"progress":progress,
                                    "message":"Waiting for the person",
                                }}),
                            );
                        }
                    };
                    let result = server.call_tool(&name, &arguments, &cancel, &heartbeat);
                    inflight.lock().unwrap().remove(&id.to_string());
                    if !cancel.load(Ordering::SeqCst) {
                        let frame = if modern {
                            complete(id, result)
                        } else {
                            json!({"jsonrpc":"2.0","id":id,"result":result})
                        };
                        write_frame(&out, &frame);
                    }
                }));
                calls.retain(|call| !call.is_finished());
            }
        }
    }

    // The client closed stdin: stop any running command, then exit.
    for flag in inflight.lock().unwrap().values() {
        flag.store(true, Ordering::SeqCst);
    }
    if let Some(tasks) = &tasks {
        tasks.stop_all();
    }
    for call in calls {
        let _ = call.join();
    }
    0
}

/// Run a task's worker on its own thread.
fn spawn_worker<R: Runner + Send + 'static>(
    server: &Arc<Server<R>>,
    tasks: &Arc<Tasks>,
    id: &str,
    calls: &mut Vec<thread::JoinHandle<()>>,
) {
    let Some(stop) = tasks.begin(id) else { return };
    let (server, tasks, id) = (server.clone(), tasks.clone(), id.to_owned());
    calls.push(thread::spawn(move || {
        tasks::work(&server, &tasks, &id, &stop);
    }));
    calls.retain(|call| !call.is_finished());
}

#[cfg(test)]
mod tests;
