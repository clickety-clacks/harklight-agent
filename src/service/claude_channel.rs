use std::{
    env, fs, io,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::PathBuf,
};

use harklight_agent::journal::{JournalStore, WakeDelivery, WakeTarget};
use serde_json::json;
use uuid::Uuid;

use super::{
    Delivery, Result,
    readiness::{PathWatch, WaitFor},
};

pub(super) fn send_target() -> Option<WakeTarget> {
    let session = env::var("CLAUDE_CODE_SESSION_ID")
        .ok()?
        .parse::<Uuid>()
        .ok()?;
    if !fs::metadata(directory(session).join("channel.sock"))
        .ok()?
        .file_type()
        .is_socket()
    {
        return None;
    }
    Some(WakeTarget {
        team: None,
        scope: None,
        kind: "claude-channel".into(),
        conversation: session.to_string(),
        executable: PathBuf::new(),
        home: None,
        cwd: None,
    })
}

pub(super) fn offer(
    journal: &JournalStore,
    device: &str,
    delivery: &WakeDelivery,
) -> Result<Delivery> {
    let session: Uuid = delivery.target.conversation.parse()?;
    let directory = directory(session);
    let address = directory.join("channel.sock");
    let watch = PathWatch::socket(address.clone());
    let id = format!("{device}/{}", delivery.event);
    let mut bytes = serde_json::to_vec(&json!({
        "id": id,
        "session": delivery.session,
        "update": delivery.update,
    }))?;
    bytes.push(b'\n');
    // A plugin that confirms replies also listens here. It answers with the
    // reply's ID once the reply has started a turn in Claude Code, so the reply
    // stays pending, and is offered again with the same ID, until then.
    match UnixStream::connect(directory.join("confirmed.sock")) {
        Ok(socket) => {
            confirmed(socket, &bytes, &id)?;
            journal.record_channel_offer(&delivery.event)?;
            return Ok(Delivery::Done);
        }
        Err(error) if unavailable(&error) => {}
        Err(error) => return Err(error.into()),
    }
    let mut socket = match UnixStream::connect(address) {
        Ok(socket) => socket,
        Err(error) if unavailable(&error) => {
            return Ok(Delivery::Waiting(WaitFor::Channel(watch)));
        }
        Err(error) => return Err(error.into()),
    };
    // An earlier plugin confirms nothing, and a successful write cannot prove
    // Claude took the notification. Keep the reply pending and avoid replaying
    // an offer that may already have arrived.
    if journal.record_channel_offer(&delivery.event)?
        && let Err(error) = socket.write_all(&bytes)
    {
        // The line never arrived whole, so this offer can be made again.
        journal.withdraw_channel_offer(&delivery.event)?;
        return Err(error.into());
    }
    Ok(Delivery::Done)
}

fn confirmed(mut socket: UnixStream, bytes: &[u8], id: &str) -> io::Result<()> {
    socket.write_all(bytes)?;
    let mut answer = String::new();
    BufReader::new(socket).read_line(&mut answer)?;
    if answer.trim_end() != id {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Claude Code closed the conversation before the reply started a turn.",
        ));
    }
    Ok(())
}

fn unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn directory(session: Uuid) -> PathBuf {
    PathBuf::from(format!("/tmp/harklight-claude-{session}"))
}
