use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, PKCS_RSA_SHA256, RsaKeySize,
};
use reqwest::{
    Certificate, Url,
    blocking::Client,
    header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::connect::{ConnectAddressResolver, resolve_configured_address};

mod invitation;
pub use invitation::start_invitation;
pub use invitation::{resume_setup, start_setup};

const EXIT_LOCAL: i32 = 1;
const EXIT_REFUSED: i32 = 2;
const EXIT_UNSUPPORTED: i32 = 5;
const EXIT_UNKNOWN: i32 = 7;

#[derive(Debug)]
pub struct EnrollmentError {
    pub message: String,
    pub exit_code: i32,
}

impl EnrollmentError {
    fn local(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_LOCAL,
        }
    }

    fn refused(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_REFUSED,
        }
    }

    fn unsupported(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_UNSUPPORTED,
        }
    }

    fn unknown(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_UNKNOWN,
        }
    }
}

#[derive(Debug, Clone)]
struct Endpoint {
    address: String,
    tls_name: String,
    port: u16,
}

impl Endpoint {
    fn url(&self, path: &str) -> Result<Url, EnrollmentError> {
        Url::parse(&format!("https://{}:{}{path}", self.tls_name, self.port))
            .map_err(|error| EnrollmentError::local(format!("invalid TLS name: {error}")))
    }

    fn display(&self) -> String {
        format!(
            "{}:{} (TLS name {})",
            self.address, self.port, self.tls_name
        )
    }
}

#[derive(Debug)]
struct EnrollmentContext {
    identity_dir: PathBuf,
    ca_pem: Vec<u8>,
    ca_sha256: String,
    endpoint: Endpoint,
}

