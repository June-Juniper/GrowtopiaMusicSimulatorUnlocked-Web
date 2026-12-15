//! Photoshop-style Interactive MIDI Import Studio modal (`MidiImportDialog`),
//! porting `gms_studio/ui/midi_import_dialog.py`.
//!
//! Features:
//! - 5 built-in presets (`MIDI_IMPORT_PRESETS`) + user-defined custom presets (`localStorage` & JSON import/export)
//! - Per-track enable/mute/solo/instrument/octave/semitone/volume/force_gear/base_midi controls
//! - 350ms debounced `POST /api/import/stage` (via `gloo-timers` on WASM)
//! - 3 `gms_renderer::import_canvases` diagnostic strips (`mini`, `pitch`, `heatmap`) + 14-row sheet preview
//! - 4-bar slice auditioning (`gms_audio::render::render_gmsu_slice_pcm`)

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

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

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use gms_audio::render::SliceRenderOptions;
use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::{resolve_project_step_ticks, try_unroll_gmsu_events};
use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    DRUM_MIDI_NOTES, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS, ID_REPEAT_END,
    ID_REPEAT_START, INSTRUMENT_KEYS, STAFF_ROWS,
};
use gms_renderer::import_canvases::{
    show_collision_heatmap, show_mini_roll, show_pitch_matrix, HeatmapData, MiniRollData,
    MiniRollLane, MiniRollNote, PitchMatrixData, IMPORT_COL_WIDTH, IMPORT_HEADER_WIDTH,
};
use gms_renderer::sequencer::{note_instrument_key, note_letter_and_accidental, DRUM_NAMES};
use gms_renderer::theme::{hex, instrument_color, ThemeMode};

#[cfg(target_arch = "wasm32")]
use crate::api::AnalyzeMidiRequest;
use crate::api::{
    decode_gmsf_b64, decode_gmsu_b64, encode_bytes_b64, is_builtin_import_preset_name,
    AnalyzeTracksResponse, ApiClient, CustomImportPreset, CustomImportPresetStore,
    GridQuantizeConfigDto, ImportPresetDef, ImportStageRequest, ImportStageResponse,
    PreImportDiagnosticDto, TrackAnalysisDto, TrackImportConfigDto, DEFAULT_IMPORT_PRESET_NAME,
    MAX_IMPORT_PRESETS_JSON_BYTES, MIDI_IMPORT_PRESETS,
};
use crate::storage::{
    load_custom_import_presets, open_file_picker, save_custom_import_presets, trigger_file_download,
};
use crate::web_audio::WebAudioEngine;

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

/// Async result messages delivered into the modal state.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub enum MidiImportAsyncMsg {
    AnalyzeOk { gen: u64, resp: AnalyzeTracksResponse },
    AnalyzeErr { gen: u64, err: String },
    StageOk { gen: u64, resp: ImportStageResponse },
    StageErr { gen: u64, err: String },
    PresetsJsonLoaded { filename: String, bytes: Vec<u8> },
}

pub struct MidiImportState {
    pub open: bool,
    pub filename: String,
    pub midi_b64: String,

    pub preset_name: String,
    pub custom_presets: CustomImportPresetStore,
    pub save_preset_open: bool,
    pub save_preset_name: String,
    pub preset_feedback: Option<(bool, String)>,
    pub prefer_sideband: bool,
    pub fold_octave: bool,
    pub legacy_drums: bool,
    pub vel_tolerance: u8,
    pub smart_synths: bool,
    pub smart_drums: bool,
    pub global_base_midi_auto: bool,
    pub global_base_midi_val: i32,

    pub quantize: GridQuantizeConfigDto,
    pub tracks: Vec<TrackImportRow>,
    pub selected_track_row: Option<usize>,

    pub preview_tab: ImportPreviewTab,
    pub inspector_tab: ImportInspectorTab,
    pub viewport_col_start: u32,
    pub is_analyzing: bool,
    pub analyze_succeeded: bool,
    pub analyze_generation: u64,
    pub is_staging: bool,
    pub status_text: String,
    pub error_text: Option<String>,

    pub ppqn: u16,
    pub bpm: u16,
    pub duration_ticks: u32,
    pub has_sideband: bool,

    pub staged_project: Option<GMSUProject>,
    pub staged_gmsf: Option<GMSFProject>,
    pub diagnostic: Option<PreImportDiagnosticDto>,
    pub mini_notes: Vec<MiniRollNote>,
    pub pitch_counts: HashMap<(u8, String), u32>,
    pub active_instruments: Vec<String>,

    pub stage_generation: Rc<StdCell<u64>>,
    pub inbox: Rc<RefCell<Vec<MidiImportAsyncMsg>>>,
    pub auditioning_slice: bool,
}

impl MidiImportState {
    pub fn open_for_file(
        filename: String,
        midi_bytes: Vec<u8>,
        api: &ApiClient,
        ctx: &egui::Context,
    ) -> Self {
        let validation_err = validate_midi_bytes(&midi_bytes).err();
        let midi_b64 = if validation_err.is_none() {
            encode_bytes_b64(&midi_bytes)
        } else {
            String::new()
        };
        let inbox = Rc::new(RefCell::new(Vec::new()));
        let custom_presets = load_custom_import_presets();
        let initial_preset_name = custom_presets.effective_default_name().to_string();
        let analyze_gen = 1u64;
        let is_valid = validation_err.is_none();
        let mut st = Self {
            open: true,
            filename: filename.clone(),
            midi_b64: midi_b64.clone(),
            preset_name: DEFAULT_IMPORT_PRESET_NAME.to_string(),
            custom_presets,
            save_preset_open: false,
            save_preset_name: String::new(),
            preset_feedback: None,
            prefer_sideband: true,
            fold_octave: false,
            legacy_drums: false,
            vel_tolerance: 5,
            smart_synths: true,
            smart_drums: true,
            global_base_midi_auto: true,
            global_base_midi_val: 50,
            quantize: GridQuantizeConfigDto::default(),
            tracks: Vec::new(),
            selected_track_row: None,
            preview_tab: ImportPreviewTab::SheetMatrix,
            inspector_tab: ImportInspectorTab::Tracks,
            viewport_col_start: 0,
            is_analyzing: is_valid,
            analyze_succeeded: false,
            analyze_generation: analyze_gen,
            is_staging: false,
            status_text: if let Some(ref e) = validation_err {
                format!("MIDI validation failed: {e}")
            } else {
                format!("Analyzing {filename}...")
            },
            error_text: validation_err,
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
            stage_generation: Rc::new(StdCell::new(0)),
            inbox: inbox.clone(),
            auditioning_slice: false,
        };
        if !st.apply_preset_by_name(&initial_preset_name, false) {
            st.apply_preset(&MIDI_IMPORT_PRESETS[0], false);
        }
        if is_valid {
            spawn_analyze(api.clone(), analyze_gen, filename, midi_b64, inbox, ctx.clone());
        }
        st
    }

    fn bump_stage_generation(&self) -> u64 {
        let next = self.stage_generation.get().wrapping_add(1);
        self.stage_generation.set(next);
        next
    }

    pub fn apply_preset(&mut self, p: &ImportPresetDef, trigger_stage: bool) {
        self.preset_name = p.name.to_string();
        self.quantize.subdivision = p.subdivision.to_string();
        self.quantize.time_scale = p.time_scale;
        self.quantize.quantize_mode = "round".to_string();
        self.quantize.velocity_cluster_step = p.vel_cluster;
        self.quantize.normalize_lead_velocity = p.norm_lead;
        self.quantize.sustain_roll_mode = p.sustain_roll.to_string();
        self.quantize.compress_empty_repeats = p.compress_repeats;
        self.quantize.max_world_cols = 300;
        self.fold_octave = p.fold_octave;
        self.smart_drums = p.smart_drums;
        self.smart_synths = p.smart_synths;
        self.legacy_drums = p.legacy_drums;
        self.prefer_sideband = true;
        self.vel_tolerance = 5;
        self.global_base_midi_auto = true;
        self.global_base_midi_val = 50;
        if trigger_stage {
            let _ = self.bump_stage_generation();
        }
    }

