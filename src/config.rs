use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use reqwest::{Certificate, Identity, Url, blocking::Client};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::connect::ConnectAddressResolver;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not read enrolled identity: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("could not make the identity directory private (mode 0700): {path}: {source}")]
    DirectoryPermissions {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not make the identity private key private (mode 0600): {path}: {source}")]
    KeyPermissions {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("server configuration does not match the enrolled CA")]
    CaMismatch,
    #[error("enrollment or server configuration is incomplete: {0}")]
    Invalid(String),
    #[error("TLS configuration failed: {0}")]
    Tls(#[from] reqwest::Error),
}

#[derive(Debug, Deserialize)]
struct ServerFile {
    address: String,
    name: String,
    device_port: Option<u16>,
    device_url: Option<String>,
    ca_sha256: String,
}

#[derive(Debug, Deserialize)]
struct EnrollmentFile {
    person_id: Option<String>,
    device_id: String,
}

/// The files and identity created by the existing Harklight device enrollment.
#[derive(Debug, Clone)]
pub struct EnrolledIdentity {
    pub directory: PathBuf,
    pub address: String,
    pub name: String,
    pub port: u16,
    pub person_id: Option<String>,
    pub device_id: String,
    pub ca_file: PathBuf,
    certificate_pem: Vec<u8>,
    key_pem: Vec<u8>,
    ca_pem: Vec<u8>,
}

impl EnrolledIdentity {
    pub fn load(directory: &Path, ca_file: &Path) -> Result<Self, ConfigError> {
        Self::load_with_device_port(directory, ca_file, None)
    }

    pub fn load_with_device_port(
        directory: &Path,
        ca_file: &Path,
        device_port: Option<u16>,
    ) -> Result<Self, ConfigError> {
        ensure_private_directory(directory)?;

        let server_path = directory.join("server.json");
        let server: ServerFile = read_json(&server_path)?;
        let port = device_port
            .or(server.device_port)
            .filter(|port| *port != 0)
            .ok_or_else(|| {
                ConfigError::Invalid("provide --device-port or HARKLIGHT_DEVICE_PORT".into())
            })?;
        let enrollment_path = directory.join("enrollment.json");
        let enrollment: EnrollmentFile = read_json(&enrollment_path)?;

        if server.address.trim().is_empty() || server.name.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "server address or name is empty".into(),
            ));
        }
        if enrollment.device_id.trim().is_empty() {
            return Err(ConfigError::Invalid("device_id is empty".into()));
        }

        let certificate_path = directory.join("identity.pem");
        let key_path = directory.join("identity.key");
        let key_metadata = fs::metadata(&key_path)?;
        if key_metadata.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).map_err(
                |source| ConfigError::KeyPermissions {
                    path: key_path.clone(),
                    source,
                },
            )?;
        }

        let certificate_pem = fs::read(&certificate_path)?;
        let key_pem = fs::read(&key_path)?;
        let ca_pem = fs::read(ca_file)?;
        let actual_ca_hash = hex::encode(Sha256::digest(&ca_pem));
        if !actual_ca_hash.eq_ignore_ascii_case(&server.ca_sha256) {
            return Err(ConfigError::CaMismatch);
        }

        let (address, name) = match server.device_url {
            Some(device_url) => {
                let url = Url::parse(&device_url)
                    .map_err(|_| ConfigError::Invalid("invalid saved device_url".into()))?;
                let host = url
                    .host_str()
                    .ok_or_else(|| ConfigError::Invalid("invalid saved device_url".into()))?
                    .to_owned();
                (host.clone(), host)
            }
            None => (server.address, server.name),
        };
        Ok(Self {
            directory: directory.to_path_buf(),
            address,
            name,
            port,
            person_id: enrollment.person_id,
            device_id: enrollment.device_id,
            ca_file: ca_file.to_path_buf(),
            certificate_pem,
            key_pem,
            ca_pem,
        })
    }

    /// An enrolled identity for tests that talk to a local TLS server.
    #[cfg(test)]
    pub(crate) fn for_test(address: &str, name: &str, port: u16, ca_pem: &[u8]) -> Self {
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(vec!["device".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        Self {
            directory: PathBuf::new(),
            address: address.into(),
            name: name.into(),
            port,
            person_id: None,
            device_id: "device".into(),
            ca_file: PathBuf::new(),
            certificate_pem: certificate.pem().into_bytes(),
            key_pem: key.serialize_pem().into_bytes(),
            ca_pem: ca_pem.to_vec(),
        }
    }

    pub(crate) fn server_binding(&self) -> String {
        let ca = hex::encode(Sha256::digest(&self.ca_pem));
        let identity = (
            self.name.as_str(),
            self.port,
            ca,
            self.device_id.as_str(),
            self.person_id.as_deref(),
        );
        let bytes = serde_json::to_vec(&identity).expect("server identity serializes");
        hex::encode(Sha256::digest(bytes))
    }

    /// Build a client that uses only the enrolled CA and device certificate.
    pub fn device_client(&self) -> Result<Client, ConfigError> {
        self.device_client_with_timeout(None)
    }

    pub(crate) fn device_client_with_timeout(
        &self,
        timeout: Option<std::time::Duration>,
    ) -> Result<Client, ConfigError> {
        let mut identity_pem = self.certificate_pem.clone();
        if !identity_pem.ends_with(b"\n") {
            identity_pem.push(b'\n');
        }
        identity_pem.extend_from_slice(&self.key_pem);

        let identity = Identity::from_pem(&identity_pem)?;
        let ca = Certificate::from_pem(&self.ca_pem)?;
        Ok(Client::builder()
            .tls_backend_rustls()
            .tls_certs_only([ca])
            .identity(identity)
            .dns_resolver(Arc::new(ConnectAddressResolver::new(
                self.address.clone(),
                self.name.clone(),
            )))
            .tls_version_min(reqwest::tls::Version::TLS_1_3)
            .tls_version_max(reqwest::tls::Version::TLS_1_3)
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            // Wait for the Server's answer or a real connection failure. The
            // blocking client otherwise abandons a working request after its
            // built-in default deadline.
            .timeout(timeout)
            .build()?)
    }

    /// Create a URL using the enrolled certificate name while resolving it to
    /// the enrolled address.
    pub fn device_url(&self, path: &str) -> Result<Url, ConfigError> {
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(ConfigError::Invalid(
                "device API path must be absolute".into(),
            ));
        }
        let mut url = Url::parse(&format!("https://{}:{}{path}", self.name, self.port))
            .map_err(|error| ConfigError::Invalid(error.to_string()))?;
        url.set_fragment(None);
        Ok(url)
    }
}

