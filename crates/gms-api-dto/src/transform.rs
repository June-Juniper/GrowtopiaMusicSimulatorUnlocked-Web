//! AudioGear bundling and groove quantization DTOs (`/api/bundle`, `/api/groove`).

use serde::{Deserialize, Serialize};

use crate::{default_round, default_true};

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
