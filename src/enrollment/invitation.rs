use super::*;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};

const CA_FILE: &str = "invitation-ca.pem";
const INVITATION_STATE: &str = "invitation-enrollment.json";

#[derive(Deserialize)]
struct Invitation {
    person_id: String,
    enrollment_url: String,
    device_url: String,
    ca_pem: String,
    ca_sha256: String,
    invite_token: String,
}

#[derive(Deserialize, Serialize)]
struct InvitationEnrollment {
    person_id: String,
    label: Option<String>,
    invite_token: Option<String>,
    status_secret: String,
    /// SHA-256 of the invitation's token. It stays after the token itself is
    /// erased, so setup can tell whether a waiting request came from the same
    /// invitation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invitation_sha256: Option<String>,
}

pub(super) struct SavedInvitation {
    directory: PathBuf,
    state: InvitationEnrollment,
}

pub fn start_invitation(
    identity_dir: Option<&Path>,
    path: &Path,
    label: Option<&str>,
) -> Result<(), EnrollmentError> {
    let input = read_invitation(path)?;
    print_invitation_outcome(&start_with_input(identity_dir, &input, label, true)?)
}

pub fn start_setup(
    directory: &Path,
    input: &std::ffi::OsStr,
    label: Option<&str>,
    notice_to_stderr: bool,
) -> Result<Value, EnrollmentError> {
    start_with_input(
        Some(directory),
        &setup_input(input)?,
        label,
        notice_to_stderr,
    )
}

/// The Server host a setup invitation names, read without contacting it.
pub fn setup_host(input: &std::ffi::OsStr) -> Result<String, EnrollmentError> {
    let document = decode_invitation(&setup_input(input)?)?;
    Ok(invitation_endpoint(document["device_url"].as_str(), "device_url", "/")?.address)
}

/// Whether the request saved in `directory` was made with this invitation.
pub fn is_saved_setup(directory: &Path, input: &std::ffi::OsStr) -> bool {
    let Ok(Some(saved)) = saved(Some(directory)) else {
        return false;
    };
    let Ok(document) = setup_input(input).and_then(|input| decode_invitation(&input)) else {
        return false;
    };
    let Some(token) = document["invite_token"].as_str() else {
        return false;
    };
    saved.state.invitation_sha256.as_deref() == Some(&*hex::encode(Sha256::digest(token)))
}

fn setup_input(input: &std::ffi::OsStr) -> Result<String, EnrollmentError> {
    match input.to_str() {
        Some(link) if link.starts_with("harklight://") || link.starts_with("https://") => {
            Ok(link.to_owned())
        }
        _ => read_invitation(Path::new(input)),
    }
}

pub fn resume_setup(
    directory: &Path,
    waiting: impl FnOnce(&str),
) -> Result<Option<Value>, EnrollmentError> {
    let Some(saved) = saved(Some(directory))? else {
        return Ok(None);
    };
    if let Some(pending) = read_optional_pending(directory)? {
        waiting(&pending.approval_code);
    }
    saved.outcome(true).map(Some)
}

fn read_invitation(path: &Path) -> Result<String, EnrollmentError> {
    fs::read_to_string(path).map_err(|error| {
        EnrollmentError::local(format!("could not read the join link file: {error}"))
    })
}

fn start_with_input(
    identity_dir: Option<&Path>,
    input: &str,
    label: Option<&str>,
    notice_to_stderr: bool,
) -> Result<Value, EnrollmentError> {
    let invalid = || EnrollmentError::local("invalid Harklight join link");
    let document = decode_invitation(input)?;
    let device = invitation_endpoint(document["device_url"].as_str(), "device_url", "/")?;
    let invitation: Invitation = serde_json::from_value(document).map_err(|_| invalid())?;
    let endpoint = invitation_endpoint(
        Some(&invitation.enrollment_url),
        "enrollment_url",
        "/enroll",
    )?;
    if invitation.person_id.is_empty() || invitation.invite_token.is_empty() {
        return Err(invalid());
    }
    let ca_pem = invitation.ca_pem.into_bytes();
    verify_ca_pin(&ca_pem, &invitation.ca_sha256)?;
    let directory = identity_path(identity_dir)?;
    let context = EnrollmentContext {
        identity_dir: directory.clone(),
        ca_sha256: hex::encode(Sha256::digest(&ca_pem)),
        ca_pem,
        endpoint,
    };
    resolve_before_mutation(&context.endpoint)?;
    let transport = HttpsTransport::new(context.endpoint.clone(), &context.ca_pem)?;
    let label = crate::connection_name::choose(label, notice_to_stderr);
    let mut secret = [0; 32];
    getrandom::fill(&mut secret)
        .map_err(|_| EnrollmentError::local("could not generate an enrollment status secret"))?;
    let state = InvitationEnrollment {
        person_id: invitation.person_id,
        label: Some(label),
        invitation_sha256: Some(hex::encode(Sha256::digest(&invitation.invite_token))),
        invite_token: Some(invitation.invite_token),
        status_secret: hex::encode(secret),
    };
    initialize_identity(&context, device.port, Some(invitation.device_url))?;
    atomic_write(&directory, CA_FILE, &context.ca_pem)?;
    write_json_private(&directory, INVITATION_STATE, &state)?;
    SavedInvitation { directory, state }.redeem(&transport, &context.endpoint)
}

