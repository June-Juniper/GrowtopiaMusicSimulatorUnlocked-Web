//! Photoshop-style Interactive MIDI Import Studio modal (`MidiImportDialog`),
//! porting `gms_studio/ui/midi_import_dialog.py`.
//!
//! Features:
//! - 5 built-in presets (`MIDI_IMPORT_PRESETS`) + user-defined custom presets (`localStorage` & JSON import/export)
//! - Per-track enable/mute/solo/instrument/octave/semitone/volume/force_gear/base_midi controls
//! - 350ms debounced `POST /api/import/stage` (via `gloo-timers` on WASM)
//! - 3 `gms_renderer::import_canvases` diagnostic strips (`mini`, `pitch`, `heatmap`) + 14-row sheet preview
//! - 4-bar slice auditioning (`gms_audio::render::render_gmsu_slice_pcm`)

mod audition;
mod presets;
mod staging;
#[cfg(test)]
mod tests;
mod ui_inspector;
mod ui_modal;
mod ui_preview;

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::models::gmsu::GMSUProject;
use gms_renderer::import_canvases::MiniRollNote;

use crate::api::{
    encode_bytes_b64, AnalyzeTracksResponse, ApiClient, CancelToken, GridQuantizeConfigDto,
    ImportStageResponse, PreImportDiagnosticDto, TrackAnalysisDto, TrackImportConfigDto,
};
use crate::import_presets::{
    CustomImportPresetStore, DEFAULT_IMPORT_PRESET_NAME, MIDI_IMPORT_PRESETS,
};
use crate::storage::load_custom_import_presets;

pub use ui_modal::show_midi_import_dialog;

/// Maximum raw `.mid` file size accepted by client pre-validation so base64 stays under the 2 MiB server limit.
pub const MAX_CLIENT_MIDI_BYTES: usize = 1_450_000;

