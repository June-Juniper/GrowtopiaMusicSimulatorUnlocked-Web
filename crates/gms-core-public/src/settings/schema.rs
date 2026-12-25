//! Settings data structures, defaults, and schema bounds/enum tables.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum BaseMidiSetting {
    Fixed(i32),
    Mode(String),
}

impl Default for BaseMidiSetting {
    fn default() -> Self {
        Self::Mode("auto".to_string())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct UiSettings {
    pub theme: String,
    pub square_grid: bool,
    pub row_height: u32,
    pub pixels_per_col: f64,
    pub default_view_mode: String,
    pub default_tool_mode: String,
    pub default_active_note_id: u8,
    pub default_draw_vol_pct: u8,
    pub snap_to_grid: bool,
    pub snap_division: String,
    pub draw_dur_preset: String,
    pub page_mode_100: bool,
    pub audition_on_click: bool,
    pub loop_playback: bool,
    pub window_width: u32,
    pub window_height: u32,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            square_grid: true,
            row_height: 28,
            pixels_per_col: 28.0,
            default_view_mode: "gmsu".to_string(),
            default_tool_mode: "select".to_string(),
            default_active_note_id: 1,
            default_draw_vol_pct: 100,
            snap_to_grid: true,
            snap_division: "1/16 (1 Col)".to_string(),
            draw_dur_preset: "1/16 (1 Col)".to_string(),
            page_mode_100: false,
            audition_on_click: true,
            loop_playback: false,
            window_width: 1480,
            window_height: 920,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GpuSettings {
    pub enabled: bool,
    pub overlay: bool,
    pub target_fps: u32,
    pub vsync: bool,
    pub preferred_gpu: String,
}

impl Default for GpuSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            overlay: false,
            target_fps: 120,
            vsync: true,
            preferred_gpu: "auto".to_string(),
        }
    }
}

impl GpuSettings {
    /// Maximum number of characters allowed in `gpu.preferred_gpu`.
    pub const MAX_PREFERRED_GPU_CHARS: usize = 128;

