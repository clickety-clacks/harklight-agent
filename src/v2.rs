//! Transport for the agent API on the enrolled device listener.

use reqwest::{
    Method, Url,
    blocking::{Client, RequestBuilder, Response},
    header::{ACCEPT, CONTENT_TYPE, IF_MATCH},
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use thiserror::Error;
use uuid::Uuid;

use crate::config::{ConfigError, EnrolledIdentity};

/// Adds the plain-words `notice` beside a Chat entry's `chat_window`: the
/// person wrote it after the message closed, and Chat closes soon after.
pub fn with_chat_notice(mut entry: Value) -> Value {
    if let Some(minutes) = entry
        .get("chat_window")
        .and_then(|window| window.get("minutes_left"))
        .and_then(Value::as_u64)
    {
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        entry["notice"] = format!(
            "This chat was sent after the message closed. Chat closes in {minutes} {unit}; \
             to continue after that, send a new Harklight."
        )
        .into();
    }
    entry
}

/// Adds the Chat notice to every entry of an entries page.
pub fn with_chat_notices(mut page: Value) -> Value {
    if let Some(entries) = page.get_mut("entries").and_then(Value::as_array_mut) {
        for entry in entries.iter_mut() {
            *entry = with_chat_notice(entry.take());
        }
    }
    page
}

#[derive(Clone)]
pub struct AgentClient {
    client: Client,
    base: Url,
    address: String,
    server_binding: String,
    identity: EnrolledIdentity,
    ack2: bool,
    observe: bool,
    focus: bool,
    shared: bool,
    groups: bool,
    continuation: Option<String>,
    owners: Option<feed::Owners>,
    /// The `Harklight-Api-Version` of the first JSON reply this process read
    /// (`None` inside: the Server sent none). Chooses the Acknowledge routes.
    applied: Arc<OnceLock<Option<String>>>,
}

/// The Harklight API version this build speaks: the person's checkmark is
/// Acknowledged (Server `api_versions/seen_acknowledged_split.ex`). Replies
/// from an older Server are mapped to this shape (`versions`).
pub const API_VERSION_PIN: &str = "2026-12-12";
pub const API_VERSION_HEADER: &str = "Harklight-Api-Version";

/// The version sent on every request: `HARKLIGHT_API_VERSION` when set and
/// non-empty, otherwise the build's pin.
pub fn api_version() -> String {
    match std::env::var("HARKLIGHT_API_VERSION") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_owned(),
        _ => API_VERSION_PIN.to_owned(),
    }
}

impl AgentClient {
    pub fn new(identity: EnrolledIdentity) -> Result<Self, ConfigError> {
        let client = identity.device_client()?;
        let base = identity.device_url("/v2/")?;
        Ok(Self {
            client,
            base,
            server_binding: identity.server_binding(),
            address: identity.address.clone(),
            identity,
            ack2: false,
            observe: false,
            focus: false,
            shared: false,
            groups: false,
            continuation: None,
            owners: None,
            applied: Arc::default(),
        })
    }

    pub fn with_shared(mut self) -> Self {
        self.shared = true;
        self
    }

    pub fn with_groups(mut self) -> Self {
        self.shared = true;
        self.groups = true;
        self
    }

    pub fn with_observation(mut self) -> Self {
        self.observe = true;
        self
    }

    fn without_shared(mut self) -> Self {
        self.shared = false;
        self.groups = false;
        self
    }

    pub fn with_continuation(mut self, continuation: Option<String>) -> Self {
        self.continuation = continuation;
        self
    }

    /// The feedback endpoint returns an acknowledgement, without a message operation.
    pub fn send_feedback(&self, feedback: &str) -> Result<Value, V2Error> {
        self.read_json(
            self.client
                .post(self.url(&["agent", "feedback"])?)
                .json(&serde_json::json!({"feedback": feedback})),
        )
    }

    pub fn capabilities(&self) -> Result<Value, V2Error> {
        let me = self.read(&["me"], &[])?;
        let shared = me["features"]["shared_messages"] == true;
        let mut capabilities = serde_json::json!({
            "features": me["features"].as_object().cloned().unwrap_or_default(),
            "server_id": me["server"]["id"],
            "shared_messages": shared,
            "groups": shared && me["features"]["groups"] == true,
        });
        if me["features"]["alarm"] == true {
            capabilities["alarm"] = true.into();
        }
        if !me["api"].is_null() {
            capabilities["api"] = me["api"].clone();
        }
        Ok(capabilities)
    }

