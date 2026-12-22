//! Built-in and user-defined MIDI Import Studio presets (`localStorage` & JSON import/export).

use gms_core_public::settings::{BuiltinMidiImportPreset, BUILTIN_MIDI_IMPORT_PRESETS};
use serde::{Deserialize, Serialize};

/// Canonical preset name for MIDI Import Studio.
pub const DEFAULT_IMPORT_PRESET_NAME: &str = "Single World Fit (0.5x Half-Time)";

/// Built-in MIDI Import Studio preset definition (re-exported from `gms-core-public`).
pub type ImportPresetDef = BuiltinMidiImportPreset;

/// All 5 canonical MIDI Import Studio presets (UI display order: Single World Fit first).
pub const MIDI_IMPORT_PRESETS: [ImportPresetDef; 5] = [
    BUILTIN_MIDI_IMPORT_PRESETS[4],
    BUILTIN_MIDI_IMPORT_PRESETS[0],
    BUILTIN_MIDI_IMPORT_PRESETS[1],
    BUILTIN_MIDI_IMPORT_PRESETS[2],
    BUILTIN_MIDI_IMPORT_PRESETS[3],
];

/// Maximum allowed JSON payload size (256 KiB) for custom import preset files.
pub const MAX_IMPORT_PRESETS_JSON_BYTES: usize = 256 * 1024;

/// Maximum number of stored custom MIDI Import Studio presets.
pub const MAX_CUSTOM_IMPORT_PRESETS: usize = 100;

/// Returns `true` if `name` matches any built-in MIDI Import Studio preset (case-insensitive).
pub fn is_builtin_import_preset_name(name: &str) -> bool {
    let trimmed = name.trim();
    MIDI_IMPORT_PRESETS
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(trimmed))
}

fn is_unsafe_preset_name_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

fn default_preset_store_version() -> u32 {
    1
}

fn default_subdivision() -> String {
    "1/16".to_string()
}

fn default_time_scale() -> f64 {
    1.0
}

fn default_vel_cluster() -> u32 {
    10
}

fn default_vel_tolerance() -> u8 {
    5
}

fn default_sustain_roll() -> String {
    "off".to_string()
}

fn default_max_world_cols() -> usize {
    300
}

fn default_true() -> bool {
    true
}

fn default_round() -> String {
    "round".to_string()
}

/// User-defined MIDI Import Studio preset persisted in browser `localStorage` and JSON files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CustomImportPreset {
    pub name: String,
    #[serde(default = "default_subdivision")]
    pub subdivision: String,
    #[serde(default = "default_time_scale")]
    pub time_scale: f64,
    #[serde(default = "default_round")]
    pub quantize_mode: String,
    #[serde(default = "default_vel_cluster")]
    pub vel_cluster: u32,
    #[serde(default)]
    pub norm_lead: bool,
    #[serde(default)]
    pub fold_octave: bool,
    #[serde(default = "default_true")]
    pub smart_drums: bool,
    #[serde(default = "default_true")]
    pub smart_synths: bool,
    #[serde(default)]
    pub legacy_drums: bool,
    #[serde(default = "default_true")]
    pub prefer_sideband: bool,
    #[serde(default = "default_vel_tolerance")]
    pub vel_tolerance: u8,
    #[serde(default)]
    pub base_midi: Option<i32>,
    #[serde(default = "default_sustain_roll")]
    pub sustain_roll: String,
    #[serde(default)]
    pub compress_repeats: bool,
    #[serde(default = "default_max_world_cols")]
    pub max_world_cols: usize,
}

impl CustomImportPreset {
    /// Sanitizes and clamps fields; returns `None` if `name` is empty or collides with a built-in preset.
    pub fn sanitized(mut self) -> Option<Self> {
        let cleaned_name: String = self
            .name
            .chars()
            .filter(|&c| !is_unsafe_preset_name_char(c))
            .collect();
        let trimmed = cleaned_name.trim();
        if trimmed.is_empty() || is_builtin_import_preset_name(trimmed) {
            return None;
        }
        self.name = trimmed.chars().take(64).collect();
        self.subdivision = match self.subdivision.trim() {
            "1/16" | "1/8" | "1/32" | "1/12" | "1/24" | "1/64" => {
                self.subdivision.trim().to_string()
            }
            _ => "1/16".to_string(),
        };
        self.time_scale = if self.time_scale.is_finite() {
            self.time_scale.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self.quantize_mode = if self.quantize_mode.trim().eq_ignore_ascii_case("floor") {
            "floor".to_string()
        } else {
            "round".to_string()
        };
        self.vel_cluster = self.vel_cluster.min(25);
        self.vel_tolerance = self.vel_tolerance.min(50);
        self.base_midi = self.base_midi.map(|b| b.clamp(0, 127));
        self.sustain_roll = match self.sustain_roll.trim().to_ascii_lowercase().as_str() {
            "hold_1" => "hold_1".to_string(),
            "decay_1" => "decay_1".to_string(),
            "hold_2" => "hold_2".to_string(),
            _ => "off".to_string(),
        };
        self.max_world_cols = self.max_world_cols.clamp(16, 10_000);
        Some(self)
    }
}

/// Persistent container for custom MIDI Import Studio presets and the user's pinned default preset.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CustomImportPresetStore {
    #[serde(default = "default_preset_store_version")]
    pub version: u32,
    #[serde(default)]
    pub default_preset: Option<String>,
    #[serde(default)]
    pub presets: Vec<CustomImportPreset>,
}