#[derive(Debug, Serialize, Deserialize)]
struct ServerFile {
    address: String,
    name: String,
    port: u16,
    ca_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingFile {
    approval_code: String,
    status_secret: String,
    // A waiting request does not expire. Current Servers send `null`; older
    // Servers and pending.json files written by older Agents carry numbers,
    // which are kept for display only and never enforced here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_expires_at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollmentFile {
    person_id: String,
    device_id: String,
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

#[derive(Debug)]
enum RequestFailure {
    Connect(String),
    Unknown(String),
    Local(String),
}

trait EnrollmentTransport {
    fn post(&self, path: &str, payload: &Value) -> Result<HttpResponse, RequestFailure>;
}

/// Posts an enrollment request that says it is an agent connection. A Server
/// older than 0.2.38 refuses the extra `enrollment_kind` member as malformed
/// before using the request, so the same request is sent again without it.
fn post_agent_enrollment(
    transport: &impl EnrollmentTransport,
    payload: &Value,
) -> Result<HttpResponse, RequestFailure> {
    let mut typed = payload.clone();
    typed["enrollment_kind"] = "agent".into();
    let response = transport.post("/enroll", &typed)?;
    let malformed = response.status == 400
        && serde_json::from_slice::<Value>(&response.body)
            .is_ok_and(|body| body["error"] == "invalid_request");
    if malformed {
        transport.post("/enroll", payload)
    } else {
        Ok(response)
    }
}

struct HttpsTransport {
    client: Client,
    endpoint: Endpoint,
}

impl HttpsTransport {
    fn new(endpoint: Endpoint, ca_pem: &[u8]) -> Result<Self, EnrollmentError> {
        let certificate = Certificate::from_pem(ca_pem).map_err(|error| {
            EnrollmentError::local(format!(
                "could not load the configured CA certificate: {error}"
            ))
        })?;
        let client = Client::builder()
            .tls_backend_rustls()
            .tls_certs_only([certificate])
            .dns_resolver(Arc::new(ConnectAddressResolver::new(
                endpoint.address.clone(),
                endpoint.tls_name.clone(),
            )))
            .tls_version_min(reqwest::tls::Version::TLS_1_3)
            .tls_version_max(reqwest::tls::Version::TLS_1_3)
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            // Wait for the Server's answer or a real connection failure.
            .timeout(None)
            .build()
            .map_err(|error| EnrollmentError::local(format!("could not configure TLS: {error}")))?;
        Ok(Self { client, endpoint })
    }
}

impl EnrollmentTransport for HttpsTransport {
    fn post(&self, path: &str, payload: &Value) -> Result<HttpResponse, RequestFailure> {
        let body = serde_json::to_vec(payload)
            .map_err(|error| RequestFailure::Local(format!("could not encode request: {error}")))?;
        let url = self
            .endpoint
            .url(path)
            .map_err(|error| RequestFailure::Local(error.message))?;
        let response = self
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_LENGTH, body.len().to_string())
            .header(CONNECTION, "close")
            .body(body)
            .send()
            .map_err(|error| {
                if error.is_connect() {
                    RequestFailure::Connect(error.to_string())
                } else {
                    RequestFailure::Unknown(error.to_string())
                }
            })?;
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .map_err(|error| RequestFailure::Unknown(error.to_string()))?
            .to_vec();
        Ok(HttpResponse { status, body })
    }
}

pub fn start(
    identity_dir: Option<&Path>,
    ca_file: Option<&Path>,
    connect: Option<&str>,
    tls_name: Option<&str>,
    port: Option<&str>,
    label: Option<&str>,
    device_port: Option<u16>,
) -> Result<(), EnrollmentError> {
    let label = required(label, "--label")?;
    let context = make_context(identity_dir, ca_file, connect, tls_name, port)?;
    let device_port = device_port
        .filter(|port| *port != 0)
        .ok_or_else(|| EnrollmentError::local("provide --device-port for the enrolled API"))?;

    resolve_before_mutation(&context.endpoint)?;
    let transport = HttpsTransport::new(context.endpoint.clone(), &context.ca_pem)?;
    initialize_identity(&context, device_port, None)?;
    let pending = submit_existing(&context.identity_dir, label, &transport, &context.endpoint)?;
    write_json_private(&context.identity_dir, "pending.json", &pending)?;
    print_pending(&pending)
}

fn initialize_identity(
    context: &EnrollmentContext,
    device_port: u16,
    device_url: Option<String>,
) -> Result<(), EnrollmentError> {
    create_identity_directory(&context.identity_dir)?;
    let server = ServerFile {
        address: context.endpoint.address.clone(),
        name: context.endpoint.tls_name.clone(),
        port: context.endpoint.port,
        ca_sha256: context.ca_sha256.clone(),
        device_port: Some(device_port),
        device_url,
    };
    write_json_private(&context.identity_dir, "server.json", &server)?;

    let (certificate_pem, key_pem) = generate_identity()?;
    atomic_write(&context.identity_dir, "identity.key", key_pem.as_bytes())?;
    atomic_write(
        &context.identity_dir,
        "identity.pem",
        certificate_pem.as_bytes(),
    )
}

pub fn retry(
    identity_dir: Option<&Path>,
    ca_file: Option<&Path>,
    connect: Option<&str>,
    tls_name: Option<&str>,
    port: Option<&str>,
    label: Option<&str>,
) -> Result<(), EnrollmentError> {
    if let Some(saved) = invitation::saved(identity_dir)? {
        return saved.finish(true);
    }
    let label = required(label, "--label")?;
    let context = make_context(identity_dir, ca_file, connect, tls_name, port)?;
    verify_existing_server(&context)?;
    resolve_before_mutation(&context.endpoint)?;
    let transport = HttpsTransport::new(context.endpoint.clone(), &context.ca_pem)?;
    retry_with(&context.identity_dir, label, &transport, &context.endpoint)
}

fn retry_with(
    identity_dir: &Path,
    label: &str,
    transport: &impl EnrollmentTransport,
    endpoint: &Endpoint,
) -> Result<(), EnrollmentError> {
    if let Some(pending) = read_optional_pending(identity_dir)? {
        let state = query_status(identity_dir, &pending, transport, endpoint)?;
        // An older Server may still report `expired`; an unknown secret (for
        // example one replaced by a later restart) is `not_found`. Either way,
        // submit the same key again: the Server returns its waiting request.
        let resubmit = match state {
            StatusOutcome::Expired => true,
            StatusOutcome::NotFound => !identity_dir.join("enrollment.json").exists(),
            _ => false,
        };
        if !resubmit {
            return print_status_outcome(identity_dir, &pending, state);
        }
    } else if identity_dir.join("pending.json").exists() {
        return Err(EnrollmentError::local(
            "pending.json exists but could not be read as a pending enrollment",
        ));
    }
    let pending = submit_existing(identity_dir, label, transport, endpoint)?;
    write_json_private(identity_dir, "pending.json", &pending)?;
    print_pending(&pending)
}

pub fn status(
    identity_dir: Option<&Path>,
    ca_file: Option<&Path>,
    connect: Option<&str>,
    tls_name: Option<&str>,
    port: Option<&str>,
) -> Result<(), EnrollmentError> {
    if let Some(saved) = invitation::saved(identity_dir)? {
        return saved.finish(false);
    }
    let context = make_context(identity_dir, ca_file, connect, tls_name, port)?;
    verify_existing_server(&context)?;
    resolve_before_mutation(&context.endpoint)?;
    let transport = HttpsTransport::new(context.endpoint.clone(), &context.ca_pem)?;
    let pending = read_optional_pending(&context.identity_dir)?.ok_or_else(|| {
        EnrollmentError::local(
            "pending.json is missing; this identity directory has no request to check",
        )
    })?;
    let state = query_status(
        &context.identity_dir,
        &pending,
        &transport,
        &context.endpoint,
    )?;
    print_status_outcome(&context.identity_dir, &pending, state)
}

fn make_context(
    identity_dir: Option<&Path>,
    ca_file: Option<&Path>,
    connect: Option<&str>,
    tls_name: Option<&str>,
    port: Option<&str>,
) -> Result<EnrollmentContext, EnrollmentError> {
    let identity_dir = identity_path(identity_dir)?;
    let ca_file = ca_file
        .map(Path::to_path_buf)
        .or_else(|| env_path("HARKLIGHT_CA_FILE"))
        .ok_or_else(|| EnrollmentError::local("provide --ca-file or HARKLIGHT_CA_FILE"))?;
    let endpoint = parse_endpoint(connect, tls_name, port)?;
    let ca_pem = fs::read(&ca_file).map_err(|error| {
        EnrollmentError::local(format!(
            "could not read CA file {}: {error}",
            ca_file.display()
        ))
    })?;
    Certificate::from_pem(&ca_pem).map_err(|error| {
        EnrollmentError::local(format!(
            "could not load CA file {}: {error}",
            ca_file.display()
        ))
    })?;
    let ca_sha256 = hex::encode(Sha256::digest(&ca_pem));
    Ok(EnrollmentContext {
        identity_dir,
        ca_pem,
        ca_sha256,
        endpoint,
    })
}

fn parse_endpoint(
    connect: Option<&str>,
    tls_name: Option<&str>,
    port: Option<&str>,
) -> Result<Endpoint, EnrollmentError> {
    let address = required(connect, "--connect")?;
    if address.trim().is_empty() || address.trim() != address {
        return Err(EnrollmentError::local(
            "--connect must be an IP address or DNS name without surrounding whitespace",
        ));
    }
    let tls_name = required(tls_name, "--name")?;
    if tls_name.trim().is_empty() || tls_name.trim() != tls_name {
        return Err(EnrollmentError::local("--name must be a TLS DNS name"));
    }
    let port = required(port, "--port")?
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| EnrollmentError::local("--port must be an integer from 1 to 65535"))?;
    let endpoint = Endpoint {
        address: address.to_owned(),
        tls_name: tls_name.to_owned(),
        port,
    };
    let url = endpoint.url("/enroll")?;
    if url.host_str().is_none() || url.path() != "/enroll" || url.port() != Some(port) {
        return Err(EnrollmentError::local("--name must be a TLS DNS name"));
    }
    Ok(endpoint)
}

