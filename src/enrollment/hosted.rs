//! Caller-owned Hosted browser connection attempts. No browser credentials enter
//! this transport; start retries and private status use the persisted intent.
use super::*;
use rcgen::PublicKeyData;

const ATTEMPT_FILE: &str = "hosted-connect.json";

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
        let url = Url::parse(origin)
            .map_err(|_| EnrollmentError::local("--hosted requires an HTTPS origin"))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(EnrollmentError::local("--hosted requires an HTTPS origin"));
        }
        let origin = url.origin().ascii_serialization();
        let path = directory.join(ATTEMPT_FILE);
        let saved = if path.exists() {
            ensure_private_directory(directory)?;
            ensure_private_file(&path)?;
            let bytes = fs::read(&path)
                .map_err(|e| EnrollmentError::local(format!("cannot read Hosted attempt: {e}")))?;
            let saved: Saved = serde_json::from_slice(&bytes)
                .map_err(|_| EnrollmentError::local("invalid saved Hosted attempt"))?;
            if saved.origin != origin || saved.label != label {
                return Err(EnrollmentError::refused(
                    "This directory holds a different Hosted setup intent. Resume its original origin and label, or select a fresh account or identity directory.",
                ));
            }
            saved
        } else {
            let (public_certificate, private_key) = generate_identity()?;
            let mut secret = [0; 32];
            getrandom::fill(&mut secret)
                .map_err(|_| EnrollmentError::local("could not generate Hosted status proof"))?;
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
            };
            create_identity_directory(directory)?;
            write_json_private(directory, ATTEMPT_FILE, &saved)?;
            saved
        };
        let mut builder = Client::builder()
            .tls_backend_rustls()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(None);
        // This is an explicit caller override for isolated/custom origins.
        // The CLI must never pass an inherited self-hosted CA here.
        if let Some(path) = ca_file {
            let bytes = fs::read(path)
                .map_err(|e| EnrollmentError::local(format!("cannot read Hosted CA: {e}")))?;
            let certificate = Certificate::from_pem(&bytes)
                .map_err(|e| EnrollmentError::local(format!("invalid Hosted CA: {e}")))?;
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder.build().map_err(|e| {
            EnrollmentError::local(format!("could not configure Hosted transport: {e}"))
        })?;
        Ok(Self {
            directory: directory.to_owned(),
            saved,
            client,
        })
    }

    /// The label of the attempt saved in `directory`, if there is one.
    pub fn saved_label(directory: &Path) -> Option<String> {
        let saved: Saved =
            serde_json::from_slice(&fs::read(directory.join(ATTEMPT_FILE)).ok()?).ok()?;
        Some(saved.label)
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
            "status_secret_hash": hex::encode(Sha256::digest(hex::decode(&self.saved.status_secret).map_err(|_| EnrollmentError::local("invalid saved Hosted status proof"))?))
        });
        let response = self.post("start", &body)?;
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
            return Err(EnrollmentError::refused("Hosted approval is not complete"));
        }
        let person = nonempty_string(body, "person_id")?;
        let device_id = nonempty_string(body, "device_id")?;
        let key = KeyPair::from_pem(&self.saved.private_key)
            .map_err(|_| EnrollmentError::local("invalid saved Hosted identity key"))?;
        if hex::encode(Sha256::digest(key.subject_public_key_info())) != device_id {
            return Err(EnrollmentError::refused(
                "Hosted approval does not match this pending key",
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
            EnrollmentError::local("resume Hosted start before reading its status")
        })?;
        Ok(json!({"attempt_id": attempt, "status_secret": self.saved.status_secret}))
    }

    fn save_state(&mut self, response: &Value) -> Result<(), EnrollmentError> {
        let state = nonempty_string(response, "state")?;
        if !matches!(
            state,
            "pending" | "approved" | "declined" | "cancelled" | "expired"
        ) {
            return Err(EnrollmentError::unsupported(
                "unsupported Hosted attempt state",
            ));
        }
        self.saved.state = state.to_owned();
        if let Some(generation) = response.get("request_generation") {
            self.saved.request_generation = Some(generation.clone());
        }
        write_json_private(&self.directory, ATTEMPT_FILE, &self.saved)
    }

    fn post(&self, action: &str, body: &Value) -> Result<Value, EnrollmentError> {
        let response = self
            .client
            .post(format!("{}/v2/agent-connect/{action}", self.saved.origin))
            .json(body)
            .send()
            .map_err(|_| {
                EnrollmentError::unknown(
                    "Hosted setup transport failed; resume the same command and saved intent.",
                )
            })?;
        let status = response.status().as_u16();
        let body: Value = response.json().map_err(|_| {
            EnrollmentError::unknown(
                "Hosted setup response was unreadable; resume the same saved intent.",
            )
        })?;
        if status == 200 {
            return Ok(body);
        }
        let error = body["error"].as_str().unwrap_or("unsupported_response");
        let exit_code = if status >= 500 {
            EXIT_UNKNOWN
        } else {
            EXIT_REFUSED
        };
        Err(EnrollmentError {
            message: format!(
                "Hosted setup returned HTTP {status}: {error}. The saved intent is retained."
            ),
            exit_code,
        })
    }
}
