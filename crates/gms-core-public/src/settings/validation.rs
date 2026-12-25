//! Settings validation, clamping, deep-merge, and dot-path accessors.

use serde_json::{Map, Value};

use crate::settings::schema::{
    schema_enum_values, schema_float_bounds, schema_int_bounds, AppSettings, BaseMidiSetting,
    GpuSettings,
};

/// Maximum byte length accepted by `AppSettings::from_json_str` / `from_json_str_lenient` (256 KiB).
pub const MAX_SETTINGS_JSON_BYTES: usize = 256 * 1024;
/// Maximum number of entries allowed in `compact5.h_spans` and `compact5.micro_chunk_sizes`.
pub const MAX_COMPACT5_ARRAY_LEN: usize = 32;

#[inline]
fn clamp_u32(val: u32, key: &str) -> u32 {
    let (lo, hi) = schema_int_bounds(key).expect("schema int bounds exist");
    (val as i64).clamp(lo, hi) as u32
}

#[inline]
fn clamp_u8(val: u8, key: &str) -> u8 {
    let (lo, hi) = schema_int_bounds(key).expect("schema int bounds exist");
    (val as i64).clamp(lo, hi) as u8
}

#[inline]
fn clamp_i32(val: i32, key: &str) -> i32 {
    let (lo, hi) = schema_int_bounds(key).expect("schema int bounds exist");
    (val as i64).clamp(lo, hi) as i32
}

