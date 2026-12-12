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
    time::Duration,
};

use clap::Subcommand;
use fs2::FileExt;
use harklight_agent::{
    account,
    config::{EnrolledIdentity, default_state_root},
    journal::{JournalStore, WakeDelivery, WakeTarget},
    v2::{AgentClient, feed},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Cli, identity_dir};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
    !cli.embedded && cli.account.as_deref() != Some("tightbeam")
}

pub(crate) fn send_target(cli: &Cli) -> Option<WakeTarget> {
    if !eligible(cli) {
        return None;
    }
    let conversation = env::var("CODEX_THREAD_ID")
        .ok()?
        .parse::<Uuid>()
        .ok()?
        .to_string();
    let base = root().ok()?;
    if !base.join("connections").is_dir() {
        return None;
    }
    if !base.join("connections").join(account_name(cli)).is_file()
        && let Err(error) = register(cli, &base)
    {
        eprintln!("Could not register the Harklight connection for replies: {error}");
        return None;
    }
    let executable = find_program("codex")?;
    Some(WakeTarget {
        kind: "codex".into(),
        conversation,
        executable,
        home: env::var_os("CODEX_HOME").map(PathBuf::from),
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

pub(crate) fn setup(cli: &Cli) {
    if eligible(cli)
        && let Err(error) = command(cli, &Action::Install)
    {
        eprintln!("Could not start the Harklight reply service: {error}");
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
        Action::Status => platform::status(),
        Action::Uninstall => uninstall(&base),
    }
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
    journal: Arc<JournalStore>,
    stop: Arc<AtomicBool>,
    feed: thread::JoinHandle<std::result::Result<(), feed::FeedError>>,
}

impl Listener {
    fn start(config: Connection) -> Result<Self> {
        let identity = EnrolledIdentity::load_with_device_port(
            &config.identity_dir,
            &config.ca_file,
            config.device_port,
        )?;
        if identity.device_id != config.device_id {
            return Err("The Harklight connection changed. Refresh it with setup.".into());
        }
        let client = AgentClient::new(identity)?;
        let journal = Arc::new(journal(&config)?);
        let stop = Arc::new(AtomicBool::new(false));
        let feed_journal = Arc::clone(&journal);
        let feed_stop = Arc::clone(&stop);
        let feed = thread::spawn(move || {
            feed::observe_connection(client, &feed_journal, &feed_stop, |update| {
                feed_journal
                    .capture_wake_update(update)
                    .map_err(io::Error::other)
            })
        });
        Ok(Self {
            config,
            journal,
            stop,
            feed,
        })
    }
}

fn deliver(delivery: &WakeDelivery) -> Result<()> {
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
                    .arg(format!(
                        "Harklight update for session {}:\n{}",
                        delivery.session, delivery.update
                    )),
            )?;
            Ok(())
        }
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
    Arc<JournalStore>,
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
    let mut failed = HashSet::new();
    let (done, outcomes) = mpsc::channel::<DeliveryResult>();
    loop {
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
                refused.insert(name, listener.config);
            } else if configured.is_some_and(|config| config.device_id != listener.config.device_id)
            {
                listener.journal.clear_wakes()?;
            }
        }
        if connections.is_empty() {
            return uninstall(base);
        }
        for (name, config) in connections {
            if listeners.contains_key(&name) || refused.get(&name) == Some(&config) {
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
                    refused.insert(name, config);
                }
            }
        }
        while let Ok((target, journal, device, event, result)) = outcomes.try_recv() {
            working.remove(&target);
            if let Err(error) = result.and_then(|()| {
                journal
                    .finish_wake(&event)
                    .map_err(|error| error.to_string())
            }) {
                eprintln!("Could not deliver Harklight update {event}: {error}");
                failed.insert((device, event));
            }
        }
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
                if failed.contains(&(device.clone(), delivery.event.clone()))
                    || !working.insert(target.clone())
                {
                    continue;
                }
                let done = done.clone();
                let journal = Arc::clone(&listener.journal);
                let device = device.clone();
                thread::spawn(move || {
                    let result = deliver(&delivery).map_err(|error| error.to_string());
                    let _ = done.send((target, journal, device, delivery.event, result));
                });
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}