    pub fn apply_custom_preset(&mut self, p: &CustomImportPreset, trigger_stage: bool) {
        self.preset_name = p.name.clone();
        self.quantize.subdivision = p.subdivision.clone();
        self.quantize.time_scale = p.time_scale;
        self.quantize.quantize_mode = p.quantize_mode.clone();
        self.quantize.velocity_cluster_step = p.vel_cluster;
        self.quantize.normalize_lead_velocity = p.norm_lead;
        self.quantize.sustain_roll_mode = p.sustain_roll.clone();
        self.quantize.compress_empty_repeats = p.compress_repeats;
        self.quantize.max_world_cols = p.max_world_cols;
        self.fold_octave = p.fold_octave;
        self.smart_drums = p.smart_drums;
        self.smart_synths = p.smart_synths;
        self.legacy_drums = p.legacy_drums;
        self.prefer_sideband = p.prefer_sideband;
        self.vel_tolerance = p.vel_tolerance;
        match p.base_midi {
            Some(bm) => {
                self.global_base_midi_auto = false;
                self.global_base_midi_val = bm.clamp(0, 127);
            }
            None => {
                self.global_base_midi_auto = true;
            }
        }
        if trigger_stage {
            let _ = self.bump_stage_generation();
        }
    }

    pub fn apply_preset_by_name(&mut self, name: &str, trigger_stage: bool) -> bool {
        if let Some(builtin) = MIDI_IMPORT_PRESETS
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
        {
            self.apply_preset(builtin, trigger_stage);
            return true;
        }
        if let Some(custom) = self.custom_presets.find(name).cloned() {
            self.apply_custom_preset(&custom, trigger_stage);
            return true;
        }
        false
    }

    pub fn snapshot_as_custom_preset(&self, name: String) -> CustomImportPreset {
        CustomImportPreset {
            name,
            subdivision: self.quantize.subdivision.clone(),
            time_scale: self.quantize.time_scale,
            quantize_mode: self.quantize.quantize_mode.clone(),
            vel_cluster: self.quantize.velocity_cluster_step,
            norm_lead: self.quantize.normalize_lead_velocity,
            fold_octave: self.fold_octave,
            smart_drums: self.smart_drums,
            smart_synths: self.smart_synths,
            legacy_drums: self.legacy_drums,
            prefer_sideband: self.prefer_sideband,
            vel_tolerance: self.vel_tolerance,
            base_midi: if self.global_base_midi_auto {
                None
            } else {
                Some(self.global_base_midi_val.clamp(0, 127))
            },
            sustain_roll: self.quantize.sustain_roll_mode.clone(),
            compress_repeats: self.quantize.compress_empty_repeats,
            max_world_cols: self.quantize.max_world_cols,
        }
    }

    pub fn is_preset_modified(&self) -> bool {
        if let Some(builtin) = MIDI_IMPORT_PRESETS
            .iter()
            .find(|p| p.name == self.preset_name)
        {
            return self.quantize.subdivision != builtin.subdivision
                || (self.quantize.time_scale - builtin.time_scale).abs() > 1e-6
                || self.quantize.quantize_mode != "round"
                || self.quantize.velocity_cluster_step != builtin.vel_cluster
                || self.quantize.normalize_lead_velocity != builtin.norm_lead
                || self.quantize.sustain_roll_mode != builtin.sustain_roll
                || self.quantize.compress_empty_repeats != builtin.compress_repeats
                || self.quantize.max_world_cols != 300
                || self.fold_octave != builtin.fold_octave
                || self.smart_drums != builtin.smart_drums
                || self.smart_synths != builtin.smart_synths
                || self.legacy_drums != builtin.legacy_drums
                || !self.prefer_sideband
                || self.vel_tolerance != 5
                || !self.global_base_midi_auto;
        }
        if let Some(custom) = self.custom_presets.find(&self.preset_name) {
            let cur_base = if self.global_base_midi_auto {
                None
            } else {
                Some(self.global_base_midi_val.clamp(0, 127))
            };
            return self.quantize.subdivision != custom.subdivision
                || (self.quantize.time_scale - custom.time_scale).abs() > 1e-6
                || self.quantize.quantize_mode != custom.quantize_mode
                || self.quantize.velocity_cluster_step != custom.vel_cluster
                || self.quantize.normalize_lead_velocity != custom.norm_lead
                || self.quantize.sustain_roll_mode != custom.sustain_roll
                || self.quantize.compress_empty_repeats != custom.compress_repeats
                || self.quantize.max_world_cols != custom.max_world_cols
                || self.fold_octave != custom.fold_octave
                || self.smart_drums != custom.smart_drums
                || self.smart_synths != custom.smart_synths
                || self.legacy_drums != custom.legacy_drums
                || self.prefer_sideband != custom.prefer_sideband
                || self.vel_tolerance != custom.vel_tolerance
                || cur_base != custom.base_midi;
        }
        false
    }

    pub fn save_current_as_custom_preset(&mut self, name: String) -> Result<String, String> {
        let preset = self.snapshot_as_custom_preset(name);
        let saved_name = self.custom_presets.upsert(preset)?;
        self.preset_name = saved_name.clone();
        if let Err(err) = save_custom_import_presets(&self.custom_presets) {
            self.preset_feedback = Some((true, err.clone()));
            return Err(err);
        }
        self.save_preset_open = false;
        self.preset_feedback = Some((false, format!("Saved preset '{saved_name}'.")));
        Ok(saved_name)
    }

    pub fn delete_selected_custom_preset(&mut self) -> bool {
        let target = self.preset_name.clone();
        if is_builtin_import_preset_name(&target) {
            return false;
        }
        if !self.custom_presets.delete(&target) {
            return false;
        }
        let fallback = self.custom_presets.effective_default_name().to_string();
        if !self.apply_preset_by_name(&fallback, false) {
            self.apply_preset(&MIDI_IMPORT_PRESETS[0], false);
        }
        match save_custom_import_presets(&self.custom_presets) {
            Ok(()) => {
                self.preset_feedback = Some((false, format!("Deleted preset '{target}'.")));
            }
            Err(err) => {
                self.preset_feedback = Some((true, err));
            }
        }
        true
    }

    pub fn pin_selected_as_default(&mut self) -> Result<String, String> {
        let target = self.preset_name.clone();
        let canonical = self.custom_presets.set_default(&target)?;
        if let Err(err) = save_custom_import_presets(&self.custom_presets) {
            self.preset_feedback = Some((true, err.clone()));
            return Err(err);
        }
        self.preset_feedback = Some((false, format!("Default preset set to '{canonical}'.")));
        Ok(canonical)
    }

    pub fn export_custom_presets_json(&mut self) {
        match self.custom_presets.to_json_pretty() {
            Ok(json) => {
                match trigger_file_download(
                    "gms_import_presets.json",
                    json.as_bytes(),
                    "application/json",
                ) {
                    Ok(()) => {
                        self.preset_feedback = Some((
                            false,
                            format!(
                                "Exported {} custom preset(s).",
                                self.custom_presets.presets.len()
                            ),
                        ));
                    }
                    Err(err) => {
                        self.preset_feedback = Some((true, err));
                    }
                }
            }
            Err(err) => {
                self.preset_feedback = Some((true, err));
            }
        }
    }

    pub fn open_import_presets_picker(&self, ctx: &egui::Context) {
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(".json,application/json", move |filename, bytes| {
            inbox
                .borrow_mut()
                .push(MidiImportAsyncMsg::PresetsJsonLoaded { filename, bytes });
            ctx_c.request_repaint();
        });
    }

    pub fn has_track_overrides(&self) -> bool {
        self.tracks.iter().any(|t| {
            t.solo
                || t.muted
                || t.config.enabled != (t.analysis.note_count > 0)
                || t.config.gt_instrument != t.analysis.suggested_gt_instrument
                || !t.use_auto_base_midi
                || t.config.octave_shift != 0
                || t.config.semitone_shift != 0
                || t.config.force_gear
                || t.config.normalize_velocity
                || (t.config.volume_scale - 1.0).abs() >= 1e-6
        })
    }