fn decode_invitation(input: &str) -> Result<Value, EnrollmentError> {
    let invalid = || EnrollmentError::local("invalid Harklight join link");
    let input = input.trim();
    if input.starts_with("https://") {
        return Err(EnrollmentError::local(
            "This is a short join link, which setup can't use. Run setup without it to connect through web sign-in.",
        ));
    }
    let document: Value = if let Some(fragment) = input.strip_prefix("harklight://join#") {
        let decoded = URL_SAFE_NO_PAD.decode(fragment).map_err(|_| invalid())?;
        serde_json::from_slice(&decoded).map_err(|_| invalid())?
    } else {
        serde_json::from_str(input).map_err(|_| invalid())?
    };
    if document["v"] == 1 {
        return Err(EnrollmentError::local(
            "this join link is from an older Server; run setup without it to connect through web sign-in",
        ));
    }
    if document["v"] != 2 {
        return Err(invalid());
    }
    Ok(document)
}

pub(super) fn invitation_endpoint(
    value: Option<&str>,
    field: &str,
    path: &str,
) -> Result<Endpoint, EnrollmentError> {
    let invalid = || {
        let target = if path == "/" {
            "an HTTPS origin"
        } else {
            "an HTTPS /enroll URL"
        };
        EnrollmentError::local(format!(
            "the Server's {field} must be {target} with an explicit port"
        ))
    };
    let value = value.ok_or_else(invalid)?;
    // Url normalizes an explicit default port away. Read the port from the
    // supplied authority, then validate the full URL separately.
    let authority = value.strip_prefix("https://").ok_or_else(invalid)?;
    let authority = if path == "/" {
        authority.strip_suffix('/').unwrap_or(authority)
    } else {
        authority.strip_suffix(path).ok_or_else(invalid)?
    };
    let (_, port) = authority.rsplit_once(':').ok_or_else(invalid)?;
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(invalid)?;
    let url = Url::parse(value).map_err(|_| invalid())?;
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(invalid)?;
    if authority.contains(['/', '\\', '@', '?', '#'])
        || value.chars().any(char::is_whitespace)
        || url.path() != path
        || url.port_or_known_default() != Some(port)
    {
        return Err(invalid());
    }
    Ok(Endpoint {
        address: host.to_owned(),
        tls_name: host.to_owned(),
        port,
    })
}

