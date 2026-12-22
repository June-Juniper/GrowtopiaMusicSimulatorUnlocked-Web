//! Typed HTTP API client for `gms-server` (`/api/*`) with clean `wasm32` (`gloo-net`)
//! and native (`#[cfg(not(target_arch = "wasm32"))]`) separation.
//!
//! All proprietary algorithms (Smart MIDI routing, sustain-roll synthesis, AudioGear bundling,
//! groove quantization, Compact 5.1, and 6-combo auto-sweep) execute strictly server-side.

mod client;
mod error;
mod transport;
mod url;

pub use gms_api_dto::*;

pub use client::ApiClient;
#[allow(unused_imports)]
pub use error::{format_http_error_body, ApiError};
pub use transport::CancelToken;
pub use url::validate_api_base_url;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use gms_core_public::codecs::gmsf_io::{parse_gmsf_bytes, GMSFProject};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes};
use gms_core_public::models::gmsu::GMSUProject;

/// Default relative API base URL (proxied by Trunk in dev and served same-origin in production).
pub const DEFAULT_API_BASE_URL: &str = "/api";

// ============================================================================
// Base64 Codec Helpers
// ============================================================================

pub fn encode_bytes_b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn decode_bytes_b64(b64: &str) -> Result<Vec<u8>, ApiError> {
    B64.decode(b64.trim())
        .map_err(|e| ApiError::Decode(format!("Invalid base64 payload: {e}")))
}

pub fn encode_gmsu_b64(project: &GMSUProject) -> String {
    encode_bytes_b64(&serialize_gmsu_bytes(project))
}

pub fn decode_gmsu_b64(b64: &str) -> Result<GMSUProject, ApiError> {
    let bytes = decode_bytes_b64(b64)?;
    parse_gmsu_bytes(&bytes).map_err(|e| ApiError::Decode(format!("Invalid GMSU bytes: {e}")))
}

pub fn decode_gmsf_b64(b64: &str) -> Result<GMSFProject, ApiError> {
    let bytes = decode_bytes_b64(b64)?;
    parse_gmsf_bytes(&bytes).map_err(|e| ApiError::Decode(format!("Invalid GMSF bytes: {e}")))
}
