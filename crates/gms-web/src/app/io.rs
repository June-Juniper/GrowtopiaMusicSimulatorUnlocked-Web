//! File open/save/export, drag-and-drop file handling, and AppSettings application.

use gms_audio::export::encode_flac_mono_as_stereo_f32;
use gms_audio::render::{try_render_gmsf_grid_mono, try_render_gmsu_events_mono};
use gms_audio::riff::try_mono_f32_to_stereo_wav_bytes;
use gms_core_public::codecs::gmsf_io::{parse_gmsf_bytes, serialize_gmsf_project};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes};
use gms_core_public::codecs::smf::{gmsf_to_midi_bytes, gmsu_to_midi_bytes};
use gms_core_public::codecs::unroll::gmsf_to_gmsu;
use gms_core_public::settings::AppSettings;
use gms_renderer::sequencer::SequencerViewMode;
use gms_renderer::theme::{apply_theme, ThemeMode};

use crate::dialogs::{parse_settings_json_bytes, NewSongDialogState};
use crate::midi_import::MidiImportState;
use crate::storage::{
    open_file_picker, save_settings, trigger_file_download, MAX_PROJECT_FILE_BYTES,
    MAX_ZIP_FILE_BYTES,
};
use crate::web_audio::{load_custom_notes_zip, spawn_load_default_sample_bank};

use super::{AppAsyncMsg, GmsWebStudioApp, MAX_CLIENT_EVENTS, MAX_GMSF_CACHE_COLS};