    pub(crate) fn report_reply_deprecation(&self, reply: bool, answer_ui: &Value) {
        let Some(warning) = crate::commands::reply_deprecation(reply, answer_ui, true) else {
            return;
        };
        if self
            .capabilities()
            .is_ok_and(|capabilities| capabilities["features"]["choice_notes"] == true)
        {
            eprintln!("{warning}");
        }
    }

    pub(crate) fn server_binding(&self) -> &str {
        &self.server_binding
    }

    pub fn read(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Value, V2Error> {
        self.read_correlated(path, query).map(|(value, _)| value)
    }

    fn read_correlated(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<(Value, Option<String>), V2Error> {
        self.read_json_correlated(self.read_request(path, query)?)
    }

    fn read_request(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<RequestBuilder, V2Error> {
        let mut url = self.url(path)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(self.client.get(url).header(ACCEPT, "application/json"))
    }

    /// The caller provides the journaled bytes and key for both first
    /// delivery and retries. This method expects a JSON response.
    pub fn write(
        &self,
        method: Method,
        path: &[&str],
        write: JsonWrite<'_>,
    ) -> Result<Value, V2Error> {
        self.write_correlated(method, path, write)
            .map(|(value, _)| value)
    }

    pub(crate) fn write_correlated(
        &self,
        method: Method,
        path: &[&str],
        write: JsonWrite<'_>,
    ) -> Result<(Value, Option<String>), V2Error> {
        let path = if versions::acknowledges(path) {
            versions::route(path, self.applied_version()?)
        } else {
            path.to_vec()
        };
        let mut request = self
            .client
            .request(method, self.url(&path)?)
            .header(ACCEPT, "application/json")
            .header("Idempotency-Key", write.key.to_string());
        if self.observe {
            request = request.header("Harklight-Ack2", "observe");
        }
        if let Some(tag) = write.if_match {
            request = request.header(IF_MATCH, tag);
        }
        if !write.body.is_empty() {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(write.body.to_vec());
        }
        self.read_json_correlated(request)
    }

    pub fn delete(&self, path: &[&str], key: Uuid) -> Result<(), V2Error> {
        let response = self.send_checked(
            self.client
                .delete(self.url(path)?)
                .header("Idempotency-Key", key.to_string()),
        )?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(());
        }
        Err(V2Error::InvalidResponse {
            request_id: header(&response, "Request-Id").map(str::to_owned),
        })
    }

    /// The version the Server applies to this CLI's requests, read from the
    /// first JSON reply; `GET /v2/me` asks when nothing has been read yet.
    fn applied_version(&self) -> Result<Option<&str>, V2Error> {
        if self.applied.get().is_none() {
            self.read(&["me"], &[])?;
        }
        Ok(self.applied.get().and_then(Option::as_deref))
    }

    fn url(&self, path: &[&str]) -> Result<Url, V2Error> {
        let mut url = self.base.clone();
        let mut segments = url
            .path_segments_mut()
            .expect("HTTPS supports path segments");
        segments.pop_if_empty();
        for segment in path {
            if matches!(*segment, "" | "." | "..") {
                return Err(V2Error::InvalidPath);
            }
            segments.push(segment);
        }
        drop(segments);
        Ok(url)
    }

    fn send(&self, request: RequestBuilder) -> Result<Response, V2Error> {
        let request = request.header(API_VERSION_HEADER, api_version());
        let request = if self.groups {
            request.header("Harklight-Features", "shared_messages,groups")
        } else if self.shared {
            request.header("Harklight-Features", "shared_messages")
        } else {
            request
        };
        request
            .send()
            .map_err(|source| self.transport_error(source))
    }

    fn send_checked(&self, request: RequestBuilder) -> Result<Response, V2Error> {
        Self::checked_response(self.send(request)?)
    }

    fn checked_response(response: Response) -> Result<Response, V2Error> {
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let request_id = header(&response, "Request-Id").map(str::to_owned);
        let retry_after = header(&response, "Retry-After").and_then(|seconds| seconds.parse().ok());
        let body = response
            .bytes()
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ErrorBody>(&bytes).ok());
        let request_id =
            request_id.or_else(|| body.as_ref().and_then(|body| body.request_id.clone()));
        if (400..500).contains(&status)
            && !body.as_ref().is_some_and(|body| {
                body.error.as_deref().and_then(error_status) == Some(status)
                    // A full storage allowance succeeds later under the same key.
                    && body.retryable == Some(body.error.as_deref() == Some(QUOTA_EXCEEDED))
                    && body
                        .request_id
                        .as_ref()
                        .is_some_and(|id| !id.is_empty() && id.chars().count() <= 128)
            })
        {
            return Err(V2Error::UnexpectedClientError { status, request_id });
        }
        let refusal = body.and_then(|mut body| {
            body.error
                .take()
                .filter(|token| error_status(token).is_some())
                .map(|token| (token, body))
        });
        let quota = refusal
            .as_ref()
            .filter(|(token, _)| token == QUOTA_EXCEEDED)
            .map(|(_, body)| {
                let members = [
                    ("allowance_bytes", &body.allowance_bytes),
                    ("used_bytes", &body.used_bytes),
                    ("reserved_bytes", &body.reserved_bytes),
                    ("billing_url", &body.billing_url),
                ];
                Value::Object(
                    members
                        .into_iter()
                        .filter_map(|(name, value)| Some((name.to_owned(), value.clone()?)))
                        .collect(),
                )
            });
        let (
            token,
            field,
            recipients,
            organization_ids,
            reason,
            message,
            sender_id,
            granted_senders,
        ) = match refusal {
            Some((token, body)) => (
                Some(token),
                body.field,
                body.recipients,
                body.organization_ids,
                body.reason,
                body.message,
                body.sender_id,
                body.granted_senders,
            ),
            None => (None, None, None, None, None, None, None, None),
        };
        Err(V2Error::Http {
            status,
            request_id,
            token,
            field,
            retry_after,
            recipients,
            organization_ids,
            reason,
            message,
            sender_id,
            granted_senders,
            quota,
        })
    }

    fn read_json(&self, request: RequestBuilder) -> Result<Value, V2Error> {
        self.read_json_correlated(request).map(|(value, _)| value)
    }

    fn read_json_correlated(
        &self,
        request: RequestBuilder,
    ) -> Result<(Value, Option<String>), V2Error> {
        self.decode_json(self.send_checked(request)?)
    }

    fn decode_json(&self, response: Response) -> Result<(Value, Option<String>), V2Error> {
        let status = response.status().as_u16();
        let request_id = header(&response, "Request-Id").map(str::to_owned);
        let applied = header(&response, API_VERSION_HEADER).map(str::to_owned);
        let maps = versions::maps_reply(applied.as_deref());
        let _ = self.applied.set(applied);
        let bytes = response.bytes().map_err(|source| V2Error::ResponseRead {
            status,
            request_id: request_id.clone(),
            source,
        })?;
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(Value::is_object)
            .map(|value| if maps { versions::reply(value) } else { value })
            .map(|value| (value, request_id.clone()))
            .ok_or(V2Error::InvalidResponse { request_id })
    }

    fn transport_error(&self, source: reqwest::Error) -> V2Error {
        if !source.is_connect() && received_handshake_failure(&source) {
            return V2Error::IdentityNotAccepted { source };
        }
        V2Error::Transport {
            address: self.address.clone(),
            source,
        }
    }
}

// The device client requires TLS 1.3. Published Server sends HandshakeFailure
// for an unrecognized client key, after rustls has authenticated the Server
// and returned the connection to HTTP. The same alert during connect is
// ambiguous, so callers must exclude connector errors.
fn received_handshake_failure(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if let Some(tls) = error.downcast_ref::<rustls::Error>() {
            return matches!(
                tls,
                rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure)
            );
        }
        let next = match error.downcast_ref::<std::io::Error>() {
            Some(io) => io.get_ref().map(|cause| cause as &dyn std::error::Error),
            None => error.source(),
        };
        let Some(next) = next else { return false };
        error = next;
    }
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response.headers().get(name)?.to_str().ok()
}

