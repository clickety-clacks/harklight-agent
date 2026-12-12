mod claude;
mod platform;

use std::{
    collections::{HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use clap::Subcommand;
use fs2::FileExt;
use harklight_agent::{
    account,
    config::{EnrolledIdentity, default_state_root},
    journal::{JournalStore, WakeDelivery, WakeTarget},
    v2::{AgentClient, feed, writes},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Cli, identity_dir};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const RETRY_DELAY: Duration = Duration::from_secs(15);

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Install or refresh the background reply service.
    Install,
    /// Run the reply service in the foreground.
    Run,
    /// Show the reply service status.
    Status,
    /// Remove the background service.
    Uninstall,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Connection {
    identity_dir: PathBuf,
    ca_file: PathBuf,
    device_port: Option<u16>,
    device_id: String,
}

fn root() -> Result<PathBuf> {
    Ok(default_state_root()?.join("reply-service"))
}

fn eligible(cli: &Cli) -> bool {
    !cli.embedded
}

fn session_id(key: &str) -> Option<String> {
    env::var(key)
        .ok()?
        .parse::<Uuid>()
        .ok()
        .map(|id| id.to_string())
}

fn account_program(name: &str) -> Option<&'static str> {
    match name {
        "codex" => Some("codex"),
        "claude-code" => Some("claude"),
        _ => None,
    }
}

pub(crate) fn expected_program(cli: &Cli) -> Option<&'static str> {
    if !eligible(cli) {
        return None;
    }
    if let Some(program) = cli.account.as_deref().and_then(account_program) {
        return Some(program);
    }
    if session_id("CLAUDE_CODE_SESSION_ID").is_some() {
        return Some("claude");
    }
    session_id("CODEX_THREAD_ID").map(|_| "codex")
}

pub(crate) fn program_on_path(program: &str) -> Result<PathBuf> {
    find_program(program).ok_or_else(|| format!("{program} is not on PATH").into())
}

pub(crate) fn check_program(program: &str) -> Result<PathBuf> {
    let path = program_on_path(program)?;
    if program == "claude" {
        claude::check(&path)?;
    }
    Ok(path)
}

pub(crate) fn program_status(program: &str, path: &Path) -> String {
    let label = if program == "claude" {
        "Claude Code"
    } else {
        "Codex"
    };
    format!("{label} executable: {}", path.display())
}

fn account_option(cli: &Cli) -> String {
    cli.account
        .as_deref()
        .map(|name| format!(" --account {}", account::shell_word(name)))
        .unwrap_or_default()
}

pub(crate) fn read_hint(cli: &Cli) -> String {
    format!(
        "Meanwhile, use `harklight-agent{} read --session <session>` to read replies.",
        account_option(cli)
    )
}

fn setup_retry_hint(cli: &Cli) -> String {
    format!(
        "Run `harklight-agent{} setup` again to retry. {}",
        account_option(cli),
        read_hint(cli)
    )
}

pub(crate) fn send_target(cli: &Cli) -> Option<WakeTarget> {
    if !eligible(cli) {
        return None;
    }
    let target = harness_target(cli)?;
    let base = root().ok()?;
    if !base.join("connections").is_dir() {
        eprintln!(
            "Automatic Harklight replies are unavailable. Run harklight-agent setup to start the reply service."
        );
        return None;
    }
    if !base.join("connections").join(account_name(cli)).is_file()
        && let Err(error) = register(cli, &base)
    {
        eprintln!("Could not register the Harklight connection for replies: {error}");
        return None;
    }
    if !platform::current_version(&base)
        && let Err(error) = platform::install(&base)
    {
        eprintln!("Could not start the Harklight reply service: {error}");
        return None;
    }
    Some(target)
}

fn harness_target(cli: &Cli) -> Option<WakeTarget> {
    let directory = env::current_dir().ok()?;
    let codex = session_id("CODEX_THREAD_ID");
    let claude = session_id("CLAUDE_CODE_SESSION_ID");
    let (kind, program, home_var, conversation, working_directory) = match (codex, claude) {
        (Some(id), None) => ("codex", "codex", "CODEX_HOME", id, None),
        (Some(id), Some(_))
            if cli.account.as_deref() == Some("codex")
                && !env::var("CLAUDECODE").is_ok_and(|value| value == "1") =>
        {
            ("codex", "codex", "CODEX_HOME", id, None)
        }
        (_, Some(id)) => (
            "claude-code",
            "claude",
            "CLAUDE_CONFIG_DIR",
            id,
            Some(directory.clone()),
        ),
        (None, None) => return None,
    };
    let executable = match program_on_path(program) {
        Ok(executable) => executable,
        Err(error) => {
            eprintln!("Automatic Harklight replies are unavailable: {error}.");
            return None;
        }
    };
    Some(WakeTarget {
        kind: kind.into(),
        conversation,
        executable,
        home: env::var_os(home_var).map(|path| directory.join(path)),
        working_directory,
    })
}

