//! Ephemeral request metadata. Never persisted in identity or operation journals.
use reqwest::header::{HeaderMap, HeaderValue};
use std::sync::OnceLock;

static HEADERS: OnceLock<HeaderMap> = OnceLock::new();

/// Configure this CLI invocation before making any Server clients.
pub fn configure(
    tool: &str,
    intent: Option<&str>,
) -> Result<(), reqwest::header::InvalidHeaderValue> {
    let mut headers = HeaderMap::new();
    headers.insert("Harklight-Tool", HeaderValue::from_str(tool)?);
    if let Some(intent) = intent {
        // The Server decodes percent-encoded UTF-8 once, including newlines,
        // literal percent signs and empty strings.
        let mut encoded = String::new();
        for byte in intent.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                encoded.push(byte as char);
            } else {
                use std::fmt::Write;
                write!(&mut encoded, "%{byte:02X}").expect("string write");
            }
        }
        headers.insert("Harklight-Intent", HeaderValue::from_str(&encoded)?);
    }
    let _ = HEADERS.set(headers);
    Ok(())
}

pub(crate) fn headers() -> HeaderMap {
    HEADERS.get().cloned().unwrap_or_default()
}
