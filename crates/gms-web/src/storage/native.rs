//! Native (`#[cfg(not(target_arch = "wasm32"))]`) persistence & file dialog stubs.

use gms_core_public::settings::AppSettings;

use crate::import_presets::CustomImportPresetStore;

#[allow(dead_code)]
pub const SETTINGS_STORAGE_KEY: &str = "gms_studio.settings.v1";
#[allow(dead_code)]
pub const API_URL_STORAGE_KEY: &str = "gms_studio.api_url.v1";
#[allow(dead_code)]
pub const CUSTOM_IMPORT_PRESETS_STORAGE_KEY: &str = "gms_studio.import_presets.v1";
#[allow(dead_code)]
pub const TUTORIAL_SEEN_STORAGE_KEY: &str = "gms_studio.tutorial_seen.v1";
#[allow(dead_code)]
pub const IDB_NAME: &str = "gms_studio_db";
#[allow(dead_code)]
pub const IDB_VERSION: u32 = 1;
#[allow(dead_code)]
pub const IDB_STORE_SAMPLES: &str = "notes_cache";
#[allow(dead_code)]
pub const NOTES_ZIP_RAW_KEY: &str = "notes_zip_raw_v2";
#[allow(dead_code)]
pub const NOTES_ZIP_SHA_KEY: &str = "notes_zip_sha_v2";

/// Loads `AppSettings` (returns defaults on native).
pub fn load_settings() -> AppSettings {
    AppSettings::default()
}

/// Persists `AppSettings` (no-op on native).
pub fn save_settings(_settings: &AppSettings) -> Result<(), String> {
    Ok(())
}

/// Loads persisted `gms-server` base URL (returns default on native).
pub fn load_api_base_url() -> String {
    crate::api::DEFAULT_API_BASE_URL.to_string()
}

/// Persists `gms-server` base URL (no-op on native).
pub fn save_api_base_url(_url: &str) -> Result<(), String> {
    Ok(())
}

/// Loads user-defined MIDI Import Studio presets & pinned default (returns default on native).
pub fn load_custom_import_presets() -> CustomImportPresetStore {
    CustomImportPresetStore::default()
}

/// Persists user-defined MIDI Import Studio presets & pinned default (no-op on native).
pub fn save_custom_import_presets(_store: &CustomImportPresetStore) -> Result<(), String> {
    Ok(())
}

/// Loads whether the Quickstart Tutorial has been seen (returns `false` on native).
pub fn load_tutorial_seen() -> bool {
    false
}

/// Persists whether the Quickstart Tutorial has been seen (no-op on native).
pub fn save_tutorial_seen(_seen: bool) -> Result<(), String> {
    Ok(())
}

/// Triggers a file download (browser-only; returns an error on native).
pub fn trigger_file_download(
    _filename: &str,
    _bytes: &[u8],
    _mime_type: &str,
) -> Result<(), String> {
    Err("File download dialog is only available in the browser".to_string())
}

/// Opens a file picker (browser-only; no-op on native).
pub fn open_file_picker<F>(_accept: &str, _max_bytes: usize, _on_loaded: F)
where
    F: FnOnce(String, Result<Vec<u8>, String>) + 'static,
{
}

/// Stores raw bytes under `key` inside IndexedDB `store_name` (no-op on native).
#[allow(dead_code)]
pub async fn idb_put_bytes(_store_name: &str, _key: &str, _bytes: &[u8]) -> Result<(), String> {
    Ok(())
}

/// Stores multiple `(key, bytes)` pairs in a single IndexedDB transaction (no-op on native).
#[allow(dead_code)]
pub async fn idb_put_batch(_store_name: &str, _entries: &[(&str, &[u8])]) -> Result<(), String> {
    Ok(())
}

/// Stores concatenated byte slices under `key` inside IndexedDB `store_name` (no-op on native).
pub async fn idb_put_slices(
    _store_name: &str,
    _key: &str,
    _slices: &[&[u8]],
) -> Result<(), String> {
    Ok(())
}

/// Loads raw bytes for `key` from IndexedDB `store_name` (returns `None` on native).
pub async fn idb_get_bytes(_store_name: &str, _key: &str) -> Result<Option<Vec<u8>>, String> {
    Ok(None)
}