    fn build_stage_request(&self) -> ImportStageRequest {
        let track_configs: Vec<TrackImportConfigDto> =
            if self.prefer_sideband && !self.has_track_overrides() {
                Vec::new()
            } else {
                let any_solo = self.tracks.iter().any(|t| t.solo);
                self.tracks
                    .iter()
                    .map(|t| {
                        let mut cfg = t.config.clone();
                        cfg.enabled = if any_solo {
                            t.solo && !t.muted && t.config.enabled
                        } else {
                            !t.muted && t.config.enabled
                        };
                        cfg.base_midi = if t.use_auto_base_midi {
                            None
                        } else {
                            Some(t.fixed_base_midi)
                        };
                        cfg
                    })
                    .collect()
            };

        ImportStageRequest {
            midi_base64: self.midi_b64.clone(),
            filename: Some(self.filename.clone()),
            base_midi: if self.global_base_midi_auto {
                None
            } else {
                Some(self.global_base_midi_val)
            },
            fold_octave: self.fold_octave,
            legacy_drums: self.legacy_drums,
            vel_tolerance: self.vel_tolerance,
            prefer_sideband: self.prefer_sideband,
            smart_synths: self.smart_synths,
            smart_drums: self.smart_drums,
            muted_keys: Vec::new(),
            force_gear_keys: Vec::new(),
            track_configs,
            quantize: self.quantize.clone(),
        }
    }

    pub fn trigger_debounced_stage(&mut self, api: &ApiClient, ctx: &egui::Context) {
        if !self.analyze_succeeded || self.is_analyzing {
            return;
        }
        let gen = self.bump_stage_generation();
        let shared_gen = self.stage_generation.clone();
        self.is_staging = true;
        self.error_text = None;
        self.status_text = "Staging preview (350ms debounce)...".to_string();

        let req = self.build_stage_request();
        let api_c = api.clone();
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(350).await;
            if gen != shared_gen.get() {
                return;
            }
            let msg = match api_c.stage_midi(&req).await {
                Ok(resp) => MidiImportAsyncMsg::StageOk { gen, resp },
                Err(e) => MidiImportAsyncMsg::StageErr {
                    gen,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api_c, req, inbox, ctx_c, gen, shared_gen);
            self.is_staging = false;
            self.status_text = "MIDI staging is available in the web browser build.".to_string();
        }
    }

    pub fn trigger_immediate_stage(&mut self, api: &ApiClient, ctx: &egui::Context) {
        if !self.analyze_succeeded || self.is_analyzing {
            return;
        }
        let gen = self.bump_stage_generation();
        let shared_gen = self.stage_generation.clone();
        self.is_staging = true;
        self.error_text = None;
        self.status_text = "Staging preview...".to_string();

        let req = self.build_stage_request();
        let api_c = api.clone();
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            if gen != shared_gen.get() {
                return;
            }
            let msg = match api_c.stage_midi(&req).await {
                Ok(resp) => MidiImportAsyncMsg::StageOk { gen, resp },
                Err(e) => MidiImportAsyncMsg::StageErr {
                    gen,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api_c, req, inbox, ctx_c, gen, shared_gen);
            self.is_staging = false;
        }
    }

    fn process_inbox(&mut self, api: &ApiClient, ctx: &egui::Context) {
        let msgs: Vec<MidiImportAsyncMsg> = self.inbox.borrow_mut().drain(..).collect();
        for msg in msgs {
            match msg {
                MidiImportAsyncMsg::AnalyzeOk { gen, resp } => {
                    if gen != self.analyze_generation {
                        continue;
                    }
                    self.is_analyzing = false;
                    self.analyze_succeeded = true;
                    self.ppqn = resp.ppqn;
                    self.bpm = resp.bpm;
                    self.duration_ticks = resp.duration_ticks;
                    self.has_sideband = resp.has_gmsf_sideband;
                    self.tracks = resp
                        .tracks
                        .into_iter()
                        .map(|a| {
                            let cfg = TrackImportConfigDto {
                                track_idx: a.track_idx,
                                enabled: a.note_count > 0,
                                gt_instrument: a.suggested_gt_instrument.clone(),
                                base_midi: None,
                                octave_shift: 0,
                                semitone_shift: 0,
                                force_gear: false,
                                volume_scale: 1.0,
                                normalize_velocity: false,
                            };
                            let fixed = a.suggested_base_midi;
                            TrackImportRow {
                                analysis: a,
                                config: cfg,
                                solo: false,
                                muted: false,
                                use_auto_base_midi: true,
                                fixed_base_midi: fixed,
                            }
                        })
                        .collect();
                    if !self.tracks.is_empty() {
                        self.selected_track_row = Some(0);
                    }
                    self.trigger_immediate_stage(api, ctx);
                }
                MidiImportAsyncMsg::AnalyzeErr { gen, err } => {
                    if gen != self.analyze_generation {
                        continue;
                    }
                    self.is_analyzing = false;
                    self.analyze_succeeded = false;
                    self.error_text = Some(err.clone());
                    self.status_text = format!("Analyze failed: {err}");
                }
                MidiImportAsyncMsg::StageOk { gen, resp } => {
                    if gen != self.stage_generation.get() {
                        continue;
                    }
                    self.is_staging = false;
                    self.error_text = None;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => self.staged_project = Some(proj),
                        Err(e) => self.error_text = Some(e.to_string()),
                    }
                    match decode_gmsf_b64(&resp.gmsf_base64) {
                        Ok(gmsf) => self.staged_gmsf = Some(gmsf),
                        Err(e) => {
                            if self.error_text.is_none() {
                                self.error_text = Some(e.to_string());
                            }
                        }
                    }
                    self.mini_notes = resp
                        .mini_notes
                        .into_iter()
                        .map(|m| MiniRollNote {
                            tick: m.tick,
                            source_track_idx: m.source_track_idx,
                            instrument_key: m.instrument_key,
                            raw_midi: m.raw_midi,
                        })
                        .collect();
                    self.pitch_counts.clear();
                    for p in resp.pitch_counts {
                        self.pitch_counts
                            .insert((p.pitch_class, p.instrument_key), p.count);
                    }
                    self.active_instruments = resp.active_instruments;
                    let total_cols = (resp.diagnostic.total_columns as u32).max(1);
                    self.viewport_col_start =
                        self.viewport_col_start.min(total_cols.saturating_sub(1));
                    self.status_text = format!(
                        "Staged: {} plain, {} gear notes ({} cols / {} worlds)",
                        resp.diagnostic.mapped_plain_notes,
                        resp.diagnostic.mapped_gear_notes,
                        resp.diagnostic.total_columns,
                        resp.diagnostic.worlds_required
                    );
                    self.diagnostic = Some(resp.diagnostic);
                }
                MidiImportAsyncMsg::StageErr { gen, err } => {
                    if gen != self.stage_generation.get() {
                        continue;
                    }
                    self.is_staging = false;
                    self.error_text = Some(err.clone());
                    self.status_text = format!("Staging failed: {err}");
                }
                MidiImportAsyncMsg::PresetsJsonLoaded { filename, bytes } => {
                    if bytes.len() > MAX_IMPORT_PRESETS_JSON_BYTES {
                        self.preset_feedback = Some((
                            true,
                            format!(
                                "{filename}: file exceeds maximum allowed size ({} KiB).",
                                MAX_IMPORT_PRESETS_JSON_BYTES / 1024
                            ),
                        ));
                        continue;
                    }
                    match String::from_utf8(bytes) {
                        Ok(raw) => match CustomImportPresetStore::from_json_str(&raw) {
                            Ok(incoming) => {
                                let count = self.custom_presets.merge_from(incoming);
                                match save_custom_import_presets(&self.custom_presets) {
                                    Ok(()) => {
                                        self.preset_feedback = Some((
                                            false,
                                            format!(
                                                "Imported {count} custom preset(s) from {filename}."
                                            ),
                                        ));
                                    }
                                    Err(err) => {
                                        self.preset_feedback = Some((true, err));
                                    }
                                }
                            }
                            Err(err) => {
                                self.preset_feedback =
                                    Some((true, format!("{filename}: {err}")));
                            }
                        },
                        Err(_) => {
                            self.preset_feedback =
                                Some((true, format!("{filename}: file is not valid UTF-8 JSON.")));
                        }
                    }
                }
            }
        }
    }
}

