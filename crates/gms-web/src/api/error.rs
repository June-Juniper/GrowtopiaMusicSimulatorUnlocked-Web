//! Client-side API error types and HTTP error body formatting.

use gms_api_dto::ApiErrorBody;

/// Client-side error returned by API operations.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    Network(String),
    HttpStatus {
        status: u16,
        body: String,
    },
    Decode(String),
    Aborted,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    NativeStub(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::HttpStatus { status, body } => write!(f, "HTTP {status}: {body}"),
            Self::Decode(msg) => write!(f, "Decode error: {msg}"),
            Self::Aborted => write!(f, "Request aborted"),
            Self::NativeStub(msg) => write!(f, "Native API stub: {msg}"),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn format_http_error_body(status: u16, raw_body: &str, retry_after: Option<&str>) -> String {
    let trimmed = raw_body.trim();
    let mut msg = if let Ok(parsed) = serde_json::from_str::<ApiErrorBody>(trimmed) {
        let err = parsed.error.trim();
        if err.is_empty() {
            format!("HTTP {status} error")
        } else {
            err.to_string()
        }
    } else {
        let lower = trimmed.to_ascii_lowercase();
        let looks_html = lower.starts_with("<!doctype")
            || lower.starts_with("<html")
            || lower.contains("<html")
            || lower.contains("<body");
        if looks_html || trimmed.is_empty() {
            if matches!(status, 502..=504) {
                format!("Server temporarily unavailable (HTTP {status}).")
            } else if status >= 500 {
                format!("Server error (HTTP {status}). Please try again shortly.")
            } else if status == 429 {
                "Too many requests — rate limit exceeded.".to_string()
            } else if looks_html {
                format!("Unexpected HTML error response (HTTP {status}).")
            } else {
                format!("HTTP {status} error")
            }
        } else if status >= 500
            && (trimmed.contains("Connection refused")
                || trimmed.contains("error trying to connect"))
        {
            "Server is currently unreachable. Please try again shortly.".to_string()
        } else if trimmed.chars().count() > 240 {
            let short: String = trimmed.chars().take(240).collect();
            format!("{short}…")
        } else {
            trimmed.to_string()
        }
    };

    if status == 429 {
        if let Some(ra) = retry_after.map(str::trim).filter(|s| !s.is_empty()) {
            let suffix = if ra.chars().all(|c| c.is_ascii_digit()) {
                format!("(retry after {ra}s)")
            } else {
                format!("(Retry-After: {ra})")
            };
            if !msg.contains(ra) {
                msg = format!("{msg} {suffix}");
            }
        }
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_error_formatting_parses_json_retry_after_and_summarizes_html() {
        assert_eq!(
            format_http_error_body(400, r#"{"error":"Too many events"}"#, None),
            "Too many events"
        );
        assert_eq!(
            format_http_error_body(429, r#"{"error":"Rate limit exceeded"}"#, Some("12")),
            "Rate limit exceeded (retry after 12s)"
        );
        assert_eq!(
            format_http_error_body(
                502,
                "<!DOCTYPE html><html><body>502 Bad Gateway</body></html>",
                None
            ),
            "Server temporarily unavailable (HTTP 502)."
        );
        assert_eq!(
            format_http_error_body(
                504,
                "<html><head><title>504 Gateway Time-out</title></head></html>",
                None
            ),
            "Server temporarily unavailable (HTTP 504)."
        );
    }
}