pub struct JsonWrite<'a> {
    pub key: Uuid,
    pub body: &'a [u8],
    pub if_match: Option<&'a str>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
    retryable: Option<bool>,
    request_id: Option<String>,
    field: Option<String>,
    recipients: Option<Value>,
    organization_ids: Option<Value>,
    reason: Option<String>,
    message: Option<String>,
    sender_id: Option<String>,
    granted_senders: Option<Value>,
    allowance_bytes: Option<Value>,
    used_bytes: Option<Value>,
    reserved_bytes: Option<Value>,
    billing_url: Option<Value>,
}

pub(crate) const QUOTA_EXCEEDED: &str = "storage_quota_exceeded";

fn error_status(token: &str) -> Option<u16> {
    Some(match token {
        "invalid_field" | "unsupported" => 400,
        "unauthorized" => 401,
        "forbidden" | "account_paused" | "recipient_refused" => 403,
        "not_found" => 404,
        "stale_request"
        | "already_answered"
        | "already_closed"
        | "already_retracted"
        | "not_answered"
        | "idempotency_conflict"
        | "organization_required"
        | QUOTA_EXCEEDED => 409,
        "cursor_expired" => 410,
        "precondition_failed" => 412,
        "payload_too_large" => 413,
        "no_recipients" | "decider_unreachable" => 422,
        "internal_error" => 500,
        "retry_later" | "storage_unavailable" => 503,
        _ => return None,
    })
}