fn spawn_analyze(
    api: ApiClient,
    gen: u64,
    filename: String,
    midi_b64: String,
    inbox: Rc<RefCell<Vec<MidiImportAsyncMsg>>>,
    ctx: egui::Context,
) {
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let req = AnalyzeMidiRequest {
            midi_base64: midi_b64,
            filename: Some(filename),
        };
        let msg = match api.analyze_midi(&req).await {
            Ok(resp) => MidiImportAsyncMsg::AnalyzeOk { gen, resp },
            Err(e) => MidiImportAsyncMsg::AnalyzeErr {
                gen,
                err: e.to_string(),
            },
        };
        inbox.borrow_mut().push(msg);
        ctx.request_repaint();
    });

    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (api, filename, midi_b64);
        inbox.borrow_mut().push(MidiImportAsyncMsg::AnalyzeErr {
            gen,
            err: "MIDI analysis is available in the web browser build.".to_string(),
        });
        ctx.request_repaint();
    }
}

/// Renders the `MidiImportDialog` modal and returns `Some((filename, GMSUProject))` when imported.
pub fn show_midi_import_dialog(
    ctx: &egui::Context,
    state: &mut MidiImportState,
    api: &ApiClient,
    audio: &Rc<RefCell<WebAudioEngine>>,
) -> Option<(String, GMSUProject)> {
    if !state.open {
        return None;
    }

    state.process_inbox(api, ctx);

    let mut imported: Option<(String, GMSUProject)> = None;
    let mut should_close = false;
    let mut trigger_stage = false;
    let mut immediate_stage = false;

    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 16.0).max(1.0);
    let max_h = (screen.height() - 16.0).max(1.0);
    let stacked_mobile = screen.width() < 740.0 || screen.height() < 500.0;
    let win_w = if stacked_mobile {
        max_w
    } else {
        (screen.width() * 0.78).min(1020.0).min(max_w)
    };
    let win_h = if stacked_mobile {
        max_h
    } else {
        (screen.height() * 0.78).min(640.0).min(max_h)
    };

    let mut open_flag = state.open;
    let raw_title = if stacked_mobile {
        format!("MIDI Import — {}", state.filename)
    } else {
        format!("MIDI Import Studio — {}", state.filename)
    };
    let window_title = crate::dialogs::truncate_window_title(&raw_title, max_w);
    egui::Window::new(window_title)
        .id(egui::Id::new("gmsu_midi_import_studio_modal"))
        .open(&mut open_flag)
        .collapsible(false)
        .resizable(true)
        .constrain(true)
        .default_size([win_w, win_h])
        .min_size([260.0_f32.min(max_w), 160.0_f32.min(max_h)])
        .max_size([max_w, max_h])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width((max_w - 16.0).max(1.0));
            ui.set_max_height((max_h - 36.0).max(1.0));
            // 1. Header Bar: Preset selector + custom preset actions + global routing toggles
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Import Preset:").strong());
                let is_modified = state.is_preset_modified();
                let effective_default = state
                    .custom_presets
                    .effective_default_name()
                    .to_string();
                let selected_label = if is_modified {
                    format!("{} *", state.preset_name)
                } else {
                    state.preset_name.clone()
                };
                let preset_cb_w = if stacked_mobile {
                    ui.available_width().clamp(110.0, 220.0)
                } else {
                    ui.available_width().clamp(140.0, 270.0)
                };
                egui::ComboBox::from_id_salt("midi_import_preset")
                    .selected_text(selected_label)
                    .width(preset_cb_w)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for p in &MIDI_IMPORT_PRESETS {
                            let label = if effective_default.eq_ignore_ascii_case(p.name) {
                                format!("{} [Default]", p.name)
                            } else {
                                p.name.to_string()
                            };
                            let is_selected = state.preset_name == p.name;
                            if ui.selectable_label(is_selected, label).clicked()
                                && (!is_selected || is_modified)
                            {
                                state.apply_preset(p, false);
                                state.preset_feedback = None;
                                trigger_stage = true;
                            }
                        }
                        if !state.custom_presets.presets.is_empty() {
                            ui.separator();
                            ui.label(RichText::new("Custom Presets").small().weak());
                            let custom_list = state.custom_presets.presets.clone();
                            for cp in &custom_list {
                                let label = if effective_default.eq_ignore_ascii_case(&cp.name) {
                                    format!("{} [Default]", cp.name)
                                } else {
                                    cp.name.clone()
                                };
                                let is_selected =
                                    state.preset_name.eq_ignore_ascii_case(&cp.name);
                                if ui.selectable_label(is_selected, label).clicked()
                                    && (!is_selected || is_modified)
                                {
                                    state.apply_custom_preset(cp, false);
                                    state.preset_feedback = None;
                                    trigger_stage = true;
                                }
                            }
                        }
                    });

                let is_custom_selected = !is_builtin_import_preset_name(&state.preset_name)
                    && state.custom_presets.find(&state.preset_name).is_some();
                let is_already_default =
                    effective_default.eq_ignore_ascii_case(&state.preset_name);
                let can_export = !state.custom_presets.presets.is_empty()
                    || state.custom_presets.default_preset.is_some();

                if stacked_mobile {
                    ui.menu_button("Presets...", |ui| {
                        if ui.button("Save Current...").clicked() {
                            state.save_preset_open = true;
                            state.save_preset_name = if is_custom_selected {
                                state.preset_name.clone()
                            } else {
                                String::new()
                            };
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(!is_already_default, egui::Button::new("Set as Default"))
                            .clicked()
                        {
                            if let Err(err) = state.pin_selected_as_default() {
                                state.preset_feedback = Some((true, err));
                            }
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(is_custom_selected, egui::Button::new("Delete Selected"))
                            .clicked()
                        {
                            if state.delete_selected_custom_preset() {
                                trigger_stage = true;
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Import JSON...").clicked() {
                            state.open_import_presets_picker(ctx);
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(can_export, egui::Button::new("Export JSON..."))
                            .clicked()
                        {
                            state.export_custom_presets_json();
                            ui.close_menu();
                        }
                    });
                } else {
                    if ui
                        .button("Save...")
                        .on_hover_text("Save current import settings as a custom preset")
                        .clicked()
                    {
                        state.save_preset_open = !state.save_preset_open;
                        if state.save_preset_open {
                            state.save_preset_name = if is_custom_selected {
                                state.preset_name.clone()
                            } else {
                                String::new()
                            };
                        }
                    }
                    if ui
                        .add_enabled(is_custom_selected, egui::Button::new("Delete"))
                        .on_hover_text("Delete the currently selected custom preset")
                        .clicked()
                        && state.delete_selected_custom_preset()
                    {
                        trigger_stage = true;
                    }
                    if ui
                        .add_enabled(!is_already_default, egui::Button::new("Set Default"))
                        .on_hover_text(
                            "Use the selected preset automatically when opening MIDI Import Studio",
                        )
                        .clicked()
                    {
                        if let Err(err) = state.pin_selected_as_default() {
                            state.preset_feedback = Some((true, err));
                        }
                    }
                    if ui
                        .button("Import JSON")
                        .on_hover_text("Import custom presets from a JSON file")
                        .clicked()
                    {
                        state.open_import_presets_picker(ctx);
                    }
                    if ui
                        .add_enabled(can_export, egui::Button::new("Export JSON"))
                        .on_hover_text("Export custom presets and default choice to a JSON file")
                        .clicked()
                    {
                        state.export_custom_presets_json();
                    }
                }

                if ui
                    .checkbox(&mut state.prefer_sideband, "GMSF Sideband")
                    .changed()
                {
                    trigger_stage = true;
                }
                if ui
                    .checkbox(&mut state.fold_octave, "2-Octave Fold")
                    .changed()
                {
                    trigger_stage = true;
                }
                if ui
                    .checkbox(&mut state.legacy_drums, "Legacy Drums")
                    .changed()
                {
                    trigger_stage = true;
                }
                if ui
                    .checkbox(&mut state.smart_synths, "Smart Synths")
                    .changed()
                {
                    trigger_stage = true;
                }
                if ui
                    .checkbox(&mut state.smart_drums, "Smart Drums")
                    .changed()
                {
                    trigger_stage = true;
                }
                if ui
                    .checkbox(&mut state.global_base_midi_auto, "Auto BaseMIDI")
                    .changed()
                {
                    trigger_stage = true;
                }
                if !state.global_base_midi_auto
                    && ui
                        .add(
                            egui::DragValue::new(&mut state.global_base_midi_val)
                                .range(0..=127)
                                .prefix("Root "),
                        )
                        .changed()
                {
                    trigger_stage = true;
                }
            });

            if state.save_preset_open {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Save Preset As:").small().strong());
                    let name_w = if stacked_mobile {
                        (ui.available_width() - 120.0).clamp(110.0, 190.0)
                    } else {
                        190.0
                    };
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.save_preset_name)
                            .desired_width(name_w)
                            .hint_text("My Custom Preset"),
                    );
                    let submitted =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if submitted || ui.button("Save").clicked() {
                        let name = state.save_preset_name.clone();
                        if let Err(err) = state.save_current_as_custom_preset(name) {
                            state.preset_feedback = Some((true, err));
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        state.save_preset_open = false;
                    }
                });
            }

            if let Some((is_err, msg)) = state.preset_feedback.clone() {
                ui.horizontal_wrapped(|ui| {
                    let color = if is_err {
                        hex("#f87171")
                    } else {
                        hex("#4ade80")
                    };
                    ui.label(RichText::new(msg).small().color(color));
                    if ui.small_button("x").clicked() {
                        state.preset_feedback = None;
                    }
                });
            }

            ui.separator();

            // 2. Main Split Body: Side-by-side on desktop, vertically stacked inside ScrollArea on mobile
            let footer_reserve = if stacked_mobile { 78.0 } else { 46.0 };
            let body_h = (ui.available_height() - footer_reserve).max(40.0);
            let total_w = ui.available_width().min(win_w - 16.0).max(1.0);

            if stacked_mobile {
                egui::ScrollArea::vertical()
                    .max_height(body_h)
                    .show(ui, |ui| {
                        let vp_w = ui.available_width().max(1.0);
                        show_import_viewport_column(ui, state, audio, vp_w, 340.0);
                        ui.separator();
                        show_import_inspector_column(ui, state, &mut trigger_stage, false);
                    });
            } else {
                let insp_w = (total_w * 0.34).clamp(220.0, 360.0).min((total_w * 0.42).max(160.0));
                let vp_w = (total_w - insp_w - 14.0).max(200.0);

                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(vp_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            show_import_viewport_column(ui, state, audio, vp_w, body_h);
                        },
                    );
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        Vec2::new(insp_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            show_import_inspector_column(ui, state, &mut trigger_stage, true);
                        },
                    );
                });
            }

            ui.separator();

            // 3. Footer Bar: Status + 4-Bar Slice Audition + Import / Cancel
            let render_status = |ui: &mut Ui, state: &MidiImportState| {
                if let Some(err) = &state.error_text {
                    ui.add(
                        egui::Label::new(RichText::new(err).color(ui.visuals().error_fg_color))
                            .wrap(),
                    );
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&state.status_text).color(ui.visuals().hyperlink_color),
                        )
                        .wrap(),
                    );
                }
            };

            let render_audition_btn = |ui: &mut Ui, state: &mut MidiImportState| {
                if state.auditioning_slice && !audio.borrow().is_playing() {
                    state.auditioning_slice = false;
                }
                let is_playing = audio.borrow().is_playing() && state.auditioning_slice;
                if is_playing {
                    if ui.button("[] Stop Slice").clicked() {
                        audio.borrow_mut().stop();
                        state.auditioning_slice = false;
                    }
                } else if ui
                    .add_enabled(
                        state.staged_project.is_some(),
                        egui::Button::new("|> Audition 4-Bar Slice"),
                    )
                    .clicked()
                {
                    if let Some(ref proj) = state.staged_project {
                        let st = resolve_project_step_ticks(proj, None).max(1);
                        let start_tick =
                            resolve_slice_audition_start_tick(proj, state.viewport_col_start, st);
                        let ppqn = (proj.ppqn as u32).max(24);
                        let four_bars_ticks = ppqn.saturating_mul(16);
                        let bpm = (proj.bpm as f64).clamp(1.0, 1000.0);
                        let ticks_per_sec = (bpm / 60.0) * ppqn as f64;
                        let max_20s_ticks = (ticks_per_sec * 20.0).floor().max(1.0) as u32;
                        let capped_ticks = four_bars_ticks.min(max_20s_ticks).max(1);
                        let opts = SliceRenderOptions {
                            start_tick,
                            duration_ticks: Some(capped_ticks),
                            step_ticks: Some(st),
                            ..Default::default()
                        };
                        let mut eng = audio.borrow_mut();
                        eng.resume_on_gesture();
                        match eng.audition_gmsu_slice(proj, opts, true) {
                            Ok(slice) => {
                                state.auditioning_slice = true;
                                state.status_text = format!(
                                    "Auditioning 4-bar slice from step {} ({:.2}s, {} notes)",
                                    state.viewport_col_start + 1,
                                    slice.duration_seconds,
                                    slice.events_count
                                );
                            }
                            Err(e) => {
                                state.status_text = format!("Slice audition: {e}");
                            }
                        }
                    }
                }
            };

            let can_stage = state.analyze_succeeded && !state.is_analyzing;
            if stacked_mobile || ui.available_width() < 760.0 {
                render_status(ui, state);
                ui.horizontal_wrapped(|ui| {
                    render_audition_btn(ui, state);
                    if ui
                        .add_enabled(can_stage, egui::Button::new("Stage Now"))
                        .clicked()
                    {
                        immediate_stage = true;
                    }
                    if ui.button("Cancel").clicked() {
                        should_close = true;
                    }
                    let can_import = state.staged_project.is_some() && !state.is_analyzing;
                    if ui
                        .add_enabled(
                            can_import,
                            egui::Button::new(RichText::new("Import Into Studio").strong()),
                        )
                        .clicked()
                    {
                        if let Some(proj) = state.staged_project.clone() {
                            imported = Some((state.filename.clone(), proj));
                            should_close = true;
                        }
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    render_status(ui, state);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_import = state.staged_project.is_some() && !state.is_analyzing;
                        if ui
                            .add_enabled(
                                can_import,
                                egui::Button::new(RichText::new("Import Into Studio").strong()),
                            )
                            .clicked()
                        {
                            if let Some(proj) = state.staged_project.clone() {
                                imported = Some((state.filename.clone(), proj));
                                should_close = true;
                            }
                        }

                        if ui.button("Cancel").clicked() {
                            should_close = true;
                        }

                        if ui
                            .add_enabled(can_stage, egui::Button::new("Stage Now"))
                            .clicked()
                        {
                            immediate_stage = true;
                        }

                        render_audition_btn(ui, state);
                    });
                });
            }
        });

    if !open_flag || should_close {
        audio.borrow_mut().stop();
        state.auditioning_slice = false;
        state.open = false;
    } else if immediate_stage {
        state.trigger_immediate_stage(api, ctx);
    } else if trigger_stage {
        state.trigger_debounced_stage(api, ctx);
    }

    imported
}

