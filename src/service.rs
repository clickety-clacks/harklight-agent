mod claude_channel;
mod pi;

pub(crate) use pi::available_profile as pi_profile;

mod platform;
mod readiness;
mod tightbeam;

use std::{
    collections::{HashMap, HashSet},
    env, fs, io,
    io::Write,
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
use serde_json::json;
use uuid::Uuid;

use crate::{Cli, identity_dir, selection};
use readiness::WaitFor;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const RETRY_DELAY: Duration = Duration::from_secs(15);

enum Delivery {
    Done,
    Skipped,
    Waiting(WaitFor),
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Install or refresh the background reply service.
    Install,
    /// Run the reply service in the foreground.
    ///
    /// Tightbeam delivery uses the reply route saved when the conversation started.
    Run,
    /// Share this computer's Agent connections on a trusted private network.
    Expose {
        #[arg(long, default_value = "127.0.0.1:8736")]
        listen: std::net::SocketAddr,
        /// Configured Tightbeam base on this computer for ordinary reply wakes.
        #[arg(long)]
        tightbeam_base: Option<PathBuf>,
        /// Additional Tightbeam wake profile, as NAME=BASE_DIR. Repeat for each gateway.
        #[arg(long, value_name = "NAME=BASE_DIR")]
        tightbeam_profile: Vec<String>,
    },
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

fn inside_claude() -> bool {
    env::var("CLAUDECODE").is_ok_and(|value| value == "1")
        || env::var("CLAUDE_CODE_SESSION_ID").is_ok_and(|id| Uuid::parse_str(&id).is_ok())
}

pub(crate) fn expects_pi(cli: &Cli) -> bool {
    if !eligible(cli) || tightbeam_session().is_some() {
        return false;
    }
    match cli.account.as_deref() {
        Some("pi") => true,
        Some("claude-code" | "codex" | "antigravity") => false,
        _ => !inside_claude() && env::var_os("PI_SESSION_ID").is_some_and(|id| !id.is_empty()),
    }
}

pub(crate) fn expects_codex(cli: &Cli) -> bool {
    if !eligible(cli) || tightbeam_session().is_some() {
        return false;
    }
    match cli.account.as_deref() {
        Some("codex") => true,
        Some("claude-code" | "pi" | "antigravity") => false,
        _ => {
            !inside_claude()
                && env::var("CODEX_THREAD_ID").is_ok_and(|id| Uuid::parse_str(&id).is_ok())
        }
    }
}

pub(crate) fn codex_program() -> Result<PathBuf> {
    find_program("codex").ok_or_else(|| "codex is not on PATH".into())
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
    let tightbeam = tightbeam_session();
    // A Tightbeam session inherits its gateway's identity directory. Naming
    // another account on the command line selects that account's own replies.
    if !eligible(cli) && (tightbeam.is_none() || !selection::names_account(cli)) {
        return None;
    }
    let mut target = if env::var_os("HARKLIGHT_REMOTE_CALL").is_some() {
        let session = tightbeam?;
        let Some(base) = env::var_os("HARKLIGHT_REMOTE_WAKE_BASE") else {
            eprintln!(
                "No Tightbeam wake profile is configured for this send. Read the conversation through the same Agent."
            );
            return None;
        };
        tightbeam::reference_target(session, base.into())?
    } else if let Some(conversation) = tightbeam {
        tightbeam::target(conversation, tightbeam_home())
    } else if cli.account.as_deref() == Some("claude-code") {
        claude_channel::send_target()?
    } else if expects_pi(cli) {
        pi::send_target()?
    } else {
        if !expects_codex(cli) {
            return None;
        }
        WakeTarget {
            team: None,
            scope: None,
            kind: "codex".into(),
            conversation: env::var("CODEX_THREAD_ID")
                .ok()?
                .parse::<Uuid>()
                .ok()?
                .to_string(),
            executable: codex_program()
                .inspect_err(|error| {
                    eprintln!("Automatic Harklight replies are unavailable: {error}.");
                })
                .ok()?,
            home: env::var_os("CODEX_HOME").map(PathBuf::from),
            cwd: None,
        }
    };
    if let crate::Command::Send {
        team,
        to,
        people,
        group_id,
        group_name,
        ..
    } = &cli.command
    {
        target.team = team.clone();
        target.scope = if group_id.is_some()
            || group_name.is_some()
            || to.iter().any(|k| k.starts_with("group:"))
        {
            Some("groups".into())
        } else if !people.is_empty() || !to.is_empty() {
            Some("shared".into())
        } else {
            None
        };
    }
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

fn tightbeam_session() -> Option<String> {
    env::var("TIGHTBEAM_HARKLIGHT_SESSION")
        .ok()
        .filter(|session| !session.trim().is_empty())
}

/// The base folder of the sending session's Tightbeam, in the order the
/// `tightbeam` command reads it. `None` leaves that command's default.
fn tightbeam_home() -> Option<PathBuf> {
    env::var("TIGHTBEAM_BASE_DIR")
        .or_else(|_| env::var("TIGHTBEAM_HOME"))
        .ok()
        .and_then(|path| env::current_dir().ok().map(|cwd| cwd.join(path)))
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
            if expects_codex(cli) {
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
            platform::install(&base)?;
            pi::install(&base).map_err(|error| {
                format!("Could not install the Harklight extension for Pi: {error}").into()
            })
        }
        Action::Run => run(&base),
        Action::Expose {
            listen,
            tightbeam_base,
            tightbeam_profile,
        } => crate::remote::serve(*listen, tightbeam_base.as_deref(), tightbeam_profile),
        Action::Status => status(&base, cli),
        Action::Uninstall => uninstall(&base),
    }
}

fn status(base: &Path, cli: &Cli) -> Result<()> {
    let checked_codex = expects_codex(cli);
    if checked_codex {
        let program = codex_program().map_err(|error| {
            format!(
                "Automatic replies are unavailable: {error}. {}",
                read_hint(cli)
            )
        })?;
        println!("Codex executable: {}", program.display());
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
        if name == "codex" && !checked_codex {
            match codex_program() {
                Ok(program) => println!("Codex executable: {}", program.display()),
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
    if let Err(error) = pi::uninstall(base) {
        eprintln!("Could not remove the Harklight extension for Pi: {error}");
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
    base: &Path,
    client: AgentClient,
    connection: &Connection,
    account: &str,
    delivery: &WakeDelivery,
) -> Result<Delivery> {
    let mut attributed;
    let delivery = if let Some(team) = delivery
        .target
        .team
        .as_deref()
        .filter(|_| delivery.target.kind != "tightbeam-reference")
    {
        attributed = delivery.clone();
        let map = EnrolledIdentity::load_with_device_port(
            &connection.identity_dir,
            &connection.ca_file,
            connection.device_port,
        )
        .ok()
        .and_then(|identity| crate::teams::load_identity(&identity, team).ok());
        attributed.update = crate::teams::attribute(&delivery.update, map.as_ref());
        &attributed
    } else {
        delivery
    };
    let mut journal = journal(connection)?;
    if delivery.target.kind == "claude-channel" {
        return claude_channel::offer(&journal, &connection.device_id, delivery);
    }
    let op_id = match delivery.handoff {
        Some(op_id) => op_id,
        None => {
            if matches!(
                delivery.target.kind.as_str(),
                "tightbeam-wake" | "tightbeam-reference"
            ) {
                let (own, settling) = journal.own_wake_closure(delivery)?;
                if own {
                    journal.finish_wake(&delivery.event, false)?;
                    return Ok(Delivery::Done);
                }
                if settling {
                    return Err("A Harklight closure is still settling".into());
                }
            }
            match deliver(base, connection, account, delivery)? {
                Delivery::Waiting(wait) => return Ok(Delivery::Waiting(wait)),
                Delivery::Skipped => {
                    journal.finish_wake(&delivery.event, false)?;
                    return Ok(Delivery::Done);
                }
                Delivery::Done => {}
            }
            // Enqueuing a reference only tells the caller where to fetch the
            // reply. The remote reader confirms handoff after it takes it.
            let receipt = delivery.target.kind != "tightbeam-reference" && delivery.has_receipt();
            let Some(op_id) = journal.finish_wake(&delivery.event, receipt)? else {
                return Ok(Delivery::Done);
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
    Ok(Delivery::Done)
}

fn deliver(
    base: &Path,
    connection: &Connection,
    account: &str,
    delivery: &WakeDelivery,
) -> Result<Delivery> {
    match delivery.target.kind.as_str() {
        "tightbeam" => deliver_tightbeam(connection, account, delivery).map(|()| Delivery::Done),
        "tightbeam-wake" | "tightbeam-reference" => tightbeam::wake(connection, account, delivery),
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
                    .arg(format!(
                        "Harklight update for session {}:\n{}",
                        delivery.session, delivery.update
                    )),
            )?;
            Ok(Delivery::Done)
        }
        "pi" => pi::deliver(base, &connection.device_id, delivery),
        kind => Err(format!("Unknown Harklight wake target {kind}").into()),
    }
}

fn deliver_tightbeam(
    connection: &Connection,
    account: &str,
    delivery: &WakeDelivery,
) -> Result<()> {
    let data = &delivery.update["data"];
    let sender = data["sender"]
        .as_str()
        .or(delivery.sender.as_deref())
        .ok_or("Missing Harklight sender ID")?;
    let position = delivery.update["rev"]
        .as_u64()
        .ok_or("Missing Harklight feed position")?;
    let revision = data["request_revision"]
        .as_u64()
        .or_else(|| data["revision"].as_u64())
        .filter(|revision| *revision > 0);
    let mut envelope = json!({
        "version": 1,
        "connectionId": connection.device_id,
        "account": (account != account::DEFAULT).then_some(account),
        "sessionHandle": delivery.session,
        "opId": delivery.send_op,
        "senderId": sender,
        "itemId": data["item_id"],
        "requestRevision": revision,
        "eventId": delivery.event,
        "feedPosition": position.to_string(),
    });
    if delivery.update["kind"] == "entry" {
        envelope["entry"] = data.clone();
    } else if data["terminal"].is_object() {
        envelope["terminal"] = data["terminal"].clone();
    } else {
        envelope["terminal"] = data.clone();
    }
    let bytes = serde_json::to_vec(&envelope)?;
    let mut command = Command::new(&delivery.target.executable);
    if let Some(home) = &delivery.target.home {
        command.env("TIGHTBEAM_BASE_DIR", home);
    }
    let mut child = command
        .args([
            "harklight-capture",
            "--session",
            &delivery.target.conversation,
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .expect("piped capture stdin")
        .write_all(&bytes);
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("Tightbeam capture exited with {status}").into());
    }
    written?;
    Ok(())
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

struct DeliveryResult {
    target: Conversation,
    device: String,
    event: String,
    session: String,
    activity: i64,
    result: std::result::Result<Delivery, String>,
}

struct Waiting {
    target: Conversation,
    activity: i64,
    signal: WaitFor,
}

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
    let mut retry_after = HashMap::new();
    let mut waiting = HashMap::<(String, String), Waiting>::new();
    let (done, outcomes) = mpsc::channel::<DeliveryResult>();
    loop {
        let now = Instant::now();
        refused.retain(|_, (_, retry_at)| *retry_at > now);
        retry_after.retain(|_, retry_at| *retry_at > now);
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
        while let Ok(delivery) = outcomes.try_recv() {
            working.remove(&delivery.target);
            match delivery.result {
                Ok(Delivery::Done | Delivery::Skipped) => {}
                Ok(Delivery::Waiting(signal)) => {
                    waiting.insert(
                        (delivery.device, delivery.session),
                        Waiting {
                            target: delivery.target,
                            activity: delivery.activity,
                            signal,
                        },
                    );
                }
                Err(error) => {
                    eprintln!(
                        "Could not deliver Harklight update {}: {error}",
                        delivery.event
                    );
                    retry_after.insert((delivery.device, delivery.event), now + RETRY_DELAY);
                }
            }
        }
        let mut pending_sessions = HashSet::new();
        for (account, listener) in &listeners {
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
                // A Pi session file is itself the conversation identity, even
                // when it was opened with a different executable or profile.
                let (executable, home) = if route.kind == "pi" {
                    (PathBuf::new(), None)
                } else {
                    (route.executable.clone(), route.home.clone())
                };
                let target = (
                    route.kind.clone(),
                    executable,
                    home,
                    route.conversation.clone(),
                );
                let session = (device.clone(), delivery.session.clone());
                if let Some(wait) = waiting.get(&session) {
                    if wait.target == target
                        && wait.activity == delivery.activity
                        && !wait.signal.changed()
                    {
                        pending_sessions.insert(session);
                        continue;
                    }
                    waiting.remove(&session);
                }
                if retry_after.contains_key(&(device.clone(), delivery.event.clone()))
                    || !working.insert(target.clone())
                {
                    continue;
                }
                let done = done.clone();
                let client = listener.client.clone();
                let config = listener.config.clone();
                let base = base.to_path_buf();
                let account = account.clone();
                thread::spawn(move || {
                    let result = deliver_and_confirm(&base, client, &config, &account, &delivery)
                        .map_err(|error| error.to_string());
                    let _ = done.send(DeliveryResult {
                        target,
                        device: config.device_id,
                        event: delivery.event,
                        session: delivery.session,
                        activity: delivery.activity,
                        result,
                    });
                });
            }
        }
        waiting.retain(|session, _| pending_sessions.contains(session));
        thread::sleep(Duration::from_secs(1));
    }
}
