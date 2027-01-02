use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error as _,
    io::{self, BufRead, BufReader},
    thread,
    time::Duration,
};

use reqwest::{
    Url,
    blocking::{Client, RequestBuilder, Response},
    header::{ACCEPT, CONTENT_TYPE},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::journal::{JournalError, JournalStore};

use super::{API_VERSION_HEADER, AgentClient, V2Error, header, versions};

mod delivery;
pub mod pending;
use delivery::{baseline_replay, delivery_baseline};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Change {
    pub rev: u64,
    pub kind: String,
    pub data: Value,
    /// The sender ID that started the conversation (owner-declared reads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Whether this reader owns the conversation (owner-declared reads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned: Option<bool>,
}

/// An owner declaration: the sender IDs (or `prefix*`) whose conversations
/// this reader owns and acknowledges, and the ones it hears. Each list is
/// deduplicated and sorted, so the same declaration is one journal scope.
#[derive(Debug, Clone, Serialize)]
pub struct Owners {
    owner: Vec<String>,
    filter_owner: Vec<String>,
}

impl Owners {
    pub fn new(owner: &[String], filter_owner: &[String]) -> Self {
        let canonical = |list: &[String]| {
            let set: BTreeSet<_> = list.iter().cloned().collect();
            set.into_iter().collect()
        };
        Self {
            owner: canonical(owner),
            filter_owner: canonical(filter_owner),
        }
    }
}

/// The journal scope of a reader: its session filter (empty for all
/// sessions), and for an owner-declared reader a digest of its declaration,
/// whose account-wide cursor must not mix with another declaration's.
#[cfg(test)]
pub(crate) fn journal_scope(session: Option<Uuid>, owners: Option<&Owners>) -> String {
    journal_scope_in(session, owners, "")
}

/// As `journal_scope`, with the shared mode (`""`, `shared` or `groups`) of
/// an owner-declared reader, whose account feed differs by mode.
pub(crate) fn journal_scope_in(
    session: Option<Uuid>,
    owners: Option<&Owners>,
    mode: &str,
) -> String {
    let scope = session.map(|id| id.to_string()).unwrap_or_default();
    match owners {
        None => scope,
        Some(owners) => {
            let declaration = serde_json::to_vec(owners).expect("owner lists serialize");
            let digest = hex::encode(Sha256::digest(declaration));
            match mode {
                "" => format!("{scope}:owners:{digest}"),
                mode => format!("{scope}:owners:{mode}:{digest}"),
            }
        }
    }
}

/// Change kinds this build understands. Anything else is a live-update kind
/// from a newer Server: it is skipped with a note on stderr, never fatal.
/// `acknowledged` was `seen` before the pin; `seen` still arrives when
/// `HARKLIGHT_API_VERSION` asks for an earlier version.
fn known_change_kind(kind: &str) -> bool {
    matches!(kind, "message" | "entry" | "advisory" | "answer") || shared_change_kind(kind)
}

/// Change kinds a feed carries only for shared items.
fn shared_change_kind(kind: &str) -> bool {
    matches!(kind, "acknowledged" | "seen" | "answer")
}

fn skipped_kind_notice(kind: &str) {
    eprintln!(
        "harklight-agent: skipped unknown live-update kind \"{kind}\"; upgrade harklight-agent to receive it"
    );
}

impl Change {
    pub(crate) fn resource_key(&self) -> Result<String, FeedError> {
        let id = match self.kind.as_str() {
            "message" => self.data["item_id"].as_str(),
            "entry" => self.data["entry_id"].as_str(),
            "advisory" => self.data["advisory"]["advisory_id"].as_str(),
            "acknowledged" | "seen" => self.data["event_id"].as_str(),
            "answer" => self.data["answer_id"].as_str(),
            _ => None,
        };
        let id = id
            .filter(|id| !id.is_empty())
            .ok_or(FeedError::InvalidChange)?;
        if self.rev == 0 || !self.data.is_object() {
            return Err(FeedError::InvalidChange);
        }
        if matches!(self.kind.as_str(), "message" | "entry") && self.data["rev"] != self.rev {
            return Err(FeedError::InvalidChange);
        }
        Ok(format!("{}:{id}", self.kind))
    }
}

#[derive(Deserialize)]
struct Batch {
    rev: u64,
    changes: Vec<Change>,
    more: bool,
}

#[derive(Clone, Copy)]
pub enum Start {
    Journal,
    After(u64),
    AfterUntilExpired(u64),
    Snapshot,
}

#[derive(Clone, Copy)]
pub enum Mode {
    Read,
    Follow,
    Next,
    Focus,
}

#[derive(Debug, Error)]
pub enum FeedError {
    #[error(transparent)]
    Api(#[from] V2Error),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error("cursor_expired at revision {rev}")]
    CursorExpired { rev: u64 },
    #[error("invalid agent change or cursor")]
    InvalidChange,
    #[error("invalid agent snapshot")]
    InvalidSnapshot,
    #[error("agent feed closed: {0}")]
    Closed(String),
    #[error("internal_error (Request-Id {request_id:?})")]
    InternalClosing { request_id: Option<String> },
    #[error("could not emit agent feed output: {0}")]
    Output(io::Error),
    #[error("the Server does not support owner declarations")]
    OwnersUnsupported,
    #[error("this Harklight Server is too old for automatic replies. Upgrade the Server")]
    ObservationUnsupported,
}

impl FeedError {
    pub fn is_revoked(&self) -> bool {
        matches!(self, Self::Closed(reason) if reason == "revoked")
            || matches!(self, Self::Api(V2Error::Http { status: 401, token: Some(token), .. }) if token == "unauthorized")
    }

    pub fn is_internal_error(&self) -> bool {
        match self {
            Self::InternalClosing { .. } => true,
            Self::Api(error) => error.is_internal_error(),
            _ => false,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::OwnersUnsupported => 5,
            Self::Api(V2Error::Http {
                token: Some(token), ..
            }) if token == "unsupported" => 5,
            Self::CursorExpired { .. }
            | Self::Closed(_)
            | Self::Api(V2Error::Http {
                status: 400..=499, ..
            }) => 2,
            _ => 1,
        }
    }

    pub fn machine_result(&self) -> Option<Value> {
        match self {
            Self::OwnersUnsupported => {
                Some(json!({"kind":"unsupported","operation":"owner_declaration"}))
            }
            _ => None,
        }
    }
}

impl AgentClient {
    /// Read the account-wide feed, owning and hearing the declared senders.
    pub fn with_owners(mut self, owners: Owners) -> Self {
        self.owners = Some(owners);
        self
    }

    /// An owner-declared reader POSTs its declaration to the feed routes.
    fn feed_request(&self, client: &Client, url: Url) -> RequestBuilder {
        match &self.owners {
            Some(owners) => client.post(url).json(owners),
            None => match &self.listening_sessions {
                Some(sessions) if url.path().ends_with("/agent/changes") =>
                    client.post(url).json(&json!({"listening_sessions": sessions})),
                _ => client.get(url),
            },
        }
    }

    fn declared<T>(&self, result: Result<T, V2Error>) -> Result<T, FeedError> {
        match result {
            Err(V2Error::Http {
                status: 404,
                token: Some(token),
                ..
            }) if self.owners.is_some() && token == "not_found" => {
                Err(FeedError::OwnersUnsupported)
            }
            result => Ok(result?),
        }
    }

    pub fn with_ack2(mut self, ack2: bool) -> Self {
        self.ack2 = ack2;
        self
    }

    /// Ask the Server to include focus events on the live feed (focus=1).
    pub fn with_focus(mut self, focus: bool) -> Self {
        self.focus = focus;
        self
    }

    fn delivery_request(
        &self,
        request: reqwest::blocking::RequestBuilder,
        ack2: bool,
    ) -> reqwest::blocking::RequestBuilder {
        if self.observe {
            request.header("Harklight-Ack2", "observe")
        } else if ack2 {
            request.header("Harklight-Ack2", "true")
        } else {
            request
        }
    }

    fn continuation_request(
        &self,
        request: reqwest::blocking::RequestBuilder,
    ) -> reqwest::blocking::RequestBuilder {
        match &self.continuation {
            Some(token) => request.header("Harklight-Continuation", token),
            None => request,
        }
    }

    fn change_batch(
        &self,
        session: Option<Uuid>,
        after: u64,
        ack2: bool,
    ) -> Result<Batch, FeedError> {
        let mut url = self.url(&["agent", "changes"])?;
        url.query_pairs_mut()
            .append_pair("after", &after.to_string());
        if let Some(session) = session {
            url.query_pairs_mut()
                .append_pair("session", &session.to_string());
        }
        let request = self
            .feed_request(&self.client, url)
            .header(ACCEPT, "application/json");
        let value = self.declared(
            self.read_json(self.continuation_request(self.delivery_request(request, ack2))),
        )?;
        let batch: Batch = serde_json::from_value(value).map_err(|_| FeedError::InvalidChange)?;
        let mut batch = batch;
        let mut previous = after;
        for change in &batch.changes {
            if !known_change_kind(&change.kind) {
                if change.rev <= previous || change.rev > batch.rev {
                    return Err(FeedError::InvalidChange);
                }
                previous = change.rev;
                continue;
            }
            change.resource_key()?;
            if !self.shared && shared_change_kind(&change.kind) {
                return Err(FeedError::InvalidChange);
            }
            if change.rev <= previous || change.rev > batch.rev {
                return Err(FeedError::InvalidChange);
            }
            previous = change.rev;
        }
        if batch.rev < after || (batch.more && batch.rev == after) {
            return Err(FeedError::InvalidChange);
        }
        batch.changes.retain(|change| {
            let known = known_change_kind(&change.kind);
            if !known {
                skipped_kind_notice(&change.kind);
            }
            known
        });
        Ok(batch)
    }

    fn open_changes(
        &self,
        stream_client: &reqwest::blocking::Client,
        session: Option<Uuid>,
        after: u64,
        ack2: bool,
    ) -> Result<EventStream, FeedError> {
        let mut url = self.url(&["agent", "changes"])?;
        if let Some(session) = session {
            url.query_pairs_mut()
                .append_pair("session", &session.to_string());
        }
        if self.focus {
            url.query_pairs_mut().append_pair("focus", "1");
        }
        let request = self
            .feed_request(stream_client, url)
            .header(ACCEPT, "text/event-stream")
            .header("Last-Event-ID", after.to_string());
        let response = self.declared(
            self.send_checked(self.continuation_request(self.delivery_request(request, ack2))),
        )?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if content_type.split(';').next() != Some("text/event-stream") {
            return Err(V2Error::InvalidResponse {
                request_id: header(&response, "Request-Id").map(str::to_owned),
            }
            .into());
        }
        Ok(EventStream {
            request_id: header(&response, "Request-Id").map(str::to_owned),
            maps: versions::maps_reply(header(&response, API_VERSION_HEADER)),
            shared: self.shared,
            declared: self.owners.is_some(),
            reader: BufReader::new(response),
        })
    }

    fn delivery_page(
        &self,
        session: Option<Uuid>,
        page: Option<&str>,
        ack2: bool,
    ) -> Result<Value, FeedError> {
        let mut url = self.url(&["agent", "delivery-baseline"])?;
        if let Some(session) = session {
            url.query_pairs_mut()
                .append_pair("session", &session.to_string());
        }
        // An owner-declared reader carries the page token in its body.
        let request = match (&self.owners, page) {
            (Some(owners), Some(page)) => {
                let mut body = serde_json::to_value(owners).expect("owner lists serialize");
                body["page"] = page.into();
                self.client.post(url).json(&body)
            }
            (None, Some(page)) => {
                url.query_pairs_mut().append_pair("page", page);
                self.feed_request(&self.client, url)
            }
            (_, None) => self.feed_request(&self.client, url),
        }
        .header(ACCEPT, "application/json");
        self.declared(self.read_json(self.delivery_request(request, ack2)))
    }
}

struct EventStream {
    shared: bool,
    /// The stream is in a version before the pin and is mapped to it.
    maps: bool,
    declared: bool,
    reader: BufReader<Response>,
    request_id: Option<String>,
}

enum Event {
    Change(Change),
    Focus(Value),
    Heartbeat,
    Closing {
        reason: String,
        message: Option<String>,
    },
    /// An event kind this build does not know; carries its revision when it
    /// had one so the cursor can move past it.
    Skipped(Option<u64>),
}

impl EventStream {
    fn next(&mut self) -> Result<Option<Event>, FeedError> {
        let mut event = String::new();
        let mut id = None;
        let mut data = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            match self.reader.read_line(&mut line) {
                Ok(0) | Err(_) => return Ok(None),
                Ok(_) => {}
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if data.is_empty() {
                    event.clear();
                    id = None;
                    continue;
                }
                let mut data: Value =
                    serde_json::from_str(&data.join("\n")).map_err(|_| FeedError::InvalidChange)?;
                let parsed = match (event.as_str(), id) {
                    ("focus", None) if data["focus"].is_object() => Event::Focus(data),
                    ("heartbeat", None) => Event::Heartbeat,
                    ("closing", None) => Event::Closing {
                        reason: data["reason"]
                            .as_str()
                            .ok_or(FeedError::InvalidChange)?
                            .to_owned(),
                        message: data["message"].as_str().map(str::to_owned),
                    },
                    (kind, Some(rev))
                        if matches!(kind, "message" | "entry" | "advisory")
                            || (self.shared && shared_change_kind(kind)) =>
                    {
                        // An owner-declared feed carries the change's owner
                        // and owned members beside its data.
                        let (owner, owned) = match data.as_object_mut() {
                            Some(object) if self.declared => (
                                object
                                    .remove("owner")
                                    .and_then(|owner| owner.as_str().map(str::to_owned)),
                                object.remove("owned").and_then(|owned| owned.as_bool()),
                            ),
                            _ => (None, None),
                        };
                        let (kind, data) = if self.maps {
                            versions::event(event, rev, data)
                        } else {
                            (event, data)
                        };
                        let change = Change {
                            rev,
                            kind,
                            data,
                            owner,
                            owned,
                        };
                        change.resource_key()?;
                        Event::Change(change)
                    }
                    (kind, id)
                        if !matches!(
                            kind,
                            "focus" | "heartbeat" | "closing" | "message" | "entry" | "advisory"
                        ) && !shared_change_kind(kind) =>
                    {
                        skipped_kind_notice(kind);
                        Event::Skipped(id)
                    }
                    _ => return Err(FeedError::InvalidChange),
                };
                return Ok(Some(parsed));
            }
            let Some((field, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => event = value.to_owned(),
                "id" => id = Some(value.parse().map_err(|_| FeedError::InvalidChange)?),
                "data" => data.push(value.to_owned()),
                _ => {}
            }
        }
    }
}

pub fn run(
    client: &AgentClient,
    journal: &JournalStore,
    session: Option<Uuid>,
    start: Start,
    mode: Mode,
    output: impl FnMut(&Value) -> io::Result<()>,
) -> Result<(), FeedError> {
    run_inner(client, journal, session, start, mode, None, output)
}

/// Follow one enrolled connection without marking any reply as served.
pub fn observe_connection(
    mut client: AgentClient,
    journal: &JournalStore,
    stop: &AtomicBool,
    output: impl FnMut(&Value) -> io::Result<()>,
) -> Result<(), FeedError> {
    check_observation(&client)?;
    let capabilities = client.capabilities()?;
    if capabilities["groups"] == true {
        client = client.with_groups();
    } else if capabilities["shared_messages"] == true {
        client = client.with_shared();
    }
    client.observe = true;
    if capabilities["features"]["reply_session_listening"] == true {
        client.listening_sessions = Some(journal.wake_sessions()?);
    }
    run_inner(
        &client,
        journal,
        None,
        Start::Journal,
        Mode::Follow,
        Some(stop),
        output,
    )
}

pub fn check_observation(client: &AgentClient) -> Result<(), FeedError> {
    let request = client
        .client
        .get(client.url(&["agent", "delivery-baseline"])?)
        .header(ACCEPT, "application/json")
        .header("Harklight-Ack2", "observe");
    let response = match client.send_checked(request) {
        Err(V2Error::Http {
            field: Some(field), ..
        }) if field == "harklight_ack2" => {
            return Err(FeedError::ObservationUnsupported);
        }
        result => result?,
    };
    if header(&response, "Harklight-Ack2") != Some("observe") {
        return Err(FeedError::ObservationUnsupported);
    }
    Ok(())
}

fn run_inner(
    client: &AgentClient,
    journal: &JournalStore,
    session: Option<Uuid>,
    start: Start,
    mode: Mode,
    stop: Option<&AtomicBool>,
    mut output: impl FnMut(&Value) -> io::Result<()>,
) -> Result<(), FeedError> {
    let stopped = || stop.is_some_and(|stop| stop.load(Ordering::Relaxed));
    // The blocking transport applies this timeout to each response read.
    // Healthy feeds carry a heartbeat well within it.
    let stream_timeout = Some(Duration::from_secs(60));
    let mut stream_client = if matches!(mode, Mode::Read) {
        None
    } else {
        Some(client.identity.device_client_with_timeout(stream_timeout)?)
    };
    let shared_mode = if client.groups {
        "groups"
    } else if client.shared {
        "shared"
    } else {
        ""
    };
    let scope = if client.observe {
        format!("service:observation:{shared_mode}")
    } else {
        journal_scope_in(session, client.owners.as_ref(), shared_mode)
    };
    let uses_journal = matches!(start, Start::Journal) && !matches!(mode, Mode::Focus);
    let saved = if uses_journal {
        journal.v2_feed_cursor(&scope)?
    } else {
        None
    };
    let stop_on_expired = matches!(start, Start::AfterUntilExpired(_));
    let mut cursor = match start {
        Start::After(rev) | Start::AfterUntilExpired(rev) => Some(rev),
        _ => saved,
    };
    let mut baseline_reason = "first_contact";
    // Keep the namespace used by earlier Agent-owned attempts.
    let baseline_key = format!(
        "delivery-baseline:{}:{scope}:journal",
        client.server_binding()
    );
    let mut checkpoint = saved;
    let mut retry = FeedRetry::new(mode);
    retry.observe = client.observe;
    let mut client = client.clone();
    let focus_only = matches!(mode, Mode::Focus);
    if uses_journal && journal.delivery_attempt(&baseline_key)?.is_some() {
        cursor = None;
    }
    // An observation baseline includes the pending shared turns and provides
    // the Server's continuation token for this connection and capability.
    if client.observe && client.shared && uses_journal {
        cursor = None;
    }
    if focus_only {
        // Focus discards every change it is served, so it reads as a
        // hear-only reader: it declares no owners and acknowledges nothing.
        client.owners = Some(Owners::new(&[], &[]));
        let focus = client.read(&["agent", "focus"], &[])?;
        output(&json!({"kind":"focus","data":{"focus":focus}})).map_err(FeedError::Output)?;
        cursor = Some(focus_position(&mut client, session)?);
    }

    let mut output_changes = false;
    let mut feed_ack2 = client.ack2;
    let mut emitted_baseline = BTreeMap::new();
    'resume: loop {
        if client.listening_sessions.is_some() {
            client.listening_sessions = Some(journal.wake_sessions()?);
        }
        if stopped() {
            return Ok(());
        }
        if retry.reconnecting() {
            // Discard both pools so a proxy response can't pin the listener to
            // an old connection after the configured address starts working.
            client.client = client.identity.device_client()?;
            stream_client = Some(client.identity.device_client_with_timeout(stream_timeout)?);
            if client.observe {
                let capabilities = match client.capabilities() {
                    Ok(capabilities) => capabilities,
                    Err(error) => {
                        retry.wait(Some(error.into()))?;
                        continue 'resume;
                    }
                };
                client.listening_sessions =
                    if capabilities["features"]["reply_session_listening"] == true {
                        Some(journal.wake_sessions()?)
                    } else {
                        None
                    };
            }
        } else {
            emitted_baseline.clear();
        }
        if !uses_journal {
            output_changes = false;
        }
        let mut delivery_lock = None;
        let mut delivered_baseline = None;
        let mut start_position = match cursor {
            Some(rev) => rev,
            None => {
                let delivery = if uses_journal {
                    delivery_lock = Some(journal.lock_delivery_baseline(&baseline_key)?);
                    let current = journal.v2_feed_cursor(&scope)?;
                    if current != checkpoint {
                        checkpoint = current;
                        cursor = current;
                        emitted_baseline.clear();
                        continue 'resume;
                    }
                    delivery_baseline(
                        &client,
                        journal,
                        session,
                        &baseline_key,
                        baseline_reason,
                        &mut emitted_baseline,
                        &mut output,
                    )
                } else {
                    Ok(None)
                };
                match delivery {
                    Ok(Some(baseline)) => {
                        if client.observe && client.shared {
                            client.continuation = baseline.continuation.clone();
                        }
                        output_changes |= !baseline.changes.is_empty();
                        feed_ack2 = baseline.ack2;
                        let rev = baseline.rev;
                        delivered_baseline = Some(baseline);
                        rev
                    }
                    Ok(None) => {
                        if client.observe {
                            return Err(FeedError::InvalidSnapshot);
                        }
                        drop(delivery_lock.take());
                        match baseline(&client, session) {
                            Ok((rev, records)) => {
                                emit_value(
                                    &mut output,
                                    json!({"kind":"baseline","rev":rev,"reason":baseline_reason}),
                                )?;
                                for change in &records {
                                    emit_change(&mut output, change, true)?;
                                }
                                emit_value(
                                    &mut output,
                                    json!({"kind":"baseline_complete","rev":rev}),
                                )?;
                                if uses_journal {
                                    journal
                                        .record_v2_feed(&scope, checkpoint, rev, &records, true)?;
                                    checkpoint = Some(rev);
                                }
                                rev
                            }
                            Err(error) => {
                                retry.wait(Some(error))?;
                                continue;
                            }
                        }
                    }
                    Err(error) => {
                        drop(delivery_lock);
                        retry.wait(Some(error))?;
                        continue;
                    }
                }
            }
        };

        loop {
            let batch = match client.change_batch(session, start_position, feed_ack2) {
                Ok(batch) => batch,
                Err(error) if cursor_expired(&error) => {
                    if stop_on_expired {
                        return Err(FeedError::CursorExpired {
                            rev: start_position,
                        });
                    }
                    if delivered_baseline.is_some() {
                        let mut attempt = journal
                            .delivery_attempt(&baseline_key)?
                            .ok_or(FeedError::InvalidSnapshot)?;
                        attempt.renew = true;
                        journal.save_delivery_attempt(&baseline_key, &attempt)?;
                    }
                    cursor = None;
                    baseline_reason = "cursor_expired";
                    if focus_only {
                        cursor = Some(focus_position(&mut client, session)?);
                    }
                    continue 'resume;
                }
                Err(error) => {
                    cursor = delivered_baseline.is_none().then_some(start_position);
                    drop(delivery_lock.take());
                    retry.wait(Some(error))?;
                    continue 'resume;
                }
            };
            if let Some(baseline) = delivered_baseline.take() {
                journal.finish_delivery_baseline(
                    &baseline_key,
                    &scope,
                    checkpoint,
                    start_position,
                    &baseline.changes,
                )?;
                emitted_baseline.clear();
                feed_ack2 = client.ack2;
                checkpoint = Some(start_position);
                drop(delivery_lock.take());
            }
            if !focus_only {
                for change in &batch.changes {
                    if !uses_journal || !baseline_replay(journal, &baseline_key, change)? {
                        emit_change(&mut output, change, !client.observe)?;
                        output_changes = true;
                    }
                }
            }
            if uses_journal {
                journal.record_feed_after_delivery(
                    &scope,
                    checkpoint,
                    batch.rev,
                    &batch.changes,
                    &baseline_key,
                )?;
                checkpoint = Some(batch.rev);
            }
            start_position = batch.rev;
            if !batch.more {
                break;
            }
        }
        if !focus_only {
            emit_value(
                &mut output,
                json!({"kind":"caught_up","rev":start_position}),
            )?;
        }
        if matches!(mode, Mode::Read) || (matches!(mode, Mode::Next) && output_changes) {
            return Ok(());
        }
        let Some(stream_client) = &stream_client else {
            return Ok(());
        };
        let mut stream =
            match client.open_changes(stream_client, session, start_position, feed_ack2) {
                Ok(stream) => stream,
                Err(error) if cursor_expired(&error) => {
                    if stop_on_expired {
                        return Err(FeedError::CursorExpired {
                            rev: start_position,
                        });
                    }
                    cursor = if focus_only {
                        Some(focus_position(&mut client, session)?)
                    } else {
                        None
                    };
                    baseline_reason = "cursor_expired";
                    continue;
                }
                Err(error) => {
                    cursor = Some(start_position);
                    retry.wait(Some(error))?;
                    continue;
                }
            };
        let stream_error = loop {
            if stopped() {
                return Ok(());
            }
            if let Some(sessions) = &client.listening_sessions {
                if *sessions != journal.wake_sessions()? {
                    cursor = Some(start_position);
                    continue 'resume;
                }
            }
            let event = match stream.next() {
                Ok(Some(event)) => event,
                Ok(None) => break None,
                Err(error) => break Some(error),
            };
            match event {
                Event::Change(change) => {
                    if change.rev <= start_position {
                        continue;
                    }
                    let emitted = !focus_only
                        && (!uses_journal || !baseline_replay(journal, &baseline_key, &change)?);
                    if emitted {
                        emit_change(&mut output, &change, !client.observe)?;
                    }
                    if uses_journal {
                        journal.record_feed_after_delivery(
                            &scope,
                            checkpoint,
                            change.rev,
                            std::slice::from_ref(&change),
                            &baseline_key,
                        )?;
                        checkpoint = Some(change.rev);
                    }
                    start_position = change.rev;
                    if emitted && matches!(mode, Mode::Next) {
                        return Ok(());
                    }
                }
                Event::Focus(data) => emit_value(&mut output, json!({"kind":"focus","data":data}))?,
                Event::Heartbeat => {}
                Event::Skipped(rev) => {
                    if let Some(rev) = rev.filter(|rev| *rev > start_position) {
                        if uses_journal {
                            journal.record_feed_after_delivery(
                                &scope,
                                checkpoint,
                                rev,
                                &[],
                                &baseline_key,
                            )?;
                            checkpoint = Some(rev);
                        }
                        start_position = rev;
                    }
                }
                Event::Closing { reason, message } => {
                    if let Some(message) = message {
                        eprintln!("{message}");
                    }
                    match reason.as_str() {
                        "cursor_expired" => {
                            if stop_on_expired {
                                return Err(FeedError::CursorExpired {
                                    rev: start_position,
                                });
                            }
                            cursor = if focus_only {
                                Some(focus_position(&mut client, session)?)
                            } else {
                                None
                            };
                            baseline_reason = "cursor_expired";
                            continue 'resume;
                        }
                        "storage_unavailable" | "server_shutdown" => break None,
                        "internal_error" => {
                            break Some(FeedError::InternalClosing {
                                request_id: stream.request_id.take(),
                            });
                        }
                        "revoked" | "account_paused" => return Err(FeedError::Closed(reason)),
                        _ => break Some(FeedError::Closed(reason)),
                    }
                }
            }
            retry.recovered();
        };
        cursor = Some(start_position);
        drop(stream);
        retry.wait(stream_error)?;
    }
}

fn emit_value(
    output: &mut impl FnMut(&Value) -> io::Result<()>,
    value: Value,
) -> Result<(), FeedError> {
    output(&value).map_err(FeedError::Output)
}

fn emit_change(
    output: &mut impl FnMut(&Value) -> io::Result<()>,
    change: &Change,
    chat_notice: bool,
) -> Result<(), FeedError> {
    emit_value(output, change_value(change, chat_notice))
}

fn change_value(change: &Change, chat_notice: bool) -> Value {
    let mut data = change.data.clone();
    if chat_notice {
        data = crate::v2::with_chat_notice(data);
    }
    let mut value = json!({"kind":change.kind,"rev":change.rev,"data":data});
    if let Some(owner) = &change.owner {
        value["owner"] = owner.as_str().into();
    }
    if let Some(owned) = change.owned {
        value["owned"] = owned.into();
    }
    value
}

const MAX_BACKOFF_SECS: u64 = 25;

struct FeedRetry {
    mode: Mode,
    backoff_secs: u64,
    conditions: BTreeSet<String>,
    observe: bool,
}

impl FeedRetry {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            backoff_secs: 1,
            conditions: BTreeSet::new(),
            observe: false,
        }
    }

    fn following(&self) -> bool {
        matches!(self.mode, Mode::Follow)
    }

    fn reconnecting(&self) -> bool {
        !self.conditions.is_empty()
    }

    fn wait(&mut self, error: Option<FeedError>) -> Result<(), FeedError> {
        let (retry_after, error) = match error {
            Some(error) => {
                if self.observe && error.is_revoked() {
                    return Err(error);
                }
                let Some(delay) = retry_delay(&self.mode, &error) else {
                    return Err(error);
                };
                (delay, Some(error))
            }
            None => (0, None),
        };
        let mut seconds = self.backoff_secs.max(retry_after);
        let identity_refusal = matches!(
            &error,
            Some(FeedError::Api(V2Error::IdentityNotAccepted { .. }))
        );
        if self.following() {
            let (condition, detail) = retry_diagnostic(error.as_ref());
            if self.conditions.insert(condition) || identity_refusal {
                eprintln!("listen: {detail}; reconnecting");
            }
            seconds = seconds.min(MAX_BACKOFF_SECS);
        } else if let (Mode::Focus, Some(error)) = (&self.mode, &error)
            && identity_refusal
        {
            eprintln!("focus: {error}; reconnecting");
        }
        thread::sleep(Duration::from_secs(seconds));
        self.backoff_secs = (self.backoff_secs * 2).min(MAX_BACKOFF_SECS);
        Ok(())
    }

    fn recovered(&mut self) {
        if !self.conditions.is_empty() {
            eprintln!("listen: live updates resumed");
            self.conditions.clear();
        }
        self.backoff_secs = 1;
    }
}

