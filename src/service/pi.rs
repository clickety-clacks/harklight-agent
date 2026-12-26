use std::{
    env, fs, io,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use harklight_agent::journal::{WakeDelivery, WakeTarget};
use serde_json::Value;
use sha2::Digest;
use uuid::Uuid;

use super::{
    Delivery, Result, find_program,
    readiness::{PathWatch, PiProcess, WaitFor},
    run_command,
};

const EXTENSION: &str = "harklight-replies.js";
const SOURCE: &str = include_str!("../../vendor/pi/harklight.js");
const PREFIX: &str = "// Installed by Harklight Agent setup.\n";

pub(super) fn profile() -> Option<PathBuf> {
    env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".pi/agent")))
}

pub(crate) fn available_profile() -> Option<PathBuf> {
    profile().filter(|path| path.is_dir() || find_program("pi").is_some())
}

pub(super) fn send_target() -> Option<WakeTarget> {
    let Some(file) = env::var_os("PI_SESSION_FILE").map(PathBuf::from) else {
        eprintln!("Automatic Harklight replies need a saved Pi session.");
        return None;
    };
    let Some(executable) = find_program("pi") else {
        eprintln!("Automatic Harklight replies are unavailable because pi is not on PATH.");
        return None;
    };
    let cwd = fs::File::open(&file)
        .ok()
        .and_then(|file| BufReader::new(file).lines().next()?.ok())
        .and_then(|header| serde_json::from_str::<Value>(&header).ok())
        .and_then(|header| header["cwd"].as_str().map(PathBuf::from))
        .or_else(|| env::current_dir().ok());
    Some(WakeTarget {
        team: None,
        scope: None,
        kind: "pi".into(),
        executable,
        conversation: file.into_os_string().into_string().ok()?,
        home: profile(),
        cwd,
    })
}

fn socket_directory(base: &Path) -> PathBuf {
    // A deeply nested state directory can exceed the Unix socket path length.
    let hash = hex::encode(sha2::Sha256::digest(base.as_os_str().as_encoded_bytes()));
    Path::new("/tmp").join(format!("harklight-pi-{}", &hash[..24]))
}

fn installed_extensions(base: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(base.join("pi-extensions")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    entries
        .map(|entry| Ok(serde_json::from_slice(&fs::read(entry?.path())?)?))
        .collect()
}

pub(super) fn install(base: &Path) -> Result<()> {
    let mut paths = installed_extensions(base)?;
    if let Some(profile) = available_profile() {
        let path = profile.join("extensions").join(EXTENSION);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
        .iter()
        .try_for_each(|path| install_extension(base, path))
}

fn install_extension(base: &Path, path: &Path) -> Result<()> {
    let directory = path.parent().expect("Pi extension path has a parent");
    if fs::read_to_string(path).is_ok_and(|text| !text.starts_with(PREFIX)) {
        return Err(format!("{} already exists", path.display()).into());
    }
    let socket_directory = socket_directory(base);
    let source = SOURCE.replace(
        "__HARKLIGHT_SOCKET_DIR__",
        &serde_json::to_string(&socket_directory)?,
    );
    if fs::read_to_string(path).ok().as_deref() != Some(&source) {
        fs::create_dir_all(directory)?;
        let temporary = directory.join(format!(".harklight-{}", Uuid::new_v4()));
        fs::write(&temporary, source)?;
        fs::rename(temporary, path)?;
    }
    let installed = base.join("pi-extensions");
    fs::create_dir_all(&installed)?;
    let key = hex::encode(sha2::Sha256::digest(path.as_os_str().as_encoded_bytes()));
    fs::write(installed.join(key), serde_json::to_vec(path)?)?;
    Ok(())
}

pub(super) fn uninstall(base: &Path) -> Result<()> {
    for path in installed_extensions(base)? {
        if fs::read_to_string(&path).is_ok_and(|text| text.starts_with(PREFIX)) {
            fs::remove_file(path)?;
        }
    }
    match fs::remove_dir_all(socket_directory(base)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn deliver(base: &Path, connection: &str, delivery: &WakeDelivery) -> Result<Delivery> {
    let id = format!("{connection}/{}", delivery.event);
    let hash = hex::encode(sha2::Sha256::digest(
        delivery.target.conversation.as_bytes(),
    ));
    let directory = socket_directory(base);
    let address = directory.join(&hash[..20]);
    let receiver = PathWatch::socket(address.clone());
    let socket = match UnixStream::connect(&address) {
        Ok(socket) => socket,
        Err(error) if receiver_unavailable(&error) => {
            return resume_if_closed(&directory, &address, receiver, delivery, &id);
        }
        Err(error) => return Err(error.into()),
    };
    let mut bytes = serde_json::to_vec(&serde_json::json!({
        "id": id,
        "session": delivery.session,
        "update": delivery.update,
    }))?;
    bytes.push(b'\n');
    match offer(socket, &bytes, &id) {
        Ok(()) => Ok(Delivery::Done),
        Err(error) => {
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
            ) {
                // A connection can close even when the extension still listens.
                // Recheck the endpoint before deciding the receiver is unavailable.
                let receiver = PathWatch::socket(address.clone());
                if UnixStream::connect(&address).is_err_and(|error| receiver_unavailable(&error)) {
                    return resume_if_closed(&directory, &address, receiver, delivery, &id);
                }
            }
            Err(error.into())
        }
    }
}

fn receiver_unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn offer(mut socket: UnixStream, bytes: &[u8], id: &str) -> io::Result<()> {
    socket.write_all(bytes)?;
    let mut response = String::new();
    if BufReader::new(socket).read_line(&mut response)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Pi closed before accepting the Harklight update.",
        ));
    }
    if response.trim_end() != id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Pi closed before accepting the Harklight update.",
        ));
    }
    Ok(())
}