fn required<'a>(value: Option<&'a str>, option: &str) -> Result<&'a str, EnrollmentError> {
    value.ok_or_else(|| EnrollmentError::local(format!("provide required {option} input")))
}

fn resolve_before_mutation(endpoint: &Endpoint) -> Result<Vec<SocketAddr>, EnrollmentError> {
    resolve_configured_address(&endpoint.address).map_err(|error| {
        EnrollmentError::local(format!(
            "could not resolve connect address {}: {error}",
            endpoint.address
        ))
    })
}

fn verify_existing_server(context: &EnrollmentContext) -> Result<(), EnrollmentError> {
    ensure_private_directory(&context.identity_dir)?;
    let server_path = context.identity_dir.join("server.json");
    let bytes = fs::read(&server_path).map_err(|error| {
        EnrollmentError::local(format!("could not read {}: {error}", server_path.display()))
    })?;
    let server: ServerFile = serde_json::from_slice(&bytes).map_err(|error| {
        EnrollmentError::local(format!(
            "invalid JSON in {}: {error}",
            server_path.display()
        ))
    })?;
    if server.address != context.endpoint.address
        || server.name != context.endpoint.tls_name
        || server.port != context.endpoint.port
        || server.ca_sha256 != context.ca_sha256
    {
        return Err(EnrollmentError::local(
            "this identity directory belongs to a different server",
        ));
    }
    Ok(())
}

fn create_identity_directory(path: &Path) -> Result<(), EnrollmentError> {
    if path.exists() {
        return Err(EnrollmentError::local(
            "identity directory already exists; use enroll retry or enroll status, or choose a new directory",
        ));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            EnrollmentError::local(format!(
                "could not create identity directory parent: {error}"
            ))
        })?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(EnrollmentError::local(
                "identity directory already exists; use enroll retry or enroll status, or choose a new directory",
            ));
        }
        Err(error) => {
            return Err(EnrollmentError::local(format!(
                "could not create identity directory {}: {error}",
                path.display()
            )));
        }
    }
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|error| {
        EnrollmentError::local(format!("could not protect identity directory: {error}"))
    })?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| {
                EnrollmentError::local(format!("could not persist identity directory: {error}"))
            })?;
    }
    Ok(())
}

fn generate_identity() -> Result<(String, String), EnrollmentError> {
    let key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048).map_err(|error| {
        EnrollmentError::local(format!("could not generate identity key: {error}"))
    })?;
    let now = time::OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.not_before = now;
    params.not_after = now + time::Duration::days(365);
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "attention-device");
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let certificate = params.self_signed(&key).map_err(|error| {
        EnrollmentError::local(format!("could not create identity certificate: {error}"))
    })?;
    Ok((certificate.pem(), key.serialize_pem()))
}

fn submit_existing(
    identity_dir: &Path,
    label: &str,
    transport: &impl EnrollmentTransport,
    endpoint: &Endpoint,
) -> Result<PendingFile, EnrollmentError> {
    let certificate_path = identity_dir.join("identity.pem");
    ensure_private_file(&certificate_path)?;
    let certificate = fs::read_to_string(&certificate_path).map_err(|error| {
        EnrollmentError::local(format!("could not read identity certificate: {error}"))
    })?;
    let response = post_agent_enrollment(
        transport,
        &json!({"public_certificate": certificate, "label": label}),
    )
    .map_err(|error| request_error(error, endpoint))?;
    let value = parse_response(response, endpoint)?;
    if let Some(error) = refusal_response(&value, endpoint)? {
        return Err(error);
    }
    if value.get("status") != Some(&Value::from(200)) {
        return Err(EnrollmentError::unsupported(
            "the Server returned an unsupported enrollment response",
        ));
    }
    let pending: PendingFile = serde_json::from_value(value["body"].clone()).map_err(|error| {
        EnrollmentError::unsupported(format!(
            "the Server returned an invalid enrollment response: {error}"
        ))
    })?;
    if !valid_code(&pending.approval_code) || !valid_secret(&pending.status_secret) {
        return Err(EnrollmentError::unsupported(
            "the Server returned an invalid enrollment response",
        ));
    }
    Ok(pending)
}