impl GmsWebStudioApp {
    pub(super) fn handle_opened_bytes(
        &mut self,
        filename: String,
        bytes: Vec<u8>,
        ctx: &egui::Context,
    ) {
        let lower = filename.to_ascii_lowercase();
        if lower.ends_with(".mid") || lower.ends_with(".midi") {
            self.stop_playback();
            self.cancel_active_drag();
            if let Err(e) = crate::midi_import::validate_midi_bytes(&bytes) {
                self.ui.status_text = format!("Cannot open {filename}: {e}");
                return;
            }
            self.midi_import = Some(MidiImportState::open_for_file(
                filename, bytes, &self.api, ctx,
            ));
            return;
        }
        if lower.ends_with(".zip") {
            match load_custom_notes_zip(self.audio.clone(), bytes, filename.clone()) {
                Ok((cnt, key)) => {
                    self.ui.status_text = format!("Loaded {cnt} WAVs from {filename} ({key}).");
                }
                Err(e) => self.ui.status_text = format!("ZIP load error: {e}"),
            }
            return;
        }
        if lower.ends_with(".json") {
            match parse_settings_json_bytes(&bytes) {
                Ok(s) => {
                    self.apply_settings(s, ctx);
                    self.ui.status_text = format!("Imported settings from {filename}.");
                }
                Err(e) => self.ui.status_text = format!("Settings JSON error: {e}"),
            }
            return;
        }
        if lower.ends_with(".gmsf") || (bytes.len() >= 4 && &bytes[..4] == b"GMSF") {
            if bytes.len() > MAX_PROJECT_FILE_BYTES {
                self.ui.status_text = format!(
                    "Cannot open {filename}: file exceeds maximum allowed size ({} MiB).",
                    MAX_PROJECT_FILE_BYTES / (1024 * 1024)
                );
                return;
            }
            match parse_gmsf_bytes(&bytes) {
                Ok(gmsf) => {
                    if gmsf.columns > MAX_GMSF_CACHE_COLS {
                        self.ui.status_text = format!(
                            "Cannot open {filename}: {} columns exceeds maximum {MAX_GMSF_CACHE_COLS} columns.",
                            gmsf.columns
                        );
                        return;
                    }
                    let proj =
                        gmsf_to_gmsu(&gmsf, self.doc.project.ppqn, self.doc.project.legacy_drums);
                    if proj.events.len() > MAX_CLIENT_EVENTS {
                        self.ui.status_text = format!(
                            "Cannot open {filename}: {} events exceeds maximum {MAX_CLIENT_EVENTS} events.",
                            proj.events.len()
                        );
                        return;
                    }
                    self.stop_playback();
                    self.cancel_active_drag();
                    self.doc.user_initialized_project = true;
                    self.bump_project_epoch();
                    self.sel.undo_stack.clear();
                    self.sel.redo_stack.clear();
                    self.timing_panel.q_step_ticks = 0;
                    self.doc.project = proj;
                    self.doc.gmsf_cache = Some(gmsf);
                    self.doc.gmsf_dirty = false;
                    self.doc.current_path = filename.clone();
                    self.sel.selected_idx = None;
                    self.sel.multi_indices.clear();
                    self.sel.selected_gmsf_cell = None;
                    self.sel.multi_gmsf_cells.clear();
                    self.compact5.c5_leaderboard.clear();
                    self.compact5.c5_pinned_ranges.clear();
                    self.tools.vp.current_page = 0;
                    self.tools.vp.scroll_x_units = 0.0;
                    self.tools.vp.view_mode = SequencerViewMode::Gmsf;
                    self.doc.is_dirty = false;
                    self.tools.render_cache = None;
                    self.sync_ui_from_project();
                    let st = self.active_step_ticks().max(1);
                    self.sel.range_start_tick = 0;
                    self.sel.range_end_tick =
                        self.doc.project.duration_ticks.min(st.saturating_mul(16));
                    self.ui.autosave_pending = true;
                    self.ui.status_text = format!("Opened GMSF sheet: {filename}");
                }
                Err(e) => self.ui.status_text = format!("Failed to open GMSF: {e}"),
            }
            return;
        }
        // Default: try .gmsu
        if bytes.len() > MAX_PROJECT_FILE_BYTES {
            self.ui.status_text = format!(
                "Cannot open {filename}: file exceeds maximum allowed size ({} MiB).",
                MAX_PROJECT_FILE_BYTES / (1024 * 1024)
            );
            return;
        }
        match parse_gmsu_bytes(&bytes) {
            Ok(proj) => {
                if proj.events.len() > MAX_CLIENT_EVENTS {
                    self.ui.status_text = format!(
                        "Cannot open {filename}: {} events exceeds maximum {MAX_CLIENT_EVENTS} events.",
                        proj.events.len()
                    );
                    return;
                }
                self.stop_playback();
                self.cancel_active_drag();
                self.doc.user_initialized_project = true;
                self.bump_project_epoch();
                self.sel.undo_stack.clear();
                self.sel.redo_stack.clear();
                self.timing_panel.q_step_ticks = 0;
                self.doc.project = proj;
                self.doc.current_path = filename.clone();
                self.sel.selected_idx = None;
                self.sel.multi_indices.clear();
                self.sel.selected_gmsf_cell = None;
                self.sel.multi_gmsf_cells.clear();
                self.compact5.c5_leaderboard.clear();
                self.compact5.c5_pinned_ranges.clear();
                self.tools.vp.current_page = 0;
                self.tools.vp.scroll_x_units = 0.0;
                self.tools.vp.view_mode = SequencerViewMode::Gmsu;
                self.doc.is_dirty = false;
                self.doc.gmsf_dirty = true;
                self.tools.render_cache = None;
                self.sync_ui_from_project();
                let st = self.active_step_ticks().max(1);
                self.sel.range_start_tick = 0;
                self.sel.range_end_tick =
                    self.doc.project.duration_ticks.min(st.saturating_mul(16));
                self.ui.autosave_pending = true;
                self.ui.status_text = format!("Opened GMSU project: {filename}");
            }
            Err(e) => self.ui.status_text = format!("Failed to open {filename}: {e}"),
        }
    }

    pub(super) fn trigger_open_file_dialog(&mut self, ctx: &egui::Context) {
        self.dialogs.tutorial.mark_open_file_used();
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(
            ".gmsu,.gmsf,.mid,.midi,.zip,.json",
            MAX_ZIP_FILE_BYTES,
            move |filename, bytes| {
                inbox
                    .borrow_mut()
                    .push(AppAsyncMsg::FileOpened { filename, bytes });
                ctx_c.request_repaint();
            },
        );
    }

    pub(super) fn trigger_open_sample_zip_dialog(&self, ctx: &egui::Context) {
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(".zip", MAX_ZIP_FILE_BYTES, move |filename, bytes| {
            inbox
                .borrow_mut()
                .push(AppAsyncMsg::SampleZipLoaded { filename, bytes });
            ctx_c.request_repaint();
        });
    }

