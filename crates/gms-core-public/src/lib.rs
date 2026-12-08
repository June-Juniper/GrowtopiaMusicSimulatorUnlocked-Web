#![forbid(unsafe_code)]
//! Public shared models, registry, settings, and codecs for GMSU Unlocked Studio.
//! Safe to compile to `wasm32-unknown-unknown` and ship to browsers.

pub mod codecs;
pub mod error;
pub mod models;
pub mod registry;
pub mod settings;

pub use error::CodecError;

/// Rounds half-way values away from zero (e.g., `0.5 -> 1`, `1.5 -> 2`, `-0.5 -> -1`),
/// matching Python's `gms_studio.common.terminal.round_half_up`.
#[inline]
pub fn round_half_up(val: f64) -> Result<i64, CodecError> {
    if !val.is_finite() {
        return Err(CodecError::InvalidData(format!(
            "Cannot round non-finite value: {val}"
        )));
    }
    Ok(if val >= 0.0 {
        (val + 0.5).floor() as i64
    } else {
        -((-val + 0.5).floor() as i64)
    })
}

/// Rounds half-way values away from zero for finite inputs (returns `0` on non-finite).
#[inline]
pub fn round_half_up_clamped(val: f64) -> i64 {
    if !val.is_finite() {
        return 0;
    }
    if val >= 0.0 {
        (val + 0.5).floor() as i64
    } else {
        -((-val + 0.5).floor() as i64)
    }
}

/// Truncates `text` as UTF-8 to at most `max_bytes` bytes without splitting a multi-byte codepoint.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &[u8] {
    let bytes = text.as_bytes();
    if bytes.len() <= max_bytes {
        return bytes;
    }
    if max_bytes == 0 {
        return &[];
    }
    let mut end = max_bytes;
    while end > 0 && (bytes[end] & 0xC0) == 0x80 {
        end -= 1;
    }
    &bytes[..end]
}
