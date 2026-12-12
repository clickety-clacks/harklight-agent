use std::{
    env, fs, io,
    io::Write,
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::PathBuf,
};

use harklight_agent::journal::{JournalStore, WakeDelivery, WakeTarget};
use serde_json::json;
use uuid::Uuid;

use super::Result;

pub(super) fn send_target() -> Option<WakeTarget> {
    let session = env::var("CLAUDE_CODE_SESSION_ID")
        .ok()?
        .parse::<Uuid>()
        .ok()?;
    if !fs::metadata(socket_path(session))
        .ok()?
        .file_type()
        .is_socket()
    {
        return None;
    }
    Some(WakeTarget {
        kind: "claude-channel".into(),
        conversation: session.to_string(),
        executable: PathBuf::new(),
        home: None,
        cwd: None,
    })
}

pub(super) fn offer(journal: &JournalStore, device: &str, delivery: &WakeDelivery) -> Result<bool> {
    let session: Uuid = delivery.target.conversation.parse()?;
    let mut socket = match UnixStream::connect(socket_path(session)) {
        Ok(socket) => socket,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    };
    let mut bytes = serde_json::to_vec(&json!({
        "id": format!("{device}/{}", delivery.event),
        "session": delivery.session,
        "update": delivery.update,
    }))?;
    bytes.push(b'\n');
    // A successful write cannot prove Claude took the notification. Keep the
    // reply pending and avoid replaying an offer that may already have arrived.
    if journal.record_channel_offer(&delivery.event)? {
        socket.write_all(&bytes)?;
    }
    Ok(true)
}

fn socket_path(session: Uuid) -> PathBuf {
    PathBuf::from(format!("/tmp/harklight-claude-{session}/channel.sock"))
}