fn retry_delay(mode: &Mode, error: &FeedError) -> Option<u64> {
    if matches!(mode, Mode::Read) {
        return None;
    }
    match error {
        FeedError::Api(V2Error::IdentityNotAccepted { .. })
            if matches!(mode, Mode::Follow | Mode::Focus) =>
        {
            Some(0)
        }
        FeedError::Api(V2Error::Http {
            status: 503,
            retry_after,
            ..
        }) => Some(retry_after.unwrap_or(0)),
        FeedError::Api(V2Error::Transport { .. } | V2Error::ResponseRead { .. }) => Some(0),
        FeedError::Api(
            V2Error::UnexpectedClientError { .. }
            | V2Error::InvalidResponse { .. }
            | V2Error::Http {
                status: ..=399 | 500..,
                ..
            },
        )
        | FeedError::InvalidChange
        | FeedError::InvalidSnapshot
        | FeedError::Closed(_)
        | FeedError::InternalClosing { .. }
            if matches!(mode, Mode::Follow) =>
        {
            Some(0)
        }
        _ => None,
    }
}

fn retry_diagnostic(error: Option<&FeedError>) -> (String, String) {
    let Some(error) = error else {
        return ("disconnected".into(), "feed connection ended".into());
    };
    if error.is_internal_error() {
        return ("internal_error".into(), error.to_string());
    }
    let condition = match error {
        FeedError::Api(V2Error::Transport { source, .. }) => {
            let mut causes = Vec::new();
            let mut condition = String::from("transport");
            let mut cause = source.source();
            while let Some(error) = cause {
                causes.push(error.to_string());
                if let Some(io_error) = error.downcast_ref::<io::Error>() {
                    condition = format!("transport: {:?}", io_error.kind());
                    // Certificate messages can contain the current verification
                    // time. Use the error variant to recognize repeat failures.
                    if let Some(tls) = io_error
                        .get_ref()
                        .and_then(|cause| cause.downcast_ref::<rustls::Error>())
                    {
                        condition = match tls {
                            rustls::Error::InvalidCertificate(cert) => {
                                format!("certificate: {:?}", std::mem::discriminant(cert))
                            }
                            _ => format!("TLS: {:?}", std::mem::discriminant(tls)),
                        };
                    }
                }
                cause = error.source();
            }
            let mut detail = error.to_string();
            if !causes.is_empty() {
                detail.push_str(": ");
                detail.push_str(&causes.join(": "));
            }
            return (condition, detail);
        }
        FeedError::Api(
            V2Error::Http { status, .. } | V2Error::UnexpectedClientError { status, .. },
        ) => format!("HTTP {status}"),
        FeedError::Api(V2Error::InvalidResponse { .. }) => "unexpected response".into(),
        FeedError::Api(V2Error::ResponseRead { status, .. }) => format!("HTTP {status} body"),
        _ => error.to_string(),
    };
    (condition, error.to_string())
}