impl Default for CustomImportPresetStore {
    fn default() -> Self {
        Self {
            version: default_preset_store_version(),
            default_preset: None,
            presets: Vec::new(),
        }
    }
}

impl CustomImportPresetStore {
    /// Sanitizes all presets, deduplicates by case-insensitive name (bounded to `MAX_CUSTOM_IMPORT_PRESETS`),
    /// and validates `default_preset`.
    pub fn sanitized(mut self) -> Self {
        use std::collections::HashMap;

        self.version = 1;
        let mut deduped: Vec<CustomImportPreset> =
            Vec::with_capacity(self.presets.len().min(MAX_CUSTOM_IMPORT_PRESETS));
        let mut index_by_key: HashMap<String, usize> =
            HashMap::with_capacity(self.presets.len().min(MAX_CUSTOM_IMPORT_PRESETS));
        for raw in self.presets {
            if let Some(clean) = raw.sanitized() {
                let key = clean.name.to_ascii_lowercase();
                if let Some(&idx) = index_by_key.get(&key) {
                    deduped[idx] = clean;
                } else if deduped.len() < MAX_CUSTOM_IMPORT_PRESETS {
                    index_by_key.insert(key, deduped.len());
                    deduped.push(clean);
                }
            }
        }
        self.presets = deduped;

        if let Some(ref def_name) = self.default_preset.clone() {
            if let Some(builtin) = MIDI_IMPORT_PRESETS
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(def_name.trim()))
            {
                self.default_preset = Some(builtin.name.to_string());
            } else if let Some(custom) = self.find(def_name) {
                self.default_preset = Some(custom.name.clone());
            } else {
                self.default_preset = None;
            }
        }
        self
    }

    pub fn find(&self, name: &str) -> Option<&CustomImportPreset> {
        let trimmed = name.trim();
        self.presets
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(trimmed))
    }

    pub fn upsert(&mut self, preset: CustomImportPreset) -> Result<String, String> {
        let trimmed = preset.name.trim();
        if trimmed.is_empty() {
            return Err("Preset name cannot be empty.".to_string());
        }
        if is_builtin_import_preset_name(trimmed) {
            return Err("Cannot overwrite a built-in preset name.".to_string());
        }
        let clean = preset
            .sanitized()
            .ok_or_else(|| "Invalid preset name.".to_string())?;
        let canonical = clean.name.clone();
        if let Some(slot) = self
            .presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&canonical))
        {
            let old_name = slot.name.clone();
            *slot = clean;
            if self
                .default_preset
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(&old_name))
            {
                self.default_preset = Some(canonical.clone());
            }
        } else {
            if self.presets.len() >= MAX_CUSTOM_IMPORT_PRESETS {
                return Err(format!(
                    "Maximum of {MAX_CUSTOM_IMPORT_PRESETS} custom presets reached."
                ));
            }
            self.presets.push(clean);
        }
        Ok(canonical)
    }

    pub fn delete(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        let before = self.presets.len();
        self.presets
            .retain(|p| !p.name.eq_ignore_ascii_case(trimmed));
        let removed = self.presets.len() < before;
        if removed
            && self
                .default_preset
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(trimmed))
        {
            self.default_preset = None;
        }
        removed
    }

    pub fn set_default(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        if let Some(builtin) = MIDI_IMPORT_PRESETS
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(trimmed))
        {
            self.default_preset = Some(builtin.name.to_string());
            return Ok(builtin.name.to_string());
        }
        if let Some(custom) = self.find(trimmed) {
            let canonical = custom.name.clone();
            self.default_preset = Some(canonical.clone());
            return Ok(canonical);
        }
        Err(format!("Preset '{trimmed}' not found."))
    }

    pub fn effective_default_name(&self) -> &str {
        self.default_preset
            .as_deref()
            .unwrap_or(DEFAULT_IMPORT_PRESET_NAME)
    }

    pub fn to_json_pretty(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize custom import presets: {e}"))
    }

    /// Parses either a full `CustomImportPresetStore`, a JSON array of `CustomImportPreset`,
    /// or a single `CustomImportPreset` object. Enforces `MAX_IMPORT_PRESETS_JSON_BYTES`.
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        if raw.len() > MAX_IMPORT_PRESETS_JSON_BYTES {
            return Err(format!(
                "Preset JSON exceeds maximum allowed size ({} KiB).",
                MAX_IMPORT_PRESETS_JSON_BYTES / 1024
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Preset JSON is empty.".to_string());
        }
        let value: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|_| "Invalid custom import presets JSON format.".to_string())?;
        match value {
            serde_json::Value::Array(_) => {
                let list: Vec<CustomImportPreset> = serde_json::from_value(value)
                    .map_err(|_| "Invalid custom import presets JSON array.".to_string())?;
                Ok(Self {
                    version: 1,
                    default_preset: None,
                    presets: list,
                }
                .sanitized())
            }
            serde_json::Value::Object(ref map) => {
                if map.contains_key("presets") || map.contains_key("default_preset") {
                    let store: CustomImportPresetStore = serde_json::from_value(value)
                        .map_err(|_| "Invalid custom import preset store JSON.".to_string())?;
                    Ok(store.sanitized())
                } else {
                    let single: CustomImportPreset = serde_json::from_value(value)
                        .map_err(|_| "Invalid custom import preset JSON object.".to_string())?;
                    Ok(Self {
                        version: 1,
                        default_preset: None,
                        presets: vec![single],
                    }
                    .sanitized())
                }
            }
            _ => Err("Invalid custom import presets JSON format.".to_string()),
        }
    }

    /// Merges sanitized presets from `incoming` into `self` (overwriting matching names).
    /// Returns the number of presets imported.
    pub fn merge_from(&mut self, incoming: CustomImportPresetStore) -> usize {
        let mut count = 0usize;
        for preset in incoming.presets {
            if self.upsert(preset).is_ok() {
                count += 1;
            }
        }
        if self.default_preset.is_none() {
            if let Some(def) = incoming.default_preset {
                let _ = self.set_default(&def);
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_import_preset_store_crud_sanitization_and_json_roundtrip() {
        let mut store = CustomImportPresetStore::default();
        assert_eq!(store.effective_default_name(), DEFAULT_IMPORT_PRESET_NAME);

        // Reject empty and built-in collisions
        let bad_builtin = CustomImportPreset {
            name: DEFAULT_IMPORT_PRESET_NAME.to_string(),
            subdivision: "1/16".to_string(),
            time_scale: 1.0,
            quantize_mode: "round".to_string(),
            vel_cluster: 10,
            norm_lead: true,
            fold_octave: true,
            smart_drums: true,
            smart_synths: true,
            legacy_drums: false,
            prefer_sideband: true,
            vel_tolerance: 5,
            base_midi: None,
            sustain_roll: "off".to_string(),
            compress_repeats: false,
            max_world_cols: 300,
        };
        assert!(store.upsert(bad_builtin).is_err());

        // Out-of-bounds values are clamped on upsert
        let custom = CustomImportPreset {
            name: "  My Synth Rig  ".to_string(),
            subdivision: "invalid".to_string(),
            time_scale: 99.0,
            quantize_mode: "FLOOR".to_string(),
            vel_cluster: 200,
            norm_lead: true,
            fold_octave: true,
            smart_drums: true,
            smart_synths: false,
            legacy_drums: false,
            prefer_sideband: false,
            vel_tolerance: 250,
            base_midi: Some(999),
            sustain_roll: "decay_1".to_string(),
            compress_repeats: true,
            max_world_cols: 5,
        };
        let saved = store.upsert(custom).unwrap();
        assert_eq!(saved, "My Synth Rig");
        let got = store.find("my synth rig").unwrap();
        assert_eq!(got.subdivision, "1/16");
        assert_eq!(got.time_scale, 4.0);
        assert_eq!(got.quantize_mode, "floor");
        assert_eq!(got.vel_cluster, 25);
        assert_eq!(got.vel_tolerance, 50);
        assert_eq!(got.base_midi, Some(127));
        assert_eq!(got.max_world_cols, 16);

        // Pin default & JSON roundtrip
        store.set_default("my synth rig").unwrap();
        assert_eq!(store.effective_default_name(), "My Synth Rig");
        let json = store.to_json_pretty().unwrap();
        let parsed = CustomImportPresetStore::from_json_str(&json).unwrap();
        assert_eq!(parsed, store);

        // Single-object JSON import & merge
        let single_json = r#"{"name":"Chiptune Clean","subdivision":"1/32","time_scale":1.0,"norm_lead":true,"fold_octave":true}"#;
        let single_store = CustomImportPresetStore::from_json_str(single_json).unwrap();
        assert_eq!(store.merge_from(single_store), 1);
        assert_eq!(store.presets.len(), 2);

        // Deleting pinned default resets default_preset back to built-in fallback
        assert!(store.delete("My Synth Rig"));
        assert_eq!(store.default_preset, None);
        assert_eq!(store.effective_default_name(), DEFAULT_IMPORT_PRESET_NAME);
    }

    #[test]
    fn custom_import_preset_security_bounds_and_name_sanitization() {
        // 1. Oversized JSON payload rejected before parsing
        let oversized = " ".repeat(MAX_IMPORT_PRESETS_JSON_BYTES + 1);
        assert!(CustomImportPresetStore::from_json_str(&oversized).is_err());

        // 2. Control and BiDi override characters are stripped; BiDi-spoofed built-in name rejected
        let spoofed_builtin = format!("\u{202E}{DEFAULT_IMPORT_PRESET_NAME}\n");
        let mut store = CustomImportPresetStore::default();
        assert!(store
            .upsert(CustomImportPreset {
                name: spoofed_builtin,
                subdivision: "1/16".to_string(),
                time_scale: 1.0,
                quantize_mode: "round".to_string(),
                vel_cluster: 10,
                norm_lead: false,
                fold_octave: false,
                smart_drums: true,
                smart_synths: true,
                legacy_drums: false,
                prefer_sideband: true,
                vel_tolerance: 5,
                base_midi: None,
                sustain_roll: "off".to_string(),
                compress_repeats: false,
                max_world_cols: 300,
            })
            .is_err());

        let dirty_name = "Line1\n\r\t\u{202E}Line2\0".to_string();
        let cleaned = store
            .upsert(CustomImportPreset {
                name: dirty_name,
                subdivision: "1/16".to_string(),
                time_scale: 1.0,
                quantize_mode: "round".to_string(),
                vel_cluster: 10,
                norm_lead: false,
                fold_octave: false,
                smart_drums: true,
                smart_synths: true,
                legacy_drums: false,
                prefer_sideband: true,
                vel_tolerance: 5,
                base_midi: None,
                sustain_roll: "off".to_string(),
                compress_repeats: false,
                max_world_cols: 300,
            })
            .unwrap();
        assert_eq!(cleaned, "Line1Line2");

        // 3. Single preset whose name contains "presets" still parses as a single preset
        let tricky = r#"{"name":"my \"presets\" rig","subdivision":"1/16"}"#;
        let parsed_tricky = CustomImportPresetStore::from_json_str(tricky).unwrap();
        assert_eq!(parsed_tricky.presets.len(), 1);
        assert_eq!(parsed_tricky.presets[0].name, "my \"presets\" rig");

        // 4. Preset count is capped at MAX_CUSTOM_IMPORT_PRESETS
        let mut big = CustomImportPresetStore::default();
        for i in 0..(MAX_CUSTOM_IMPORT_PRESETS + 25) {
            big.presets.push(CustomImportPreset {
                name: format!("Preset {i}"),
                subdivision: "1/16".to_string(),
                time_scale: 1.0,
                quantize_mode: "round".to_string(),
                vel_cluster: 10,
                norm_lead: false,
                fold_octave: false,
                smart_drums: true,
                smart_synths: true,
                legacy_drums: false,
                prefer_sideband: true,
                vel_tolerance: 5,
                base_midi: None,
                sustain_roll: "off".to_string(),
                compress_repeats: false,
                max_world_cols: 300,
            });
        }
        let capped = big.sanitized();
        assert_eq!(capped.presets.len(), MAX_CUSTOM_IMPORT_PRESETS);

        let mut at_cap = capped;
        assert!(at_cap
            .upsert(CustomImportPreset {
                name: "One Too Many".to_string(),
                subdivision: "1/16".to_string(),
                time_scale: 1.0,
                quantize_mode: "round".to_string(),
                vel_cluster: 10,
                norm_lead: false,
                fold_octave: false,
                smart_drums: true,
                smart_synths: true,
                legacy_drums: false,
                prefer_sideband: true,
                vel_tolerance: 5,
                base_midi: None,
                sustain_roll: "off".to_string(),
                compress_repeats: false,
                max_world_cols: 300,
            })
            .is_err());
    }
}
