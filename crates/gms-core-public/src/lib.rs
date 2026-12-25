#![forbid(unsafe_code)]
//! Public shared models, registry, settings, and codecs for GMSU Studio.
//! Safe to compile to `wasm32-unknown-unknown` and ship to browsers.

pub mod codecs;
pub mod error;
pub mod models;
pub mod registry;
pub mod settings;

pub use codecs::parse_gmsf_bytes_with_max_cols;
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

/// Decodes UTF-8 bytes lossily by dropping invalid byte sequences (matching Python `errors="ignore"`).
pub fn decode_utf8_ignore(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    if let Ok(valid) = std::str::from_utf8(&bytes[i..i + valid_up_to]) {
                        out.push_str(valid);
                    }
                }
                let step = err.error_len().unwrap_or(1);
                i += valid_up_to + step;
            }
        }
    }
    out
}

/// Converts Growtopia volume percentage (`1..=100`) to MIDI velocity (`1..=127`)
/// using banker's rounding (`round_ties_even`).
#[inline]
pub fn vol_pct_to_midi_vel(vol_pct: u8) -> u8 {
    ((vol_pct as f64 * 127.0) / 100.0)
        .round_ties_even()
        .clamp(1.0, 127.0) as u8
}

/// Converts MIDI velocity (`0..=127`) to Growtopia volume percentage (`1..=100`)
/// using banker's rounding (`round_ties_even`).
#[inline]
pub fn midi_vel_to_vol_pct(vel: u8) -> u8 {
    ((vel as f64 * 100.0) / 127.0)
        .round_ties_even()
        .clamp(1.0, 100.0) as u8
}

/// Converts BPM to MIDI microseconds per quarter note (`us_per_qn`), clamped to `>= 1`,
/// using banker's rounding (`round_ties_even`).
#[inline]
pub fn bpm_to_us_per_qn(bpm: f64) -> u32 {
    (60_000_000.0 / bpm.max(1.0)).round_ties_even().max(1.0) as u32
}
