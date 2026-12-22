//! Browser & native persistence (`localStorage` for `AppSettings`, `IndexedDB` for `notes.zip`
//! cache and `.GMSU` autosave, HTML5 `<input type="file">` open, and `<a download>` Blob export).

use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod wasm;

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;
#[cfg(target_arch = "wasm32")]
pub use wasm::*;

pub const IDB_STORE_AUTOSAVE: &str = "autosave";
pub const AUTOSAVE_KEY: &str = "latest_project";
const AUTOSAVE_BIN_MAGIC: &[u8; 4] = b"GMSA";
pub const MAX_SETTINGS_JSON_BYTES: usize = 256 * 1024;
pub const MAX_PROJECT_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ZIP_FILE_BYTES: usize = 128 * 1024 * 1024;

/// Validates a browser-picked `Blob` size (`f64`) against `max_bytes` before allocating JS/WASM buffers.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn validate_picker_blob_size(
    filename: &str,
    size_bytes: f64,
    max_bytes: usize,
) -> Result<(), String> {
    if !size_bytes.is_finite() || size_bytes < 0.0 || size_bytes > max_bytes as f64 {
        let limit_str = if max_bytes >= 1024 * 1024 {
            format!("{} MiB", max_bytes / (1024 * 1024))
        } else {
            format!("{} KiB", (max_bytes / 1024).max(1))
        };
        return Err(format!(
            "Cannot open {filename}: file exceeds maximum allowed size ({limit_str})."
        ));
    }
    Ok(())
}

/// Metadata + raw `.GMSU` bytes stored in IndexedDB autosave.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AutosaveRecord {
    pub filename: String,
    pub gmsu_bytes: Vec<u8>,
}

/// Encodes `AutosaveRecord` compactly as binary (`"GMSA"` + filename_len + filename + raw `.gmsu` bytes).
#[allow(dead_code)]
pub fn encode_autosave_record(filename: &str, gmsu_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let fname_bytes = filename.as_bytes();
    let fname_len =
        u32::try_from(fname_bytes.len()).map_err(|_| "Autosave filename too long".to_string())?;
    let mut out = Vec::with_capacity(8 + fname_bytes.len() + gmsu_bytes.len());
    out.extend_from_slice(AUTOSAVE_BIN_MAGIC);
    out.extend_from_slice(&fname_len.to_le_bytes());
    out.extend_from_slice(fname_bytes);
    out.extend_from_slice(gmsu_bytes);
    Ok(out)
}

/// Decodes either compact binary (`"GMSA"`) or legacy JSON `AutosaveRecord`.
pub fn decode_autosave_record(bytes: &[u8]) -> Result<AutosaveRecord, String> {
    if bytes.len() >= 8 && &bytes[..4] == AUTOSAVE_BIN_MAGIC {
        let fname_len = u32::from_le_bytes(
            bytes[4..8]
                .try_into()
                .map_err(|_| "Autosave header truncated".to_string())?,
        ) as usize;
        let fname_end = 8usize
            .checked_add(fname_len)
            .ok_or_else(|| "Autosave filename length overflow".to_string())?;
        if fname_end > bytes.len() {
            return Err("Autosave filename truncated".to_string());
        }
        let filename = std::str::from_utf8(&bytes[8..fname_end])
            .map_err(|e| format!("Autosave filename UTF-8 error: {e}"))?
            .to_string();
        return Ok(AutosaveRecord {
            filename,
            gmsu_bytes: bytes[fname_end..].to_vec(),
        });
    }
    serde_json::from_slice(bytes).map_err(|e| format!("Autosave decode error: {e}"))
}

/// Saves the current `.GMSU` project bytes and filename to IndexedDB autosave,
/// writing `"GMSA"` header + filename + raw `.GMSU` bytes directly into a single buffer
/// without intermediate double-copying.
pub async fn save_autosave(filename: &str, gmsu_bytes: &[u8]) -> Result<(), String> {
    let fname_bytes = filename.as_bytes();
    let fname_len =
        u32::try_from(fname_bytes.len()).map_err(|_| "Autosave filename too long".to_string())?;
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(AUTOSAVE_BIN_MAGIC);
    header[4..8].copy_from_slice(&fname_len.to_le_bytes());
    idb_put_slices(
        IDB_STORE_AUTOSAVE,
        AUTOSAVE_KEY,
        &[&header, fname_bytes, gmsu_bytes],
    )
    .await
}

/// Loads the last autosaved `.GMSU` project from IndexedDB, if any.
pub async fn load_autosave() -> Result<Option<AutosaveRecord>, String> {
    let Some(bytes) = idb_get_bytes(IDB_STORE_AUTOSAVE, AUTOSAVE_KEY).await? else {
        return Ok(None);
    };
    let rec = decode_autosave_record(&bytes)?;
    Ok(Some(rec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autosave_binary_roundtrip_and_legacy_json_fallback() {
        let payload = b"GMSU\x01\x02\x03\x04hello".to_vec();
        let encoded = encode_autosave_record("test_song.gmsu", &payload).unwrap();
        assert!(encoded.starts_with(b"GMSA"));
        assert_eq!(encoded.len(), 8 + "test_song.gmsu".len() + payload.len());
        let decoded = decode_autosave_record(&encoded).unwrap();
        assert_eq!(decoded.filename, "test_song.gmsu");
        assert_eq!(decoded.gmsu_bytes, payload);

        let legacy = serde_json::to_vec(&AutosaveRecord {
            filename: "legacy.gmsu".to_string(),
            gmsu_bytes: vec![10, 20, 30],
        })
        .unwrap();
        let dec_legacy = decode_autosave_record(&legacy).unwrap();
        assert_eq!(dec_legacy.filename, "legacy.gmsu");
        assert_eq!(dec_legacy.gmsu_bytes, vec![10, 20, 30]);
    }

    #[test]
    fn picker_blob_size_validation_rejects_oversized_and_non_finite() {
        assert!(validate_picker_blob_size("ok.json", 0.0, MAX_SETTINGS_JSON_BYTES).is_ok());
        assert!(validate_picker_blob_size(
            "exact.json",
            MAX_SETTINGS_JSON_BYTES as f64,
            MAX_SETTINGS_JSON_BYTES
        )
        .is_ok());
        assert!(validate_picker_blob_size(
            "big.json",
            (MAX_SETTINGS_JSON_BYTES + 1) as f64,
            MAX_SETTINGS_JSON_BYTES
        )
        .is_err());
        assert!(validate_picker_blob_size("neg.json", -1.0, MAX_SETTINGS_JSON_BYTES).is_err());
        assert!(validate_picker_blob_size("nan.json", f64::NAN, MAX_SETTINGS_JSON_BYTES).is_err());
        assert!(
            validate_picker_blob_size("inf.json", f64::INFINITY, MAX_SETTINGS_JSON_BYTES).is_err()
        );
    }
}