fn find_program(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let current = env::current_dir().ok()?;
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| current.join(dir).join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

fn account_name(cli: &Cli) -> &str {
    cli.account.as_deref().unwrap_or(account::DEFAULT)
}

fn register(cli: &Cli, base: &Path) -> Result<()> {
    let identity_dir = identity_dir(cli);
    if !account::is_enrolled(&identity_dir) {
        return Err("Finish Harklight setup before installing its reply service.".into());
    }
    let ca_file = cli
        .ca_file
        .clone()
        .unwrap_or_else(|| identity_dir.join("invitation-ca.pem"));
    let identity =
        EnrolledIdentity::load_with_device_port(&identity_dir, &ca_file, cli.device_port)?;
    let config = Connection {
        identity_dir,
        ca_file,
        device_port: cli.device_port,
        device_id: identity.device_id,
    };
    let connections = base.join("connections");
    fs::create_dir_all(&connections)?;
    let path = connections.join(account_name(cli));
    if fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Connection>(&bytes).ok())
        .as_ref()
        == Some(&config)
    {
        return Ok(());
    }
    let temp = connections.join(format!(".{}", Uuid::new_v4()));
    fs::write(&temp, serde_json::to_vec(&config)?)?;
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

pub(crate) fn setup(cli: &Cli) -> bool {
    if !eligible(cli) {
        return false;
    }
    match command(cli, &Action::Install) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Could not start the Harklight reply service: {error}");
            if expected_program(cli).is_some() {
                eprintln!("{}", setup_retry_hint(cli));
            }
            false
        }
    }
}

pub(crate) fn command(cli: &Cli, action: &Action) -> Result<()> {
    let base = root()?;
    match action {
        Action::Install => {
            if !eligible(cli) {
                return Err("The reply service manages personal Harklight accounts.".into());
            }
            register(cli, &base)?;
            platform::install(&base)
        }
        Action::Run => run(&base),
        Action::Status => status(&base, cli),
        Action::Uninstall => uninstall(&base),
    }
}

fn status(base: &Path, cli: &Cli) -> Result<()> {
    let checked_program = expected_program(cli);
    if let Some(program) = checked_program {
        let path = check_program(program).map_err(|error| {
            format!(
                "Automatic replies are unavailable: {error}. {}",
                read_hint(cli)
            )
        })?;
        println!("{}", program_status(program, &path));
    }
    platform::status().map_err(|error| format!("{error}. {}", setup_retry_hint(cli)))?;
    let mut connections = list_connections(base)?;
    if let Some(account) = cli.account.as_deref() {
        connections.retain(|name, _| name == account);
    }
    if connections.is_empty() {
        return Err("No Harklight connection is registered for automatic replies. Run harklight-agent setup.".into());
    }
    let mut all_ready = true;
    for (name, connection) in connections {
        if let Some(program) = account_program(&name)
            && checked_program != Some(program)
        {
            match check_program(program) {
                Ok(path) => println!("{}", program_status(program, &path)),
                Err(error) => {
                    all_ready = false;
                    eprintln!("{name}: automatic replies are unavailable: {error}.");
                    continue;
                }
            }
        }
        match client(&connection).and_then(|client| Ok(feed::check_observation(&client)?)) {
            Ok(()) => println!("{name}: Server supports automatic replies."),
            Err(error) => {
                all_ready = false;
                eprintln!("{name}: cannot check automatic replies on this Server: {error}");
            }
        }
    }
    if !all_ready {
        return Err(read_hint(cli).into());
    }
    Ok(())
}

fn uninstall(base: &Path) -> Result<()> {
    if let Ok(connections) = list_connections(base) {
        for connection in connections.values() {
            journal(connection)?.clear_wakes()?;
        }
    }
    platform::uninstall(base)
}

