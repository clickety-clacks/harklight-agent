//! Caller-owned web sign-in connection attempts, on Hosted or on a Server that
//! serves `/v2/agent-connect`. No browser credentials enter this transport;
//! start retries and private status use the persisted intent.
use super::*;
use rcgen::PublicKeyData;

const ATTEMPT_FILE: &str = "hosted-connect.json";

/// The first self-hosted Server release that serves web sign-in for agents.
const MIN_SERVER: &str = "Harklight Server 0.2.58";

/// Where `harklight-agent setup` signs in when no Server address is given.
pub const HOSTED_ORIGIN: &str = "https://app.harklight.net";

/// The normalized origin when `input` is a Server web address: HTTPS, a host,
/// an optional port and nothing after it.
pub fn web_origin(input: &str) -> Option<String> {
    let url = Url::parse(input.trim()).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.origin().ascii_serialization())
}

#[derive(Serialize, Deserialize)]
struct Saved {
    origin: String,
    label: String,
    request_id: String,
    public_certificate: String,
    private_key: String,
    status_secret: String,
    attempt_id: Option<String>,
    approval_url: Option<String>,
    state: String,
    #[serde(default)]
    request_generation: Option<Value>,
    /// The CA given with --ca-file when the attempt started, so a resumed
    /// setup reaches the same Server without it.
    #[serde(default)]
    ca_pem: Option<String>,
}

pub struct HostedAttempt {
    directory: PathBuf,
    saved: Saved,
    client: Client,
}

impl HostedAttempt {
    /// Persist the entire private pending intent before the first network call.
    /// Existing non-Hosted directories are left alone; the same Hosted intent
    /// resumes rather than generating another key or status proof.
    pub fn prepare(
        directory: &Path,
        origin: &str,
        label: &str,
        ca_file: Option<&Path>,
    ) -> Result<Self, EnrollmentError> {
        let origin = web_origin(origin).ok_or_else(|| {
            EnrollmentError::local(
                "The Server address must be its HTTPS web address, such as https://harklight.example or https://192.168.1.20:8443.",
            )
        })?;
        let path = directory.join(ATTEMPT_FILE);
        let mut saved = if path.exists() {
            ensure_private_directory(directory)?;
            ensure_private_file(&path)?;
            let bytes = fs::read(&path).map_err(|e| {
                EnrollmentError::local(format!("cannot read the saved connection request: {e}"))
            })?;
            let saved: Saved = serde_json::from_slice(&bytes)
                .map_err(|_| EnrollmentError::local("invalid saved connection request"))?;
            if saved.origin != origin || saved.label != label {
                return Err(EnrollmentError::refused(format!(
                    "This account is already waiting to connect to {} as \"{}\". Run setup again without a Server address or --label to continue it, or choose another name with --account.",
                    saved.origin, saved.label
                )));
            }
            saved
        } else {
            let (public_certificate, private_key) = generate_identity()?;
            let mut secret = [0; 32];
            getrandom::fill(&mut secret)
                .map_err(|_| EnrollmentError::local("could not generate a status proof"))?;
            let saved = Saved {
                origin,
                label: label.to_owned(),
                request_id: uuid::Uuid::new_v4().to_string(),
                public_certificate,
                private_key,
                status_secret: hex::encode(secret),
                attempt_id: None,
                approval_url: None,
                state: "pending".into(),
                request_generation: None,
                ca_pem: None,
            };
            create_identity_directory(directory)?;
            write_json_private(directory, ATTEMPT_FILE, &saved)?;
            saved
        };
        let mut builder = Client::builder()
            .default_headers(crate::request_context::headers())
            .tls_backend_rustls()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(None);
        // This is an explicit caller override for isolated/custom origins.
        // The CLI must never pass an inherited self-hosted CA here. Without
        // one, a resumed attempt uses the CA it started with.
        let ca_pem = match ca_file {
            Some(path) => {
                let bytes = fs::read(path)
                    .map_err(|e| EnrollmentError::local(format!("cannot read the CA file: {e}")))?;
                Some(
                    String::from_utf8(bytes)
                        .map_err(|_| EnrollmentError::local("invalid CA file: not PEM text"))?,
                )
            }
            None => saved.ca_pem.clone(),
        };
        if let Some(pem) = &ca_pem {
            let certificate = Certificate::from_pem(pem.as_bytes())
                .map_err(|e| EnrollmentError::local(format!("invalid CA file: {e}")))?;
            builder = builder.add_root_certificate(certificate);
        }
        if ca_pem != saved.ca_pem {
            saved.ca_pem = ca_pem;
            write_json_private(directory, ATTEMPT_FILE, &saved)?;
        }
        let client = builder.build().map_err(|e| {
            EnrollmentError::local(format!("could not configure the connection: {e}"))
        })?;
        Ok(Self {
            directory: directory.to_owned(),
            saved,
            client,
        })
    }

