//! Typed HTTP API client for the optional remote backend (`/api/*`) with clean `wasm32` (`gloo-net`)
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

/// Configurable API client pointing at the optional remote backend.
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
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) || trimmed.contains('\\') {
        return Err(ApiError::Decode(
            "Server URL must not contain whitespace, backslashes, or control characters"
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
// JSON Contract DTOs (1:1 with remote backend API)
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
    pub step_ticks: Option<u32>,
    pub output_format: String,
    pub groove_strength: f64,
    pub swing: f64,
    pub humanize_ticks: i32,
    pub strict_payoff_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combo_configs: Option<Vec<ComboConfigDto>>,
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
        time_scale: 2.0,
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

fn default_true() -> bool {
    true
}

fn default_round() -> String {
    "round".to_string()
}

// ============================================================================
// Typed Endpoint Methods (WASM gloo-net + Native Stubs)
// ============================================================================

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
        let url = self.endpoint(path);
        let req = Request::post(&url)
            .json(body)
            .map_err(|e| ApiError::Decode(format!("Request JSON serialize failed: {e}")))?;
        let resp = req
            .send()
            .await
            .map_err(|e| ApiError::Network(format!("Unable to reach server: {e}")))?;
        let status = resp.status();
        if !(200..300).contains(&status) {
            let mut text = resp.text().await.unwrap_or_default();
            if status >= 500
                && (text.is_empty()
                    || text.contains("Connection refused")
                    || text.contains("error trying to connect"))
            {
                text = "Server is currently unreachable. Please try again shortly.".to_string();
            }
            return Err(ApiError::HttpStatus { status, body: text });
        }
        resp.json::<Resp>()
            .await
            .map_err(|e| ApiError::Decode(format!("Invalid server response: {e}")))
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
        ] {
            assert!(
                validate_api_base_url(bad).is_err(),
                "expected rejection for {bad:?}"
            );
            assert_eq!(ApiClient::new(bad).base_url, DEFAULT_API_BASE_URL);
        }
    }
}