    pub fn sanitize_preferred_gpu(value: &str) -> String {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            "auto".to_string()
        } else {
            cleaned
                .chars()
                .take(Self::MAX_PREFERRED_GPU_CHARS)
                .collect()
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AudioSettings {
    pub samples_path: String,
    pub sample_rate: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            samples_path: String::new(),
            sample_rate: 44100,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProjectDefaultsSettings {
    pub bpm: u32,
    pub ppqn: u32,
    pub new_cols: u32,
    pub vel_tolerance: u32,
    pub fold_octave: bool,
    pub legacy_drums: bool,
    pub base_midi: BaseMidiSetting,
    pub world_limit: u32,
    pub sustain_roll: String,
}

impl Default for ProjectDefaultsSettings {
    fn default() -> Self {
        Self {
            bpm: 120,
            ppqn: 480,
            new_cols: 100,
            vel_tolerance: 5,
            fold_octave: false,
            legacy_drums: false,
            base_midi: BaseMidiSetting::default(),
            world_limit: 300,
            sustain_roll: "Off (Onset Only)".to_string(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct QuantizerSettings {
    pub step_ticks: u32,
    pub groove_q: f64,
    pub swing: f64,
    pub humanize_ticks: u32,
    pub seed: i64,
    pub quant_mode: String,
    pub compress_empty_repeats: bool,
    pub unbundle_lock_instrument: bool,
}

impl Default for QuantizerSettings {
    fn default() -> Self {
        Self {
            step_ticks: 0,
            groove_q: 0.75,
            swing: 0.50,
            humanize_ticks: 0,
            seed: 42,
            quant_mode: "round".to_string(),
            compress_empty_repeats: false,
            unbundle_lock_instrument: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Compact5Settings {
    pub target_cols: u32,
    pub max_passes: u32,
    pub max_loops: u32,
    pub max_subpasses: u32,
    pub tempo_mode: String,
    pub gap_mode: String,
    pub balance_mode: String,
    pub balance_bias: f64,
    pub recalibrate_bpm: bool,
    pub fallback_compaction: bool,
    pub strict_payoff: bool,
    pub h_spans: Vec<u32>,
    pub micro_chunk_sizes: Vec<u32>,
}

impl Default for Compact5Settings {
    fn default() -> Self {
        Self {
            target_cols: 295,
            max_passes: 6,
            max_loops: 14,
            max_subpasses: 1,
            tempo_mode: "uniform".to_string(),
            gap_mode: "rhythm_safe".to_string(),
            balance_mode: "dynamic".to_string(),
            balance_bias: 0.50,
            recalibrate_bpm: false,
            fallback_compaction: false,
            strict_payoff: false,
            h_spans: vec![4, 3, 2],
            micro_chunk_sizes: vec![24, 16, 12, 8, 4],
        }
    }
}

/// Canonical v1 Settings container across all subsystems.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub version: u32,
    pub ui: UiSettings,
    pub gpu: GpuSettings,
    pub audio: AudioSettings,
    pub project_defaults: ProjectDefaultsSettings,
    pub quantizer: QuantizerSettings,
    pub compact5: Compact5Settings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            ui: UiSettings::default(),
            gpu: GpuSettings::default(),
            audio: AudioSettings::default(),
            project_defaults: ProjectDefaultsSettings::default(),
            quantizer: QuantizerSettings::default(),
            compact5: Compact5Settings::default(),
        }
    }
}

pub const SCHEMA_INT_BOUNDS: [(&str, i64, i64); 20] = [
    ("version", 1, 1),
    ("ui.row_height", 8, 128),
    ("ui.default_active_note_id", 1, 34),
    ("ui.default_draw_vol_pct", 1, 100),
    ("ui.window_width", 320, 8192),
    ("ui.window_height", 240, 8192),
    ("gpu.target_fps", 15, 1000),
    ("audio.sample_rate", 8000, 192000),
    ("project_defaults.bpm", 1, 1000),
    ("project_defaults.ppqn", 24, 1920),
    ("project_defaults.new_cols", 1, 100000),
    ("project_defaults.vel_tolerance", 0, 50),
    ("project_defaults.world_limit", 1, 100000),
    ("quantizer.step_ticks", 0, 19200),
    ("quantizer.humanize_ticks", 0, 1920),
    ("compact5.target_cols", 1, 100000),
    ("compact5.max_passes", 1, 50),
    ("compact5.max_loops", 0, 64),
    ("compact5.max_subpasses", 1, 16),
    ("project_defaults.base_midi", 0, 127),
];

pub const SCHEMA_FLOAT_BOUNDS: [(&str, f64, f64); 4] = [
    ("ui.pixels_per_col", 4.0, 256.0),
    ("quantizer.groove_q", 0.0, 1.0),
    ("quantizer.swing", 0.25, 0.75),
    ("compact5.balance_bias", 0.0, 1.0),
];

pub const SCHEMA_ENUMS: [(&str, &[&str]); 7] = [
    ("ui.theme", &["dark", "light"]),
    ("ui.default_view_mode", &["gmsu", "gmsf"]),
    ("ui.default_tool_mode", &["select", "draw", "range"]),
    ("quantizer.quant_mode", &["round", "floor"]),
    ("compact5.tempo_mode", &["uniform", "segmented", "elastic"]),
    (
        "compact5.gap_mode",
        &["rhythm_safe", "sliding", "horizontal"],
    ),
    (
        "compact5.balance_mode",
        &["dynamic", "manual", "loops", "hcomp", "custom"],
    ),
];

pub fn schema_int_bounds(full_key: &str) -> Option<(i64, i64)> {
    for &(k, lo, hi) in &SCHEMA_INT_BOUNDS {
        if k == full_key {
            return Some((lo, hi));
        }
    }
    None
}

pub fn schema_float_bounds(full_key: &str) -> Option<(f64, f64)> {
    for &(k, lo, hi) in &SCHEMA_FLOAT_BOUNDS {
        if k == full_key {
            return Some((lo, hi));
        }
    }
    None
}

pub fn schema_enum_values(full_key: &str) -> Option<&'static [&'static str]> {
    for &(k, vals) in &SCHEMA_ENUMS {
        if k == full_key {
            return Some(vals);
        }
    }
    None
}
