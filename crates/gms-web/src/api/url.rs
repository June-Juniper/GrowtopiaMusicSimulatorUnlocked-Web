//! API base URL validation and normalization.

use super::error::ApiError;
use super::DEFAULT_API_BASE_URL;

/// Validates and normalizes an API base URL.
/// Allows only relative `/...` paths (excluding protocol-relative `//...`) or `http://` / `https://` URLs.
pub fn validate_api_base_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(DEFAULT_API_BASE_URL.to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return Err(ApiError::Decode(
            "Server URL must not contain whitespace, backslashes, '?', '#', or control characters"
                .to_string(),
        ));
    }
    if trimmed.starts_with('/') {
        if trimmed.starts_with("//") {
            return Err(ApiError::Decode(
                "Protocol-relative '//' server URLs are not allowed".to_string(),
            ));
        }
        return Ok(trimmed.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    {
        if rest.is_empty() || rest.starts_with('/') {
            return Err(ApiError::Decode(
                "Server URL must include a valid host".to_string(),
            ));
        }
        return Ok(trimmed.to_string());
    }
    Err(ApiError::Decode(
        "Server URL must be a relative '/...' path or use 'http://' or 'https://'".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ApiClient;

    #[test]
    fn api_base_url_validation_allows_safe_and_rejects_unsafe_schemes() {
        assert_eq!(validate_api_base_url("").unwrap(), "/api");
        assert_eq!(validate_api_base_url("  /api/  ").unwrap(), "/api");
        assert_eq!(
            validate_api_base_url("http://127.0.0.1:3000/api/").unwrap(),
            "http://127.0.0.1:3000/api"
        );
        assert_eq!(
            validate_api_base_url("HTTPS://gms.example.com/api").unwrap(),
            "HTTPS://gms.example.com/api"
        );

        for bad in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "ftp://example.com/api",
            "//evil.example/api",
            "/\\evil.example",
            "http://",
            "https:///path",
            "/api\nX-Injected: 1",
            "/api?token=leak",
            "http://localhost:3000/api#fragment",
        ] {
            assert!(
                validate_api_base_url(bad).is_err(),
                "expected rejection for {bad:?}"
            );
            assert_eq!(ApiClient::new(bad).base_url, DEFAULT_API_BASE_URL);
        }
    }
}
