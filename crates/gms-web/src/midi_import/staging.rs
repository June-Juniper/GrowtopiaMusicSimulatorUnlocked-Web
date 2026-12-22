//! Async `/api/import/analyze` & `/api/import/stage` dispatch, debouncing, and stale-generation gating.

use std::cell::RefCell;
use std::rc::Rc;

use gms_renderer::import_canvases::MiniRollNote;

use super::{MidiImportAsyncMsg, MidiImportState, TrackImportRow};
use crate::api::{
    decode_gmsf_b64, decode_gmsu_b64, ApiClient, GridQuantizeConfigDto, ImportStageRequest,
    TrackImportConfigDto,
};
#[cfg(target_arch = "wasm32")]
use crate::api::{AnalyzeMidiRequest, ApiError, CancelToken};
use crate::import_presets::{CustomImportPresetStore, MAX_IMPORT_PRESETS_JSON_BYTES};
use crate::storage::save_custom_import_presets;

/// Lightweight snapshot of staging parameters holding a shared `Rc<str>` to `midi_b64`
/// so debounced UI slider drags never clone the large Base64 MIDI string until the 350 ms timer fires.
struct DeferredStageRequest {
    midi_b64: Rc<str>,
    filename: String,
    base_midi: Option<i32>,
    fold_octave: bool,
    legacy_drums: bool,
    vel_tolerance: u8,
    prefer_sideband: bool,
    smart_synths: bool,
    smart_drums: bool,
    track_configs: Vec<TrackImportConfigDto>,
    quantize: GridQuantizeConfigDto,
}

impl DeferredStageRequest {
    fn into_request(self) -> ImportStageRequest {
        ImportStageRequest {
            midi_base64: self.midi_b64.to_string(),
            filename: Some(self.filename),
            base_midi: self.base_midi,
            fold_octave: self.fold_octave,
            legacy_drums: self.legacy_drums,
            vel_tolerance: self.vel_tolerance,
            prefer_sideband: self.prefer_sideband,
            smart_synths: self.smart_synths,
            smart_drums: self.smart_drums,
            muted_keys: Vec::new(),
            force_gear_keys: Vec::new(),
            track_configs: self.track_configs,
            quantize: self.quantize,
        }
    }
}

impl MidiImportState {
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