fn cursor_expired(error: &FeedError) -> bool {
    matches!(error, FeedError::Api(V2Error::Http { status: 410, token: Some(token), .. }) if token == "cursor_expired")
}

/// Where a focus follower starts reading: the hear-only reader's account
/// head. A Server without owner declarations keeps the earlier
/// connection-scoped read from its snapshot position.
fn focus_position(client: &mut AgentClient, session: Option<Uuid>) -> Result<u64, FeedError> {
    if client.owners.is_some() {
        match client.delivery_page(session, None, false) {
            Ok(start) => return start["rev"].as_u64().ok_or(FeedError::InvalidSnapshot),
            Err(FeedError::OwnersUnsupported) => client.owners = None,
            Err(error) => return Err(error),
        }
    }
    first_snapshot_position(client, session)
}

fn first_snapshot_position(client: &AgentClient, session: Option<Uuid>) -> Result<u64, FeedError> {
    client.messages(session, None)?["rev"]
        .as_u64()
        .ok_or(FeedError::InvalidSnapshot)
}

fn baseline(client: &AgentClient, session: Option<Uuid>) -> Result<(u64, Vec<Change>), FeedError> {
    let mut records = Vec::new();
    let mut first_position = None;
    let mut token = None;
    let mut tokens = BTreeSet::new();
    loop {
        let page = client.messages(session, token.as_deref())?;
        let position = page["rev"].as_u64().ok_or(FeedError::InvalidSnapshot)?;
        first_position.get_or_insert(position);
        let messages = page["messages"]
            .as_array()
            .ok_or(FeedError::InvalidSnapshot)?;
        for message in messages {
            let rev = message["rev"].as_u64().ok_or(FeedError::InvalidSnapshot)?;
            let item_id = message["item_id"]
                .as_str()
                .ok_or(FeedError::InvalidSnapshot)?;
            if session.is_some_and(|session| message["session"] != session.to_string()) {
                return Err(FeedError::InvalidSnapshot);
            }
            add_snapshot(&mut records, "message", rev, message.clone())?;
            if !message["terminal"].is_null() {
                continue;
            }
            if let Some(advisories) = message["advisories"].as_array() {
                for advisory in advisories {
                    add_snapshot(
                        &mut records,
                        "advisory",
                        rev,
                        json!({
                            "item_id":item_id, "advisory":advisory,
                        }),
                    )?;
                }
            }
            if !message["session"].is_null() {
                snapshot_entries(client, item_id, &mut records)?;
            }
        }
        match page["next_page"].as_str() {
            Some(next) if !next.is_empty() && tokens.insert(next.to_owned()) => {
                token = Some(next.to_owned());
            }
            None if page["next_page"].is_null() => break,
            _ => return Err(FeedError::InvalidSnapshot),
        }
    }
    Ok((first_position.ok_or(FeedError::InvalidSnapshot)?, records))
}

