//! Typed HTTP API client for `gms-server` (`/api/*`) with clean `wasm32` (`gloo-net`)
//! and native (`#[cfg(not(target_arch = "wasm32"))]`) separation.
//!
//! All proprietary algorithms (Smart MIDI routing, sustain-roll synthesis, AudioGear bundling,
//! groove quantization, Compact 5.1, and 6-combo auto-sweep) execute strictly server-side.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use gms_core_public::codecs::gmsf_io::{parse_gmsf_bytes, GMSFProject};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes};
use gms_core_public::models::gmsu::GMSUProject;
use serde::{Deserialize, Serialize};

/// Default relative API base URL (proxied by Trunk in dev and served same-origin in production).
pub const DEFAULT_API_BASE_URL: &str = "/api";

/// Canonical preset name for MIDI Import Studio.
pub const DEFAULT_IMPORT_PRESET_NAME: &str = "Balanced Standard (Recommended)";

/// Client-side error returned by API operations.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    Network(String),
    HttpStatus { status: u16, body: String },
    Decode(String),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    NativeStub(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::HttpStatus { status, body } => write!(f, "HTTP {status}: {body}"),
            Self::Decode(msg) => write!(f, "Decode error: {msg}"),
            Self::NativeStub(msg) => write!(f, "Native API stub: {msg}"),
        }
    }
}

/// Configurable API client pointing at `gms-server`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiClient {
    pub base_url: String,
}

impl Default for ApiClient {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_API_BASE_URL.to_string(),
        }
    }
}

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

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl ApiClient {
    pub fn try_new(base_url: impl Into<String>) -> Result<Self, ApiError> {
        let validated = validate_api_base_url(&base_url.into())?;
        Ok(Self {
            base_url: validated,
        })
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::try_new(base_url).unwrap_or_default()
    }

    pub fn endpoint(&self, path: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let suffix = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("{base}{suffix}")
    }
}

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

// ============================================================================
// JSON Contract DTOs (1:1 with gms-server)
// ============================================================================

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
/// `POST /api/import/analyze` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AnalyzeMidiRequest {
    pub midi_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// Analyzed track metadata matching `gms_private::router::TrackAnalysis`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackAnalysisDto {
    pub track_idx: usize,
    pub track_name: String,
    pub channel: u8,
    pub gm_program: u8,
    pub note_count: usize,
    pub min_pitch: u8,
    pub max_pitch: u8,
    pub avg_pitch: f64,
    pub polyphony_max: usize,
    pub is_drum: bool,
    pub suggested_gt_instrument: String,
    pub suggested_base_midi: i32,
    pub suggested_role: String,
}

/// `POST /api/import/analyze` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AnalyzeTracksResponse {
    pub tracks: Vec<TrackAnalysisDto>,
    pub ppqn: u16,
    pub bpm: u16,
    pub duration_ticks: u32,
    pub has_gmsf_sideband: bool,
}

/// Per-track import configuration matching `gms_private::router::TrackImportConfig`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackImportConfigDto {
    pub track_idx: usize,
    pub enabled: bool,
    pub gt_instrument: String,
    pub base_midi: Option<i32>,
    pub octave_shift: i32,
    pub semitone_shift: i32,
    pub force_gear: bool,
    pub volume_scale: f64,
    pub normalize_velocity: bool,
}

impl Default for TrackImportConfigDto {
    fn default() -> Self {
        Self {
            track_idx: 0,
            enabled: true,
            gt_instrument: "piano".to_string(),
            base_midi: None,
            octave_shift: 0,
            semitone_shift: 0,
            force_gear: false,
            volume_scale: 1.0,
            normalize_velocity: false,
        }
    }
}

/// Grid & quantize parameters matching `gms_private::router::GridQuantizeConfig`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GridQuantizeConfigDto {
    pub subdivision: String,
    pub time_scale: f64,
    pub quantize_mode: String,
    pub velocity_cluster_step: u32,
    pub normalize_lead_velocity: bool,
    pub compress_empty_repeats: bool,
    pub sustain_roll_mode: String,
    pub max_world_cols: usize,
}

impl Default for GridQuantizeConfigDto {
    fn default() -> Self {
        Self {
            subdivision: "1/16".to_string(),
            time_scale: 1.0,
            quantize_mode: "round".to_string(),
            velocity_cluster_step: 10,
            normalize_lead_velocity: false,
            compress_empty_repeats: false,
            sustain_roll_mode: "off".to_string(),
            max_world_cols: 300,
        }
    }
}