fn query_status(
    identity_dir: &Path,
    pending: &PendingFile,
    transport: &impl EnrollmentTransport,
    endpoint: &Endpoint,
) -> Result<StatusOutcome, EnrollmentError> {
    query_bound_status(
        identity_dir,
        &pending.status_secret,
        transport,
        endpoint,
        None,
    )
}

fn query_bound_status(
    identity_dir: &Path,
    status_secret: &str,
    transport: &impl EnrollmentTransport,
    endpoint: &Endpoint,
    expected_person: Option<&str>,
) -> Result<StatusOutcome, EnrollmentError> {
    let response = transport
        .post("/enroll/status", &json!({"status_secret": status_secret}))
        .map_err(|error| request_error(error, endpoint))?;
    let value = parse_response(response, endpoint)?;
    if value["status"] == 404 && value["body"]["error"] == "not_found" {
        return Ok(StatusOutcome::NotFound);
    }
    if let Some(error) = refusal_response(&value, endpoint)? {
        return Err(error);
    }
    if value.get("status") != Some(&Value::from(200)) {
        return Err(EnrollmentError::unsupported(
            "the Server returned an unsupported enrollment status response",
        ));
    }
    status_outcome(identity_dir, &value["body"], expected_person)
}

fn status_outcome(
    identity_dir: &Path,
    body: &Value,
    expected_person: Option<&str>,
) -> Result<StatusOutcome, EnrollmentError> {
    match body.get("state").and_then(Value::as_str) {
        Some("approved") => {
            let person_id = nonempty_string(body, "person_id")?;
            let device_id = nonempty_string(body, "device_id")?;
            if expected_person.is_some_and(|expected| expected != person_id) {
                return Err(EnrollmentError::refused(
                    "the approved enrollment does not match the invitation's account",
                ));
            }
            let enrollment = EnrollmentFile {
                person_id: person_id.to_owned(),
                device_id: device_id.to_owned(),
            };
            write_json_private(identity_dir, "enrollment.json", &enrollment)?;
            Ok(StatusOutcome::Approved {
                person_id: enrollment.person_id,
                device_id: enrollment.device_id,
            })
        }
        Some("pending") => Ok(StatusOutcome::State("pending")),
        Some("expired") => Ok(StatusOutcome::Expired),
        Some("revoked") => Ok(StatusOutcome::State("revoked")),
        Some("declined") => Ok(StatusOutcome::State("declined")),
        Some("cancelled") => Ok(StatusOutcome::State("cancelled")),
        _ => Err(EnrollmentError::unsupported(
            "the Server returned an invalid enrollment status response",
        )),
    }
}

fn nonempty_string<'a>(value: &'a Value, field: &str) -> Result<&'a str, EnrollmentError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            EnrollmentError::unsupported(format!(
                "the Server returned an invalid enrollment status response: missing {field}"
            ))
        })
}