fn list_connections(base: &Path) -> Result<HashMap<String, Connection>> {
    let mut connections = HashMap::new();
    for entry in fs::read_dir(base.join("connections"))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let config = fs::read(entry.path())
            .map_err(Into::into)
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other));
        match config {
            Ok(config) => {
                connections.insert(name, config);
            }
            Err(error) => eprintln!("Cannot load Harklight connection {name}: {error}"),
        }
    }
    Ok(connections)
}

fn journal(connection: &Connection) -> Result<JournalStore> {
    Ok(JournalStore::open(
        &default_state_root()?,
        &connection.device_id,
        Uuid::nil(),
    )?)
}

struct Listener {
    config: Connection,
    client: AgentClient,
    journal: Arc<JournalStore>,
    stop: Arc<AtomicBool>,
    feed: thread::JoinHandle<std::result::Result<(), feed::FeedError>>,
}

fn client(config: &Connection) -> Result<AgentClient> {
    let identity = EnrolledIdentity::load_with_device_port(
        &config.identity_dir,
        &config.ca_file,
        config.device_port,
    )?;
    if identity.device_id != config.device_id {
        return Err("The Harklight connection changed. Refresh it with setup.".into());
    }
    Ok(AgentClient::new(identity)?)
}

impl Listener {
    fn start(config: Connection) -> Result<Self> {
        let client = client(&config)?;
        let feed_client = client.clone();
        let journal = Arc::new(journal(&config)?);
        let stop = Arc::new(AtomicBool::new(false));
        let feed_journal = Arc::clone(&journal);
        let feed_stop = Arc::clone(&stop);
        let feed = thread::spawn(move || {
            feed::observe_connection(feed_client, &feed_journal, &feed_stop, |update| {
                feed_journal
                    .capture_wake_update(update)
                    .map_err(io::Error::other)
            })
        });
        Ok(Self {
            config,
            client,
            journal,
            stop,
            feed,
        })
    }
}

fn deliver_and_confirm(
    client: AgentClient,
    connection: &Connection,
    delivery: &WakeDelivery,
) -> Result<()> {
    let mut journal = journal(connection)?;
    let op_id = match delivery.handoff {
        Some(op_id) => op_id,
        None => {
            deliver(delivery, &connection.device_id)?;
            let Some(op_id) = journal.finish_wake(&delivery.event)? else {
                return Ok(());
            };
            op_id
        }
    };
    let data = &delivery.update["data"];
    let item_id = data["item_id"]
        .as_str()
        .ok_or("Missing Harklight item ID")?;
    let client = if delivery.group {
        client.with_groups().with_observation()
    } else if data["answer_id"].is_string() || data["shared_entry_id"].is_string() {
        client.with_shared().with_observation()
    } else {
        client
    };
    writes::control(
        &client,
        &mut journal,
        Some(op_id),
        writes::ControlWrite::Receipt {
            item_id,
            entry_id: data["entry_id"].as_str(),
            answer_id: data["answer_id"].as_str(),
            not_handed: None,
            agent: None,
            rerouted: false,
        },
    )?;
    journal.finish_handoff(&delivery.event)?;
    Ok(())
}

fn deliver(delivery: &WakeDelivery, device_id: &str) -> Result<()> {
    let prompt = format!(
        "Harklight update for session {}:\n{}",
        delivery.session, delivery.update
    );
    match delivery.target.kind.as_str() {
        "codex" => {
            let target = &delivery.target;
            let mut start = if cfg!(target_os = "linux") {
                let mut command = Command::new("systemd-run");
                command
                    .args(["--user", "--scope", "--quiet"])
                    .arg(&target.executable);
                command
            } else {
                Command::new(&target.executable)
            };
            if let Some(home) = &target.home {
                start.env("CODEX_HOME", home);
            }
            run_command(start.args(["app-server", "daemon", "start"]))?;
            let mut queue = Command::new(&target.executable);
            if let Some(home) = &target.home {
                queue.env("CODEX_HOME", home);
            }
            run_command(
                queue
                    .args([
                        "queue",
                        "--thread",
                        &target.conversation,
                        "--resume",
                        "--message",
                    ])
                    .arg(prompt),
            )?;
            Ok(())
        }
        "claude-code" => claude::resume(delivery, device_id),
        kind => Err(format!("Unknown Harklight wake target {kind}").into()),
    }
}

fn run_command(command: &mut Command) -> Result<()> {
    let status = command.stdin(Stdio::null()).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{:?} exited with {status}", command.get_program()).into())
    }
}

