use std::{
    env, fs, io,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use harklight_agent::journal::{WakeDelivery, WakeTarget};
use serde_json::Value;
use sha2::Digest;
use uuid::Uuid;

use super::{Result, find_program, run_command};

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
    let file = PathBuf::from(env::var_os("PI_SESSION_FILE")?);
    let working_directory = fs::File::open(&file)
        .ok()
        .and_then(|file| BufReader::new(file).lines().next()?.ok())
        .and_then(|header| serde_json::from_str::<Value>(&header).ok())
        .and_then(|header| header["cwd"].as_str().map(PathBuf::from))
        .or_else(|| env::current_dir().ok());
    Some(WakeTarget {
        kind: "pi".into(),
        executable: find_program("pi")?,
        conversation: file.into_os_string().into_string().ok()?,
        home: profile(),
        working_directory,
    })
}

fn socket_directory(base: &Path) -> PathBuf {
    // A deeply nested state directory can exceed the Unix socket path length.
    let hash = hex::encode(sha2::Sha256::digest(base.as_os_str().as_encoded_bytes()));
    Path::new("/tmp").join(format!("harklight-pi-{}", &hash[..24]))
}

pub(super) fn install(base: &Path) -> Result<()> {
    let Some(profile) = available_profile() else {
        return Ok(());
    };
    let directory = profile.join("extensions");
    let path = directory.join(EXTENSION);
    if fs::read_to_string(&path).is_ok_and(|text| !text.starts_with(PREFIX)) {
        return Err(format!("{} already exists", path.display()).into());
    }
    let socket_directory = socket_directory(base);
    let source = SOURCE.replace(
        "__HARKLIGHT_SOCKET_DIR__",
        &serde_json::to_string(&socket_directory)?,
    );
    fs::create_dir_all(&directory)?;
    let temporary = directory.join(format!(".harklight-{}", Uuid::new_v4()));
    fs::write(&temporary, source)?;
    fs::rename(temporary, &path)?;
    let installed = base.join("pi-extensions");
    fs::create_dir_all(&installed)?;
    let key = hex::encode(sha2::Sha256::digest(path.as_os_str().as_encoded_bytes()));
    fs::write(installed.join(key), serde_json::to_vec(&path)?)?;
    Ok(())
}

pub(super) fn uninstall(base: &Path) -> Result<()> {
    let paths = match fs::read_dir(base.join("pi-extensions")) {
        Ok(paths) => paths,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in paths {
        let path: PathBuf = serde_json::from_slice(&fs::read(entry?.path())?)?;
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

pub(super) fn deliver(base: &Path, connection: &str, delivery: &WakeDelivery) -> Result<()> {
    let hash = hex::encode(sha2::Sha256::digest(
        delivery.target.conversation.as_bytes(),
    ));
    let address = socket_directory(base).join(&hash[..20]);
    let mut socket = match UnixStream::connect(address) {
        Ok(socket) => socket,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return resume(delivery);
        }
        Err(error) => return Err(error.into()),
    };
    let id = format!("{connection}/{}", delivery.event);
    serde_json::to_writer(
        &mut socket,
        &serde_json::json!({
            "id": id,
            "session": delivery.session,
            "update": delivery.update,
        }),
    )?;
    socket.write_all(b"\n")?;
    let mut response = String::new();
    BufReader::new(socket).read_line(&mut response)?;
    if response.trim_end() == id {
        Ok(())
    } else {
        Err("Pi closed before accepting the Harklight update.".into())
    }
}

fn resume(delivery: &WakeDelivery) -> Result<()> {
    let target = &delivery.target;
    // Pi treats a non-existent --session path as a new session.
    fs::metadata(&target.conversation)?;
    let mut command = Command::new(&target.executable);
    if let Some(path) = &target.home {
        command.arg("--agent-dir").arg(path);
    }
    if let Some(path) = &target.working_directory {
        command.current_dir(path);
    }
    run_command(
        command
            .args(["--session", &target.conversation, "--print", "--"])
            .arg(format!(
                "Harklight update for session {}:\n{}",
                delivery.session, delivery.update
            ))
            .stdout(Stdio::null()),
    )
}
