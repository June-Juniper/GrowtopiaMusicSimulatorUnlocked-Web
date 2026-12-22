#![forbid(unsafe_code)]
//! Shared HTTP JSON wire-contract DTOs between `gms-server` and `gms-web`.
//!
//! Public crate (`GPL-3.0-or-later`, Native + WASM) with no dependency on `gms-private`.

pub mod compact;
pub mod import;
pub mod transform;

pub use compact::*;
pub use import::*;
pub use transform::*;

use serde::{Deserialize, Serialize};

/// `GET /api/health` response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub active_jobs: usize,
    pub queued_jobs: usize,
    pub max_concurrent_jobs: usize,
    pub max_queue_depth: usize,
    pub rayon_threads: usize,
}

/// Uniform JSON error body.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApiErrorBody {
    pub error: String,
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn default_piano() -> String {
    "piano".to_string()
}

pub(crate) fn default_one() -> f64 {
    1.0
}

pub(crate) fn default_round() -> String {
    "round".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_and_error_body_roundtrip() {
        let health = HealthResponse {
            status: "ok".to_string(),
            version: "5.1.0".to_string(),
            active_jobs: 1,
            queued_jobs: 2,
            max_concurrent_jobs: 3,
            max_queue_depth: 24,
            rayon_threads: 3,
        };
        let json = serde_json::to_string(&health).unwrap();
        let back: HealthResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back, health);

        let err = ApiErrorBody {
            error: "Too many events".to_string(),
        };
        let err_json = serde_json::to_string(&err).unwrap();
        let err_back: ApiErrorBody = serde_json::from_str(&err_json).unwrap();
        assert_eq!(err_back, err);
    }

    #[test]
    fn track_import_config_partial_json_matches_default() {
        let parsed: TrackImportConfigDto = serde_json::from_str(r#"{"track_idx":0}"#).unwrap();
        assert_eq!(parsed, TrackImportConfigDto::default());

        let parsed2: TrackImportConfigDto = serde_json::from_str(r#"{"track_idx":3}"#).unwrap();
        assert_eq!(parsed2.track_idx, 3);
        assert!(parsed2.enabled);
        assert_eq!(parsed2.gt_instrument, "piano");
        assert_eq!(parsed2.base_midi, None);
        assert_eq!(parsed2.octave_shift, 0);
        assert_eq!(parsed2.semitone_shift, 0);
        assert!(!parsed2.force_gear);
        assert_eq!(parsed2.volume_scale, 1.0);
        assert!(!parsed2.normalize_velocity);
    }

    #[test]
    fn import_stage_request_partial_json_defaults_and_skip_none() {
        let req = ImportStageRequest {
            midi_base64: "TVRoZA==".to_string(),
            filename: None,
            base_midi: None,
            fold_octave: true,
            legacy_drums: false,
            vel_tolerance: 5,
            prefer_sideband: true,
            smart_synths: true,
            smart_drums: true,
            muted_keys: Vec::new(),
            force_gear_keys: Vec::new(),
            track_configs: Vec::new(),
            quantize: GridQuantizeConfigDto::default(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(!json.contains("\"filename\""));
        let back: ImportStageRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);

        // Partial JSON omitting filename, muted_keys, force_gear_keys, track_configs
        let partial = r#"{
            "midi_base64": "TVRoZA==",
            "base_midi": null,
            "fold_octave": true,
            "legacy_drums": false,
            "vel_tolerance": 5,
            "prefer_sideband": true,
            "smart_synths": true,
            "smart_drums": true,
            "quantize": {
                "subdivision": "1/16",
                "time_scale": 1.0,
                "quantize_mode": "round",
                "velocity_cluster_step": 10,
                "normalize_lead_velocity": false,
                "compress_empty_repeats": false,
                "sustain_roll_mode": "off",
                "max_world_cols": 300
            }
        }"#;
        let parsed: ImportStageRequest = serde_json::from_str(partial).unwrap();
        assert_eq!(parsed, req);
    }

    #[test]
    fn bundle_request_partial_json_defaults_and_action_snake_case() {
        let partial = r#"{"gmsu_base64":"AAAA","action":"compress_empty_repeats"}"#;
        let parsed: BundleRequest = serde_json::from_str(partial).unwrap();
        assert_eq!(parsed.action, BundleAction::CompressEmptyRepeats);
        assert_eq!(parsed.window_ticks, 0);
        assert_eq!(parsed.selected_indices, None);
        assert_eq!(parsed.tick_range, None);
        assert!(parsed.normalize_volume);
        assert!(parsed.dedupe_same_row);
        assert_eq!(parsed.step_ticks, None);
        assert_eq!(parsed.quantize_mode, "round");
        assert_eq!(parsed.collision_mode, None);
        assert!(parsed.allow_instrument_change);

        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(serialized.contains("\"compress_empty_repeats\""));
        let roundtrip: BundleRequest = serde_json::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, parsed);
    }

    #[test]
    fn compact_and_auto_sweep_skip_serializing_none_fields() {
        let compact = CompactRequest {
            gmsu_base64: "AAAA".to_string(),
            target: 295,
            max_passes: 50,
            max_loops: Some(6),
            max_subpasses: 2,
            balance_bias: 0.5,
            balance_mode: "dynamic".to_string(),
            tempo_mode: "uniform".to_string(),
            gap_mode: "rhythm_safe".to_string(),
            recalibrate_bpm: true,
            fallback_compaction: true,
            step_ticks: None,
            output_format: "gmsu".to_string(),
            groove_strength: 0.0,
            swing: 0.0,
            humanize_ticks: 0,
            tick_range: None,
            tick_ranges: None,
        };
        let compact_json = serde_json::to_string(&compact).unwrap();
        assert!(!compact_json.contains("\"tick_range\""));
        assert!(!compact_json.contains("\"tick_ranges\""));
        let compact_back: CompactRequest = serde_json::from_str(&compact_json).unwrap();
        assert_eq!(compact_back, compact);

        let sweep = AutoSweepRequest {
            gmsu_base64: "AAAA".to_string(),
            target: 295,
            max_passes: 50,
            max_loops: 6,
            max_subpasses: 2,
            balance_bias: 0.5,
            balance_mode: None,
            step_ticks: None,
            output_format: "gmsu".to_string(),
            groove_strength: 0.0,
            swing: 0.0,
            humanize_ticks: 0,
            strict_payoff_only: false,
            combo_configs: None,
            tick_range: None,
            tick_ranges: None,
        };
        let sweep_json = serde_json::to_string(&sweep).unwrap();
        assert!(!sweep_json.contains("\"balance_mode\""));
        assert!(!sweep_json.contains("\"combo_configs\""));
        assert!(!sweep_json.contains("\"tick_range\""));
        assert!(!sweep_json.contains("\"tick_ranges\""));
        let sweep_back: AutoSweepRequest = serde_json::from_str(&sweep_json).unwrap();
        assert_eq!(sweep_back, sweep);
    }
}