fn show_import_viewport_column(
    ui: &mut Ui,
    state: &mut MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
    vp_w: f32,
    body_h: f32,
) {
    let total_cols = state
        .diagnostic
        .as_ref()
        .map(|d| d.total_columns as u32)
        .or_else(|| state.staged_gmsf.as_ref().map(|g| g.columns as u32))
        .unwrap_or(100)
        .max(1);
    state.viewport_col_start = state.viewport_col_start.min(total_cols.saturating_sub(1));
    let visible_cols = ((vp_w - IMPORT_HEADER_WIDTH).max(120.0) / IMPORT_COL_WIDTH).floor() as u32;
    let lanes: Vec<MiniRollLane> = state
        .tracks
        .iter()
        .map(|t| MiniRollLane {
            track_idx: t.analysis.track_idx,
            instrument_key: t.config.gt_instrument.clone(),
            enabled: t.config.enabled && !t.muted,
        })
        .collect();

    let mini_res = show_mini_roll(
        ui,
        &MiniRollData {
            lanes: &lanes,
            notes: &state.mini_notes,
            duration_ticks: state
                .staged_project
                .as_ref()
                .map(|p| p.duration_ticks)
                .unwrap_or(state.duration_ticks)
                .max(1),
            total_cols,
            viewport_col_start: state.viewport_col_start,
            viewport_col_span: visible_cols.max(8),
            is_staging: state.is_staging || state.is_analyzing,
            staging_error: state.error_text.as_deref(),
        },
    );
    if let Some(seek_col) = mini_res.seek_col {
        state.viewport_col_start = seek_col;
    }

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(
            &mut state.preview_tab,
            ImportPreviewTab::SheetMatrix,
            "14-Row Sheet Preview",
        );
        ui.selectable_value(
            &mut state.preview_tab,
            ImportPreviewTab::PitchMatrix,
            "Pitch & Instrument Map",
        );
        ui.selectable_value(
            &mut state.preview_tab,
            ImportPreviewTab::Hotspots,
            "Collision Hotspots",
        );
        if ui.button("<< Start").clicked() {
            state.viewport_col_start = 0;
        }
        if ui.button("< Prev -16").clicked() {
            state.viewport_col_start = state.viewport_col_start.saturating_sub(16);
        }
        if ui.button("Next +16 >").clicked() {
            state.viewport_col_start =
                (state.viewport_col_start + 16).min(total_cols.saturating_sub(1));
        }
        if ui.button("End >>").clicked() {
            state.viewport_col_start = total_cols.saturating_sub(visible_cols.max(8));
        }
    });

    let middle_h = (body_h - 148.0).clamp(140.0, 280.0);
    ui.allocate_ui(Vec2::new(vp_w, middle_h), |ui| match state.preview_tab {
        ImportPreviewTab::SheetMatrix => {
            show_import_sheet_preview(ui, state, audio);
        }
        ImportPreviewTab::PitchMatrix => {
            let hit = egui::ScrollArea::horizontal()
                .id_salt("midi_import_pitch_matrix_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    show_pitch_matrix(
                        ui,
                        &PitchMatrixData {
                            active_instruments: &state.active_instruments,
                            pitch_counts: &state.pitch_counts,
                            is_staging: state.is_staging,
                            has_project: state.staged_project.is_some(),
                        },
                    )
                })
                .inner;
            if let Some(hit) = hit {
                let (nid, row_y) = resolve_pitch_matrix_audition(
                    state.staged_project.as_ref(),
                    &state.mini_notes,
                    &hit.instrument_key,
                    hit.pitch_class,
                );
                let mut eng = audio.borrow_mut();
                eng.resume_on_gesture();
                eng.audition_cell(nid, row_y, 100, None, None, None, None);
            }
        }
        ImportPreviewTab::Hotspots => {
            show_import_hotspots_tab(ui, state);
        }
    });

    ui.add_space(4.0);
    let empty_heat: [u32; 0] = [];
    let heat_slice = state
        .diagnostic
        .as_ref()
        .map(|d| d.collision_heatmap.as_slice())
        .unwrap_or(&empty_heat);
    let heat_res = show_collision_heatmap(
        ui,
        &HeatmapData {
            collision_heatmap: heat_slice,
            viewport_col_start: state.viewport_col_start,
            is_staging: state.is_staging,
            staging_error: state.error_text.as_deref(),
        },
    );
    if let Some(col) = heat_res.clicked_col {
        state.viewport_col_start = col;
    }
    if let Some((col, density)) = heat_res.hovered_col_density {
        state.status_text = format!(
            "Step {}: {} notes stacked (max 14 rows without AudioGear)",
            col + 1,
            density
        );
    }
}

