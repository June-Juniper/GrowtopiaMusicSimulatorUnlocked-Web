//! Typed `gms-server` HTTP API dispatchers, async inbox draining, and Compact 5.1 result application.

use std::cell::RefCell;

use gms_core_public::codecs::gmsf_io::parse_gmsf_bytes;
use gms_core_public::codecs::gmsu_io::parse_gmsu_bytes;
use gms_core_public::codecs::unroll::gmsf_to_gmsu;
use gms_core_public::models::gmsu::GMSUProject;

use crate::api::{
    decode_gmsu_b64, encode_gmsu_b64, AutoSweepRequest, BundleAction, BundleRequest,
    CompactRequest, CompactTrackResultDto, GrooveRequest,
};
use crate::storage::trigger_file_download;
use crate::web_audio::load_custom_notes_zip;

use super::io::replace_ext;
use super::{AppAsyncMsg, GmsWebStudioApp};

thread_local! {
    /// Memoizes `(project_epoch, base64_gmsu)` so repeated Compact/Auto-Sweep/Bundle/Groove
    /// dispatches on an unchanged project skip re-serializing and re-Base64-encoding.
    static GMSU_B64_CACHE: RefCell<Option<(u64, String)>> = const { RefCell::new(None) };
}

fn cached_encode_gmsu_b64(project_epoch: u64, project: &GMSUProject) -> String {
    GMSU_B64_CACHE.with(|cache| {
        let mut slot = cache.borrow_mut();
        if let Some((cached_epoch, ref b64)) = *slot {
            if cached_epoch == project_epoch {
                return b64.clone();
            }
        }
        let b64 = encode_gmsu_b64(project);
        *slot = Some((project_epoch, b64.clone()));
        b64
    })
}

