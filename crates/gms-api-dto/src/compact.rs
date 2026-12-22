//! Compact 5.1 and 6-combo auto-sweep DTOs (`/api/compact`, `/api/compact/auto-sweep`).

use serde::{Deserialize, Serialize};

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