/// Validates a raw `.mid` file before opening MIDI Import Studio or uploading to `/api/import/*`.
pub fn validate_midi_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("MIDI file is empty.".to_string());
    }
    if bytes.len() > MAX_CLIENT_MIDI_BYTES {
        return Err(format!(
            "MIDI file is too large ({:.2} MiB > {:.2} MiB limit).",
            bytes.len() as f64 / (1024.0 * 1024.0),
            MAX_CLIENT_MIDI_BYTES as f64 / (1024.0 * 1024.0)
        ));
    }
    if !bytes.starts_with(b"MThd") {
        return Err("Invalid MIDI file (missing 'MThd' header).".to_string());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportPreviewTab {
    SheetMatrix,
    PitchMatrix,
    Hotspots,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportInspectorTab {
    Tracks,
    GridAndSustain,
}

#[derive(Clone, Debug)]
pub struct TrackImportRow {
    pub analysis: TrackAnalysisDto,
    pub config: TrackImportConfigDto,
    pub solo: bool,
    pub muted: bool,
    pub use_auto_base_midi: bool,
    pub fixed_base_midi: i32,
}

impl TrackImportRow {
    pub(super) fn is_effectively_enabled(&self, any_solo: bool) -> bool {
        if any_solo {
            self.solo && !self.muted && self.config.enabled
        } else {
            !self.muted && self.config.enabled
        }
    }
}

/// Async result messages delivered into the modal state.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub enum MidiImportAsyncMsg {
    AnalyzeOk {
        gen: u64,
        resp: AnalyzeTracksResponse,
    },
    AnalyzeErr {
        gen: u64,
        err: String,
    },
    StageOk {
        gen: u64,
        resp: ImportStageResponse,
    },
    StageErr {
        gen: u64,
        err: String,
    },
    PresetsJsonLoaded {
        filename: String,
        bytes: Result<Vec<u8>, String>,
    },
}

/// Preset selection, custom preset storage, and save/feedback UI state.
pub struct PresetUiState {
    pub preset_name: String,
    pub custom_presets: CustomImportPresetStore,
    pub save_preset_open: bool,
    pub save_preset_name: String,
    pub preset_feedback: Option<(bool, String)>,
}

/// Global MIDI routing & grid quantization parameters sent to `/api/import/stage`.
pub struct RoutingOptionsState {
    pub prefer_sideband: bool,
    pub fold_octave: bool,
    pub legacy_drums: bool,
    pub vel_tolerance: u8,
    pub smart_synths: bool,
    pub smart_drums: bool,
    pub global_base_midi_auto: bool,
    pub global_base_midi_val: i32,
    pub quantize: GridQuantizeConfigDto,
}

/// Active modal UI tabs, async task generations, inbox, and audition playback flags.
pub struct StagingRuntimeState {
    pub preview_tab: ImportPreviewTab,
    pub inspector_tab: ImportInspectorTab,
    pub viewport_col_start: u32,
    pub is_analyzing: bool,
    pub analyze_succeeded: bool,
    pub analyze_generation: u64,
    pub is_staging: bool,
    pub status_text: String,
    pub error_text: Option<String>,
    pub stage_generation: Rc<StdCell<u64>>,
    pub active_stage_cancel: Rc<RefCell<Option<CancelToken>>>,
    pub inbox: Rc<RefCell<Vec<MidiImportAsyncMsg>>>,
    pub auditioning_slice: bool,
}

/// Staged preview artifacts decoded from `/api/import/stage` and `/api/import/analyze`.
pub struct StagedPreviewData {
    #[allow(dead_code)]
    pub ppqn: u16,
    #[allow(dead_code)]
    pub bpm: u16,
    pub duration_ticks: u32,
    #[allow(dead_code)]
    pub has_sideband: bool,
    pub staged_project: Option<GMSUProject>,
    pub staged_gmsf: Option<GMSFProject>,
    pub diagnostic: Option<PreImportDiagnosticDto>,
    pub mini_notes: Vec<MiniRollNote>,
    pub pitch_counts: HashMap<(u8, String), u32>,
    pub active_instruments: Vec<String>,
}

pub struct MidiImportState {
    pub open: bool,
    pub filename: String,
    pub midi_b64: Rc<str>,
    pub presets: PresetUiState,
    pub routing: RoutingOptionsState,
    pub tracks: Vec<TrackImportRow>,
    pub selected_track_row: Option<usize>,
    pub runtime: StagingRuntimeState,
    pub preview: StagedPreviewData,
}

impl MidiImportState {
    pub fn open_for_file(
        filename: String,
        midi_bytes: Vec<u8>,
        api: &ApiClient,
        ctx: &egui::Context,
    ) -> Self {
        let validation_err = validate_midi_bytes(&midi_bytes).err();
        let midi_b64: Rc<str> = if validation_err.is_none() {
            Rc::from(encode_bytes_b64(&midi_bytes))
        } else {
            Rc::from("")
        };
        let inbox = Rc::new(RefCell::new(Vec::new()));
        let custom_presets = load_custom_import_presets();
        let initial_preset_name = custom_presets.effective_default_name().to_string();
        let analyze_gen = 1u64;
        let is_valid = validation_err.is_none();
        let status_text = if let Some(ref e) = validation_err {
            format!("MIDI validation failed: {e}")
        } else {
            format!("Analyzing {filename}...")
        };

        let mut st = Self {
            open: true,
            filename: filename.clone(),
            midi_b64: midi_b64.clone(),
            presets: PresetUiState {
                preset_name: DEFAULT_IMPORT_PRESET_NAME.to_string(),
                custom_presets,
                save_preset_open: false,
                save_preset_name: String::new(),
                preset_feedback: None,
            },
            routing: RoutingOptionsState {
                prefer_sideband: true,
                fold_octave: false,
                legacy_drums: false,
                vel_tolerance: 5,
                smart_synths: true,
                smart_drums: true,
                global_base_midi_auto: true,
                global_base_midi_val: 50,
                quantize: GridQuantizeConfigDto::default(),
            },
            tracks: Vec::new(),
            selected_track_row: None,
            runtime: StagingRuntimeState {
                preview_tab: ImportPreviewTab::SheetMatrix,
                inspector_tab: ImportInspectorTab::Tracks,
                viewport_col_start: 0,
                is_analyzing: is_valid,
                analyze_succeeded: false,
                analyze_generation: analyze_gen,
                is_staging: false,
                status_text,
                error_text: validation_err,
                stage_generation: Rc::new(StdCell::new(0)),
                active_stage_cancel: Rc::new(RefCell::new(None)),
                inbox: inbox.clone(),
                auditioning_slice: false,
            },
            preview: StagedPreviewData {
                ppqn: 480,
                bpm: 120,
                duration_ticks: 0,
                has_sideband: false,
                staged_project: None,
                staged_gmsf: None,
                diagnostic: None,
                mini_notes: Vec::new(),
                pitch_counts: HashMap::new(),
                active_instruments: Vec::new(),
            },
        };
        if !st.apply_preset_by_name(&initial_preset_name, false) {
            st.apply_preset(&MIDI_IMPORT_PRESETS[0], false);
        }
        if is_valid {
            staging::spawn_analyze(
                api.clone(),
                analyze_gen,
                filename,
                midi_b64.to_string(),
                inbox,
                ctx.clone(),
            );
        }
        st
    }

    /// Aborts any currently in-flight `/api/import/stage` HTTP request.
    pub(super) fn cancel_active_stage(&self) {
        if let Some(tok) = self.runtime.active_stage_cancel.borrow_mut().take() {
            tok.abort();
        }
    }

    pub(super) fn bump_stage_generation(&self) -> u64 {
        self.cancel_active_stage();
        let next = self.runtime.stage_generation.get().wrapping_add(1);
        self.runtime.stage_generation.set(next);
        next
    }

    pub(super) fn can_import_into_studio(&self) -> bool {
        self.preview.staged_project.is_some()
            && !self.runtime.is_analyzing
            && !self.runtime.is_staging
            && self.runtime.error_text.is_none()
    }
}