    fn saved(directory: &Path) -> Option<Saved> {
        serde_json::from_slice(&fs::read(directory.join(ATTEMPT_FILE)).ok()?).ok()
    }

    /// The label of the attempt saved in `directory`, if there is one.
    pub fn saved_label(directory: &Path) -> Option<String> {
        Some(Self::saved(directory)?.label)
    }

    /// The Server web address of the attempt saved in `directory`.
    pub fn saved_origin(directory: &Path) -> Option<String> {
        Some(Self::saved(directory)?.origin)
    }

    pub fn is_saved(directory: &Path) -> bool {
        directory.join(ATTEMPT_FILE).is_file()
    }

    pub fn approval_url(&self) -> Option<&str> {
        self.saved.approval_url.as_deref()
    }

    pub fn state(&self) -> &str {
        &self.saved.state
    }

    pub fn start(&mut self) -> Result<Value, EnrollmentError> {
        let body = json!({
            "request_id": self.saved.request_id,
            "public_certificate": self.saved.public_certificate,
            "label": self.saved.label,
            "status_secret_hash": hex::encode(Sha256::digest(hex::decode(&self.saved.status_secret).map_err(|_| EnrollmentError::local("invalid saved status proof"))?))
        });
        let response = match self.post("start", &body) {
            Err(error) if error.exit_code == EXIT_UNSUPPORTED => {
                // No attempt exists on a Server without web sign-in; forget the
                // intent so setup can be run again for another Server.
                let _ = fs::remove_file(self.directory.join(ATTEMPT_FILE));
                let _ = fs::remove_dir(&self.directory);
                return Err(error);
            }
            result => result?,
        };
        let attempt = nonempty_string(&response, "attempt_id")?;
        let approval = nonempty_string(&response, "approval_url")?;
        self.saved.attempt_id = Some(attempt.to_owned());
        self.saved.approval_url = Some(approval.to_owned());
        self.save_state(&response)?;
        Ok(response)
    }

    pub fn status(&mut self) -> Result<Value, EnrollmentError> {
        let response = self.post("status", &self.proof()?)?;
        self.save_state(&response)?;
        Ok(response)
    }

    /// Install only the normal identity bound to this privately proved approval.
    /// Native endpoint/trust fields follow the configured enrollment material;
    /// an approval without them is not a usable Agent identity.
    pub fn activate(&self, body: &Value) -> Result<(), EnrollmentError> {
        if body["state"] != "approved" || self.saved.state != "approved" {
            return Err(EnrollmentError::refused(
                "the connection is not approved yet",
            ));
        }
        let person = nonempty_string(body, "person_id")?;
        let device_id = nonempty_string(body, "device_id")?;
        let key = KeyPair::from_pem(&self.saved.private_key)
            .map_err(|_| EnrollmentError::local("invalid saved identity key"))?;
        if hex::encode(Sha256::digest(key.subject_public_key_info())) != device_id {
            return Err(EnrollmentError::refused(
                "the approval does not match this pending key",
            ));
        }
        let ca = nonempty_string(body, "ca_pem")?;
        invitation::verify_ca_pin(ca.as_bytes(), nonempty_string(body, "ca_sha256")?)?;
        let device_url = nonempty_string(body, "device_url")?;
        let endpoint = invitation::invitation_endpoint(Some(device_url), "device_url", "/")?;
        let server = ServerFile {
            address: endpoint.address,
            name: endpoint.tls_name,
            port: endpoint.port,
            device_port: Some(endpoint.port),
            device_url: Some(device_url.to_owned()),
            ca_sha256: hex::encode(Sha256::digest(ca.as_bytes())),
        };
        atomic_write(
            &self.directory,
            "identity.pem",
            self.saved.public_certificate.as_bytes(),
        )?;
        atomic_write(
            &self.directory,
            "identity.key",
            self.saved.private_key.as_bytes(),
        )?;
        atomic_write(&self.directory, "invitation-ca.pem", ca.as_bytes())?;
        write_json_private(&self.directory, "server.json", &server)?;
        // Enrollment is the normal identity's activation marker; write it last.
        write_json_private(
            &self.directory,
            "enrollment.json",
            &EnrollmentFile {
                person_id: person.to_owned(),
                device_id: device_id.to_owned(),
            },
        )
    }