    pub(super) fn action_save_gmsu(&mut self) {
        let bytes = serialize_gmsu_bytes(&self.doc.project);
        self.dialogs.tutorial.mark_export_or_save_used();
        let fname = replace_ext(&self.doc.current_path, "gmsu");
        match trigger_file_download(&fname, &bytes, "application/octet-stream") {
            Ok(()) => {
                self.doc.is_dirty = false;
                self.ui.status_text = format!("Downloaded {fname} ({} bytes).", bytes.len());
            }
            Err(e) => self.ui.status_text = e,
        }
    }

    pub(super) fn action_export_gmsf(&mut self) {
        let gmsf = match self.ensure_gmsf_cache() {
            Ok(g) => g.clone(),
            Err(msg) => {
                self.ui.status_text = format!("GMSF export error: {msg}");
                return;
            }
        };
        match serialize_gmsf_project(&gmsf) {
            Ok(bytes) => {
                self.dialogs.tutorial.mark_export_or_save_used();
                let fname = replace_ext(&self.doc.current_path, "GMSF");
                match trigger_file_download(&fname, &bytes, "application/octet-stream") {
                    Ok(()) => {
                        self.ui.status_text = format!("Exported {fname} ({} cols).", gmsf.columns)
                    }
                    Err(e) => self.ui.status_text = e,
                }
            }
            Err(e) => self.ui.status_text = format!("GMSF export error: {e}"),
        }
    }