fn show_import_inspector_column(
    ui: &mut Ui,
    state: &mut MidiImportState,
    trigger_stage: &mut bool,
    use_scroll: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(
            &mut state.inspector_tab,
            ImportInspectorTab::Tracks,
            "Tracks & Instruments",
        );
        ui.selectable_value(
            &mut state.inspector_tab,
            ImportInspectorTab::GridAndSustain,
            "Grid & Sustain",
        );
    });
    ui.separator();

    let mut render_inner = |ui: &mut Ui| match state.inspector_tab {
        ImportInspectorTab::Tracks => {
            if show_tracks_inspector(ui, state) {
                *trigger_stage = true;
            }
        }
        ImportInspectorTab::GridAndSustain => {
            if show_grid_inspector(ui, state) {
                *trigger_stage = true;
            }
        }
    };

    if use_scroll {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| render_inner(ui));
    } else {
        render_inner(ui);
    }
}

fn show_import_sheet_preview(
    ui: &mut Ui,
    state: &MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
) {
    let avail = ui.available_size();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(avail.x.max(240.0), avail.y.max(180.0)), Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, hex("#080b0e"));

    let header_w = IMPORT_HEADER_WIDTH;
    let header_h = 22.0;
    let col_w = IMPORT_COL_WIDTH;
    let row_h = ((rect.height() - header_h - 4.0) / STAFF_ROWS as f32).clamp(12.0, 26.0);

    // Row labels
    let drum_order = if state.legacy_drums {
        DRUM_ROWS_LEGACY_BUGGY
    } else {
        DRUM_ROWS_FIXED
    };
    for r in 0..STAFF_ROWS {
        let y0 = rect.top() + header_h + r as f32 * row_h;
        let lbl_rect = Rect::from_min_max(
            Pos2::new(rect.left(), y0),
            Pos2::new(rect.left() + header_w, y0 + row_h),
        );
        let bg = if r % 2 == 0 {
            hex("#0d1217")
        } else {
            hex("#141c24")
        };
        painter.rect_filled(lbl_rect, 0.0, bg);
        painter.rect_stroke(
            lbl_rect,
            0.0,
            Stroke::new(1.0_f32, hex("#1a242d")),
            StrokeKind::Inside,
        );
        let label = if let Some(d_idx) = drum_order.iter().position(|&dr| dr == r) {
            format!("{} / {}", GT_ROW_NOTE_LETTERS[r], DRUM_NAMES[d_idx])
        } else {
            GT_ROW_NOTE_LETTERS[r].to_string()
        };
        painter.text(
            lbl_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::monospace(9.0),
            hex("#d0e0e0"),
        );
    }

    let Some(ref gmsf) = state.staged_gmsf else {
        let msg = if state.is_analyzing {
            "[ ANALYZING MIDI TRACKS... ]"
        } else if state.is_staging {
            "[ STAGING 14-ROW SHEET PREVIEW... ]"
        } else {
            "[ NO STAGED SHEET PREVIEW ]"
        };
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            msg,
            FontId::monospace(11.0),
            hex("#80b0e0"),
        );
        return;
    };

    let visible_cols = ((rect.width() - header_w).max(0.0) / col_w) as u32 + 1;
    let col_start = state.viewport_col_start as usize;
    let col_end = gmsf.columns.min(col_start + visible_cols as usize);

    for c in col_start..col_end {
        let x0 = rect.left() + header_w + (c - col_start) as f32 * col_w;
        let x1 = x0 + col_w;

        // Column header
        let hdr_rect = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.top() + header_h));
        painter.rect_filled(
            hdr_rect,
            0.0,
            if c % 4 == 0 { hex("#1b2530") } else { hex("#121820") },
        );
        if c % 4 == 0 {
            painter.text(
                hdr_rect.center(),
                Align2::CENTER_CENTER,
                format!("{}", c + 1),
                FontId::monospace(9.0),
                hex("#80b0e0"),
            );
        }

        for (r, row_slice) in gmsf.grid.iter().enumerate().take(STAFF_ROWS.min(gmsf.rows)) {
            let y0 = rect.top() + header_h + r as f32 * row_h;
            let cell_rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y0 + row_h));
            painter.rect_stroke(
                cell_rect,
                0.0,
                Stroke::new(1.0_f32, hex("#15202a")),
                StrokeKind::Inside,
            );
            let cell = row_slice.get(c).copied().unwrap_or(Cell::Note(0));
            match cell {
                Cell::Note(0) => {}
                Cell::Note(nid) => {
                    let (fill, text, text_col) = if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
                        (
                            hex("#ffcc00"),
                            if nid == ID_REPEAT_START { "|:" } else { ":|" }.to_string(),
                            Color32::BLACK,
                        )
                    } else {
                        let (l, a) = note_letter_and_accidental(nid);
                        let ikey = note_instrument_key(nid);
                        (instrument_color(ikey), format!("{l}{a}"), Color32::WHITE)
                    };
                    painter.rect_filled(cell_rect.shrink(1.0), 1.0, fill);
                    painter.text(
                        cell_rect.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::monospace(9.0),
                        text_col,
                    );
                }
                Cell::AudioGear(gear) => {
                    let slots = (0..5).filter(|&s| gear.gear_data[s * 2] != 0).count();
                    painter.rect_filled(cell_rect.shrink(1.0), 1.0, hex("#d4a017"));
                    painter.text(
                        cell_rect.center(),
                        Align2::CENTER_CENTER,
                        format!("G{slots}"),
                        FontId::monospace(8.5),
                        Color32::BLACK,
                    );
                }
            }
        }
    }

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let lx = pos.x - (rect.left() + header_w);
            let ly = pos.y - (rect.top() + header_h);
            if lx >= 0.0 && ly >= 0.0 {
                let c = col_start + (lx / col_w) as usize;
                let r = (ly / row_h) as usize;
                if c < gmsf.columns && r < gmsf.rows {
                    if let Some(cell) = gmsf.grid.get(r).and_then(|row| row.get(c)).copied() {
                        match cell {
                            Cell::Note(nid) if nid > 0 => {
                                let mut eng = audio.borrow_mut();
                                eng.resume_on_gesture();
                                eng.audition_cell(nid, r as u8, 100, None, None, None, None);
                            }
                            Cell::AudioGear(gear) => {
                                let mut eng = audio.borrow_mut();
                                eng.resume_on_gesture();
                                eng.audition_cell(
                                    15,
                                    r as u8,
                                    gear.volume,
                                    Some(&gear.gear_data),
                                    None,
                                    None,
                                    None,
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

fn show_import_hotspots_tab(ui: &mut Ui, state: &mut MidiImportState) {
    let Some(ref diag) = state.diagnostic else {
        ui.label("Run staging to inspect collision hotspots and world fit metrics.");
        return;
    };

    ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Total Notes: {}", diag.total_notes));
            ui.separator();
            ui.label(format!("Plain Notes: {}", diag.mapped_plain_notes));
            ui.separator();
            ui.label(format!("AudioGear Notes: {}", diag.mapped_gear_notes));
            ui.separator();
            ui.label(format!("AudioGear Cells: {}", diag.gear_cells_required));
            ui.separator();
            ui.label(format!(
                "Sheet Width: {} cols ({} worlds)",
                diag.total_columns, diag.worlds_required
            ));
            ui.separator();
            let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
            ui.colored_label(
                if diag.dropped_out_of_range > 0 || diag.dropped_polyphony_overflow > 0 {
                    p.compact_fg
                } else {
                    p.ok_fg
                },
                format!(
                    "Dropped: {} range / {} polyphony",
                    diag.dropped_out_of_range, diag.dropped_polyphony_overflow
                ),
            );
        });
    });

    ui.add_space(6.0);
    ui.label(RichText::new("Polyphony & Collision Hotspots (>14 notes on a single step):").strong());
    if diag.hotspots.is_empty() {
        let ok_col = ThemeMode::from_dark(ui.visuals().dark_mode).palette().ok_fg;
        ui.colored_label(ok_col, "No polyphony hotspots detected.");
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for hs in &diag.hotspots {
                if ui
                    .button(format!(
                        "Step {} (tick {}) — {} notes ({} cells needed)",
                        hs.col + 1,
                        hs.tick,
                        hs.notes,
                        hs.cells_needed
                    ))
                    .clicked()
                {
                    state.viewport_col_start = hs.col as u32;
                }
            }
        });
    }
}