#[inline]
fn clamp_f64(val: f64, default: f64, key: &str) -> f64 {
    if !val.is_finite() {
        return default;
    }
    let (lo, hi) = schema_float_bounds(key).expect("schema float bounds exist");
    val.clamp(lo, hi)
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
                    let (lo, hi) =
                        schema_int_bounds("project_defaults.base_midi").unwrap_or((0, 127));
                    return Value::from(iv.clamp(lo, hi));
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
                    Value::String(GpuSettings::sanitize_preferred_gpu(cleaned))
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
            if arr.is_empty() || arr.len() > MAX_COMPACT5_ARRAY_LEN {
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
    let defaults =
        serde_json::to_value(AppSettings::default()).expect("default AppSettings serializes");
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
    /// Returns factory defaults if the JSON is malformed or exceeds `MAX_SETTINGS_JSON_BYTES`.
    pub fn from_json_str_lenient(json_str: &str) -> Self {
        if json_str.len() > MAX_SETTINGS_JSON_BYTES {
            return Self::default();
        }
        match serde_json::from_str::<Value>(json_str) {
            Ok(val) => Self::from_json_value_merged(&val),
            Err(_) => Self::default(),
        }
    }

    /// Parses a JSON string strictly as JSON syntax, then merges over defaults & validates.
    /// Rejects payloads larger than `MAX_SETTINGS_JSON_BYTES`.
    pub fn from_json_str(json_str: &str) -> Result<Self, serde_json::Error> {
        if json_str.len() > MAX_SETTINGS_JSON_BYTES {
            return Err(serde::de::Error::custom(format!(
                "Settings JSON size {} exceeds maximum {MAX_SETTINGS_JSON_BYTES} bytes",
                json_str.len()
            )));
        }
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
        self.version = clamp_u32(self.version, "version");

        // UI
        if !schema_enum_values("ui.theme")
            .unwrap()
            .contains(&self.ui.theme.as_str())
        {
            self.ui.theme = def.ui.theme;
        }
        self.ui.row_height = clamp_u32(self.ui.row_height, "ui.row_height");
        self.ui.pixels_per_col = clamp_f64(
            self.ui.pixels_per_col,
            def.ui.pixels_per_col,
            "ui.pixels_per_col",
        );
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
        self.ui.default_active_note_id =
            clamp_u8(self.ui.default_active_note_id, "ui.default_active_note_id");
        self.ui.default_draw_vol_pct =
            clamp_u8(self.ui.default_draw_vol_pct, "ui.default_draw_vol_pct");
        self.ui.window_width = clamp_u32(self.ui.window_width, "ui.window_width");
        self.ui.window_height = clamp_u32(self.ui.window_height, "ui.window_height");

        // GPU
        self.gpu.target_fps = clamp_u32(self.gpu.target_fps, "gpu.target_fps");
        self.gpu.preferred_gpu = GpuSettings::sanitize_preferred_gpu(&self.gpu.preferred_gpu);

        // Audio
        self.audio.sample_rate = clamp_u32(self.audio.sample_rate, "audio.sample_rate");

        // Project defaults
        self.project_defaults.bpm = clamp_u32(self.project_defaults.bpm, "project_defaults.bpm");
        self.project_defaults.ppqn = clamp_u32(self.project_defaults.ppqn, "project_defaults.ppqn");
        self.project_defaults.new_cols =
            clamp_u32(self.project_defaults.new_cols, "project_defaults.new_cols");
        self.project_defaults.vel_tolerance = clamp_u32(
            self.project_defaults.vel_tolerance,
            "project_defaults.vel_tolerance",
        );
        self.project_defaults.world_limit = clamp_u32(
            self.project_defaults.world_limit,
            "project_defaults.world_limit",
        );
        match self.project_defaults.base_midi {
            BaseMidiSetting::Fixed(ref mut v) => {
                *v = clamp_i32(*v, "project_defaults.base_midi");
            }
            BaseMidiSetting::Mode(ref s) => {
                if !matches!(s.as_str(), "auto" | "default" | "keep") {
                    self.project_defaults.base_midi = def.project_defaults.base_midi;
                }
            }
        }

        // Quantizer
        self.quantizer.step_ticks = clamp_u32(self.quantizer.step_ticks, "quantizer.step_ticks");
        self.quantizer.groove_q = clamp_f64(
            self.quantizer.groove_q,
            def.quantizer.groove_q,
            "quantizer.groove_q",
        );
        self.quantizer.swing =
            clamp_f64(self.quantizer.swing, def.quantizer.swing, "quantizer.swing");
        self.quantizer.humanize_ticks =
            clamp_u32(self.quantizer.humanize_ticks, "quantizer.humanize_ticks");
        if !schema_enum_values("quantizer.quant_mode")
            .unwrap()
            .contains(&self.quantizer.quant_mode.as_str())
        {
            self.quantizer.quant_mode = def.quantizer.quant_mode;
        }

        // Compact5
        self.compact5.target_cols = clamp_u32(self.compact5.target_cols, "compact5.target_cols");
        self.compact5.max_passes = clamp_u32(self.compact5.max_passes, "compact5.max_passes");
        self.compact5.max_loops = clamp_u32(self.compact5.max_loops, "compact5.max_loops");
        self.compact5.max_subpasses =
            clamp_u32(self.compact5.max_subpasses, "compact5.max_subpasses");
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
        self.compact5.balance_bias = clamp_f64(
            self.compact5.balance_bias,
            def.compact5.balance_bias,
            "compact5.balance_bias",
        );
        if self.compact5.h_spans.is_empty()
            || self.compact5.h_spans.len() > MAX_COMPACT5_ARRAY_LEN
            || self.compact5.h_spans.contains(&0)
        {
            self.compact5.h_spans = def.compact5.h_spans;
        }
        if self.compact5.micro_chunk_sizes.is_empty()
            || self.compact5.micro_chunk_sizes.len() > MAX_COMPACT5_ARRAY_LEN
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
            def_curr = def_curr
                .and_then(|m| m.get(part))
                .and_then(|v| v.as_object());
            if !curr.get(part).is_some_and(|v| v.is_object()) {
                curr.insert(part.to_string(), Value::Object(Map::new()));
            }
            curr = curr
                .get_mut(part)
                .and_then(|v| v.as_object_mut())
                .ok_or_else(|| "Failed to traverse settings section".to_string())?;
        }

        let leaf = parts[parts.len() - 1];
        if let Some(def_val) = def_curr
            .and_then(|m| m.get(leaf))
            .filter(|v| !v.is_object())
        {
            curr.insert(
                leaf.to_string(),
                validate_value_for_key(key_path, def_val, &value),
            );
        } else {
            curr.insert(leaf.to_string(), value);
        }

        *self = Self::from_json_value_merged(&root);
        Ok(())
    }
}