pub(crate) fn home_dir() -> Result<PathBuf, ConfigError> {
    std::env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| ConfigError::Invalid("HOME is not set".into()))
}

pub fn default_identity_dir() -> Result<PathBuf, ConfigError> {
    #[cfg(target_os = "macos")]
    return Ok(default_state_root()?.join("identity"));

    #[cfg(target_os = "linux")]
    {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        return Ok(data
            .map(Ok)
            .unwrap_or_else(|| home_dir().map(|home| home.join(".local/share")))?
            .join("harklight-agent/identity"));
    }

    #[allow(unreachable_code)]
    Err(ConfigError::Invalid("unsupported host platform".into()))
}

/// The directory that holds named accounts, next to the default identity.
pub fn accounts_dir() -> Result<PathBuf, ConfigError> {
    let identity = default_identity_dir()?;
    Ok(identity
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or(identity)
        .join("accounts"))
}

/// The identity directory of a named account.
pub fn account_identity_dir(name: &str) -> Result<PathBuf, ConfigError> {
    Ok(accounts_dir()?.join(name).join("identity"))
}

/// An account name is used as a directory and skill name: lowercase letters,
/// digits and hyphens, starting with a letter or digit.
pub fn is_account_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn default_state_root() -> Result<PathBuf, ConfigError> {
    #[cfg(target_os = "macos")]
    {
        return Ok(home_dir()?
            .join("Library")
            .join("Application Support")
            .join("Harklight")
            .join("Agent"));
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(state_home) = std::env::var_os("XDG_STATE_HOME") {
            return Ok(PathBuf::from(state_home).join("harklight-agent"));
        }
        return Ok(home_dir()?
            .join(".local")
            .join("state")
            .join("harklight-agent"));
    }

    #[allow(unreachable_code)]
    Err(ConfigError::Invalid("unsupported host platform".into()))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, ConfigError> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|source| ConfigError::Json {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(unix)]
fn ensure_private_directory(directory: &Path) -> Result<(), ConfigError> {
    let metadata = fs::metadata(directory)?;
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(|source| {
            ConfigError::DirectoryPermissions {
                path: directory.to_path_buf(),
                source,
            }
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_private_directory(_directory: &Path) -> Result<(), ConfigError> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use sha2::{Digest, Sha256};

    use super::EnrolledIdentity;

    #[test]
    fn loading_an_identity_tightens_loose_directory_and_key_modes() {
        let root = std::env::temp_dir().join(format!("harklight-config-{}", uuid::Uuid::new_v4()));
        let identity = root.join("identity");
        fs::create_dir_all(&identity).unwrap();
        let ca = root.join("ca.pem");
        fs::write(&ca, "ca pem\n").unwrap();
        let ca_hash = hex::encode(Sha256::digest(b"ca pem\n"));
        fs::write(
            identity.join("server.json"),
            format!(
                r#"{{"address":"127.0.0.1","name":"example.test","device_port":18443,"ca_sha256":"{ca_hash}"}}"#
            ),
        )
        .unwrap();
        fs::write(
            identity.join("enrollment.json"),
            r#"{"person_id":null,"device_id":"device"}"#,
        )
        .unwrap();
        fs::write(identity.join("identity.pem"), "certificate pem\n").unwrap();
        fs::write(identity.join("identity.key"), "private key pem\n").unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(
            identity.join("identity.key"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();

        EnrolledIdentity::load(&identity, &ca).unwrap();

        let mode =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&identity), 0o700);
        assert_eq!(mode(&identity.join("identity.key")), 0o600);
        fs::remove_dir_all(&root).unwrap();
    }
}
