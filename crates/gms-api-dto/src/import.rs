//! MIDI import analysis and staging DTOs (`/api/import/analyze`, `/api/import/stage`).

use serde::{Deserialize, Serialize};

use crate::{default_one, default_piano, default_true};

/// `POST /api/import/analyze` JSON request.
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
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_piano")]
    pub gt_instrument: String,
    #[serde(default)]
    pub base_midi: Option<i32>,
    #[serde(default)]
    pub octave_shift: i32,
    #[serde(default)]
    pub semitone_shift: i32,
    #[serde(default)]
    pub force_gear: bool,
    #[serde(default = "default_one")]
    pub volume_scale: f64,
    #[serde(default)]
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
    #[serde(default)]
    pub muted_keys: Vec<String>,
    #[serde(default)]
    pub force_gear_keys: Vec<String>,
    #[serde(default)]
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