impl GmsWebStudioApp {
    pub(super) fn dispatch_bundle(&mut self, action: BundleAction, push_undo: bool) {
        if self.ui.busy_api {
            return;
        }
        self.ui.busy_api = true;
        self.ui.status_text = "Processing Audio Gear...".to_string();

        let sel_indices = if self.sel.multi_indices.is_empty() {
            self.sel.selected_idx.map(|i| vec![i])
        } else {
            Some(self.sel.multi_indices.clone())
        };
        let tick_range = if self.sel.range_end_tick > self.sel.range_start_tick {
            Some((self.sel.range_start_tick, self.sel.range_end_tick))
        } else {
            None
        };
        let collision_mode = if self.transpose_panel.unbundle_lock_inst {
            Some(if self.transpose_panel.unbundle_mode.contains("unsafe") {
                "strict_unsafe".to_string()
            } else {
                "strict_safe".to_string()
            })
        } else {
            Some(self.transpose_panel.unbundle_mode.clone())
        };

        let req = BundleRequest {
            gmsu_base64: cached_encode_gmsu_b64(self.doc.project_epoch, &self.doc.project),
            action,
            window_ticks: self.transpose_panel.bundle_win_ticks,
            selected_indices: sel_indices,
            tick_range,
            normalize_volume: true,
            dedupe_same_row: true,
            step_ticks: (self.timing_panel.q_step_ticks > 0)
                .then_some(self.timing_panel.q_step_ticks),
            quantize_mode: self.timing_panel.q_mode.clone(),
            collision_mode,
            allow_instrument_change: !self.transpose_panel.unbundle_lock_inst,
        };

        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.doc.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.bundle(&req).await {
                Ok(resp) => AppAsyncMsg::BundleOk {
                    epoch,
                    resp,
                    push_undo,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, push_undo, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    pub(super) fn dispatch_groove(&mut self) {
        if self.ui.busy_api {
            return;
        }
        self.ui.busy_api = true;
        self.ui.status_text = "Applying Timing & Human Feel...".to_string();
        let req = GrooveRequest {
            gmsu_base64: cached_encode_gmsu_b64(self.doc.project_epoch, &self.doc.project),
            step_ticks: (self.timing_panel.q_step_ticks > 0)
                .then_some(self.timing_panel.q_step_ticks),
            strength: self.timing_panel.q_groove,
            swing: self.timing_panel.q_swing,
            humanize_ticks: self.timing_panel.q_humanize,
            seed: self.timing_panel.q_seed,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.doc.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.groove(&req).await {
                Ok(resp) => AppAsyncMsg::GrooveOk { epoch, resp },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    pub(super) fn dispatch_compact(&mut self, output_format: &str, download_gmsf: bool) {
        if self.ui.busy_api {
            return;
        }
        self.ui.busy_api = true;
        let (tick_range, tick_ranges) = self.active_compact_tick_ranges();
        let scope_label = compact_scope_label(tick_range, tick_ranges.as_deref());
        self.ui.status_text = format!("Running Compact 5.1 ({output_format}){scope_label}...");
        let req = CompactRequest {
            gmsu_base64: cached_encode_gmsu_b64(self.doc.project_epoch, &self.doc.project),
            target: self.compact5.c5_target_cols as usize,
            max_passes: self.compact5.c5_max_passes as usize,
            max_loops: Some(self.compact5.c5_max_loops as usize),
            max_subpasses: self.compact5.c5_max_subpasses as usize,
            balance_bias: self.compact5.c5_balance_bias,
            balance_mode: self.compact5.c5_balance_mode.clone(),
            tempo_mode: self.compact5.c5_tempo_mode.clone(),
            gap_mode: self.compact5.c5_gap_mode.clone(),
            recalibrate_bpm: self.compact5.c5_recal_bpm,
            fallback_compaction: self.compact5.c5_fallback,
            step_ticks: (self.timing_panel.q_step_ticks > 0)
                .then_some(self.timing_panel.q_step_ticks),
            output_format: output_format.to_string(),
            groove_strength: self.timing_panel.q_groove,
            swing: self.timing_panel.q_swing,
            humanize_ticks: self.timing_panel.q_humanize,
            tick_range,
            tick_ranges,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.doc.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.compact(&req).await {
                Ok(resp) => AppAsyncMsg::CompactOk {
                    epoch,
                    resp,
                    download_gmsf,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, download_gmsf, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    pub(super) fn dispatch_auto_sweep(&mut self, output_format: &str, download_gmsf: bool) {
        if self.ui.busy_api {
            return;
        }
        self.ui.busy_api = true;
        let (tick_range, tick_ranges) = self.active_compact_tick_ranges();
        let scope_label = compact_scope_label(tick_range, tick_ranges.as_deref());
        self.ui.status_text =
            format!("Running 6-combo Compact 5.1 Auto-Sweep ({output_format}){scope_label}...");
        let req = AutoSweepRequest {
            gmsu_base64: cached_encode_gmsu_b64(self.doc.project_epoch, &self.doc.project),
            target: self.compact5.c5_target_cols as usize,
            max_passes: self.compact5.c5_max_passes as usize,
            max_loops: self.compact5.c5_max_loops as usize,
            max_subpasses: self.compact5.c5_max_subpasses as usize,
            balance_bias: self.compact5.c5_balance_bias,
            balance_mode: Some(self.compact5.c5_balance_mode.clone()),
            step_ticks: (self.timing_panel.q_step_ticks > 0)
                .then_some(self.timing_panel.q_step_ticks),
            output_format: output_format.to_string(),
            groove_strength: self.timing_panel.q_groove,
            swing: self.timing_panel.q_swing,
            humanize_ticks: self.timing_panel.q_humanize,
            strict_payoff_only: self.compact5.c5_strict_payoff,
            combo_configs: None,
            tick_range,
            tick_ranges,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.doc.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.compact_auto_sweep(&req).await {
                Ok(resp) => AppAsyncMsg::AutoSweepOk {
                    epoch,
                    resp,
                    download_gmsf,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, download_gmsf, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    pub(super) fn process_inbox(&mut self, ctx: &egui::Context) {
        let msgs: Vec<AppAsyncMsg> = self.inbox.borrow_mut().drain(..).collect();
        for msg in msgs {
            match msg {
                AppAsyncMsg::BundleOk {
                    epoch,
                    resp,
                    push_undo,
                } => {
                    if epoch != self.doc.project_epoch {
                        continue;
                    }
                    self.ui.busy_api = false;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => {
                            self.stop_playback();
                            if push_undo {
                                self.push_undo();
                            }
                            self.doc.project = proj;
                            self.sel.selected_idx = None;
                            self.sel.multi_indices.clear();
                            self.mark_project_mutated();
                            self.sync_ui_from_project();
                            self.ui.status_text = resp.message;
                        }
                        Err(e) => self.ui.status_text = format!("Bundle decode error: {e}"),
                    }
                }
                AppAsyncMsg::GrooveOk { epoch, resp } => {
                    if epoch != self.doc.project_epoch {
                        continue;
                    }
                    self.ui.busy_api = false;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => {
                            self.stop_playback();
                            self.push_undo();
                            self.doc.project = proj;
                            self.sel.selected_idx = None;
                            self.sel.multi_indices.clear();
                            self.mark_project_mutated();
                            self.sync_ui_from_project();
                            self.ui.status_text = format!(
                                "Applied groove ({} boundary crossings, {} events).",
                                resp.boundary_crossings, resp.events_count
                            );
                        }
                        Err(e) => self.ui.status_text = format!("Groove decode error: {e}"),
                    }
                }
                AppAsyncMsg::CompactOk {
                    epoch,
                    resp,
                    download_gmsf,
                } => {
                    if epoch != self.doc.project_epoch {
                        continue;
                    }
                    self.ui.busy_api = false;
                    self.compact5.c5_leaderboard = vec![resp.clone()];
                    self.apply_compact_result(&resp, download_gmsf);
                }
                AppAsyncMsg::AutoSweepOk {
                    epoch,
                    resp,
                    download_gmsf,
                } => {
                    if epoch != self.doc.project_epoch {
                        continue;
                    }
                    self.ui.busy_api = false;
                    self.compact5.c5_leaderboard = resp.leaderboard.clone();
                    self.apply_compact_result(&resp.best, download_gmsf);
                }
                AppAsyncMsg::ApiErr { epoch, err } => {
                    if epoch != self.doc.project_epoch {
                        continue;
                    }
                    self.ui.busy_api = false;
                    self.ui.status_text = format!("Server error: {err}");
                }
                AppAsyncMsg::FileOpened { filename, bytes } => match bytes {
                    Ok(bytes) => self.handle_opened_bytes(filename, bytes, ctx),
                    Err(e) => self.ui.status_text = e,
                },
                AppAsyncMsg::SampleZipLoaded { filename, bytes } => match bytes {
                    Ok(bytes) => {
                        match load_custom_notes_zip(self.audio.clone(), bytes, filename.clone()) {
                            Ok((cnt, key)) => {
                                self.ui.status_text = format!(
                                    "Loaded {cnt} WAV samples from {filename} (cache {key})."
                                );
                            }
                            Err(e) => self.ui.status_text = format!("Sample pack error: {e}"),
                        }
                    }
                    Err(e) => self.ui.status_text = format!("Sample pack error: {e}"),
                },
                AppAsyncMsg::AutosaveRestored(Some(rec)) => {
                    if !self.doc.user_initialized_project
                        && self.doc.project.events.is_empty()
                        && !self.doc.is_dirty
                    {
                        if let Ok(proj) = parse_gmsu_bytes(&rec.gmsu_bytes) {
                            self.timing_panel.q_step_ticks = 0;
                            self.doc.project = proj;
                            self.doc.current_path = rec.filename;
                            self.compact5.c5_pinned_ranges.clear();
                            self.bump_project_epoch();
                            self.doc.gmsf_dirty = true;
                            self.tools.render_cache = None;
                            self.sync_ui_from_project();
                            self.ui.status_text = format!(
                                "Restored autosaved session ({}) from IndexedDB.",
                                self.doc.current_path
                            );
                        }
                    }
                }
                AppAsyncMsg::AutosaveRestored(None) => {}
                AppAsyncMsg::AutosaveErr(err) => {
                    self.ui.status_text = format!("Autosave failed: {err}");
                }
            }
        }
    }

    pub(super) fn apply_compact_result(
        &mut self,
        res: &CompactTrackResultDto,
        download_gmsf: bool,
    ) {
        self.compact5.c5_report_text = format!(
            "Mode: {} / {} | Cols: {} -> {} ({}) | BPM: {} -> {} | Loops: {} macro (-{} cols), {} micro (-{} cols), HComp (-{} cols) | Collisions: {} | Payoff: {:.2}",
            res.tempo_mode,
            res.gap_mode,
            res.orig_cols,
            res.final_cols,
            if res.fits_target { "FITS TARGET" } else { "OVER TARGET" },
            res.orig_bpm,
            res.final_bpm,
            res.macro_loops,
            res.macro_saved,
            res.micro_loops,
            res.micro_saved,
            res.hcomp_saved,
            res.collisions,
            res.payoff_score
        );

        if download_gmsf && res.output_format.eq_ignore_ascii_case("gmsf") {
            if let Ok(bytes) = crate::api::decode_bytes_b64(&res.output_base64) {
                let out_name = replace_ext(&self.doc.current_path, "GMSF");
                if let Err(e) = trigger_file_download(&out_name, &bytes, "application/octet-stream")
                {
                    self.ui.status_text = e;
                    return;
                }
                if let Ok(gmsf) = parse_gmsf_bytes(&bytes) {
                    self.apply_compacted_gmsf(gmsf);
                }
                self.ui.status_text = format!(
                    "Compressed & exported {out_name} ({} cols).",
                    res.final_cols
                );
                return;
            }
        }

        let gmsu_b64 = res.gmsu_base64.as_deref().unwrap_or(&res.output_base64);
        match decode_gmsu_b64(gmsu_b64) {
            Ok(proj) => {
                self.stop_playback();
                self.push_undo();
                self.timing_panel.q_step_ticks = 0;
                self.doc.project = proj;
                self.sel.selected_idx = None;
                self.sel.multi_indices.clear();
                self.sel.selected_gmsf_cell = None;
                self.sel.multi_gmsf_cells.clear();
                self.compact5.c5_pinned_ranges.clear();
                self.mark_project_mutated();
                self.sync_ui_from_project();
                self.sync_draw_duration_preset();
                self.ui.status_text = format!(
                    "Compact 5.1 complete: {} -> {} cols (payoff {:.2}).",
                    res.orig_cols, res.final_cols, res.payoff_score
                );
            }
            Err(e) => self.ui.status_text = format!("Compact result decode error: {e}"),
        }
    }

    pub(super) fn apply_compacted_gmsf(
        &mut self,
        gmsf: gms_core_public::codecs::gmsf_io::GMSFProject,
    ) {
        self.stop_playback();
        self.push_undo();
        self.timing_panel.q_step_ticks = 0;
        self.doc.project =
            gmsf_to_gmsu(&gmsf, self.doc.project.ppqn, self.doc.project.legacy_drums);
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.sel.selected_gmsf_cell = None;
        self.sel.multi_gmsf_cells.clear();
        self.compact5.c5_pinned_ranges.clear();
        self.mark_project_mutated();
        self.doc.gmsf_cache = Some(gmsf);
        self.doc.gmsf_dirty = false;
        self.sync_ui_from_project();
    }
}

pub(super) fn compact_scope_label(
    tick_range: Option<(u32, u32)>,
    tick_ranges: Option<&[(u32, u32)]>,
) -> String {
    match (tick_range, tick_ranges) {
        (_, Some(rs)) => format!(" ({} ranges)", rs.len()),
        (Some(_), None) => " (range)".to_string(),
        (None, None) => String::new(),
    }
}