fn show_tracks_inspector(ui: &mut Ui, state: &mut MidiImportState) -> bool {
    let mut changed = false;

    ui.label(RichText::new("Detected MIDI Tracks").strong());
    if state.tracks.is_empty() {
        ui.label(if state.is_analyzing {
            "Analyzing MIDI file..."
        } else {
            "No tracks found."
        });
        return false;
    }

    for idx in 0..state.tracks.len() {
        let is_sel = state.selected_track_row == Some(idx);
        let row = &mut state.tracks[idx];
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut row.config.enabled, "").changed() {
                    changed = true;
                }
                if ui.toggle_value(&mut row.muted, "M").changed() {
                    changed = true;
                }
                if ui.toggle_value(&mut row.solo, "S").changed() {
                    changed = true;
                }
                let title = format!(
                    "#{} {} ({} notes, {})",
                    row.analysis.track_idx,
                    row.analysis.track_name,
                    row.analysis.note_count,
                    row.analysis.suggested_role
                );
                if ui.selectable_label(is_sel, title).clicked() {
                    state.selected_track_row = Some(idx);
                }
            });

            if is_sel {
                ui.indent(format!("trk_detail_{idx}"), |ui| {
                    egui::Grid::new(format!("trk_grid_{idx}"))
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label("Instrument:");
                            egui::ComboBox::from_id_salt(format!("trk_inst_{idx}"))
                                .selected_text(&row.config.gt_instrument)
                                .show_ui(ui, |ui| {
                                    for &ikey in &INSTRUMENT_KEYS {
                                        if ui
                                            .selectable_value(
                                                &mut row.config.gt_instrument,
                                                ikey.to_string(),
                                                ikey,
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Octave Shift:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.octave_shift)
                                        .range(-4..=4),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("Semitone Shift:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.semitone_shift)
                                        .range(-12..=12),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("Volume Scale:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.volume_scale)
                                        .speed(0.05)
                                        .range(0.1..=2.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("BaseMIDI:");
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut row.use_auto_base_midi, "Auto")
                                    .changed()
                                {
                                    changed = true;
                                }
                                if !row.use_auto_base_midi
                                    && ui
                                        .add(
                                            egui::DragValue::new(&mut row.fixed_base_midi)
                                                .range(0..=127),
                                        )
                                        .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.end_row();
                        });

                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(&mut row.config.force_gear, "Force AudioGear")
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(&mut row.config.normalize_velocity, "Normalize Vol")
                            .changed()
                        {
                            changed = true;
                        }
                    });
                });
            }
        });
    }

    changed
}