    pub fn cancel(&mut self) -> Result<Value, EnrollmentError> {
        let response = self.post("cancel", &self.proof()?)?;
        self.save_state(&response)?;
        Ok(response)
    }

    fn proof(&self) -> Result<Value, EnrollmentError> {
        let attempt = self.saved.attempt_id.as_deref().ok_or_else(|| {
            EnrollmentError::local(
                "run setup again to start this connection before reading its status",
            )
        })?;
        Ok(json!({"attempt_id": attempt, "status_secret": self.saved.status_secret}))
    }

    fn save_state(&mut self, response: &Value) -> Result<(), EnrollmentError> {
        let state = nonempty_string(response, "state")?;
        if !matches!(
            state,
            "pending" | "approved" | "declined" | "cancelled" | "expired"
        ) {
            return Err(EnrollmentError::unsupported("unsupported connection state"));
        }
        self.saved.state = state.to_owned();
        if let Some(generation) = response.get("request_generation") {
            self.saved.request_generation = Some(generation.clone());
        }
        write_json_private(&self.directory, ATTEMPT_FILE, &self.saved)
    }

    fn post(&self, action: &str, body: &Value) -> Result<Value, EnrollmentError> {
        let origin = &self.saved.origin;
        let response = self
            .client
            .post(format!("{origin}/v2/agent-connect/{action}"))
            .json(body)
            .send()
            .map_err(|error| {
                let mut reason = error.to_string();
                let mut source = std::error::Error::source(&error);
                while let Some(cause) = source {
                    reason = format!("{reason}: {cause}");
                    source = cause.source();
                }
                EnrollmentError::unknown(format!(
                    "Could not reach the Harklight Server at {origin} ({reason}). If the Server uses its own certificate authority, add --ca-file with its CA certificate. Run the same setup command again to continue."
                ))
            })?;
        let status = response.status().as_u16();
        // A Server without web sign-in for agents has no such route: it answers
        // 404 or 405, or 401 as for any unauthenticated /v2 request. Start
        // itself needs no credentials on a Server that serves it.
        if action == "start" && matches!(status, 401 | 404 | 405) {
            return Err(EnrollmentError::unsupported(format!(
                "The Harklight Server at {origin} doesn't support connecting agents through web sign-in. Update the Server to {MIN_SERVER} or later, then run setup again."
            )));
        }
        let body: Value = response.json().map_err(|_| {
            EnrollmentError::unknown(format!(
                "The Harklight Server at {origin} sent an unreadable answer (HTTP {status}). Run the same setup command again to continue."
            ))
        })?;
        if status == 200 {
            return Ok(body);
        }
        // A self-hosted Server without guided enrollment can't connect agents.
        if status == 400 && body["error"] == "unsupported" {
            return Err(EnrollmentError::unsupported(format!(
                "The Harklight Server at {origin} isn't set up to connect agents. Ask its owner to set ATTENTION_SERVER_JOIN_NAME, as SELF_HOST.md describes, then run setup again."
            )));
        }
        let error = body["error"].as_str().unwrap_or("unsupported_response");
        let exit_code = if status >= 500 {
            EXIT_UNKNOWN
        } else {
            EXIT_REFUSED
        };
        Err(EnrollmentError {
            message: format!(
                "The Harklight Server returned HTTP {status}: {error}. The saved request is kept."
            ),
            exit_code,
        })
    }
}