type Conversation = (String, PathBuf, Option<PathBuf>, String);
type DeliveryResult = (
    Conversation,
    String,
    String,
    std::result::Result<(), String>,
);

fn run(base: &Path) -> Result<()> {
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(base.join("run.lock"))?;
    if let Err(error) = lock.try_lock_exclusive() {
        if error.kind() == io::ErrorKind::WouldBlock {
            return Ok(());
        }
        return Err(error.into());
    }
    let mut listeners: HashMap<String, Listener> = HashMap::new();
    let mut refused = HashMap::new();
    let mut working = HashSet::new();
    let mut failed = HashMap::new();
    let mut claude_sessions = claude::Activity::default();
    let (done, outcomes) = mpsc::channel::<DeliveryResult>();
    loop {
        let now = Instant::now();
        refused.retain(|_, (_, retry_at)| *retry_at > now);
        failed.retain(|_, retry_at| *retry_at > now);
        let mut connections = list_connections(base)?;
        for name in listeners.keys().cloned().collect::<Vec<_>>() {
            let listener = &listeners[&name];
            let configured = connections.get(&name);
            if configured != Some(&listener.config)
                || !account::is_enrolled(&listener.config.identity_dir)
            {
                listener.stop.store(true, Ordering::Relaxed);
            }
            if !listener.feed.is_finished() {
                continue;
            }
            let listener = listeners.remove(&name).expect("listener just checked");
            let result = listener
                .feed
                .join()
                .map_err(|_| "Harklight observation feed stopped unexpectedly");
            let revoked = matches!(&result, Ok(Err(error)) if error.is_revoked());
            let removed = !account::is_enrolled(&listener.config.identity_dir);
            if (revoked || removed) && configured == Some(&listener.config) {
                listener.journal.clear_wakes()?;
                fs::remove_file(base.join("connections").join(&name))?;
                connections.remove(&name);
            } else if configured == Some(&listener.config) {
                eprintln!("Harklight observation feed for {name}: {result:?}");
                refused.insert(name, (listener.config, now + RETRY_DELAY));
            } else if configured.is_some_and(|config| config.device_id != listener.config.device_id)
            {
                listener.journal.clear_wakes()?;
            }
        }
        if connections.is_empty() {
            return uninstall(base);
        }
        for (name, config) in connections {
            if listeners.contains_key(&name)
                || refused
                    .get(&name)
                    .is_some_and(|(previous, _)| previous == &config)
            {
                continue;
            }
            if !account::is_enrolled(&config.identity_dir) {
                journal(&config)?.clear_wakes()?;
                fs::remove_file(base.join("connections").join(name))?;
                continue;
            }
            match Listener::start(config.clone()) {
                Ok(listener) => {
                    listeners.insert(name, listener);
                }
                Err(error) => {
                    eprintln!("Could not open Harklight connection {name}: {error}");
                    refused.insert(name, (config, now + RETRY_DELAY));
                }
            }
        }
        while let Ok((target, device, event, result)) = outcomes.try_recv() {
            working.remove(&target);
            if let Err(error) = result {
                eprintln!("Could not deliver Harklight update {event}: {error}");
                failed.insert((device, event), now + RETRY_DELAY);
            }
        }
        claude_sessions.collect();
        for listener in listeners.values() {
            if listener.stop.load(Ordering::Relaxed) {
                continue;
            }
            let deliveries = match listener.journal.pending_wakes() {
                Ok(deliveries) => deliveries,
                Err(error) => {
                    eprintln!("Could not load Harklight replies for delivery: {error}");
                    continue;
                }
            };
            for delivery in deliveries {
                let device = &listener.config.device_id;
                let route = &delivery.target;
                let target = (
                    route.kind.clone(),
                    route.executable.clone(),
                    route.home.clone(),
                    route.conversation.clone(),
                );
                if failed.contains_key(&(device.clone(), delivery.event.clone()))
                    || working.contains(&target)
                {
                    continue;
                }
                if delivery.handoff.is_none()
                    && route.kind == "claude-code"
                    && !claude_sessions.can_resume(route)
                {
                    continue;
                }
                working.insert(target.clone());
                let done = done.clone();
                let client = listener.client.clone();
                let config = listener.config.clone();
                thread::spawn(move || {
                    let result = deliver_and_confirm(client, &config, &delivery)
                        .map_err(|error| error.to_string());
                    let _ = done.send((target, config.device_id, delivery.event, result));
                });
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}