fn snapshot_entries(
    client: &AgentClient,
    item_id: &str,
    records: &mut Vec<Change>,
) -> Result<(), FeedError> {
    let mut before = None;
    let mut visited = BTreeSet::new();
    loop {
        let page = client.message_entries(item_id, before.as_deref(), None)?;
        let entries = page["entries"]
            .as_array()
            .ok_or(FeedError::InvalidSnapshot)?;
        for entry in entries {
            if entry["item_id"] != item_id {
                return Err(FeedError::InvalidSnapshot);
            }
            let rev = entry["rev"].as_u64().ok_or(FeedError::InvalidSnapshot)?;
            add_snapshot(records, "entry", rev, entry.clone())?;
        }
        match page["older"].as_bool() {
            Some(false) => return Ok(()),
            Some(true) => {
                let first = entries
                    .first()
                    .and_then(|entry| entry["entry_id"].as_str())
                    .filter(|id| visited.insert((*id).to_owned()))
                    .ok_or(FeedError::InvalidSnapshot)?;
                before = Some(first.to_owned());
            }
            None => return Err(FeedError::InvalidSnapshot),
        }
    }
}

fn add_snapshot(
    records: &mut Vec<Change>,
    kind: &str,
    rev: u64,
    data: Value,
) -> Result<(), FeedError> {
    let change = Change {
        kind: kind.to_owned(),
        rev,
        data,
        owner: None,
        owned: None,
    };
    change.resource_key()?;
    records.push(change);
    Ok(())
}