#[derive(Debug)]
enum StatusOutcome {
    Approved {
        person_id: String,
        device_id: String,
    },
    State(&'static str),
    Expired,
    NotFound,
}

fn print_status_outcome(
    identity_dir: &Path,
    pending: &PendingFile,
    outcome: StatusOutcome,
) -> Result<(), EnrollmentError> {
    let value = status_output(identity_dir, pending, outcome)?;
    print_invitation_outcome(&value)
}

fn status_output(
    identity_dir: &Path,
    pending: &PendingFile,
    outcome: StatusOutcome,
) -> Result<Value, EnrollmentError> {
    Ok(match outcome {
        StatusOutcome::Approved {
            person_id,
            device_id,
        } => {
            json!({"state":"approved","person_id":person_id,"device_id":device_id})
        }
        StatusOutcome::State(state) => json!({"state":state,"approval_code":pending.approval_code}),
        StatusOutcome::Expired => json!({"state":"expired","approval_code":pending.approval_code}),
        StatusOutcome::NotFound => {
            if !identity_dir.join("enrollment.json").exists() {
                return Err(EnrollmentError::refused(
                    "this enrollment request is unknown or past its readback deadline; run `harklight-agent enroll retry`",
                ));
            }
            let enrollment = read_enrollment(identity_dir)?;
            json!({
                "state":"approved",
                "person_id":enrollment.person_id,
                "device_id":enrollment.device_id,
                "readback":"ended"
            })
        }
    })
}

fn print_invitation_outcome(value: &Value) -> Result<(), EnrollmentError> {
    emit_json(value)?;
    match value["state"].as_str() {
        Some("pending") => print_approval_guidance(),
        Some("revoked" | "declined" | "cancelled") => eprintln!(
            "This enrollment request will not be approved; use a new identity directory to start another request."
        ),
        Some("expired") => eprintln!(
            "This enrollment request has expired; run `harklight-agent enroll retry` to submit the same key again."
        ),
        _ => {}
    }
    Ok(())
}

fn print_pending(pending: &PendingFile) -> Result<(), EnrollmentError> {
    emit_json(&pending_output(pending))?;
    print_approval_guidance();
    Ok(())
}

fn print_approval_guidance() {
    eprintln!(
        "Approve this connection in Devices using this code, then run `harklight-agent enroll status`."
    );
}

fn request_error(error: RequestFailure, endpoint: &Endpoint) -> EnrollmentError {
    match error {
        RequestFailure::Connect(reason) => EnrollmentError::local(format!(
            "could not connect to {}: {reason}",
            endpoint.display()
        )),
        RequestFailure::Unknown(reason) => EnrollmentError::unknown(format!(
            "the outcome of the request to {} is unknown; the Server may have accepted it. Keep this identity directory and run `harklight-agent enroll retry`. {reason}",
            endpoint.display()
        )),
        RequestFailure::Local(reason) => EnrollmentError::local(reason),
    }
}

fn parse_response(response: HttpResponse, endpoint: &Endpoint) -> Result<Value, EnrollmentError> {
    let body: Value = serde_json::from_slice(&response.body).map_err(|error| {
        EnrollmentError::unsupported(format!(
            "the Server returned an unsupported response from {}: {error}",
            endpoint.display()
        ))
    })?;
    Ok(json!({"status":response.status,"body":body}))
}

fn refusal_response(
    response: &Value,
    endpoint: &Endpoint,
) -> Result<Option<EnrollmentError>, EnrollmentError> {
    let status = response
        .get("status")
        .and_then(Value::as_u64)
        .unwrap_or_default() as u16;
    if status == 200 {
        return Ok(None);
    }
    let error = response
        .get("body")
        .and_then(|body| body.get("error"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = match (status, error) {
        (409, "key_pending") => Some((
            EXIT_REFUSED,
            "The Server already holds a request for this key. Continue its invitation flow if it came from an invitation, or start over with `enroll start` in a new identity directory.",
        )),
        (409, "key_in_use") => Some((
            EXIT_REFUSED,
            "This key is already enrolled; use `harklight-agent enroll status`, or start over in a new identity directory.",
        )),
        (400, "invalid_request") => Some((
            EXIT_REFUSED,
            "The Server refused the request as malformed; check the label and certificate.",
        )),
        (404, "not_found") => Some((
            EXIT_REFUSED,
            "not_found: this enrollment request is unknown or past its readback deadline; run `harklight-agent enroll retry`.",
        )),
        (503, "capacity" | "unavailable") => Some((
            EXIT_REFUSED,
            "The Server cannot take enrollments right now; nothing was accepted. Run `harklight-agent enroll retry` later.",
        )),
        _ => None,
    };
    match message {
        Some((exit_code, message)) => Ok(Some(EnrollmentError {
            message: message.to_owned(),
            exit_code,
        })),
        None => Err(EnrollmentError::unsupported(format!(
            "the Server returned unsupported HTTP {status} from {}",
            endpoint.display()
        ))),
    }
}

fn read_optional_pending(identity_dir: &Path) -> Result<Option<PendingFile>, EnrollmentError> {
    let path = identity_dir.join("pending.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(EnrollmentError::local(format!(
                "could not read {}: {error}",
                path.display()
            )));
        }
    };
    ensure_private_file(&path)?;
    let pending: PendingFile = serde_json::from_slice(&bytes).map_err(|error| {
        EnrollmentError::local(format!("invalid JSON in {}: {error}", path.display()))
    })?;
    if !valid_code(&pending.approval_code) || !valid_secret(&pending.status_secret) {
        return Err(EnrollmentError::local(
            "pending.json contains an invalid enrollment record",
        ));
    }
    Ok(Some(pending))
}

fn read_enrollment(identity_dir: &Path) -> Result<EnrollmentFile, EnrollmentError> {
    let path = identity_dir.join("enrollment.json");
    ensure_private_file(&path)?;
    let bytes = fs::read(&path).map_err(|error| {
        EnrollmentError::local(format!("could not read {}: {error}", path.display()))
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        EnrollmentError::local(format!("invalid JSON in {}: {error}", path.display()))
    })
}

fn write_json_private<T: Serialize>(
    directory: &Path,
    name: &str,
    value: &T,
) -> Result<(), EnrollmentError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|error| EnrollmentError::local(format!("could not encode {name}: {error}")))?;
    atomic_write(directory, name, &bytes)
}

fn atomic_write(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), EnrollmentError> {
    let temporary = directory.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary).map_err(|error| {
        EnrollmentError::local(format!("could not create temporary {name}: {error}"))
    })?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(EnrollmentError::local(format!(
            "could not write {name}: {error}"
        )));
    }
    #[cfg(unix)]
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        EnrollmentError::local(format!("could not protect {name}: {error}"))
    })?;
    if let Err(error) = fs::rename(&temporary, directory.join(name)) {
        let _ = fs::remove_file(&temporary);
        return Err(EnrollmentError::local(format!(
            "could not publish {name}: {error}"
        )));
    }
    sync_directory(directory)
}

fn sync_directory(directory: &Path) -> Result<(), EnrollmentError> {
    File::open(directory)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            EnrollmentError::local(format!("could not persist directory changes: {error}"))
        })
}

fn ensure_private_directory(directory: &Path) -> Result<(), EnrollmentError> {
    let metadata = fs::metadata(directory).map_err(|error| {
        EnrollmentError::local(format!("could not inspect identity directory: {error}"))
    })?;
    if !metadata.is_dir() {
        return Err(EnrollmentError::local("identity path is not a directory"));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(|error| {
            EnrollmentError::local(format!(
                "could not make the identity directory private (mode 0700): {}: {error}",
                directory.display()
            ))
        })?;
    }
    Ok(())
}

