//! Persistent Settings & Configuration Schema for GMSU & GMSF Unified Studio.
//! Exact port of `gms_studio/common/settings.py` v1 schema.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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
    pub fn sanitize_preferred_gpu(value: &str) -> String {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            "auto".to_string()
        } else {
            cleaned.to_string()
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

pub const SCHEMA_INT_BOUNDS: [(&str, i64, i64); 19] = [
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
    ("compact5.gap_mode", &["rhythm_safe", "sliding", "horizontal"]),
    ("compact5.balance_mode", &["dynamic", "manual", "loops", "hcomp", "custom"]),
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

/// Validates a JSON candidate value against the schema type, enum, and numeric bounds of `default_val`.
pub fn validate_value_for_key(full_key: &str, default_val: &Value, candidate: &Value) -> Value {
    match default_val {
        Value::Bool(_) => {
            if candidate.is_boolean() {
                candidate.clone()
            } else {
                default_val.clone()
            }
        }
        Value::Number(def_num) => {
            if def_num.is_i64() || def_num.is_u64() {
                let Some(mut val) = candidate.as_i64() else {
                    return default_val.clone();
                };
                if let Some((lo, hi)) = schema_int_bounds(full_key) {
                    val = val.clamp(lo, hi);
                }
                Value::from(val)
            } else {
                let Some(mut fval) = candidate.as_f64() else {
                    return default_val.clone();
                };
                if !fval.is_finite() {
                    return default_val.clone();
                }
                if let Some((lo, hi)) = schema_float_bounds(full_key) {
                    fval = fval.clamp(lo, hi);
                }
                serde_json::Number::from_f64(fval)
                    .map(Value::Number)
                    .unwrap_or_else(|| default_val.clone())
            }
        }
        Value::String(_) => {
            if full_key == "project_defaults.base_midi" {
                if let Some(iv) = candidate.as_i64() {
                    return Value::from(iv.clamp(0, 127));
                }
                if let Some(s) = candidate.as_str() {
                    if matches!(s, "auto" | "default" | "keep") {
                        return Value::String(s.to_string());
                    }
                }
                return default_val.clone();
            }
            let Some(s) = candidate.as_str() else {
                return default_val.clone();
            };
            if full_key == "gpu.preferred_gpu" {
                let cleaned = s.trim();
                return if cleaned.is_empty() {
                    default_val.clone()
                } else {
                    Value::String(cleaned.to_string())
                };
            }
            if let Some(allowed) = schema_enum_values(full_key) {
                if !allowed.contains(&s) {
                    return default_val.clone();
                }
            }
            Value::String(s.to_string())
        }
        Value::Array(_) => {
            let Some(arr) = candidate.as_array() else {
                return default_val.clone();
            };
            if arr.is_empty() {
                return default_val.clone();
            }
            let all_pos_ints = arr
                .iter()
                .all(|x| matches!(x.as_i64(), Some(v) if v > 0 && v <= u32::MAX as i64));
            if !all_pos_ints {
                return default_val.clone();
            }
            Value::Array(arr.clone())
        }
        _ => candidate.clone(),
    }
}

fn deep_merge_inner(defaults: &Value, user_data: &Value, prefix: &str) -> Value {
    let Some(def_obj) = defaults.as_object() else {
        return defaults.clone();
    };
    let mut merged = def_obj.clone();
    let Some(user_obj) = user_data.as_object() else {
        return Value::Object(merged);
    };

    for (k, v) in user_obj {
        let full_key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Some(def_v) = merged.get(k).cloned() {
            if def_v.is_object() {
                if v.is_object() {
                    merged.insert(k.clone(), deep_merge_inner(&def_v, v, &full_key));
                }
            } else {
                merged.insert(k.clone(), validate_value_for_key(&full_key, &def_v, v));
            }
        } else {
            merged.insert(k.clone(), v.clone());
        }
    }

    Value::Object(merged)
}

/// Recursively merges `user_data` over factory defaults with type, enum, and range validation.
pub fn deep_merge_defaults(user_data: &Value) -> Value {
    let defaults = serde_json::to_value(AppSettings::default()).expect("default AppSettings serializes");
    deep_merge_inner(&defaults, user_data, "")
}

impl AppSettings {
    /// Returns the canonical factory defaults as a `serde_json::Value`.
    pub fn default_json_value() -> Value {
        serde_json::to_value(Self::default()).expect("default AppSettings serializes")
    }

    /// Deep-merges an arbitrary JSON `Value` over factory defaults, validating every schema field,
    /// and returns a typed `AppSettings`.
    pub fn from_json_value_merged(user_data: &Value) -> Self {
        let merged = deep_merge_defaults(user_data);
        let mut settings: AppSettings =
            serde_json::from_value(merged).unwrap_or_else(|_| AppSettings::default());
        settings.validate();
        settings
    }

    /// Parses a JSON string, deep-merges over factory defaults, and validates all fields.
    /// Returns factory defaults if the JSON is malformed.
    pub fn from_json_str_lenient(json_str: &str) -> Self {
        match serde_json::from_str::<Value>(json_str) {
            Ok(val) => Self::from_json_value_merged(&val),
            Err(_) => Self::default(),
        }
    }

    /// Parses a JSON string strictly as JSON syntax, then merges over defaults & validates.
    pub fn from_json_str(json_str: &str) -> Result<Self, serde_json::Error> {
        let val: Value = serde_json::from_str(json_str)?;
        Ok(Self::from_json_value_merged(&val))
    }

    /// Serializes settings to pretty-formatted JSON with a trailing newline, matching `settings.py`.
    pub fn to_json_string_pretty(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string_pretty(self)?;
        s.push('\n');
        Ok(s)
    }

    /// Validates and clamps all fields in-place against schema bounds and enums.
    pub fn validate(&mut self) {
        let def = Self::default();

        // UI
        if !schema_enum_values("ui.theme").unwrap().contains(&self.ui.theme.as_str()) {
            self.ui.theme = def.ui.theme;
        }
        self.ui.row_height = self.ui.row_height.clamp(8, 128);
        if !self.ui.pixels_per_col.is_finite() {
            self.ui.pixels_per_col = def.ui.pixels_per_col;
        } else {
            self.ui.pixels_per_col = self.ui.pixels_per_col.clamp(4.0, 256.0);
        }
        if !schema_enum_values("ui.default_view_mode")
            .unwrap()
            .contains(&self.ui.default_view_mode.as_str())
        {
            self.ui.default_view_mode = def.ui.default_view_mode;
        }
        if !schema_enum_values("ui.default_tool_mode")
            .unwrap()
            .contains(&self.ui.default_tool_mode.as_str())
        {
            self.ui.default_tool_mode = def.ui.default_tool_mode;
        }
        self.ui.default_active_note_id = self.ui.default_active_note_id.clamp(1, 34);
        self.ui.default_draw_vol_pct = self.ui.default_draw_vol_pct.clamp(1, 100);
        self.ui.window_width = self.ui.window_width.clamp(320, 8192);
        self.ui.window_height = self.ui.window_height.clamp(240, 8192);

        // GPU
        self.gpu.target_fps = self.gpu.target_fps.clamp(15, 1000);
        self.gpu.preferred_gpu = GpuSettings::sanitize_preferred_gpu(&self.gpu.preferred_gpu);

        // Audio
        self.audio.sample_rate = self.audio.sample_rate.clamp(8000, 192000);

        // Project defaults
        self.project_defaults.bpm = self.project_defaults.bpm.clamp(1, 1000);
        self.project_defaults.ppqn = self.project_defaults.ppqn.clamp(24, 1920);
        self.project_defaults.new_cols = self.project_defaults.new_cols.clamp(1, 100000);
        self.project_defaults.vel_tolerance = self.project_defaults.vel_tolerance.clamp(0, 50);
        self.project_defaults.world_limit = self.project_defaults.world_limit.clamp(1, 100000);
        match self.project_defaults.base_midi {
            BaseMidiSetting::Fixed(ref mut v) => {
                *v = (*v).clamp(0, 127);
            }
            BaseMidiSetting::Mode(ref s) => {
                if !matches!(s.as_str(), "auto" | "default" | "keep") {
                    self.project_defaults.base_midi = def.project_defaults.base_midi;
                }
            }
        }

        // Quantizer
        self.quantizer.step_ticks = self.quantizer.step_ticks.clamp(0, 19200);
        if !self.quantizer.groove_q.is_finite() {
            self.quantizer.groove_q = def.quantizer.groove_q;
        } else {
            self.quantizer.groove_q = self.quantizer.groove_q.clamp(0.0, 1.0);
        }
        if !self.quantizer.swing.is_finite() {
            self.quantizer.swing = def.quantizer.swing;
        } else {
            self.quantizer.swing = self.quantizer.swing.clamp(0.25, 0.75);
        }
        self.quantizer.humanize_ticks = self.quantizer.humanize_ticks.clamp(0, 1920);
        if !schema_enum_values("quantizer.quant_mode")
            .unwrap()
            .contains(&self.quantizer.quant_mode.as_str())
        {
            self.quantizer.quant_mode = def.quantizer.quant_mode;
        }

        // Compact5
        self.compact5.target_cols = self.compact5.target_cols.clamp(1, 100000);
        self.compact5.max_passes = self.compact5.max_passes.clamp(1, 50);
        self.compact5.max_loops = self.compact5.max_loops.clamp(0, 64);
        self.compact5.max_subpasses = self.compact5.max_subpasses.clamp(1, 16);
        if !schema_enum_values("compact5.tempo_mode")
            .unwrap()
            .contains(&self.compact5.tempo_mode.as_str())
        {
            self.compact5.tempo_mode = def.compact5.tempo_mode;
        }
        if !schema_enum_values("compact5.gap_mode")
            .unwrap()
            .contains(&self.compact5.gap_mode.as_str())
        {
            self.compact5.gap_mode = def.compact5.gap_mode;
        }
        if !schema_enum_values("compact5.balance_mode")
            .unwrap()
            .contains(&self.compact5.balance_mode.as_str())
        {
            self.compact5.balance_mode = def.compact5.balance_mode;
        }
        if !self.compact5.balance_bias.is_finite() {
            self.compact5.balance_bias = def.compact5.balance_bias;
        } else {
            self.compact5.balance_bias = self.compact5.balance_bias.clamp(0.0, 1.0);
        }
        if self.compact5.h_spans.is_empty() || self.compact5.h_spans.contains(&0) {
            self.compact5.h_spans = def.compact5.h_spans;
        }
        if self.compact5.micro_chunk_sizes.is_empty()
            || self.compact5.micro_chunk_sizes.contains(&0)
        {
            self.compact5.micro_chunk_sizes = def.compact5.micro_chunk_sizes;
        }
    }

    /// Retrieves a setting using dot notation (e.g. `"ui.theme"` or `"compact5.target_cols"`).
    pub fn get(&self, key_path: &str) -> Option<Value> {
        if key_path.is_empty() {
            return None;
        }
        let root = serde_json::to_value(self).ok()?;
        let mut curr = &root;
        for part in key_path.split('.') {
            curr = curr.as_object()?.get(part)?;
        }
        Some(curr.clone())
    }

    /// Updates a setting using dot notation, validating against schema defaults.
    pub fn set(&mut self, key_path: &str, value: Value) -> Result<(), String> {
        if key_path.is_empty() {
            return Err("Settings key_path must be a non-empty dot-separated string.".to_string());
        }
        let defaults = Self::default_json_value();
        let mut root = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        let parts: Vec<&str> = key_path.split('.').collect();

        let mut curr = root
            .as_object_mut()
            .ok_or_else(|| "Root settings must be a JSON object".to_string())?;
        let mut def_curr: Option<&Map<String, Value>> = defaults.as_object();

        for &part in &parts[..parts.len() - 1] {
            def_curr = def_curr.and_then(|m| m.get(part)).and_then(|v| v.as_object());
            if !curr.get(part).is_some_and(|v| v.is_object()) {
                curr.insert(part.to_string(), Value::Object(Map::new()));
            }
            curr = curr
                .get_mut(part)
                .and_then(|v| v.as_object_mut())
                .ok_or_else(|| "Failed to traverse settings section".to_string())?;
        }

        let leaf = parts[parts.len() - 1];
        if let Some(def_val) = def_curr.and_then(|m| m.get(leaf)).filter(|v| !v.is_object()) {
            curr.insert(leaf.to_string(), validate_value_for_key(key_path, def_val, &value));
        } else {
            curr.insert(leaf.to_string(), value);
        }

        *self = Self::from_json_value_merged(&root);
        Ok(())
    }
}
