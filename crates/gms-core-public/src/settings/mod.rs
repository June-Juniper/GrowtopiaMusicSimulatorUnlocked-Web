//! Persistent Settings & Configuration Schema for GMSU & GMSF Unified Studio.
//! Exact port of `gms_studio/common/settings.py` v1 schema.

pub mod presets;
pub mod schema;
pub mod validation;

pub use presets::{BuiltinMidiImportPreset, BUILTIN_MIDI_IMPORT_PRESETS};
pub use schema::{
    schema_enum_values, schema_float_bounds, schema_int_bounds, AppSettings, AudioSettings,
    BaseMidiSetting, Compact5Settings, GpuSettings, ProjectDefaultsSettings, QuantizerSettings,
    UiSettings, SCHEMA_ENUMS, SCHEMA_FLOAT_BOUNDS, SCHEMA_INT_BOUNDS,
};
pub use validation::{
    deep_merge_defaults, validate_value_for_key, MAX_COMPACT5_ARRAY_LEN, MAX_SETTINGS_JSON_BYTES,
};