/// `POST /api/import/stage` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ImportStageRequest {
    pub midi_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// `None` = Auto BaseMIDI solver, `Some(n)` = fixed root MIDI note `n`.
    pub base_midi: Option<i32>,
    pub fold_octave: bool,
    pub legacy_drums: bool,
    pub vel_tolerance: u8,
    pub prefer_sideband: bool,
    pub smart_synths: bool,
    pub smart_drums: bool,
    pub muted_keys: Vec<String>,
    pub force_gear_keys: Vec<String>,
    pub track_configs: Vec<TrackImportConfigDto>,
    pub quantize: GridQuantizeConfigDto,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PreImportHotspotDto {
    pub col: usize,
    pub tick: u32,
    pub notes: usize,
    pub cells_needed: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PreImportDiagnosticDto {
    pub total_notes: usize,
    pub mapped_plain_notes: usize,
    pub mapped_gear_notes: usize,
    pub gear_cells_required: usize,
    pub total_columns: usize,
    pub worlds_required: usize,
    pub dropped_out_of_range: usize,
    pub dropped_polyphony_overflow: usize,
    pub collision_heatmap: Vec<u32>,
    pub hotspots: Vec<PreImportHotspotDto>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MiniRollNoteDto {
    pub tick: u32,
    pub source_track_idx: Option<usize>,
    pub instrument_key: String,
    pub raw_midi: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PitchCountEntryDto {
    pub pitch_class: u8,
    pub instrument_key: String,
    pub count: u32,
}

/// `POST /api/import/stage` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ImportStageResponse {
    pub gmsu_base64: String,
    pub gmsf_base64: String,
    pub diagnostic: PreImportDiagnosticDto,
    pub mini_notes: Vec<MiniRollNoteDto>,
    pub pitch_counts: Vec<PitchCountEntryDto>,
    pub active_instruments: Vec<String>,
}

/// Action selector for `POST /api/bundle`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BundleAction {
    Bundle,
    Unbundle,
    CompressEmptyRepeats,
}

/// `POST /api/bundle` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BundleRequest {
    pub gmsu_base64: String,
    pub action: BundleAction,
    #[serde(default)]
    pub window_ticks: u32,
    #[serde(default)]
    pub selected_indices: Option<Vec<usize>>,
    #[serde(default)]
    pub tick_range: Option<(u32, u32)>,
    #[serde(default = "default_true")]
    pub normalize_volume: bool,
    #[serde(default = "default_true")]
    pub dedupe_same_row: bool,
    #[serde(default)]
    pub step_ticks: Option<u32>,
    #[serde(default = "default_round")]
    pub quantize_mode: String,
    #[serde(default)]
    pub collision_mode: Option<String>,
    #[serde(default = "default_true")]
    pub allow_instrument_change: bool,
}

/// `POST /api/bundle` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BundleResponse {
    pub gmsu_base64: String,
    pub gears_created: usize,
    pub racks_unpacked: usize,
    pub notes_extracted: usize,
    pub saved_cols: usize,
    pub message: String,
}

/// `POST /api/groove` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GrooveRequest {
    pub gmsu_base64: String,
    pub step_ticks: Option<u32>,
    pub strength: f64,
    pub swing: f64,
    pub humanize_ticks: i32,
    pub seed: u32,
}

/// `POST /api/groove` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GrooveResponse {
    pub gmsu_base64: String,
    pub boundary_crossings: usize,
    pub events_count: usize,
}

/// `POST /api/compact` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CompactRequest {
    pub gmsu_base64: String,
    pub target: usize,
    pub max_passes: usize,
    pub max_loops: Option<usize>,
    pub max_subpasses: usize,
    pub balance_bias: f64,
    pub balance_mode: String,
    pub tempo_mode: String,
    pub gap_mode: String,
    pub recalibrate_bpm: bool,
    pub fallback_compaction: bool,
    pub step_ticks: Option<u32>,
    pub output_format: String,
    pub groove_strength: f64,
    pub swing: f64,
    pub humanize_ticks: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_range: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_ranges: Option<Vec<(u32, u32)>>,
}

/// Result metrics for a single Compact 5.1 run (used by `/api/compact` and `/api/compact/auto-sweep`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CompactTrackResultDto {
    pub output_format: String,
    pub output_base64: String,
    pub gmsu_base64: Option<String>,
    pub final_cols: usize,
    pub orig_cols: usize,
    pub orig_bpm: u16,
    pub final_bpm: u16,
    pub passes_executed: usize,
    pub macro_loops: usize,
    pub micro_loops: usize,
    pub macro_saved: usize,
    pub micro_saved: usize,
    pub hcomp_saved: usize,
    pub collisions: usize,
    pub payoff_score: f64,
    pub fits_target: bool,
    pub tempo_mode: String,
    pub gap_mode: String,
}