#[cfg(test)]
mod tests {
    mod model;
    use std::path::PathBuf;

    use crate::{
        config::EnrolledIdentity,
        test_tls::{FixtureResponse, SlowServer, TLS_NAME},
    };

    use super::*;

    #[test]
    fn read_and_listen_preserve_choice_notes_and_raw_answers() {
        for mode in [Mode::Read, Mode::Next] {
            let (_root, journal) = open();
            let session = Uuid::new_v4();
            let terminal = json!({"state":"answered","answer":"approve","outcome":{
                "kind":"choice","id":"approve","label":"Ship it","note":"Looks good\nPlease proceed"
            }});
            let row = json!({"kind":"message","rev":9,"data":{
                "item_id":"item","session":session,"rev":9,"revision":1,"terminal":terminal,
                "answers":[{"answer_id":"answer-a","outcome":terminal["outcome"]}]
            }});
            let responses = match mode {
                Mode::Read => vec![FixtureResponse::json(
                    json!({"rev":9,"changes":[row],"more":false}),
                )],
                _ => vec![
                    FixtureResponse::json(json!({"rev":8,"changes":[],"more":false})),
                    FixtureResponse {
                        status: "200 OK",
                        headers: &[("Content-Type", "text/event-stream")],
                        body: format!("id: 9\nevent: message\ndata: {}\n\n", row["data"]),
                        truncate: false,
                    },
                ],
            };
            let server = SlowServer::sequence(responses);
            let mut output = Vec::new();
            run(
                &client(&server),
                &journal,
                Some(session),
                Start::After(7),
                mode,
                |value| {
                    output.push(value.clone());
                    Ok(())
                },
            )
            .unwrap();
            let message = output
                .iter()
                .find(|value| value["kind"] == "message")
                .unwrap();
            assert_eq!(message["data"]["terminal"], terminal);
            assert_eq!(message["data"]["answers"], row["data"]["answers"]);
            server.requests();
        }
    }

    #[test]
    fn read_and_listen_add_the_chat_notice_beside_chat_window() {
        for mode in [Mode::Read, Mode::Next] {
            let (_root, journal) = open();
            let session = Uuid::new_v4();
            let window = json!({"closes_at_ms":1_800_000_600_000_u64,"minutes_left":4});
            let row = json!({"kind":"entry","rev":9,"data":{
                "entry_id":"e1","item_id":"item","rev":9,"position":1,"kind":"reply",
                "author":"person","request_revision":1,"text":"One more thing",
                "chat_window":window
            }});
            let responses = match mode {
                Mode::Read => vec![FixtureResponse::json(
                    json!({"rev":9,"changes":[row],"more":false}),
                )],
                _ => vec![
                    FixtureResponse::json(json!({"rev":8,"changes":[],"more":false})),
                    FixtureResponse {
                        status: "200 OK",
                        headers: &[("Content-Type", "text/event-stream")],
                        body: format!("id: 9\nevent: entry\ndata: {}\n\n", row["data"]),
                        truncate: false,
                    },
                ],
            };
            let server = SlowServer::sequence(responses);
            let mut output = Vec::new();
            run(
                &client(&server),
                &journal,
                Some(session),
                Start::After(7),
                mode,
                |value| {
                    output.push(value.clone());
                    Ok(())
                },
            )
            .unwrap();
            let entry = output
                .iter()
                .find(|value| value["kind"] == "entry")
                .unwrap();
            assert_eq!(entry["data"]["chat_window"], window);
            assert_eq!(
                entry["data"]["notice"],
                "This chat was sent after the message closed. Chat closes in 4 minutes; \
                 to continue after that, send a new Harklight."
            );
            server.requests();
        }
    }