// Pi's default CLI replaces its process name with "pi". A process without
// a live extension registration could own any saved file, so do not resume
// a conversation until every running Pi is accounted for.
fn blocking_pi(directory: &Path, address: &Path) -> Result<Option<PiProcess>> {
    let snapshot = Command::new("ps")
        .args([
            "-x", "-o", "pid=", "-o", "stat=", "-o", "comm=", "-o", "args=",
        ])
        .output()?;
    if !snapshot.status.success() {
        return Err("Could not establish which Pi conversations are open.".into());
    }
    for line in String::from_utf8(snapshot.stdout)?.lines() {
        let mut fields = line.split_whitespace();
        let (Some(pid), Some(status), Some(command), Some(program)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("Could not read the Pi process listing.".into());
        };
        if status.starts_with('Z') {
            continue;
        }
        let is_pi = |name: &str| Path::new(name).file_name().is_some_and(|file| file == "pi");
        if !is_pi(command)
            && !is_pi(program)
            && !fields
                .next()
                .is_some_and(|script| is_pi(script) || script.contains("/pi-coding-agent/"))
        {
            continue;
        }
        let registration = directory.join(format!("{pid}.session"));
        let registration_watch = PathWatch::file(registration.clone());
        let socket = fs::read_to_string(registration)
            .ok()
            .map(|name| directory.join(name));
        let socket_watch = socket.clone().map(PathWatch::socket);
        if socket.as_deref().is_none_or(|socket| {
            socket == address
                || !fs::metadata(socket).is_ok_and(|meta| meta.file_type().is_socket())
        }) {
            let pid = pid.parse::<libc::pid_t>()?;
            if pid <= 0 {
                return Err("Could not read the Pi process ID.".into());
            }
            return Ok(Some(PiProcess {
                pid,
                registration: registration_watch,
                socket: socket_watch,
            }));
        }
    }
    Ok(None)
}

fn resume_if_closed(
    directory: &Path,
    address: &Path,
    receiver: PathWatch,
    delivery: &WakeDelivery,
    id: &str,
) -> Result<Delivery> {
    let target = &delivery.target;
    let file = Path::new(&target.conversation);
    let header = format!("Harklight update {id} for session {}:", delivery.session);
    match saved_delivery(file, id, &header)? {
        SavedDelivery::Recorded => return Ok(Delivery::Done),
        SavedDelivery::Missing => {
            return Ok(Delivery::Waiting(WaitFor::PiSessionFile {
                receiver,
                file: file.into(),
            }));
        }
        SavedDelivery::Pending => {}
    }
    if let Some(process) = blocking_pi(directory, address)? {
        return Ok(Delivery::Waiting(WaitFor::Pi { receiver, process }));
    }

    let mut command = Command::new(&target.executable);
    if let Some(path) = &target.home {
        command.arg("--agent-dir").arg(path);
    }
    if let Some(path) = &target.cwd {
        command.current_dir(path);
    }
    let result = run_command(
        command
            .args(["--session", &target.conversation, "--print", "--"])
            .arg(format!("{header}\n{}", delivery.update))
            .stdout(Stdio::null()),
    );
    match saved_delivery(file, id, &header)? {
        SavedDelivery::Recorded => Ok(Delivery::Done),
        SavedDelivery::Missing => Ok(Delivery::Waiting(WaitFor::PiSessionFile {
            receiver,
            file: file.into(),
        })),
        SavedDelivery::Pending => {
            result?;
            Err("Pi exited before recording the Harklight update.".into())
        }
    }
}

enum SavedDelivery {
    Recorded,
    Pending,
    Missing,
}

fn saved_delivery(path: &Path, id: &str, header: &str) -> io::Result<SavedDelivery> {
    // Opening the exact JSONL also prevents Pi from creating a new session
    // when the original file has disappeared.
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SavedDelivery::Missing),
        Err(error) => return Err(error),
    };
    for line in BufReader::new(file).lines() {
        let Ok(entry) = serde_json::from_str::<Value>(&line?) else {
            // A concurrently appended record can have an incomplete last line.
            continue;
        };
        if entry["type"] == "custom_message"
            && entry["customType"] == "harklight"
            && entry["details"]["id"] == id
        {
            return Ok(SavedDelivery::Recorded);
        }
        let message = &entry["message"];
        if entry["type"] == "message" && message["role"] == "user" {
            let content = &message["content"];
            let text = content.as_str().or_else(|| content[0]["text"].as_str());
            if text.and_then(|text| text.lines().next()) == Some(header) {
                return Ok(SavedDelivery::Recorded);
            }
        }
    }
    Ok(SavedDelivery::Pending)
}
