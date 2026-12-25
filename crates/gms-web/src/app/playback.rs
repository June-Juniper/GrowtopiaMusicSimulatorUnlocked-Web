//! Web Audio playback orchestration, playhead tracking, and click auditioning.

use gms_audio::render::{try_render_gmsf_grid_mono, try_render_gmsu_events_mono_with_timeline};
use gms_core_public::codecs::unroll::{
    build_unrolled_tempo_project, compute_unrolled_gmsu_span_sec,
};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::ID_AUDIO_GEAR;
use gms_renderer::sequencer::SequencerViewMode;

use super::GmsWebStudioApp;

impl GmsWebStudioApp {
    pub(super) fn start_playback(&mut self, from_range: bool) {
        let st = self.active_step_ticks().max(1);
        let mut eng = self.audio.borrow_mut();
        eng.resume_on_gesture();

        match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => {
                let start_tick = if from_range {
                    self.sel.range_start_tick
                } else {
                    0
                };
                let end_tick = if from_range && self.sel.range_end_tick > self.sel.range_start_tick
                {
                    Some(self.sel.range_end_tick)
                } else {
                    None
                };
                let (rendered, col_timeline) = match try_render_gmsu_events_mono_with_timeline(
                    &self.doc.project,
                    &eng.bank,
                    start_tick,
                    end_tick,
                    Some(st),
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        self.ui.status_text = format!("Playback error: {e}");
                        return;
                    }
                };
                let (origin_sec, span_sec, unrolled_tempo_proj) = if col_timeline.is_empty() {
                    let o_sec = self.doc.project.tick_to_seconds(start_tick as f64);
                    let s_sec = if let Some(et) = end_tick {
                        (self.doc.project.tick_to_seconds(et as f64) - o_sec).max(0.1)
                    } else {
                        (self.doc.project.duration_seconds() - o_sec).max(0.25)
                    };
                    (o_sec, s_sec, None)
                } else {
                    let u_proj = build_unrolled_tempo_project(&self.doc.project, &col_timeline, st);
                    let (o_sec, s_sec) = compute_unrolled_gmsu_span_sec(
                        &u_proj,
                        &col_timeline,
                        st,
                        start_tick,
                        rendered.duration_seconds,
                        from_range,
                    );
                    (o_sec, s_sec, Some(u_proj))
                };
                self.playback.playback_timeline_cols = col_timeline;
                self.playback.playback_unrolled_tempo_proj = unrolled_tempo_proj;
                self.playback.playback_step_ticks = st;
                match eng.play_mono_f32(
                    &rendered.mono,
                    rendered.sample_rate,
                    origin_sec,
                    self.playback.loop_playback,
                    span_sec,
                    from_range,
                ) {
                    Ok(()) => {
                        self.ui.status_text = if from_range {
                            format!(
                                "Playing range [{start_tick}..{}]...",
                                end_tick.unwrap_or(self.doc.project.duration_ticks)
                            )
                        } else {
                            format!("Playing GMSU ({:.1}s)...", span_sec)
                        };
                    }
                    Err(e) => self.ui.status_text = format!("Playback error: {e}"),
                }
            }
            SequencerViewMode::Gmsf => {
                drop(eng);
                let mut gmsf = match self.ensure_gmsf_cache() {
                    Ok(g) => g.clone(),
                    Err(msg) => {
                        self.ui.status_text = format!("Playback error: {msg}");
                        return;
                    }
                };
                let col_map = self.doc.gmsf_col_map.as_ref();
                let start_col = if from_range {
                    let src_start = (self.sel.range_start_tick / st) as usize;
                    let mapped = col_map.map_or(src_start, |m| m.source_to_compressed(src_start));
                    mapped.min(gmsf.columns.saturating_sub(1))
                } else {
                    0
                };
                if from_range && self.sel.range_end_tick > self.sel.range_start_tick {
                    let src_start = (self.sel.range_start_tick / st) as usize;
                    let src_end_excl = self.sel.range_end_tick.div_ceil(st) as usize;
                    let mapped_end_excl = match col_map {
                        Some(m) => m.source_range_to_compressed_excl(src_start, src_end_excl).1,
                        None => src_end_excl,
                    };
                    let end_col_excl = mapped_end_excl
                        .clamp(start_col + 1, gmsf.columns.max(start_col + 1))
                        .min(gmsf.columns);
                    gmsf.columns = end_col_excl;
                    for row in &mut gmsf.grid {
                        row.truncate(end_col_excl);
                    }
                }
                let mut eng = self.audio.borrow_mut();
                let rendered = match try_render_gmsf_grid_mono(&gmsf, &eng.bank, start_col) {
                    Ok(r) => r,
                    Err(e) => {
                        self.ui.status_text = format!("Playback error: {e}");
                        return;
                    }
                };
                let sec_per_step = 15.0 / gmsf.bpm.clamp(1, 1000) as f64;
                let min_span = if from_range { 0.05 } else { 0.25 };
                let span_sec = (rendered.col_timeline.len() as f64 * sec_per_step).max(min_span);
                self.doc.gmsf_playback_bpm = gmsf.bpm.clamp(1, 1000);
                self.playback.playback_timeline_cols = rendered.col_timeline;
                self.playback.playback_unrolled_tempo_proj = None;
                match eng.play_mono_f32(
                    &rendered.mono,
                    rendered.sample_rate,
                    0.0,
                    self.playback.loop_playback,
                    span_sec,
                    from_range,
                ) {
                    Ok(()) => {
                        self.ui.status_text = if from_range {
                            format!(
                                "Playing 14-Row GMSF range [step {}..{}]...",
                                start_col + 1,
                                gmsf.columns
                            )
                        } else {
                            format!("Playing 14-Row GMSF sheet from step {}...", start_col + 1)
                        };
                    }
                    Err(e) => self.ui.status_text = format!("Playback error: {e}"),
                }
            }
        }
    }

    pub(super) fn stop_playback(&mut self) {
        self.audio.borrow_mut().stop();
        self.tools.vp.playhead_unit = None;
        self.playback.playback_timeline_cols.clear();
        self.playback.playback_unrolled_tempo_proj = None;
        self.ui.status_text = "Playback stopped.".to_string();
    }

    pub(super) fn toggle_playback(&mut self) {
        if self.audio.borrow().is_playing() {
            self.stop_playback();
        } else {
            self.start_playback(false);
        }
    }

    pub(super) fn update_playhead(&mut self, ctx: &egui::Context) {
        if self.midi_import.is_some() {
            self.tools.vp.playhead_unit = None;
            return;
        }
        let song_sec_opt = self.audio.borrow_mut().poll_song_seconds();
        if let Some(sec) = song_sec_opt {
            let playhead_unit = match self.tools.vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let tick = resolve_gmsu_playhead_tick(
                        &self.doc.project,
                        self.playback.playback_unrolled_tempo_proj.as_ref(),
                        &self.playback.playback_timeline_cols,
                        self.playback.playback_step_ticks,
                        sec,
                    );
                    self.tools.vp.playhead_unit = Some(tick);
                    tick
                }
                SequencerViewMode::Gmsf => {
                    let bpm = self.doc.gmsf_playback_bpm.clamp(1, 1000) as f64;
                    let sec_per_step = 15.0 / bpm;
                    let step_pos = (sec / sec_per_step).max(0.0);
                    let idx = (step_pos as usize)
                        .min(self.playback.playback_timeline_cols.len().saturating_sub(1));
                    let col = self
                        .playback
                        .playback_timeline_cols
                        .get(idx)
                        .copied()
                        .unwrap_or(step_pos as usize);
                    self.tools.vp.playhead_unit = Some(col as f32);
                    col as f32
                }
            };

            if self.playback.auto_scroll_playback {
                let st = self.active_step_ticks().max(1) as f32;
                let units_per_col = match self.tools.vp.view_mode {
                    SequencerViewMode::Gmsu => st,
                    SequencerViewMode::Gmsf => 1.0,
                };
                if self.tools.vp.page_mode_100 {
                    let page_size = self.tools.vp.page_size_cols.max(1);
                    let col = (playhead_unit / units_per_col).max(0.0) as u32;
                    let target_page = col / page_size;
                    if self.tools.vp.current_page != target_page {
                        self.tools.vp.current_page = target_page;
                        self.tools.vp.scroll_x_units =
                            target_page.saturating_mul(page_size) as f32 * units_per_col;
                        self.tools.render_cache = None;
                    }
                } else {
                    let grid_w =
                        (self.ui.last_viewport_width - self.tools.vp.sidebar_width).max(120.0);
                    let ppc = self.tools.vp.pixels_per_col.max(4.0);
                    let visible_units = (grid_w / ppc) * units_per_col;
                    if playhead_unit < self.tools.vp.scroll_x_units
                        || playhead_unit > self.tools.vp.scroll_x_units + visible_units * 0.82
                    {
                        self.tools.vp.scroll_x_units =
                            (playhead_unit - visible_units * 0.18).max(0.0);
                    }
                }
            }
            ctx.request_repaint();
        } else if self.tools.vp.playhead_unit.is_some() {
            self.tools.vp.playhead_unit = None;
        }
    }

    pub(super) fn audition_event(&mut self, ev: &GMSUEvent) {
        if !self.tools.audition_on_click {
            return;
        }
        let mut eng = self.audio.borrow_mut();
        eng.resume_on_gesture();
        let gd = if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            Some(ev.gear_data.as_slice())
        } else {
            None
        };
        let st = self.active_step_ticks();
        let spt = (60.0 / self.doc.project.bpm.max(1) as f64) / self.doc.project.ppqn.max(1) as f64;
        eng.audition_cell(
            ev.note_id,
            ev.row_y,
            ev.vol_pct,
            gd,
            Some(ev.duration_ticks),
            Some(st),
            Some(spt),
        );
    }
}

pub(super) fn resolve_gmsu_playhead_tick(
    project: &GMSUProject,
    unrolled_tempo_proj: Option<&GMSUProject>,
    playback_timeline_cols: &[usize],
    playback_step_ticks: u32,
    sec: f64,
) -> f32 {
    if !playback_timeline_cols.is_empty() {
        if let Some(u_proj) = unrolled_tempo_proj {
            let unrolled_tick = u_proj.seconds_to_tick(sec);
            let st = playback_step_ticks.max(1) as f64;
            let origin_tick = playback_timeline_cols[0] as f64 * st;
            let rel_tick = (unrolled_tick - origin_tick).max(0.0);
            let step_pos = rel_tick / st;
            let raw_step = step_pos.floor() as usize;
            let last_idx = playback_timeline_cols.len() - 1;
            let (col, frac) = if raw_step >= playback_timeline_cols.len() {
                (playback_timeline_cols[last_idx], 1.0)
            } else {
                (
                    playback_timeline_cols[raw_step],
                    (step_pos - raw_step as f64).clamp(0.0, 1.0),
                )
            };
            return ((col as f64 + frac) * st) as f32;
        }
    }
    project.seconds_to_tick(sec) as f32
}