fn ensure_private_file(path: &Path) -> Result<(), EnrollmentError> {
    let metadata = fs::metadata(path).map_err(|error| {
        EnrollmentError::local(format!("could not inspect {}: {error}", path.display()))
    })?;
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
            EnrollmentError::local(format!(
                "could not make the identity file private (mode 0600): {}: {error}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

fn valid_code(code: &str) -> bool {
    code.len() == 10
        && code
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || (b'2'..=b'7').contains(&byte))
}

fn valid_secret(secret: &str) -> bool {
    secret.len() == 64
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn identity_path(identity_dir: Option<&Path>) -> Result<PathBuf, EnrollmentError> {
    identity_dir
        .map(Path::to_path_buf)
        .or_else(|| env_path("HARKLIGHT_IDENTITY_DIR"))
        .map(Ok)
        .unwrap_or_else(crate::config::default_identity_dir)
        .map_err(|error| EnrollmentError::local(error.to_string()))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn emit_json(value: &Value) -> Result<(), EnrollmentError> {
    let mut stdout = io::stdout().lock();
    let bytes = serde_json::to_vec(value)
        .map_err(|error| EnrollmentError::local(format!("could not encode output: {error}")))?;
    stdout
        .write_all(&bytes)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(|error| EnrollmentError::local(format!("stdout write failed: {error}")))
}

fn pending_output(pending: &PendingFile) -> Value {
    let mut output = json!({"state":"pending","approval_code":pending.approval_code});
    if let Some(deadline) = pending.expires_at {
        output["expires_at"] = deadline.into();
    }
    if let Some(deadline) = pending.status_expires_at {
        output["status_expires_at"] = deadline.into();
    }
    output
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::{
        Endpoint, EnrollmentError, EnrollmentTransport, HttpResponse, HttpsTransport, PendingFile,
        RequestFailure, StatusOutcome, generate_identity, parse_endpoint, pending_output,
        query_status, read_optional_pending, retry_with, start, submit_existing,
        write_json_private,
    };

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("harklight-enroll-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            #[cfg(unix)]
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn enrollment_request_waits_for_a_server_answer_slower_than_the_old_limits() {
        let delay = Duration::from_secs(35);
        let server = crate::test_tls::SlowServer::answer_after(delay, r#"{"status":200}"#);
        let transport = HttpsTransport::new(
            Endpoint {
                address: "127.0.0.1".into(),
                tls_name: crate::test_tls::TLS_NAME.into(),
                port: server.port,
            },
            server.ca_pem.as_bytes(),
        )
        .unwrap();

        let started = std::time::Instant::now();
        let response = transport
            .post(
                "/enroll",
                &json!({"public_certificate":"fixture","label":"test device"}),
            )
            .unwrap();
        assert!(started.elapsed() >= delay);
        assert_eq!(response.status, 200);
        assert_eq!(response.body, br#"{"status":200}"#);
        assert!(server.request_line().starts_with("POST /enroll "));
    }

    #[derive(Default)]
    struct FakeTransport {
        responses: VecDeque<Result<HttpResponse, RequestFailure>>,
        calls: Vec<(String, serde_json::Value)>,
    }

    impl FakeTransport {
        fn with(responses: impl IntoIterator<Item = Result<HttpResponse, RequestFailure>>) -> Self {
            Self {
                responses: responses.into_iter().collect(),
                calls: Vec::new(),
            }
        }
    }

    impl EnrollmentTransport for FakeTransport {
        fn post(
            &self,
            _path: &str,
            _payload: &serde_json::Value,
        ) -> Result<HttpResponse, RequestFailure> {
            unreachable!("mutable fake is used by post_mut")
        }
    }

    impl FakeTransport {
        fn post_mut(
            &mut self,
            path: &str,
            payload: &serde_json::Value,
        ) -> Result<HttpResponse, RequestFailure> {
            self.calls.push((path.to_owned(), payload.clone()));
            self.responses
                .pop_front()
                .expect("test response configured")
        }
    }

    struct FakeTransportRef<'a>(&'a std::cell::RefCell<FakeTransport>);

    impl EnrollmentTransport for FakeTransportRef<'_> {
        fn post(
            &self,
            path: &str,
            payload: &serde_json::Value,
        ) -> Result<HttpResponse, RequestFailure> {
            self.0.borrow_mut().post_mut(path, payload)
        }
    }

    fn reply(status: u16, body: serde_json::Value) -> Result<HttpResponse, RequestFailure> {
        Ok(HttpResponse {
            status,
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    #[test]
    fn enrollment_says_agent_and_falls_back_on_an_older_server() {
        let payload = json!({"public_certificate":"pem","label":"Build box"});

        let current = std::cell::RefCell::new(FakeTransport::with([waiting(
            "ABCDEFG234",
            &"b".repeat(64),
        )]));
        super::post_agent_enrollment(&FakeTransportRef(&current), &payload).unwrap();
        let calls = &current.borrow().calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["enrollment_kind"], "agent");
        assert_eq!(calls[0].1["label"], "Build box");

        let older = std::cell::RefCell::new(FakeTransport::with([
            reply(400, json!({"error":"invalid_request"})),
            waiting("ABCDEFG234", &"b".repeat(64)),
        ]));
        let response = super::post_agent_enrollment(&FakeTransportRef(&older), &payload).unwrap();
        assert_eq!(response.status, 200);
        let calls = &older.borrow().calls;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].1, payload);

        let refused = std::cell::RefCell::new(FakeTransport::with([reply(
            409,
            json!({"error":"key_in_use"}),
        )]));
        let response = super::post_agent_enrollment(&FakeTransportRef(&refused), &payload).unwrap();
        assert_eq!(response.status, 409);
        assert_eq!(refused.borrow().calls.len(), 1);
    }

    fn pending(code: &str) -> PendingFile {
        PendingFile {
            approval_code: code.to_owned(),
            status_secret: "a".repeat(64),
            expires_at: None,
            status_expires_at: None,
        }
    }

    fn waiting(code: &str, secret: &str) -> Result<HttpResponse, RequestFailure> {
        reply(
            200,
            json!({
                "approval_code":code,
                "status_secret":secret,
                "expires_at":null,
                "status_expires_at":null
            }),
        )
    }

    fn endpoint() -> Endpoint {
        parse_endpoint(Some("192.0.2.7"), Some("harklight.example"), Some("18444")).unwrap()
    }

    fn saved_pending(directory: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(directory.join("pending.json")).unwrap()).unwrap()
    }

    fn setup_identity(directory: &Path) {
        fs::write(directory.join("identity.pem"), "certificate pem\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            directory.join("identity.pem"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(directory.join("identity.key"), "private key pem\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            directory.join("identity.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }

    #[test]
    fn enrollment_payload_is_exact_and_uses_the_existing_key_after_lost_reply() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let key_before = fs::read(directory.path().join("identity.key")).unwrap();
        let certificate_before = fs::read(directory.path().join("identity.pem")).unwrap();
        let initial_files = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        let fake = std::cell::RefCell::new(FakeTransport::with([
            Err(RequestFailure::Unknown("reply lost".into())),
            waiting("ABCDEFG234", &"b".repeat(64)),
        ]));
        let transport = FakeTransportRef(&fake);
        let endpoint = parse_endpoint(
            Some("service.example"),
            Some("harklight.example"),
            Some("18444"),
        )
        .unwrap();

        assert!(matches!(
            submit_existing(directory.path(), "Work laptop", &transport, &endpoint),
            Err(EnrollmentError { exit_code: 7, .. })
        ));
        assert!(!directory.path().join("pending.json").exists());
        assert_eq!(
            fs::read_dir(directory.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<std::collections::BTreeSet<_>>(),
            initial_files
        );
        let accepted =
            submit_existing(directory.path(), "Work laptop", &transport, &endpoint).unwrap();
        assert_eq!(accepted.approval_code, "ABCDEFG234");
        assert_eq!(
            fs::read(directory.path().join("identity.key")).unwrap(),
            key_before
        );
        assert_eq!(
            fs::read(directory.path().join("identity.pem")).unwrap(),
            certificate_before
        );
        for call in &fake.borrow().calls {
            assert_eq!(call.0, "/enroll");
            assert_eq!(
                call.1,
                json!({
                    "public_certificate":"certificate pem\n","label":"Work laptop",
                    "enrollment_kind":"agent"
                })
            );
        }
    }

    #[test]
    fn null_deadline_response_is_accepted_and_saved_without_deadlines() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let fake = std::cell::RefCell::new(FakeTransport::with([waiting(
            "ABCDEFG234",
            &"b".repeat(64),
        )]));

        retry_with(
            directory.path(),
            "Work laptop",
            &FakeTransportRef(&fake),
            &endpoint(),
        )
        .unwrap();

        assert_eq!(
            saved_pending(directory.path()),
            json!({"approval_code":"ABCDEFG234","status_secret":"b".repeat(64)})
        );
        let loaded = read_optional_pending(directory.path()).unwrap().unwrap();
        assert_eq!(loaded.expires_at, None);
        assert_eq!(loaded.status_expires_at, None);
    }

    #[test]
    fn repeated_retry_after_lost_replies_saves_the_same_code_with_the_newest_secret() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let fake = std::cell::RefCell::new(FakeTransport::with([
            // No pending.json: the reply to start was lost, so retry submits.
            waiting("ABCDEFG234", &"b".repeat(64)),
            // The saved secret was replaced by another restart elsewhere.
            reply(404, json!({"error":"not_found"})),
            waiting("ABCDEFG234", &"c".repeat(64)),
        ]));
        let transport = FakeTransportRef(&fake);

        retry_with(directory.path(), "Work laptop", &transport, &endpoint()).unwrap();
        assert_eq!(
            saved_pending(directory.path())["status_secret"],
            "b".repeat(64)
        );

        retry_with(directory.path(), "Work laptop", &transport, &endpoint()).unwrap();
        assert_eq!(
            saved_pending(directory.path()),
            json!({"approval_code":"ABCDEFG234","status_secret":"c".repeat(64)})
        );
        let calls = fake.borrow().calls.clone();
        assert_eq!(calls[1].0, "/enroll/status");
        assert_eq!(calls[1].1, json!({"status_secret":"b".repeat(64)}));
        assert_eq!(calls[2].0, "/enroll");
    }

    #[test]
    fn retry_of_a_waiting_request_only_reads_status() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        write_json_private(directory.path(), "pending.json", &pending("ABCDEFG234")).unwrap();
        let fake = std::cell::RefCell::new(FakeTransport::with([reply(
            200,
            json!({"state":"pending"}),
        )]));

        retry_with(
            directory.path(),
            "Work laptop",
            &FakeTransportRef(&fake),
            &endpoint(),
        )
        .unwrap();

        assert_eq!(fake.borrow().calls.len(), 1);
        assert_eq!(
            saved_pending(directory.path())["status_secret"],
            "a".repeat(64)
        );
    }

    #[test]
    fn retry_resubmits_the_same_key_when_an_older_server_reports_expired() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        write_json_private(directory.path(), "pending.json", &pending("ABCDEFG234")).unwrap();
        let key_before = fs::read(directory.path().join("identity.key")).unwrap();
        let fake = std::cell::RefCell::new(FakeTransport::with([
            reply(200, json!({"state":"expired"})),
            reply(
                200,
                json!({
                    "approval_code":"HIJKLMN567",
                    "status_secret":"d".repeat(64),
                    "expires_at":86_600_000,
                    "status_expires_at":173_000_000
                }),
            ),
        ]));

        retry_with(
            directory.path(),
            "Work laptop",
            &FakeTransportRef(&fake),
            &endpoint(),
        )
        .unwrap();

        assert_eq!(
            saved_pending(directory.path())["approval_code"],
            "HIJKLMN567"
        );
        assert_eq!(
            fs::read(directory.path().join("identity.key")).unwrap(),
            key_before
        );
    }

    #[test]
    fn pending_file_from_an_older_agent_with_numeric_deadlines_still_loads() {
        let directory = TestDirectory::new();
        let old = json!({
            "approval_code":"ABCDEFG234",
            "status_secret":"a".repeat(64),
            "expires_at":200_000,
            "status_expires_at":86_600_000
        });
        fs::write(
            directory.path().join("pending.json"),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            directory.path().join("pending.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        let loaded = read_optional_pending(directory.path()).unwrap().unwrap();
        assert_eq!(loaded.approval_code, "ABCDEFG234");
        assert_eq!(loaded.expires_at, Some(200_000));
        assert_eq!(loaded.status_expires_at, Some(86_600_000));
    }

    #[test]
    fn key_pending_is_a_refusal() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let fake = std::cell::RefCell::new(FakeTransport::with([reply(
            409,
            json!({"error":"key_pending"}),
        )]));

        let error = submit_existing(
            directory.path(),
            "Work laptop",
            &FakeTransportRef(&fake),
            &endpoint(),
        )
        .unwrap_err();

        assert_eq!(error.exit_code, 2);
        assert!(
            error
                .message
                .contains("already holds a request for this key")
        );
        assert!(!directory.path().join("pending.json").exists());
    }

    #[test]
    fn status_uses_only_the_status_secret_and_approval_writes_identity_result() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let pending = pending("ABCDEFG234");
        write_json_private(directory.path(), "pending.json", &pending).unwrap();
        let fake = std::cell::RefCell::new(FakeTransport::with([reply(
            200,
            json!({"state":"approved","person_id":"person-1","device_id":"device-1"}),
        )]));
        let endpoint = endpoint();
        let state = query_status(
            directory.path(),
            &pending,
            &FakeTransportRef(&fake),
            &endpoint,
        )
        .unwrap();
        assert!(matches!(state, StatusOutcome::Approved { .. }));
        let enrollment: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.path().join("enrollment.json")).unwrap())
                .unwrap();
        assert_eq!(
            enrollment,
            json!({"person_id":"person-1","device_id":"device-1"})
        );
        assert_eq!(
            fake.borrow().calls[0].1,
            json!({"status_secret":"a".repeat(64)})
        );
    }

    #[test]
    fn endpoint_rejects_missing_port_as_a_local_input_error() {
        assert_eq!(
            parse_endpoint(Some("192.0.2.7"), Some("harklight.example"), None)
                .unwrap_err()
                .exit_code,
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn loose_identity_directory_and_files_are_tightened_not_refused() {
        let directory = TestDirectory::new();
        setup_identity(directory.path());
        let certificate = directory.path().join("identity.pem");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&certificate, fs::Permissions::from_mode(0o644)).unwrap();

        super::ensure_private_directory(directory.path()).unwrap();
        super::ensure_private_file(&certificate).unwrap();

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(directory.path()), 0o700);
        assert_eq!(mode(&certificate), 0o600);
    }

    #[test]
    fn generated_certificate_and_private_key_form_a_loadable_client_identity() {
        let (certificate, key) = generate_identity().unwrap();
        assert!(certificate.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(key.starts_with("-----BEGIN PRIVATE KEY-----\n"));
        let mut identity = certificate.into_bytes();
        if !identity.ends_with(b"\n") {
            identity.push(b'\n');
        }
        identity.extend_from_slice(key.as_bytes());
        reqwest::Identity::from_pem(&identity).unwrap();
    }

    #[test]
    fn missing_port_fails_before_creating_the_identity_directory() {
        let parent = TestDirectory::new();
        let identity = parent.path().join("new-identity");
        let ca = parent.path().join("not-read-because-port-is-missing.pem");

        let error = start(
            Some(&identity),
            Some(&ca),
            Some("192.0.2.7"),
            Some("harklight.example"),
            None,
            Some("Work laptop"),
            None,
        )
        .unwrap_err();

        assert_eq!(error.exit_code, 1);
        assert!(error.message.contains("--port"));
        assert!(!identity.exists());
    }

    #[test]
    fn pending_output_omits_deadlines_the_server_did_not_set() {
        let output = pending_output(&pending("ABCDEFG234"));
        assert_eq!(
            output,
            json!({"state":"pending","approval_code":"ABCDEFG234"})
        );
    }
}