fn show_grid_inspector(ui: &mut Ui, state: &mut MidiImportState) -> bool {
    let mut changed = false;

    egui::Grid::new("import_grid_settings")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("Step Subdivision:");
            egui::ComboBox::from_id_salt("imp_subdiv")
                .selected_text(&state.quantize.subdivision)
                .show_ui(ui, |ui| {
                    for s in ["1/16", "1/8", "1/32", "1/12", "1/24", "1/64"] {
                        if ui
                            .selectable_value(&mut state.quantize.subdivision, s.to_string(), s)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Time Scale:");
            if ui
                .add(
                    egui::DragValue::new(&mut state.quantize.time_scale)
                        .speed(0.05)
                        .range(0.25..=4.0)
                        .suffix("x"),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();

            ui.label("Quantize Mode:");
            egui::ComboBox::from_id_salt("imp_qmode")
                .selected_text(&state.quantize.quantize_mode)
                .show_ui(ui, |ui| {
                    for m in ["round", "floor"] {
                        if ui
                            .selectable_value(&mut state.quantize.quantize_mode, m.to_string(), m)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Vel Cluster Step:");
            if ui
                .add(
                    egui::DragValue::new(&mut state.quantize.velocity_cluster_step)
                        .range(0..=25)
                        .suffix("%"),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();

            ui.label("Sustain Roll Mode:");
            egui::ComboBox::from_id_salt("imp_sustain")
                .selected_text(&state.quantize.sustain_roll_mode)
                .show_ui(ui, |ui| {
                    for m in ["off", "hold_1", "decay_1", "hold_2"] {
                        if ui
                            .selectable_value(
                                &mut state.quantize.sustain_roll_mode,
                                m.to_string(),
                                m,
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Max World Cols:");
            if ui
                .add(egui::DragValue::new(&mut state.quantize.max_world_cols).range(16..=10000))
                .changed()
            {
                changed = true;
            }
            ui.end_row();
        });

    if ui
        .checkbox(
            &mut state.quantize.normalize_lead_velocity,
            "Promote Lead Velocities (>=75% -> 100%)",
        )
        .changed()
    {
        changed = true;
    }
    if ui
        .checkbox(
            &mut state.quantize.compress_empty_repeats,
            "Compress Empty Rests with Repeat Blocks",
        )
        .changed()
    {
        changed = true;
    }

    changed
}

fn instrument_key_to_default_note_id(ikey: &str, pitch_class: u8) -> u8 {
    let is_sharp = matches!(pitch_class, 1 | 3 | 6 | 8 | 10);
    match ikey {
        "piano" => if is_sharp { 2 } else { 1 },
        "bass" => if is_sharp { 5 } else { 4 },
        "drum" => 7,
        "sax" => if is_sharp { 10 } else { 9 },
        "spooky" => 14,
        "flute" => if is_sharp { 17 } else { 16 },
        "festive" => 19,
        "guitar" => if is_sharp { 21 } else { 20 },
        "violin" => if is_sharp { 24 } else { 23 },
        "lyre" => if is_sharp { 27 } else { 26 },
        "eguitar" => if is_sharp { 30 } else { 29 },
        "trumpet" => if is_sharp { 33 } else { 32 },
        _ => 1,
    }
}

/// Maps compressed source-column viewport position to the first corresponding unrolled tick
/// when repeat markers exist in `proj`.
pub fn resolve_slice_audition_start_tick(
    proj: &GMSUProject,
    viewport_col_start: u32,
    st: u32,
) -> u32 {
    let step_ticks = st.max(1);
    if let Ok((_, col_timeline, _)) = try_unroll_gmsu_events(proj, 0, None, Some(step_ticks)) {
        if !col_timeline.is_empty() {
            let target = viewport_col_start as usize;
            let unrolled_step = col_timeline
                .iter()
                .position(|&c| c == target)
                .or_else(|| col_timeline.iter().position(|&c| c >= target))
                .unwrap_or_else(|| col_timeline.len().saturating_sub(1));
            return (unrolled_step as u32).saturating_mul(step_ticks);
        }
    }
    viewport_col_start.saturating_mul(step_ticks)
}

fn remap_gm_drum_to_gt_note(midi_note: i32) -> u8 {
    match midi_note {
        36 | 38 | 42 | 46 | 41 | 43 | 49 => midi_note as u8,
        35 => 36,
        37 | 39 | 40 => 38,
        44 | 69 | 70 | 73 | 74 | 75 => 42,
        51 | 53 | 59 | 71 | 72 => 46,
        45 | 47 | 62..=68 | 78 => 41,
        48 | 50 | 60 | 61 | 76 | 77 | 79 => 43,
        52 | 54..=58 | 80 | 81 => 49,
        n if n < 37 => 36,
        n if n <= 40 => 38,
        _ => 49,
    }
}

/// Resolves `(note_id, row_y)` for clicking a cell in the 12xN PitchMatrix.
/// Maps GM drum pitches via `remap_gm_drum_to_gt_note` + `DRUM_ROWS_FIXED` so Kick plays Kick.
pub fn resolve_pitch_matrix_audition(
    staged_project: Option<&GMSUProject>,
    mini_notes: &[MiniRollNote],
    instrument_key: &str,
    pitch_class: u8,
) -> (u8, u8) {
    if instrument_key == "drum" {
        let gm_midi = staged_project
            .and_then(|p| {
                p.events
                    .iter()
                    .find(|e| e.key == "drum" && (e.raw_midi % 12) == pitch_class)
                    .map(|e| e.raw_midi)
            })
            .or_else(|| {
                mini_notes
                    .iter()
                    .find(|n| n.instrument_key == "drum" && (n.raw_midi % 12) == pitch_class)
                    .map(|n| n.raw_midi)
            })
            .or_else(|| DRUM_MIDI_NOTES.iter().copied().find(|&m| m % 12 == pitch_class))
            .unwrap_or(36u8.saturating_add(pitch_class));
        let target_drum = remap_gm_drum_to_gt_note(gm_midi as i32);
        let d_idx = DRUM_MIDI_NOTES
            .iter()
            .position(|&d| d == target_drum)
            .unwrap_or(0);
        return (7, DRUM_ROWS_FIXED[d_idx] as u8);
    }

    let row_y = match pitch_class {
        0 | 1 => 6,
        2 | 3 => 5,
        4 => 4,
        5 | 6 => 3,
        7 | 8 => 2,
        9 | 10 => 1,
        _ => 0,
    };
    let nid = instrument_key_to_default_note_id(instrument_key, pitch_class);
    (nid, row_y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gms_core_public::models::gmsu::GMSUEvent;
    use gms_core_public::registry::DRUM_PITCHES;

    #[test]
    fn sideband_sends_empty_track_configs_until_user_edits_track() {
        let mut st = MidiImportState::open_for_file(
            "test.mid".to_string(),
            Vec::new(),
            &ApiClient::default(),
            &egui::Context::default(),
        );
        st.prefer_sideband = true;
        let a = TrackAnalysisDto {
            track_idx: 0,
            track_name: "Piano".to_string(),
            channel: 0,
            gm_program: 0,
            note_count: 10,
            min_pitch: 60,
            max_pitch: 72,
            avg_pitch: 66.0,
            polyphony_max: 2,
            is_drum: false,
            suggested_gt_instrument: "piano".to_string(),
            suggested_base_midi: 50,
            suggested_role: "Lead".to_string(),
        };
        st.tracks.push(TrackImportRow {
            analysis: a,
            config: TrackImportConfigDto {
                track_idx: 0,
                enabled: true,
                gt_instrument: "piano".to_string(),
                ..Default::default()
            },
            solo: false,
            muted: false,
            use_auto_base_midi: true,
            fixed_base_midi: 50,
        });

        assert!(st.build_stage_request().track_configs.is_empty());

        st.tracks[0].config.octave_shift = 1;
        assert_eq!(st.build_stage_request().track_configs.len(), 1);

        st.tracks[0].config.octave_shift = 0;
        assert!(st.build_stage_request().track_configs.is_empty());

        st.prefer_sideband = false;
        assert_eq!(st.build_stage_request().track_configs.len(), 1);
    }

    #[test]
    fn slice_audition_maps_compressed_column_to_unrolled_tick() {
        let mut proj = GMSUProject::new(480, 120.0);
        let st = 120u32;
        // Col 0: note; Col 1-2: repeat stack (compresses 6 empty steps); Col 3: target note.
        proj.events.push(GMSUEvent::new(0, 120, 0, 1, 6, 100, 60, 127, Some("piano"), None));
        for r in 11..=13 {
            proj.events.push(GMSUEvent::new(
                (st * 1) as i64,
                120,
                2,
                ID_REPEAT_START as i32,
                r,
                100,
                60,
                127,
                Some("other"),
                None,
            ));
            proj.events.push(GMSUEvent::new(
                (st * 2) as i64,
                120,
                2,
                ID_REPEAT_END as i32,
                r,
                100,
                60,
                127,
                Some("other"),
                None,
            ));
        }
        proj.events.push(GMSUEvent::new(
            (st * 3) as i64,
            120,
            0,
            1,
            6,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
        proj.duration_ticks = st * 4;

        let (_, tl, _) = try_unroll_gmsu_events(&proj, 0, None, Some(st)).unwrap();
        let expected_step = tl.iter().position(|&c| c == 3).unwrap() as u32;
        assert!(expected_step > 3);
        assert_eq!(
            resolve_slice_audition_start_tick(&proj, 3, st),
            expected_step * st
        );
    }

    #[test]
    fn pitch_matrix_drum_audition_maps_kick_to_kick_row() {
        let (nid, row_y) = resolve_pitch_matrix_audition(None, &[], "drum", 0);
        assert_eq!(nid, 7);
        assert_eq!(DRUM_PITCHES[row_y as usize], 0); // 0 = Kick, not 6 = Crash
    }

    #[test]
    fn default_import_preset_is_single_world_fit() {
        let st = MidiImportState::open_for_file(
            "test.mid".to_string(),
            Vec::new(),
            &ApiClient::default(),
            &egui::Context::default(),
        );
        assert_eq!(st.preset_name, "Single World Fit (0.5x Half-Time)");
        assert!((st.quantize.time_scale - 0.5).abs() < 1e-6);
        assert!(st.quantize.normalize_lead_velocity);
        assert!(st.quantize.compress_empty_repeats);
        assert!(st.fold_octave);
        assert!(!st.is_preset_modified());
    }
}