pub(super) fn verify_ca_pin(pem: &[u8], pin: &str) -> Result<(), EnrollmentError> {
    let invalid = || EnrollmentError::local("invalid Server CA certificate or SHA-256 pin");
    let pem_text = std::str::from_utf8(pem).map_err(|_| invalid())?.trim();
    let body = pem_text
        .strip_prefix("-----BEGIN CERTIFICATE-----")
        .and_then(|body| body.strip_suffix("-----END CERTIFICATE-----"))
        .ok_or_else(invalid)?;
    let base64: String = body.split_ascii_whitespace().collect();
    let der = STANDARD.decode(base64).map_err(|_| invalid())?;
    Certificate::from_der(&der).map_err(|_| invalid())?;
    if hex::encode(Sha256::digest(&der)) != pin {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn saved(
    identity_dir: Option<&Path>,
) -> Result<Option<SavedInvitation>, EnrollmentError> {
    let directory = identity_path(identity_dir)?;
    let path = directory.join(INVITATION_STATE);
    match fs::read(&path) {
        Ok(bytes) => {
            ensure_private_file(&path)?;
            let state = serde_json::from_slice(&bytes)
                .map_err(|_| EnrollmentError::local("invalid saved enrollment request"))?;
            Ok(Some(SavedInvitation { directory, state }))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(EnrollmentError::local(format!(
            "cannot read the saved enrollment request: {error}"
        ))),
    }
}

impl SavedInvitation {
    pub(super) fn finish(self, retry: bool) -> Result<(), EnrollmentError> {
        print_invitation_outcome(&self.outcome(retry)?)
    }

    fn outcome(self, retry: bool) -> Result<Value, EnrollmentError> {
        ensure_private_directory(&self.directory)?;
        let server_bytes = fs::read(self.directory.join("server.json")).map_err(|error| {
            EnrollmentError::local(format!("cannot read saved server: {error}"))
        })?;
        let server: ServerFile = serde_json::from_slice(&server_bytes)
            .map_err(|_| EnrollmentError::local("invalid saved server JSON"))?;
        let ca_pem = fs::read(self.directory.join(CA_FILE)).map_err(|error| {
            EnrollmentError::local(format!("cannot read the saved Server CA: {error}"))
        })?;
        if hex::encode(Sha256::digest(&ca_pem)) != server.ca_sha256 {
            return Err(EnrollmentError::local(
                "the saved Server CA does not match the enrolled server",
            ));
        }
        let endpoint = Endpoint {
            address: server.address,
            tls_name: server.name,
            port: server.port,
        };
        let transport = HttpsTransport::new(endpoint.clone(), &ca_pem)?;
        match read_optional_pending(&self.directory)? {
            Some(pending) => {
                let state = query_bound_status(
                    &self.directory,
                    &pending.status_secret,
                    &transport,
                    &endpoint,
                    Some(&self.state.person_id),
                )?;
                status_output(&self.directory, &pending, state)
            }
            None if self.directory.join("enrollment.json").exists() => {
                match query_bound_status(
                    &self.directory,
                    &self.state.status_secret,
                    &transport,
                    &endpoint,
                    Some(&self.state.person_id),
                )? {
                    StatusOutcome::Approved {
                        person_id,
                        device_id,
                    } => {
                        Ok(json!({"state":"approved","person_id":person_id,"device_id":device_id}))
                    }
                    _ => Err(EnrollmentError::refused(
                        "the Server could not confirm this enrollment",
                    )),
                }
            }
            None if retry => self.redeem(&transport, &endpoint),
            None => Err(EnrollmentError::local(
                "no saved approval code; use enroll retry to recover this request",
            )),
        }
    }

    fn redeem(
        self,
        transport: &impl EnrollmentTransport,
        endpoint: &Endpoint,
    ) -> Result<Value, EnrollmentError> {
        let directory = self.directory.clone();
        let result = self.submit(transport, endpoint);
        if let Err(error) = &result
            && error.exit_code == EXIT_REFUSED
        {
            // Remove only files created for this unaccepted enrollment.
            for name in [
                INVITATION_STATE,
                "identity.key",
                "identity.pem",
                CA_FILE,
                "server.json",
            ] {
                fs::remove_file(directory.join(name)).map_err(|cleanup| {
                    EnrollmentError::local(format!(
                        "{}; could not remove enrollment files: {cleanup}",
                        error.message
                    ))
                })?;
            }
            fs::remove_dir(directory).map_err(|cleanup| {
                EnrollmentError::local(format!(
                    "{}; could not remove enrollment directory: {cleanup}",
                    error.message
                ))
            })?;
        }
        result
    }

    fn submit(
        mut self,
        transport: &impl EnrollmentTransport,
        endpoint: &Endpoint,
    ) -> Result<Value, EnrollmentError> {
        let token = self.state.invite_token.as_ref().ok_or_else(|| {
            EnrollmentError::local(
                "this join link has been used; run setup without it to connect through web sign-in",
            )
        })?;
        let certificate =
            fs::read_to_string(self.directory.join("identity.pem")).map_err(|error| {
                EnrollmentError::local(format!("cannot read identity certificate: {error}"))
            })?;
        let mut payload = json!({
            "invite_token": token,
            "public_certificate": certificate,
            "status_secret": self.state.status_secret,
        });
        if let Some(label) = &self.state.label {
            payload["label"] = label.as_str().into();
        }
        let response = post_agent_enrollment(transport, &payload)
            .map_err(|error| request_error(error, endpoint))?;
        if response.status == 503 {
            return Err(EnrollmentError::unknown(
                "the Server cannot accept enrollment right now; keep this identity directory and run `harklight-agent enroll retry` later",
            ));
        }
        let response = parse_response(response, endpoint)?;
        match (
            response["status"].as_u64(),
            response["body"]["error"].as_str(),
        ) {
            (Some(409), Some("used")) => {
                return Err(EnrollmentError::refused(
                    "this join link has already been used; run setup without it to connect through web sign-in",
                ));
            }
            (Some(404), Some("refused")) | (Some(410), Some("expired")) => {
                return Err(EnrollmentError::refused(
                    "the Server refused this join link; run setup without it to connect through web sign-in",
                ));
            }
            _ => {}
        }
        if let Some(error) = refusal_response(&response, endpoint)? {
            return Err(error);
        }
        let body = &response["body"];
        if body["state"] != "pending" {
            return match status_outcome(&self.directory, body, Some(&self.state.person_id))? {
                StatusOutcome::Approved {
                    person_id,
                    device_id,
                } => {
                    self.state.invite_token = None;
                    write_json_private(&self.directory, INVITATION_STATE, &self.state)?;
                    Ok(json!({"state":"approved","person_id":person_id,"device_id":device_id}))
                }
                _ => Err(EnrollmentError::refused(
                    "this join link can no longer connect this device; run setup without it to connect through web sign-in",
                )),
            };
        }
        let code = nonempty_string(body, "approval_code")?;
        if !valid_code(code) {
            return Err(EnrollmentError::unsupported(
                "the Server returned an invalid approval code",
            ));
        }
        let pending = PendingFile {
            approval_code: code.to_owned(),
            status_secret: self.state.status_secret.clone(),
            expires_at: body["expires_at"].as_u64(),
            status_expires_at: body["status_expires_at"].as_u64(),
        };
        write_json_private(&self.directory, "pending.json", &pending)?;
        self.state.invite_token = None;
        write_json_private(&self.directory, INVITATION_STATE, &self.state)?;
        Ok(pending_output(&pending))
    }
}
