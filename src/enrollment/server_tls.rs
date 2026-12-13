use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

pub(super) fn device_endpoint(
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