    pub(super) fn action_export_midi(&mut self) {
        let st = self.active_step_ticks();
        let res = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => gmsu_to_midi_bytes(&self.doc.project, Some(st), true, None),
            SequencerViewMode::Gmsf => match self.ensure_gmsf_cache() {
                Ok(gmsf) => {
                    let gmsf = gmsf.clone();
                    gmsf_to_midi_bytes(
                        &gmsf,
                        self.doc.project.ppqn,
                        self.doc.project.legacy_drums,
                        true,
                    )
                }
                Err(msg) => {
                    self.ui.status_text = format!("MIDI export failed: {msg}");
                    return;
                }
            },
        };
        match res {
            Ok(bytes) => {
                self.dialogs.tutorial.mark_export_or_save_used();
                let fname = replace_ext(&self.doc.current_path, "mid");
                match trigger_file_download(&fname, &bytes, "audio/midi") {
                    Ok(()) => {
                        self.ui.status_text =
                            format!("Exported MIDI {fname} ({} bytes).", bytes.len())
                    }
                    Err(e) => self.ui.status_text = e,
                }
            }
            Err(e) => self.ui.status_text = format!("MIDI export failed: {e}"),
        }
    }

    pub(super) fn action_export_audio(&mut self, is_flac: bool) {
        let st = self.active_step_ticks();
        let (mono, sr) = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => {
                let eng = self.audio.borrow();
                let r = match try_render_gmsu_events_mono(
                    &self.doc.project,
                    &eng.bank,
                    0,
                    None,
                    Some(st),
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        self.ui.status_text = format!("Audio export failed: {e}");
                        return;
                    }
                };
                (r.mono, r.sample_rate)
            }
            SequencerViewMode::Gmsf => {
                let gmsf = match self.ensure_gmsf_cache() {
                    Ok(g) => g.clone(),
                    Err(msg) => {
                        self.ui.status_text = format!("Audio export failed: {msg}");
                        return;
                    }
                };
                let eng = self.audio.borrow();
                let r = match try_render_gmsf_grid_mono(&gmsf, &eng.bank, 0) {
                    Ok(r) => r,
                    Err(e) => {
                        self.ui.status_text = format!("Audio export failed: {e}");
                        return;
                    }
                };
                (r.mono, r.sample_rate)
            }
        };

        let encoded = if is_flac {
            encode_flac_mono_as_stereo_f32(&mono, sr)
        } else {
            try_mono_f32_to_stereo_wav_bytes(&mono, sr)
        };
        let ext = if is_flac { "flac" } else { "wav" };
        let mime = if is_flac { "audio/flac" } else { "audio/wav" };
        match encoded {
            Ok(bytes) => {
                self.dialogs.tutorial.mark_export_or_save_used();
                let fname = replace_ext(&self.doc.current_path, ext);
                match trigger_file_download(&fname, &bytes, mime) {
                    Ok(()) => {
                        self.ui.status_text = format!("Exported {fname} ({} bytes).", bytes.len())
                    }
                    Err(e) => self.ui.status_text = e,
                }
            }
            Err(e) => self.ui.status_text = format!("Audio export failed: {e}"),
        }
    }

    pub(super) fn apply_settings(&mut self, mut s: AppSettings, ctx: &egui::Context) {
        s.validate();
        self.settings = s.clone();
        let save_err = save_settings(&self.settings).err();

        let theme = if s.ui.theme.eq_ignore_ascii_case("light") {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.tools.vp.theme = theme;
        apply_theme(ctx, theme);
        self.ui.last_theme_applied = Some(theme);

        self.tools.vp.square_grid = s.ui.square_grid;
        self.tools.vp.row_height = s.ui.row_height as f32;
        self.tools.vp.pixels_per_col = s.ui.pixels_per_col as f32;
        self.tools.vp.page_mode_100 = s.ui.page_mode_100;
        self.tools.vp.show_gpu_hud = s.gpu.overlay;
        self.tools.snap_to_grid = s.ui.snap_to_grid;
        self.tools.snap_division = s.ui.snap_division.clone();
        self.tools.draw_dur_preset = s.ui.draw_dur_preset.clone();
        self.tools.audition_on_click = s.ui.audition_on_click;
        self.playback.loop_playback = s.ui.loop_playback;
        self.doc.world_limit = s.project_defaults.world_limit.clamp(1, 100_000);
        if !self.dialogs.new_song.open {
            self.dialogs.new_song = NewSongDialogState::from_settings(&s);
        }

        let quantizer_changed = self.timing_panel.q_step_ticks != s.quantizer.step_ticks
            || self.timing_panel.q_mode != s.quantizer.quant_mode
            || self.timing_panel.q_sustain_roll != s.project_defaults.sustain_roll
            || self.timing_panel.q_empty_repeats != s.quantizer.compress_empty_repeats;

        self.timing_panel.q_step_ticks = s.quantizer.step_ticks;
        self.timing_panel.q_groove = s.quantizer.groove_q;
        self.timing_panel.q_swing = s.quantizer.swing;
        self.timing_panel.q_humanize = s.quantizer.humanize_ticks as i32;
        self.timing_panel.q_seed = s.quantizer.seed.max(1) as u32;
        self.timing_panel.q_mode = s.quantizer.quant_mode.clone();
        self.timing_panel.q_sustain_roll = s.project_defaults.sustain_roll.clone();
        self.timing_panel.q_empty_repeats = s.quantizer.compress_empty_repeats;
        self.transpose_panel.unbundle_lock_inst = s.quantizer.unbundle_lock_instrument;

        if quantizer_changed {
            self.doc.gmsf_dirty = true;
            self.doc.gmsf_col_map = None;
            self.doc.cols_cache_valid = false;
            self.note_panel.ui_total_cols = self.total_project_cols();
        }

        self.compact5.c5_target_cols = s.compact5.target_cols;
        self.compact5.c5_max_passes = s.compact5.max_passes;
        self.compact5.c5_max_loops = s.compact5.max_loops;
        self.compact5.c5_max_subpasses = s.compact5.max_subpasses;
        self.compact5.c5_tempo_mode = s.compact5.tempo_mode.clone();
        self.compact5.c5_gap_mode = s.compact5.gap_mode.clone();
        self.compact5.c5_balance_mode = s.compact5.balance_mode.clone();
        self.compact5.c5_balance_bias = s.compact5.balance_bias;
        self.compact5.c5_recal_bpm = s.compact5.recalibrate_bpm;
        self.compact5.c5_fallback = s.compact5.fallback_compaction;
        self.compact5.c5_strict_payoff = s.compact5.strict_payoff;

        let sr_changed = self.audio.borrow().sample_rate != s.audio.sample_rate;
        if sr_changed {
            self.audio.borrow_mut().set_sample_rate(s.audio.sample_rate);
            spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
        }

        self.sync_snap_division();
        self.sync_draw_duration_preset();
        self.tools.render_cache = None;
        self.ui.status_text = match save_err {
            Some(e) => format!("Preferences applied, but save failed: {e}"),
            None => "Preferences saved & applied.".to_string(),
        };
    }

    pub(super) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(bytes) = file.bytes {
                let name = if file.name.is_empty() {
                    "dropped_file".to_string()
                } else {
                    file.name
                };
                self.handle_opened_bytes(name, bytes.to_vec(), ctx);
            }
        }
    }
}

pub(super) fn replace_ext(path: &str, new_ext: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or("untitled");
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    format!("{stem}.{new_ext}")
}