    #[test]
    fn focus_retries_an_identity_refusal_during_reconnect() {
        let source = reqwest::blocking::Client::new()
            .get("not a URL")
            .build()
            .unwrap_err();
        let error = FeedError::Api(V2Error::IdentityNotAccepted { source });
        assert_eq!(retry_delay(&Mode::Read, &error), None);
        assert_eq!(retry_delay(&Mode::Next, &error), None);
        assert_eq!(retry_delay(&Mode::Follow, &error), Some(0));
        let mut retry = FeedRetry::new(Mode::Focus);
        retry.backoff_secs = 0;
        assert!(retry.wait(Some(error)).is_ok());
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open() -> (Scratch, JournalStore) {
        let root =
            Scratch(std::env::temp_dir().join(format!("agent-feed-test-{}", Uuid::new_v4())));
        let journal = JournalStore::open(&root.0, "fixture", Uuid::nil()).unwrap();
        (root, journal)
    }

    fn client(server: &SlowServer) -> AgentClient {
        AgentClient::new(EnrolledIdentity::for_test(
            "127.0.0.1",
            TLS_NAME,
            server.port,
            server.ca_pem.as_bytes(),
        ))
        .unwrap()
    }

    #[test]
    fn focus_opt_in_adds_focus_to_the_live_feed_only() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let server = SlowServer::sequence(vec![
            FixtureResponse::json(json!({"rev":12,"changes":[],"more":false})),
            FixtureResponse {
                status: "200 OK", headers: &[("Content-Type","text/event-stream")],
                body: "id: 17\nevent: entry\ndata: {\"entry_id\":\"opaque\",\"item_id\":\"item\",\"rev\":17}\n\n".into(),
                truncate: false,
            },
        ]);
        run(
            &client(&server).with_focus(true),
            &journal,
            Some(session),
            Start::After(7),
            Mode::Next,
            |_| Ok(()),
        )
        .unwrap();
        let requests = server.requests();
        assert_eq!(
            requests[0].line.trim_end(),
            format!("GET /v2/agent/changes?after=7&session={session} HTTP/1.1")
        );
        assert_eq!(
            requests[1].line.trim_end(),
            format!("GET /v2/agent/changes?session={session}&focus=1 HTTP/1.1")
        );
    }

    #[test]
    fn unknown_live_update_kinds_are_skipped_and_carry_the_api_version() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let server = SlowServer::sequence(vec![
            FixtureResponse::json(json!({"rev":14,"more":false,"changes":[
                {"kind":"future_thing","rev":13,"data":{}},
            ]})),
            FixtureResponse {
                status: "200 OK", headers: &[("Content-Type","text/event-stream")],
                body: concat!(
                    "id: 15\nevent: future_event\ndata: {\"x\":1}\n\n",
                    "id: 17\nevent: entry\ndata: {\"entry_id\":\"opaque\",\"item_id\":\"item\",\"rev\":17}\n\n",
                ).into(),
                truncate: false,
            },
        ]);
        let mut output = Vec::new();
        run(
            &client(&server),
            &journal,
            Some(session),
            Start::After(7),
            Mode::Next,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(output[0], json!({"kind":"caught_up","rev":14}));
        assert_eq!(output[1]["rev"], 17);
        assert_eq!(output.len(), 2);
        for request in server.requests() {
            assert!(request.headers.contains(&(
                "harklight-api-version".into(),
                crate::v2::API_VERSION_PIN.into()
            )));
        }
    }

    #[test]
    fn session_feed_resumes_from_last_event_id_and_keeps_sparse_revs() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let server = SlowServer::sequence(vec![
            FixtureResponse::json(json!({"rev":12,"changes":[],"more":false})),
            FixtureResponse {
                status: "200 OK", headers: &[("Content-Type","text/event-stream")],
                body: concat!(
                    "event: heartbeat\r\ndata: {}\r\n\r\n",
                    "event: focus\ndata: {\"focus\":{\"clients\":[]}}\n\n",
                    "id: 17\nevent: entry\ndata: {\"entry_id\":\"opaque\",\"item_id\":\"item\",\"rev\":17}\n\n",
                ).into(),
                truncate: false,
            },
        ]);
        let mut output = Vec::new();
        run(
            &client(&server),
            &journal,
            Some(session),
            Start::After(7),
            Mode::Next,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        let requests = server.requests();
        assert_eq!(
            requests[0].line.trim_end(),
            format!("GET /v2/agent/changes?after=7&session={session} HTTP/1.1")
        );
        assert_eq!(
            requests[1].line.trim_end(),
            format!("GET /v2/agent/changes?session={session} HTTP/1.1")
        );
        assert!(
            requests[1]
                .headers
                .contains(&("last-event-id".into(), "12".into()))
        );
        assert_eq!(output[0], json!({"kind":"caught_up","rev":12}));
        assert_eq!(output[1]["kind"], "focus");
        assert!(output[1].get("rev").is_none());
        assert_eq!(output[2]["rev"], 17);
        assert_eq!(journal.v2_feed_cursor(&session.to_string()).unwrap(), None);
    }