/// A refusal's specific reason and plain message, when the Server supplies them.
fn refusal_detail(reason: &Option<String>, message: &Option<String>) -> String {
    match (reason, message) {
        (Some(reason), Some(message)) => format!(" ({reason}: {message})"),
        (Some(reason), None) => format!(" ({reason})"),
        (None, Some(message)) => format!(" ({message})"),
        (None, None) => String::new(),
    }
}

#[derive(Debug, Error)]
pub enum V2Error {
    #[error("This Server does not support task files.")]
    TaskFilesUnsupported,
    #[error("This Server does not support mementos.")]
    MementosUnsupported,
    #[error("server request via configured address {address} failed: {source}")]
    Transport {
        address: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("this identity is not accepted (revoked or never enrolled)")]
    IdentityNotAccepted {
        #[source]
        source: reqwest::Error,
    },
    #[error("invalid server request path")]
    InvalidPath,
    #[error("local file failed before the request: {0}")]
    LocalFile(#[source] std::io::Error),
    #[error("message ID matches multiple items; use --item-id to choose one")]
    AmbiguousMessageId,
    #[error("the Server does not support account message search")]
    AccountSearchUnsupported,
    #[error("server sent an unexpected response (request ID {request_id:?})")]
    InvalidResponse { request_id: Option<String> },
    #[error(
        "HTTP {status} response was outside the Harklight API. Check the configured address or device port."
    )]
    UnexpectedClientError {
        status: u16,
        request_id: Option<String>,
    },
    #[error("could not read HTTP {status} response (request ID {request_id:?}): {source}")]
    ResponseRead {
        status: u16,
        request_id: Option<String>,
        #[source]
        source: reqwest::Error,
    },
    #[error(
        "server returned HTTP {status}: {token:?}{} (request ID {request_id:?})",
        refusal_detail(reason, message)
    )]
    Http {
        status: u16,
        token: Option<String>,
        field: Option<String>,
        request_id: Option<String>,
        retry_after: Option<u64>,
        recipients: Option<Value>,
        organization_ids: Option<Value>,
        reason: Option<String>,
        message: Option<String>,
        sender_id: Option<String>,
        granted_senders: Option<Value>,
        /// Allowance figures of a `storage_quota_exceeded` refusal.
        quota: Option<Value>,
    },
}

impl V2Error {
    /// Common CLI refusal fields. Callers decide which failures to report or save.
    pub fn refusal_output(&self, operation: &str) -> Value {
        let mut output = serde_json::json!({"kind":"refused","operation":operation});
        if let Self::Http {
            status,
            token,
            field,
            reason,
            message,
            sender_id,
            granted_senders,
            request_id,
            ..
        } = self
        {
            output["status"] = (*status).into();
            output["error"] = serde_json::json!(token);
            for (key, value) in [
                ("field", field),
                ("reason", reason),
                ("message", message),
                ("sender_id", sender_id),
                ("request_id", request_id),
            ] {
                if let Some(value) = value {
                    output[key] = value.as_str().into();
                }
            }
            if let Some(granted) = granted_senders {
                output["granted_senders"] = granted.clone();
            }
        }
        output
    }