/// Optional per-combo configuration for `/api/compact/auto-sweep`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ComboConfigDto {
    pub tempo_mode: String,
    pub gap_mode: String,
    pub enabled: bool,
    pub target: usize,
    pub max_passes: usize,
    pub max_loops: usize,
    pub max_subpasses: usize,
    pub balance_bias: f64,
    pub recalibrate_bpm: bool,
    pub fallback_compaction: bool,
}

/// `POST /api/compact/auto-sweep` request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AutoSweepRequest {
    pub gmsu_base64: String,
    pub target: usize,
    pub max_passes: usize,
    pub max_loops: usize,
    pub max_subpasses: usize,
    pub balance_bias: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_mode: Option<String>,
    pub step_ticks: Option<u32>,
    pub output_format: String,
    pub groove_strength: f64,
    pub swing: f64,
    pub humanize_ticks: i32,
    pub strict_payoff_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combo_configs: Option<Vec<ComboConfigDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_range: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_ranges: Option<Vec<(u32, u32)>>,
}

/// `POST /api/compact/auto-sweep` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AutoSweepResponse {
    pub best: CompactTrackResultDto,
    pub leaderboard: Vec<CompactTrackResultDto>,
}

/// Built-in MIDI Import Studio preset definition (mirrors `gms_studio/ui/midi_import_dialog.py::PRESETS`).
#[derive(Clone, Debug, PartialEq)]
pub struct ImportPresetDef {
    pub name: &'static str,
    pub subdivision: &'static str,
    pub time_scale: f64,
    pub vel_cluster: u32,
    pub norm_lead: bool,
    pub fold_octave: bool,
    pub smart_drums: bool,
    pub smart_synths: bool,
    pub legacy_drums: bool,
    pub sustain_roll: &'static str,
    pub compress_repeats: bool,
}

/// All 5 canonical MIDI Import Studio presets.
pub const MIDI_IMPORT_PRESETS: [ImportPresetDef; 5] = [
    ImportPresetDef {
        name: DEFAULT_IMPORT_PRESET_NAME,
        subdivision: "1/16",
        time_scale: 1.0,
        vel_cluster: 10,
        norm_lead: false,
        fold_octave: false,
        smart_drums: true,
        smart_synths: true,
        legacy_drums: false,
        sustain_roll: "off",
        compress_repeats: false,
    },
    ImportPresetDef {
        name: "Rich Chords & Synths (Uses Audio Gear)",
        subdivision: "1/16",
        time_scale: 1.0,
        vel_cluster: 10,
        norm_lead: true,
        fold_octave: true,
        smart_drums: true,
        smart_synths: true,
        legacy_drums: false,
        sustain_roll: "decay_1",
        compress_repeats: true,
    },
    ImportPresetDef {
        name: "Orchestral & Wide Range (Keep Full Pitch)",
        subdivision: "1/16",
        time_scale: 1.0,
        vel_cluster: 10,
        norm_lead: true,
        fold_octave: false,
        smart_drums: true,
        smart_synths: true,
        legacy_drums: false,
        sustain_roll: "off",
        compress_repeats: false,
    },
    ImportPresetDef {
        name: "Fast Notes & Chiptune (2.0x Double Speed)",
        subdivision: "1/32",
        time_scale: 1.0,
        vel_cluster: 10,
        norm_lead: true,
        fold_octave: true,
        smart_drums: true,
        smart_synths: true,
        legacy_drums: false,
        sustain_roll: "off",
        compress_repeats: true,
    },
    ImportPresetDef {
        name: "Single World Fit (0.5x Half-Time)",
        subdivision: "1/16",
        time_scale: 0.5,
        vel_cluster: 10,
        norm_lead: true,
        fold_octave: true,
        smart_drums: true,
        smart_synths: true,
        legacy_drums: false,
        sustain_roll: "off",
        compress_repeats: true,
    },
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

fn default_true() -> bool {
    true
}

fn default_round() -> String {
    "round".to_string()
}

// ============================================================================
// Typed Endpoint Methods (WASM gloo-net + Native Stubs)
// ============================================================================

#[cfg(target_arch = "wasm32")]
const API_REQUEST_TIMEOUT_MS: u32 = 25_000;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    type JsAbortController;
    #[wasm_bindgen(constructor, js_class = "AbortController")]
    fn new() -> JsAbortController;
    #[wasm_bindgen(method, getter, js_class = "AbortController")]
    fn signal(this: &JsAbortController) -> web_sys::AbortSignal;
    #[wasm_bindgen(method, js_class = "AbortController")]
    fn abort(this: &JsAbortController);
}