    fn snapshot_deferred_stage_request(&self) -> DeferredStageRequest {
        let track_configs: Vec<TrackImportConfigDto> =
            if self.routing.prefer_sideband && !self.has_track_overrides() {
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

        DeferredStageRequest {
            midi_b64: Rc::clone(&self.midi_b64),
            filename: self.filename.clone(),
            base_midi: if self.routing.global_base_midi_auto {
                None
            } else {
                Some(self.routing.global_base_midi_val)
            },
            fold_octave: self.routing.fold_octave,
            legacy_drums: self.routing.legacy_drums,
            vel_tolerance: self.routing.vel_tolerance,
            prefer_sideband: self.routing.prefer_sideband,
            smart_synths: self.routing.smart_synths,
            smart_drums: self.routing.smart_drums,
            track_configs,
            quantize: self.routing.quantize.clone(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn build_stage_request(&self) -> ImportStageRequest {
        self.snapshot_deferred_stage_request().into_request()
    }

    pub fn trigger_debounced_stage(&mut self, api: &ApiClient, ctx: &egui::Context) {
        if !self.runtime.analyze_succeeded || self.runtime.is_analyzing {
            return;
        }
        let gen = self.bump_stage_generation();
        let shared_gen = self.runtime.stage_generation.clone();
        let active_cancel = self.runtime.active_stage_cancel.clone();
        self.runtime.is_staging = true;
        self.runtime.error_text = None;
        self.runtime.status_text = "Staging preview (350ms debounce)...".to_string();

        let deferred = self.snapshot_deferred_stage_request();
        let api_c = api.clone();
        let inbox = self.runtime.inbox.clone();
        let ctx_c = ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(350).await;
            if gen != shared_gen.get() {
                return;
            }
            let cancel = CancelToken::new();
            *active_cancel.borrow_mut() = Some(cancel.clone());
            let req = deferred.into_request();
            let result = api_c.stage_midi_cancellable(&req, Some(&cancel)).await;
            if gen == shared_gen.get() {
                *active_cancel.borrow_mut() = None;
            }
            let msg = match result {
                Ok(resp) => MidiImportAsyncMsg::StageOk { gen, resp },
                Err(ApiError::Aborted) => return,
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
            let _ = (
                api_c,
                deferred,
                inbox,
                ctx_c,
                gen,
                shared_gen,
                active_cancel,
            );
            self.runtime.is_staging = false;
            self.runtime.status_text =
                "MIDI staging is available in the web browser build.".to_string();
        }
    }

    pub fn trigger_immediate_stage(&mut self, api: &ApiClient, ctx: &egui::Context) {
        if !self.runtime.analyze_succeeded || self.runtime.is_analyzing {
            return;
        }
        let gen = self.bump_stage_generation();
        let shared_gen = self.runtime.stage_generation.clone();
        let active_cancel = self.runtime.active_stage_cancel.clone();
        self.runtime.is_staging = true;
        self.runtime.error_text = None;
        self.runtime.status_text = "Staging preview...".to_string();

        let deferred = self.snapshot_deferred_stage_request();
        let api_c = api.clone();
        let inbox = self.runtime.inbox.clone();
        let ctx_c = ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            if gen != shared_gen.get() {
                return;
            }
            let cancel = CancelToken::new();
            *active_cancel.borrow_mut() = Some(cancel.clone());
            let req = deferred.into_request();
            let result = api_c.stage_midi_cancellable(&req, Some(&cancel)).await;
            if gen == shared_gen.get() {
                *active_cancel.borrow_mut() = None;
            }
            let msg = match result {
                Ok(resp) => MidiImportAsyncMsg::StageOk { gen, resp },
                Err(ApiError::Aborted) => return,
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
            let _ = (
                api_c,
                deferred,
                inbox,
                ctx_c,
                gen,
                shared_gen,
                active_cancel,
            );
            self.runtime.is_staging = false;
        }
    }

    pub(super) fn process_inbox(&mut self, api: &ApiClient, ctx: &egui::Context) {
        let msgs: Vec<MidiImportAsyncMsg> = self.runtime.inbox.borrow_mut().drain(..).collect();
        for msg in msgs {
            match msg {
                MidiImportAsyncMsg::AnalyzeOk { gen, resp } => {
                    if gen != self.runtime.analyze_generation {
                        continue;
                    }
                    self.runtime.is_analyzing = false;
                    self.runtime.analyze_succeeded = true;
                    self.preview.ppqn = resp.ppqn;
                    self.preview.bpm = resp.bpm;
                    self.preview.duration_ticks = resp.duration_ticks;
                    self.preview.has_sideband = resp.has_gmsf_sideband;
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
                    if gen != self.runtime.analyze_generation {
                        continue;
                    }
                    self.runtime.is_analyzing = false;
                    self.runtime.analyze_succeeded = false;
                    self.runtime.error_text = Some(err.clone());
                    self.runtime.status_text = format!("Analyze failed: {err}");
                }
                MidiImportAsyncMsg::StageOk { gen, resp } => {
                    if gen != self.runtime.stage_generation.get() {
                        continue;
                    }
                    self.runtime.is_staging = false;
                    self.runtime.error_text = None;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => self.preview.staged_project = Some(proj),
                        Err(e) => self.runtime.error_text = Some(e.to_string()),
                    }
                    match decode_gmsf_b64(&resp.gmsf_base64) {
                        Ok(gmsf) => self.preview.staged_gmsf = Some(gmsf),
                        Err(e) => {
                            if self.runtime.error_text.is_none() {
                                self.runtime.error_text = Some(e.to_string());
                            }
                        }
                    }
                    self.preview.mini_notes = resp
                        .mini_notes
                        .into_iter()
                        .map(|m| MiniRollNote {
                            tick: m.tick,
                            source_track_idx: m.source_track_idx,
                            instrument_key: m.instrument_key,
                            raw_midi: m.raw_midi,
                        })
                        .collect();
                    self.preview.pitch_counts.clear();
                    for p in resp.pitch_counts {
                        self.preview
                            .pitch_counts
                            .insert((p.pitch_class, p.instrument_key), p.count);
                    }
                    self.preview.active_instruments = resp.active_instruments;
                    let total_cols = (resp.diagnostic.total_columns as u32).max(1);
                    self.runtime.viewport_col_start = self
                        .runtime
                        .viewport_col_start
                        .min(total_cols.saturating_sub(1));
                    self.runtime.status_text = format!(
                        "Staged: {} plain, {} gear notes ({} cols / {} worlds)",
                        resp.diagnostic.mapped_plain_notes,
                        resp.diagnostic.mapped_gear_notes,
                        resp.diagnostic.total_columns,
                        resp.diagnostic.worlds_required
                    );
                    self.preview.diagnostic = Some(resp.diagnostic);
                }
                MidiImportAsyncMsg::StageErr { gen, err } => {
                    if gen != self.runtime.stage_generation.get() {
                        continue;
                    }
                    self.runtime.is_staging = false;
                    self.runtime.error_text = Some(err.clone());
                    self.runtime.status_text = format!("Staging failed: {err}");
                }
                MidiImportAsyncMsg::PresetsJsonLoaded { filename, bytes } => {
                    let bytes = match bytes {
                        Ok(b) => b,
                        Err(err) => {
                            self.presets.preset_feedback = Some((true, err));
                            continue;
                        }
                    };
                    if bytes.len() > MAX_IMPORT_PRESETS_JSON_BYTES {
                        self.presets.preset_feedback = Some((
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
                                let count = self.presets.custom_presets.merge_from(incoming);
                                match save_custom_import_presets(&self.presets.custom_presets) {
                                    Ok(()) => {
                                        self.presets.preset_feedback = Some((
                                            false,
                                            format!(
                                                "Imported {count} custom preset(s) from {filename}."
                                            ),
                                        ));
                                    }
                                    Err(err) => {
                                        self.presets.preset_feedback = Some((true, err));
                                    }
                                }
                            }
                            Err(err) => {
                                self.presets.preset_feedback =
                                    Some((true, format!("{filename}: {err}")));
                            }
                        },
                        Err(_) => {
                            self.presets.preset_feedback =
                                Some((true, format!("{filename}: file is not valid UTF-8 JSON.")));
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn spawn_analyze(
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