    pub fn permits_account_fallback(&self) -> bool {
        self.is_not_found()
            || matches!(self, Self::Http { status: 403, token: Some(token), .. } if token == "forbidden")
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Http { status: 404, token: Some(token), .. } if token == "not_found")
    }

    pub fn is_internal_error(&self) -> bool {
        matches!(self, Self::Http { status: 500, token: Some(token), .. } if token == "internal_error")
    }

    pub fn outcome_unknown(&self) -> bool {
        match self {
            Self::Transport { .. }
            | Self::IdentityNotAccepted { .. }
            | Self::InvalidResponse { .. }
            | Self::UnexpectedClientError { .. }
            | Self::ResponseRead { .. } => true,
            Self::Http { status, .. } => *status >= 500,
            Self::InvalidPath
            | Self::LocalFile(_)
            | Self::AmbiguousMessageId
            | Self::AccountSearchUnsupported
            | Self::MementosUnsupported
            | Self::TaskFilesUnsupported => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::test_tls::{SlowServer, TLS_NAME};

    #[test]
    fn detects_only_the_typed_peer_handshake_failure() {
        use rustls::{AlertDescription, CertificateError, Error};

        assert!(received_handshake_failure(&std::io::Error::other(
            Error::AlertReceived(AlertDescription::HandshakeFailure)
        )));
        for error in [
            Error::InvalidCertificate(CertificateError::UnknownIssuer),
            Error::InvalidCertificate(CertificateError::NotValidForName),
            Error::AlertReceived(AlertDescription::DecodeError),
        ] {
            assert!(!received_handshake_failure(&std::io::Error::other(error)));
        }
        assert!(!received_handshake_failure(&std::io::Error::other(
            "received fatal alert: HandshakeFailure"
        )));
    }

    #[test]
    fn reads_on_the_enrolled_device_port_with_encoded_ids_and_queries() {
        let server = SlowServer::answer_after(Duration::ZERO, r#"{"rev":1,"entries":[]}"#);
        let identity = EnrolledIdentity::for_test(
            "127.0.0.1",
            TLS_NAME,
            server.port,
            server.ca_pem.as_bytes(),
        );
        let client = AgentClient::new(identity).unwrap();
        let response = client
            .read(
                &["agent", "messages", "item/one", "entries"],
                &[("before", "+&")],
            )
            .unwrap();

        assert_eq!(response, json!({"rev":1,"entries":[]}));
        assert_eq!(
            server.request_line().trim_end(),
            "GET /v2/agent/messages/item%2Fone/entries?before=%2B%26 HTTP/1.1"
        );
    }

    #[test]
    fn put_sends_the_saved_body_and_key_without_reserializing() {
        let server = SlowServer::answer_after(
            Duration::ZERO,
            r#"{"rev":2,"message":{"answer":18446744073709551617}}"#,
        );
        let client = client_for(&server);
        let key = Uuid::new_v4();
        let body = br#"{ "message" : { "title":"Progress" }, "file_ids" : [ "abc" ] }"#;
        let response = client
            .write(
                Method::PUT,
                &["agent", "messages", "one"],
                JsonWrite {
                    key,
                    body,
                    if_match: Some(r#""1""#),
                },
            )
            .unwrap();

        assert_eq!(
            response["message"]["answer"].to_string(),
            "18446744073709551617"
        );
        let request = server.request();
        assert_eq!(
            request.line.trim_end(),
            "PUT /v2/agent/messages/one HTTP/1.1"
        );
        assert!(
            request
                .headers
                .contains(&("idempotency-key".into(), key.to_string()))
        );
        assert!(
            request
                .headers
                .contains(&("if-match".into(), r#""1""#.into()))
        );
        assert_eq!(request.body, body);
    }

    #[test]
    fn service_refusal_preserves_retry_after_and_request_id() {
        let server = SlowServer::respond(
            Duration::ZERO,
            "503 Service Unavailable",
            &[("Retry-After", "2"), ("Request-Id", "req-1")],
            r#"{"error":"storage_unavailable","retryable":true,"request_id":"req-1"}"#,
        );
        let error = client_for(&server).read(&["me"], &[]).unwrap_err();

        assert!(error.outcome_unknown());
        assert!(matches!(
            error,
            V2Error::Http { status: 503, token: Some(token), request_id: Some(id), retry_after: Some(2), .. }
                if token == "storage_unavailable" && id == "req-1"
        ));
        assert_eq!(server.request_line().trim_end(), "GET /v2/me HTTP/1.1");
    }

    #[test]
    fn truncated_503_keeps_status_and_response_headers() {
        let server = SlowServer::truncated(
            "503 Service Unavailable",
            &[("Request-Id", "header-id"), ("Retry-After", "9")],
            r#"{"error":"storage_unavailable""#,
        );
        let error = client_for(&server).read(&["me"], &[]).unwrap_err();
        assert!(error.outcome_unknown());
        assert!(matches!(
            error,
            V2Error::Http {
                status: 503, token: None, request_id: Some(id), retry_after: Some(9), ..
            } if id == "header-id"
        ));
        server.request();
    }

    #[test]
    fn refusal_reason_and_message_are_kept_and_shown() {
        let refused = SlowServer::respond(
            Duration::ZERO,
            "403 Forbidden",
            &[("Request-Id", "refusal-id")],
            r#"{"error":"forbidden","retryable":false,"request_id":"refusal-id","field":"sender_id","reason":"sender_not_granted","message":"This connection is not granted sender ID \"app:other\".","sender_id":"app:other","granted_senders":["app:agent/"]}"#,
        );
        let error = client_for(&refused).read(&["me"], &[]).unwrap_err();
        let shown = error.to_string();
        assert!(shown.contains("sender_not_granted"), "{shown}");
        assert!(shown.contains("not granted sender ID"), "{shown}");
        assert!(matches!(
            error,
            V2Error::Http { status: 403, token: Some(token), reason: Some(reason), message: Some(_),
                sender_id: Some(sender), granted_senders: Some(granted), .. }
                if token == "forbidden" && reason == "sender_not_granted" && sender == "app:other"
                    && granted == serde_json::json!(["app:agent/"])
        ));
        refused.request();
    }

    #[test]
    fn closed_error_tokens_and_request_id_precedence() {
        let bad_token = SlowServer::respond(
            Duration::ZERO,
            "409 Conflict",
            &[("Request-Id", "header-id")],
            r#"{"error":"unexpected_detail","retryable":false,"request_id":"body-id"}"#,
        );
        let error = client_for(&bad_token).read(&["me"], &[]).unwrap_err();
        assert!(!error.to_string().contains("unexpected_detail"));
        assert!(matches!(
            error,
            V2Error::UnexpectedClientError { status: 409, request_id: Some(id) } if id == "header-id"
        ));
        bad_token.request();

        let no_body_id = SlowServer::respond(
            Duration::ZERO,
            "400 Bad Request",
            &[("Request-Id", "request-id")],
            r#"{"error":"invalid_field","retryable":false,"field":"sender"}"#,
        );
        let error = client_for(&no_body_id).read(&["me"], &[]).unwrap_err();
        assert!(matches!(
            error,
            V2Error::UnexpectedClientError { status: 400, request_id: Some(id) } if id == "request-id"
        ));
        no_body_id.request();

        let valid = SlowServer::respond(
            Duration::ZERO,
            "400 Bad Request",
            &[("Request-Id", "header-id")],
            r#"{"error":"invalid_field","retryable":false,"field":"sender","request_id":"body-id"}"#,
        );
        let error = client_for(&valid).read(&["me"], &[]).unwrap_err();
        assert!(matches!(
            error,
            V2Error::Http { status: 400, token: Some(token), field: Some(field), request_id: Some(id), .. }
                if token == "invalid_field" && field == "sender" && id == "header-id"
        ));
        valid.request();
    }

    #[test]
    fn enrolled_https_calls_do_not_follow_redirects() {
        let server = SlowServer::respond(
            Duration::ZERO,
            "307 Temporary Redirect",
            &[("Location", "/other")],
            "",
        );
        let result = client_for(&server).write(
            Method::POST,
            &["agent", "messages"],
            JsonWrite {
                key: Uuid::new_v4(),
                body: b"{}",
                if_match: None,
            },
        );
        assert!(matches!(result, Err(V2Error::Http { status: 307, .. })));
        assert_eq!(
            server.request_line().trim_end(),
            "POST /v2/agent/messages HTTP/1.1"
        );
    }

    fn client_for(server: &SlowServer) -> AgentClient {
        AgentClient::new(EnrolledIdentity::for_test(
            "127.0.0.1",
            TLS_NAME,
            server.port,
            server.ca_pem.as_bytes(),
        ))
        .unwrap()
    }
}

mod reads;
pub mod writes;

mod files;
pub use files::Download;

pub mod sends;

pub mod mutations;

pub mod person;

pub mod feed;

mod versions;