#[derive(Deserialize)]
struct ApiErrorBodyDto {
    error: String,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn format_http_error_body(
    status: u16,
    raw_body: &str,
    retry_after: Option<&str>,
) -> String {
    let trimmed = raw_body.trim();
    let mut msg = if let Ok(parsed) = serde_json::from_str::<ApiErrorBodyDto>(trimmed) {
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

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl ApiClient {
    pub async fn analyze_midi(
        &self,
        req: &AnalyzeMidiRequest,
    ) -> Result<AnalyzeTracksResponse, ApiError> {
        self.post_json("/import/analyze", req).await
    }

    pub async fn stage_midi(
        &self,
        req: &ImportStageRequest,
    ) -> Result<ImportStageResponse, ApiError> {
        self.post_json("/import/stage", req).await
    }

    pub async fn bundle(&self, req: &BundleRequest) -> Result<BundleResponse, ApiError> {
        self.post_json("/bundle", req).await
    }

    pub async fn groove(&self, req: &GrooveRequest) -> Result<GrooveResponse, ApiError> {
        self.post_json("/groove", req).await
    }

    pub async fn compact(&self, req: &CompactRequest) -> Result<CompactTrackResultDto, ApiError> {
        self.post_json("/compact", req).await
    }

    pub async fn compact_auto_sweep(
        &self,
        req: &AutoSweepRequest,
    ) -> Result<AutoSweepResponse, ApiError> {
        self.post_json("/compact/auto-sweep", req).await
    }

    #[cfg(target_arch = "wasm32")]
    async fn post_json<Req, Resp>(&self, path: &str, body: &Req) -> Result<Resp, ApiError>
    where
        Req: Serialize,
        Resp: for<'de> Deserialize<'de>,
    {
        use gloo_net::http::Request;
        use std::cell::Cell;
        use std::rc::Rc;

        struct DoneGuard(Rc<Cell<bool>>);
        impl Drop for DoneGuard {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }

        let url = self.endpoint(path);
        let controller = JsAbortController::new();
        let signal = controller.signal();
        let req = Request::post(&url)
            .abort_signal(Some(&signal))
            .json(body)
            .map_err(|e| ApiError::Decode(format!("Request JSON serialize failed: {e}")))?;

        let done = Rc::new(Cell::new(false));
        let timed_out = Rc::new(Cell::new(false));
        let _guard = DoneGuard(done.clone());

        let done_c = done.clone();
        let timed_out_c = timed_out.clone();
        wasm_bindgen_futures::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(API_REQUEST_TIMEOUT_MS).await;
            if !done_c.get() {
                timed_out_c.set(true);
                controller.abort();
            }
        });

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                if timed_out.get() {
                    return Err(ApiError::Network(
                        "Request timed out after 25s. Server may be busy.".to_string(),
                    ));
                }
                return Err(ApiError::Network(format!("Unable to reach server: {e}")));
            }
        };
        let status = resp.status();
        if !(200..300).contains(&status) {
            let retry_after = resp.headers().get("Retry-After");
            let raw_text = match resp.text().await {
                Ok(t) => t,
                Err(_) if timed_out.get() => {
                    return Err(ApiError::Network(
                        "Request timed out after 25s while reading error response.".to_string(),
                    ));
                }
                Err(_) => String::new(),
            };
            let formatted = format_http_error_body(status, &raw_text, retry_after.as_deref());
            return Err(ApiError::HttpStatus {
                status,
                body: formatted,
            });
        }
        match resp.json::<Resp>().await {
            Ok(v) => Ok(v),
            Err(e) => {
                if timed_out.get() {
                    Err(ApiError::Network(
                        "Request timed out after 25s while reading server response.".to_string(),
                    ))
                } else {
                    Err(ApiError::Decode(format!("Invalid server response: {e}")))
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn post_json<Req, Resp>(&self, _path: &str, _body: &Req) -> Result<Resp, ApiError>
    where
        Req: Serialize,
        Resp: for<'de> Deserialize<'de>,
    {
        Err(ApiError::NativeStub(
            "Server requests are only available in the web browser build".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            format_http_error_body(502, "<!DOCTYPE html><html><body>502 Bad Gateway</body></html>", None),
            "Server temporarily unavailable (HTTP 502)."
        );
        assert_eq!(
            format_http_error_body(504, "<html><head><title>504 Gateway Time-out</title></head></html>", None),
            "Server temporarily unavailable (HTTP 504)."
        );
    }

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