    #[test]
    fn shared_pending_baseline_and_reconnect_preserve_event_identity_and_scope() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let speaker = json!({"kind":"person","id":"person-a","display_name":"A","handle":"a"});
        let answer = json!({"kind":"answer","rev":9,"data":{
            "item_id":"shared-a","answer_id":"answer-a","person_id":"person-a","request_revision":1,
            "terminal":{"state":"answered","answer_id":"answer-a","speaker":speaker},
        }});
        let seen = json!({"item_id":"shared-a","event_id":"seen-a","request_revision":1,
            "at_ms":10,"speaker":speaker});
        let server = SlowServer::sequence(vec![
            FixtureResponse::json(json!({
                "rev":10,"next_page":"page","answers":"all","shared_events":true,"continuation":"scope",
            })),
            FixtureResponse::json(json!({"rev":10,"changes":[answer]})),
            FixtureResponse::json(json!({"rev":12,"changes":[],"more":false})),
            FixtureResponse {
                status: "200 OK",
                headers: &[("Content-Type", "text/event-stream")],
                body: format!(
                    "id: 17\nevent: acknowledged\ndata: {seen}\n\nevent: closing\ndata: {{\"reason\":\"cursor_expired\"}}\n\n"
                ),
                truncate: false,
            },
        ]);
        let client = client(&server).with_shared().with_ack2(true);
        let mut output = Vec::new();
        pending::run(&client, Some(session), None, |value| {
            output.push(value.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            output[0],
            json!({"kind":"baseline_prepared","session":session,
            "rev":10,"token":"page","answers":"all","shared_events":true,"continuation":"scope"})
        );
        pending::run(&client, Some(session), Some("page"), |value| {
            output.push(value.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(output[2], answer);
        assert_eq!(output[3], json!({"kind":"baseline_complete","rev":10}));
        let error = run(
            &client.with_continuation(Some("scope".into())),
            &journal,
            Some(session),
            Start::AfterUntilExpired(10),
            Mode::Follow,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(error, FeedError::CursorExpired { rev: 17 }));
        assert_eq!(output[4], json!({"kind":"caught_up","rev":12}));
        assert_eq!(
            output[5],
            json!({"kind":"acknowledged","rev":17,"data":seen})
        );
        let requests = server.requests();
        for request in &requests {
            assert!(
                request
                    .headers
                    .contains(&("harklight-features".into(), "shared_messages".into()))
            );
        }
        for request in &requests[2..] {
            assert!(
                request
                    .headers
                    .contains(&("harklight-continuation".into(), "scope".into()))
            );
        }
        assert!(
            requests[3]
                .headers
                .contains(&("last-event-id".into(), "12".into()))
        );
        assert_eq!(journal.v2_feed_cursor(&session.to_string()).unwrap(), None);
    }

    fn expired() -> FixtureResponse {
        FixtureResponse {
            status: "410 Gone",
            headers: &[],
            body: r#"{"error":"cursor_expired","retryable":false,"request_id":"expired"}"#.into(),
            truncate: false,
        }
    }

    fn baseline_unsupported() -> FixtureResponse {
        FixtureResponse {
            status: "404 Not Found",
            headers: &[],
            body: r#"{"error":"not_found","retryable":false,"request_id":"unsupported"}"#.into(),
            truncate: false,
        }
    }

    fn retained_turns(session: Uuid) -> (Value, Value) {
        let chat = json!({
            "rev":36,"kind":"entry","data":{
                "entry_id":"retained-chat","item_id":"answered","session":session,
                "rev":36,"position":1,"kind":"reply","author":"person",
                "request_revision":1,"text":"Waiting chat","delivery":{"delivered":false}
            }
        });
        let answer = json!({
            "rev":38,"kind":"message","data":{
                "item_id":"answered","session":session,"rev":38,"sender":"app:fixture",
                "revision":1,"message":{},"acknowledged":false,"files":[],
                "terminal":{"state":"answered","at_ms":100,"answer":null,
                    "delivery":{"delivered":false}}
            }
        });
        (chat, answer)
    }

    fn delivery_page(rev: u64, changes: Vec<Value>, next: Option<&str>) -> FixtureResponse {
        let mut page = json!({"rev":rev,"changes":changes});
        if let Some(next) = next {
            page["next_page"] = next.into();
        }
        FixtureResponse::json(page)
    }

    fn delivery_start(rev: u64, page: &str) -> FixtureResponse {
        FixtureResponse::json(json!({"rev":rev,"next_page":page}))
    }

    #[test]
    fn first_delivery_read_keeps_retained_chat_and_answer_and_skips_ack1_only_replay() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let scope = session.to_string();
        let (chat, mut answer) = retained_turns(session);
        let mut stale_answer = answer.clone();
        stale_answer["rev"] = 42.into();
        stale_answer["data"]["rev"] = 42.into();
        stale_answer["data"]["acknowledged"] = true.into();
        answer["rev"] = 45.into();
        answer["data"]["rev"] = 45.into();
        let mut ack1 = chat.clone();
        ack1["rev"] = 41.into();
        ack1["data"]["rev"] = 41.into();
        ack1["data"]["delivery"]["delivered"] = true.into();
        let mut edited_answer = answer.clone();
        edited_answer["rev"] = 46.into();
        edited_answer["data"]["rev"] = 46.into();
        edited_answer["data"]["result"] = json!({"status":"applied"});
        let mut arriving_chat = chat.clone();
        arriving_chat["rev"] = 47.into();
        arriving_chat["data"]["rev"] = 47.into();
        arriving_chat["data"]["entry_id"] = "arrived-after-bound".into();
        let server = SlowServer::sequence(vec![
            delivery_start(40, "first"),
            delivery_page(40, vec![chat.clone()], Some("second")),
            delivery_page(40, vec![answer.clone()], None),
            FixtureResponse::json(
                json!({"rev":47,"changes":[ack1,stale_answer,edited_answer.clone(),arriving_chat.clone()],"more":false}),
            ),
            FixtureResponse::json(json!({"rev":47,"changes":[],"more":false})),
        ]);
        let client = client(&server);
        let mut output = Vec::new();
        run(
            &client,
            &journal,
            Some(session),
            Start::Journal,
            Mode::Read,
            |value| {
                if output.len() < 4 {
                    assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), None);
                }
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            output,
            [
                json!({"kind":"baseline","reason":"first_contact","rev":40}),
                chat,
                answer,
                json!({"kind":"baseline_complete","rev":40}),
                edited_answer,
                arriving_chat,
                json!({"kind":"caught_up","rev":47}),
            ]
        );
        output.clear();
        run(
            &client,
            &journal,
            Some(session),
            Start::Journal,
            Mode::Read,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(output, [json!({"kind":"caught_up","rev":47})]);
        assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), Some(47));
        assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
        let requests = server.requests();
        assert!(
            requests[0]
                .line
                .contains(&format!("/agent/delivery-baseline?session={session} "))
        );
        assert!(requests[1].line.contains("&page=first "));
        assert!(requests[2].line.contains("&page=second "));
        assert!(requests[3].line.contains("after=40"));
        assert!(requests[4].line.contains("after=47"));
    }

    #[test]
    fn an_active_delivery_attempt_never_falls_back_to_the_legacy_snapshot() {
        let (_root, journal) = open();
        let server = SlowServer::sequence(vec![
            delivery_start(40, "active"),
            baseline_unsupported(),
            delivery_page(40, vec![], None),
            FixtureResponse::json(json!({"rev":40,"changes":[],"more":false})),
        ]);
        let client = client(&server).with_ack2(true);
        let error = run(&client, &journal, None, Start::Journal, Mode::Read, |_| {
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(
            error,
            FeedError::Api(V2Error::Http { status: 404, .. })
        ));
        assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
        let client = client.with_ack2(false);
        run(&client, &journal, None, Start::Journal, Mode::Read, |_| {
            Ok(())
        })
        .unwrap();
        let requests = server.requests();
        assert_eq!(requests[1].line, requests[2].line);
        assert!(
            requests[2]
                .headers
                .contains(&("harklight-ack2".into(), "true".into()))
        );
        assert!(
            requests[3]
                .headers
                .contains(&("harklight-ack2".into(), "true".into()))
        );
    }

    #[test]
    fn interrupted_expired_cursor_baseline_resumes_after_restart_and_before_listening() {
        let (root, journal) = open();
        let session = Uuid::new_v4();
        let scope = session.to_string();
        let (chat, answer) = retained_turns(session);
        journal.record_v2_feed(&scope, None, 3, &[], false).unwrap();
        let server = SlowServer::sequence(vec![
            expired(),
            delivery_start(40, "first"),
            delivery_page(40, vec![chat.clone()], Some("second")),
            delivery_page(40, vec![answer.clone()], None),
            delivery_page(40, vec![chat.clone()], Some("second")),
            delivery_page(40, vec![answer.clone()], None),
            expired(),
            delivery_start(50, "later"),
            delivery_page(40, vec![chat.clone()], Some("second")),
            delivery_page(40, vec![answer.clone()], None),
            delivery_page(50, vec![], None),
            FixtureResponse::json(json!({"rev":50,"changes":[],"more":false})),
        ]);
        let client = client(&server);
        let err = run(
            &client,
            &journal,
            Some(session),
            Start::Journal,
            Mode::Read,
            |value| {
                assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), Some(3));
                if *value == answer {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(err, FeedError::Output(_)));
        drop(journal);
        let journal = JournalStore::open(&root.0, "fixture", Uuid::nil()).unwrap();
        let mut output = Vec::new();
        run(
            &client,
            &journal,
            Some(session),
            Start::Journal,
            Mode::Next,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(output.iter().filter(|row| **row == chat).count(), 2);
        assert_eq!(output.iter().filter(|row| **row == answer).count(), 2);
        assert_eq!(
            output[0],
            json!({"kind":"baseline","reason":"cursor_expired","rev":40})
        );
        assert_eq!(output.last(), Some(&json!({"kind":"caught_up","rev":50})));
        assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), Some(50));
        let requests = server.requests();
        assert!(requests[4].line.contains("&page=first "));
        assert!(requests[5].line.contains("&page=second "));
        assert!(requests[6].line.contains("after=40"));
        assert!(requests[7].line.contains("delivery-baseline"));
        assert!(requests[11].line.contains("after=50"));
    }

    fn rebuild(session: Uuid) -> Vec<FixtureResponse> {
        vec![
            expired(),
            FixtureResponse::json(json!({"rev":40,"messages":[{
                "item_id":"item","session":session,"rev":39,"sender":"app:fixture",
                "revision":1,"message":{},"acknowledged":false,"files":[],
                "advisories":[{"advisory_id":"notice","advisory_type":"possible_contradictions"}]
            }], "next_page":"later"})),
            FixtureResponse::json(json!({"rev":41,"entries":[{
                "entry_id":"entry-b","item_id":"item","rev":38,"position":2
            }],"older":true})),
            FixtureResponse::json(json!({"rev":43,"entries":[{
                "entry_id":"entry-a","item_id":"item","rev":37,"position":1
            }],"older":false})),
            FixtureResponse::json(json!({"rev":47,"messages":[{
                "item_id":"answered","session":session,"rev":42,"sender":"app:fixture",
                "revision":1,"message":{},"acknowledged":false,"files":[],"terminal":{
                    "state":"answered","at_ms":100,"answer":null
                }
            }]})),
        ]
    }

    #[test]
    fn caller_cursor_rebuilds_again_after_a_partial_baseline_and_shared_reader_advance() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let scope = session.to_string();
        let partial = SlowServer::sequence(rebuild(session));
        let mut output = Vec::new();
        let error = run(
            &client(&partial),
            &journal,
            Some(session),
            Start::After(2),
            Mode::Read,
            |value| {
                if value["kind"] == "entry" {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(error, FeedError::Output(_)));
        assert_eq!(
            output[0],
            json!({"kind":"baseline","reason":"cursor_expired","rev":40})
        );
        assert!(
            output
                .iter()
                .all(|value| value["kind"] != "baseline_complete")
        );
        partial.requests();
        journal
            .record_v2_feed(&scope, None, 50, &[], false)
            .unwrap();

        let mut replies = rebuild(session);
        replies.push(FixtureResponse::json(
            json!({"rev":47,"changes":[],"more":false}),
        ));
        let restarted = SlowServer::sequence(replies);
        output.clear();
        run(
            &client(&restarted),
            &journal,
            Some(session),
            Start::After(2),
            Mode::Read,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        let requests = restarted.requests();
        assert!(requests[0].line.contains("after=2"));
        assert!(requests[3].line.contains("before=entry-b"));
        assert!(requests[4].line.contains("page=later"));
        assert!(requests[5].line.contains("after=40"));
        assert_eq!(
            output
                .iter()
                .filter(|value| value["kind"] == "entry")
                .count(),
            2
        );
        assert_eq!(
            output
                .iter()
                .filter(|value| value["kind"] == "advisory")
                .count(),
            1
        );
        assert!(
            output
                .iter()
                .any(|value| value["data"]["terminal"]["answer"].is_null()
                    && value["data"]["terminal"]["state"] == "answered")
        );
        assert_eq!(
            output[output.len() - 2],
            json!({"kind":"baseline_complete","rev":40})
        );
        assert_eq!(output.last(), Some(&json!({"kind":"caught_up","rev":47})));
        assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), Some(50));
    }

    #[test]
    fn default_checkpoint_is_per_scope_and_advances_through_an_empty_batch() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let server = SlowServer::sequence(vec![
            baseline_unsupported(),
            FixtureResponse::json(json!({"rev":2,"messages":[]})),
            FixtureResponse::json(json!({"rev":7,"changes":[],"more":false})),
        ]);
        let mut output = Vec::new();
        run(
            &client(&server),
            &journal,
            Some(session),
            Start::Journal,
            Mode::Read,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            journal.v2_feed_cursor(&session.to_string()).unwrap(),
            Some(7)
        );
        assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
        assert_eq!(output.last(), Some(&json!({"kind":"caught_up","rev":7})));
        assert!(server.requests()[2].line.contains("after=2"));
    }
    #[test]
    fn default_checkpoint_does_not_advance_when_output_is_interrupted() {
        let (_root, journal) = open();
        let baseline = SlowServer::sequence(vec![
            baseline_unsupported(),
            FixtureResponse::json(json!({"rev":40,"messages":[]})),
        ]);
        let error = run(
            &client(&baseline),
            &journal,
            None,
            Start::Journal,
            Mode::Read,
            |record| {
                assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
                if record["kind"] == "baseline_complete" {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(error, FeedError::Output(_)));
        assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
        baseline.requests();

        journal.record_v2_feed("", None, 40, &[], false).unwrap();
        let live = SlowServer::sequence(vec![
            FixtureResponse::json(json!({"rev":40,"changes":[],"more":false})),
            FixtureResponse {
                status: "200 OK",
                headers: &[("Content-Type", "text/event-stream")],
                body: concat!(
                    "id: 41\n",
                    "event: entry\n",
                    r#"data: {"entry_id":"entry","item_id":"item","rev":41}"#,
                    "\n\n"
                )
                .into(),
                truncate: false,
            },
        ]);
        let error = run(
            &client(&live),
            &journal,
            None,
            Start::Journal,
            Mode::Next,
            |record| {
                if record["kind"] == "entry" {
                    assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(40));
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(error, FeedError::Output(_)));
        assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(40));
        live.requests();
    }

    #[test]
    fn owner_declared_read_posts_its_declaration_and_keeps_its_own_checkpoint() {
        let (_root, journal) = open();
        let session = Uuid::new_v4();
        let (mut chat, mut answer) = retained_turns(session);
        chat["owner"] = "app:a,b".into();
        chat["owned"] = true.into();
        answer["owner"] = "app:other".into();
        answer["owned"] = false.into();
        let server = SlowServer::sequence(vec![
            delivery_start(40, "first"),
            delivery_page(40, vec![chat.clone(), answer.clone()], None),
            FixtureResponse::json(json!({"rev":40,"changes":[],"more":false})),
        ]);
        let owners = Owners::new(&["app:a,b".into(), "tool:*".into(), "app:a,b".into()], &[]);
        let declared = client(&server).with_owners(owners.clone());
        let mut output = Vec::new();
        run(
            &declared,
            &journal,
            Some(session),
            Start::Journal,
            Mode::Read,
            |value| {
                output.push(value.clone());
                Ok(())
            },
        )
        .unwrap();
        let mut settled = answer.clone();
        settled["pending"] = false.into();
        assert_eq!(output[1], chat);
        assert_eq!(output[2], settled);
        let body = json!({"owner":["app:a,b","tool:*"],"filter_owner":[]});
        let mut paged = body.clone();
        paged["page"] = "first".into();
        for (index, request) in server.requests().into_iter().enumerate() {
            assert!(
                request.line.starts_with("POST /v2/agent/") && !request.line.contains("page="),
                "{}",
                request.line
            );
            // The page token travels in the body, not the URL.
            assert_eq!(
                serde_json::from_slice::<Value>(&request.body).unwrap(),
                if index == 1 {
                    paged.clone()
                } else {
                    body.clone()
                }
            );
        }
        let scope = journal_scope(Some(session), Some(&owners));
        let other = Owners::new(&["app:a,b".into()], &[]);
        assert_eq!(journal.v2_feed_cursor(&scope).unwrap(), Some(40));
        assert_eq!(journal.v2_feed_cursor(&session.to_string()).unwrap(), None);
        assert_eq!(
            journal
                .v2_feed_cursor(&journal_scope(Some(session), Some(&other)))
                .unwrap(),
            None
        );
        assert_eq!(journal_scope(Some(session), None), session.to_string());
    }

    #[test]
    fn owner_declaration_without_server_support_is_unsupported() {
        let (_root, journal) = open();
        let server = SlowServer::sequence(vec![FixtureResponse {
            status: "404 Not Found",
            headers: &[("Content-Type", "application/json")],
            body: r#"{"error":"not_found","retryable":false,"request_id":"unsupported"}"#.into(),
            truncate: false,
        }]);
        let declared = client(&server).with_owners(Owners::new(&[], &["app:a".into()]));
        let error = run(
            &declared,
            &journal,
            None,
            Start::After(3),
            Mode::Read,
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 5);
        assert_eq!(
            error.machine_result(),
            Some(json!({"kind":"unsupported","operation":"owner_declaration"}))
        );
        server.requests();
    }
}
