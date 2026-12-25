//! Project grid/snap synchronization, undo/redo history, GMSF cache, and render batch building.

use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{MAX_GEAR_SLOTS, STAFF_ROWS};
use gms_renderer::sequencer::{SequencerRenderData, SequencerViewMode};

use super::projection::build_gmsf_grid_with_col_map_opts;
use super::{
    ArcRenderCache, DocumentSpatialIndex, DocumentState, DragOperation, EditorToolState,
    GmsWebStudioApp, NoteSongPanelState, TimingGridPanelState, UndoEntry, UndoSnapshot,
    LARGE_PROJECT_UNDO_THRESHOLD, MAX_LARGE_UNDO_DEPTH, MAX_UNDO_DEPTH,
};

pub(super) const SPATIAL_INDEX_THRESHOLD: usize = 256;

fn active_step_ticks_from(project: &GMSUProject, q_step_ticks: u32) -> u32 {
    let ov = (q_step_ticks > 0).then_some(q_step_ticks);
    resolve_project_step_ticks(project, ov).max(1)
}

fn compute_total_project_cols(project: &GMSUProject, st: u32) -> u32 {
    let max_ev_t = project
        .events
        .iter()
        .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
        .max()
        .unwrap_or(0);
    let max_t = project.duration_ticks.max(max_ev_t);
    max_t.div_ceil(st.max(1)).max(1)
}

pub(super) fn total_project_cols_cached(doc: &mut DocumentState, st: u32) -> u32 {
    let st = st.max(1);
    if doc.cols_cache_valid && doc.cached_step_ticks == st {
        return doc.cached_total_cols;
    }
    let cols = compute_total_project_cols(&doc.project, st);
    doc.cached_total_cols = cols;
    doc.cached_step_ticks = st;
    doc.cols_cache_valid = true;
    cols
}

pub(super) fn ensure_gmsf_cache_for<'a>(
    doc: &'a mut DocumentState,
    timing: &TimingGridPanelState,
) -> Result<&'a GMSFProject, String> {
    if doc.gmsf_dirty || doc.gmsf_cache.is_none() {
        let st = active_step_ticks_from(&doc.project, timing.q_step_ticks);
        let cols = total_project_cols_cached(doc, st);
        let (gmsf, col_map) = build_gmsf_grid_with_col_map_opts(
            &doc.project,
            st,
            cols,
            &timing.q_mode,
            &timing.q_sustain_roll,
            timing.q_empty_repeats,
        )?;
        doc.gmsf_cache = Some(gmsf);
        doc.gmsf_col_map = col_map;
        doc.gmsf_dirty = false;
    }
    Ok(doc.gmsf_cache.as_ref().unwrap())
}

pub(super) fn ensure_spatial_index_for(doc: &mut DocumentState) -> Option<&DocumentSpatialIndex> {
    let ev_len = doc.project.events.len();
    if ev_len <= SPATIAL_INDEX_THRESHOLD {
        return None;
    }
    let needs_rebuild = match doc.spatial_index {
        Some(ref idx) => idx.built_epoch != doc.project_epoch || idx.built_len != ev_len,
        None => true,
    };
    if needs_rebuild {
        let mut rows: [Vec<usize>; STAFF_ROWS] = std::array::from_fn(|_| Vec::new());
        let mut row_max_dur = [0u32; STAFF_ROWS];
        let events = &doc.project.events;
        for (idx, ev) in events.iter().enumerate() {
            let r = ev.row_y as usize;
            if r < STAFF_ROWS {
                rows[r].push(idx);
                let dur = ev.duration_ticks.max(1);
                if dur > row_max_dur[r] {
                    row_max_dur[r] = dur;
                }
            }
        }
        for row in &mut rows {
            row.sort_unstable_by_key(|&i| (events[i].tick, i));
        }
        doc.spatial_index = Some(DocumentSpatialIndex {
            rows,
            row_max_dur,
            built_epoch: doc.project_epoch,
            built_len: ev_len,
        });
    }
    doc.spatial_index.as_ref()
}

pub(super) fn mark_project_mutated_fields(
    doc: &mut DocumentState,
    tools: &mut EditorToolState,
    note_panel: &mut NoteSongPanelState,
    timing: &TimingGridPanelState,
    busy_api: &mut bool,
) {
    doc.user_initialized_project = true;
    doc.project_epoch = doc.project_epoch.wrapping_add(1);
    *busy_api = false;
    doc.is_dirty = true;
    doc.gmsf_dirty = true;
    doc.gmsf_col_map = None;
    doc.cols_cache_valid = false;
    doc.spatial_index = None;
    tools.render_cache = None;
    let st = active_step_ticks_from(&doc.project, timing.q_step_ticks);
    note_panel.ui_total_cols = total_project_cols_cached(doc, st);
}

impl GmsWebStudioApp {
    pub(super) fn active_step_ticks(&self) -> u32 {
        active_step_ticks_from(&self.doc.project, self.timing_panel.q_step_ticks)
    }

    pub(super) fn total_project_cols(&mut self) -> u32 {
        let st = self.active_step_ticks();
        total_project_cols_cached(&mut self.doc, st)
    }

    pub(super) fn snap_tick(&self, raw_tick: i64) -> u32 {
        let t = raw_tick.max(0) as u32;
        if !self.tools.snap_to_grid {
            return t;
        }
        let div = self.tools.vp.snap_step_ticks.max(1);
        (t / div) * div
    }

    pub(super) fn sync_snap_division(&mut self) {
        let st = self.active_step_ticks().max(1);
        let ppqn = self.doc.project.ppqn.max(1) as u32;
        self.tools.vp.step_ticks = st;
        self.tools.vp.snap_step_ticks =
            if !self.tools.snap_to_grid || self.tools.snap_division.starts_with("Free") {
                1
            } else if self.tools.snap_division.starts_with("1/64") {
                (ppqn / 16).max(1)
            } else if self.tools.snap_division.starts_with("1/32") {
                (ppqn / 8).max(1)
            } else if self.tools.snap_division.starts_with("1/24") {
                (ppqn / 6).max(1)
            } else if self.tools.snap_division.starts_with("1/8") {
                (ppqn / 2).max(1)
            } else if self.tools.snap_division.starts_with("1/4") {
                ppqn
            } else {
                st
            };
        self.tools.vp.sync_square_grid();
    }

    pub(super) fn sync_draw_duration_preset(&mut self) {
        let st = self.active_step_ticks().max(1);
        let ppqn = self.doc.project.ppqn.max(1) as u32;
        self.tools.vp.draw_duration_ticks = if self.tools.draw_dur_preset.starts_with("1/64") {
            (ppqn / 16).max(1)
        } else if self.tools.draw_dur_preset.starts_with("1/32") {
            (ppqn / 8).max(1)
        } else if self.tools.draw_dur_preset.starts_with("1/8") {
            (ppqn / 2).max(1)
        } else if self.tools.draw_dur_preset.starts_with("1/4") {
            ppqn
        } else if self.tools.draw_dur_preset.starts_with("1/2") {
            ppqn * 2
        } else if self.tools.draw_dur_preset.starts_with("1 Bar") {
            ppqn * 4
        } else if self.tools.draw_dur_preset.starts_with("2 Bars") {
            ppqn * 8
        } else {
            st
        };
    }

    pub(super) fn sync_ui_from_project(&mut self) {
        self.doc.cols_cache_valid = false;
        self.doc.spatial_index = None;
        if self.doc.gmsf_dirty {
            self.doc.gmsf_col_map = None;
        }
        self.note_panel.ui_bpm = self.doc.project.bpm;
        self.note_panel.ui_ppqn = self.doc.project.ppqn;
        self.note_panel.ui_vel_tol = self.doc.project.vel_tolerance;
        self.note_panel.ui_total_cols = self.total_project_cols();
        self.note_panel.ui_fold_oct = self.doc.project.fold_octave;
        self.note_panel.ui_legacy_drums = self.doc.project.legacy_drums;
        self.sync_snap_division();
        self.sync_selected_inspector();
    }

    pub(super) fn sync_selected_inspector(&mut self) {
        if let Some(idx) = self.sel.selected_idx {
            if let Some(ev) = self.doc.project.events.get(idx) {
                self.note_panel.ev_tick = ev.tick;
                self.note_panel.ev_dur = ev.duration_ticks;
                self.note_panel.ev_nid = ev.note_id;
                self.note_panel.ev_row = ev.row_y;
                self.note_panel.ev_vol = ev.vol_pct;
                self.note_panel.ev_midi = ev.raw_midi;
                for s in 0..MAX_GEAR_SLOTS {
                    let sub_id = ev.gear_data[s * 2];
                    let sub_row = ev.gear_data[s * 2 + 1].min((STAFF_ROWS - 1) as u8);
                    self.note_panel.gear_slots[s] = if is_musical_note_id(sub_id) {
                        (sub_id, sub_row)
                    } else {
                        (0, 0)
                    };
                }
                self.note_panel.gear_vol = ev.vol_pct;
            }
        }
    }

    pub(super) fn max_undo_depth(&self) -> usize {
        if self.doc.project.events.len() > LARGE_PROJECT_UNDO_THRESHOLD {
            MAX_LARGE_UNDO_DEPTH
        } else {
            MAX_UNDO_DEPTH
        }
    }

    pub(crate) fn cancel_active_drag(&mut self) {
        self.sel.drag_op = DragOperation::None;
        self.sel.pending_drag_undo = None;
        self.tools.vp.marquee_rect = None;
    }

    pub(super) fn bump_project_epoch(&mut self) {
        self.doc.project_epoch = self.doc.project_epoch.wrapping_add(1);
        self.doc.gmsf_col_map = None;
        self.ui.busy_api = false;
    }

    pub(super) fn mark_project_mutated(&mut self) {
        mark_project_mutated_fields(
            &mut self.doc,
            &mut self.tools,
            &mut self.note_panel,
            &self.timing_panel,
            &mut self.ui.busy_api,
        );
        self.ui.autosave_pending = true;
    }

    pub(super) fn capture_undo_snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            project: self.doc.project.clone(),
            selected_idx: self.sel.selected_idx,
            multi_indices: self.sel.multi_indices.clone(),
            range_start_tick: self.sel.range_start_tick,
            range_end_tick: self.sel.range_end_tick,
            c5_pinned_ranges: self.compact5.c5_pinned_ranges.clone(),
        }
    }

    pub(super) fn push_undo(&mut self) {
        let snap = self.capture_undo_snapshot();
        self.push_undo_snapshot(snap);
    }

    pub(super) fn push_undo_snapshot(&mut self, snap: UndoSnapshot) {
        self.push_undo_entry(UndoEntry::FullSnapshot(Box::new(snap)));
    }

    pub(super) fn push_undo_entry(&mut self, entry: UndoEntry) {
        self.sel.undo_stack.push_back(entry);
        let cap = self.max_undo_depth();
        while self.sel.undo_stack.len() > cap {
            self.sel.undo_stack.pop_front();
        }
        self.sel.redo_stack.clear();
    }

    fn apply_undo_entry(&mut self, entry: &mut UndoEntry) {
        match entry {
            UndoEntry::FullSnapshot(snap) => {
                std::mem::swap(&mut self.doc.project, &mut snap.project);
                std::mem::swap(&mut self.sel.selected_idx, &mut snap.selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, &mut snap.multi_indices);
                std::mem::swap(&mut self.sel.range_start_tick, &mut snap.range_start_tick);
                std::mem::swap(&mut self.sel.range_end_tick, &mut snap.range_end_tick);
                std::mem::swap(
                    &mut self.compact5.c5_pinned_ranges,
                    &mut snap.c5_pinned_ranges,
                );
            }
            UndoEntry::MoveEvents {
                deltas,
                selected_idx,
                multi_indices,
            } => {
                for d in deltas.iter_mut() {
                    if let Some(ev) = self.doc.project.events.get_mut(d.idx) {
                        std::mem::swap(&mut ev.tick, &mut d.tick);
                        std::mem::swap(&mut ev.row_y, &mut d.row_y);
                        std::mem::swap(&mut ev.gear_data, &mut d.gear_data);
                        std::mem::swap(&mut ev.raw_midi, &mut d.raw_midi);
                    }
                }
                std::mem::swap(&mut self.sel.selected_idx, selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, multi_indices);
            }
            UndoEntry::ResizeEvents {
                deltas,
                selected_idx,
                multi_indices,
            } => {
                for d in deltas.iter_mut() {
                    if let Some(ev) = self.doc.project.events.get_mut(d.idx) {
                        std::mem::swap(&mut ev.duration_ticks, &mut d.duration_ticks);
                    }
                }
                std::mem::swap(&mut self.sel.selected_idx, selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, multi_indices);
            }
            UndoEntry::TailEvents {
                start_idx,
                events,
                is_undo_remove,
                duration_ticks,
                selected_idx,
                multi_indices,
            } => {
                if *is_undo_remove {
                    let s = (*start_idx).min(self.doc.project.events.len());
                    *events = self.doc.project.events.drain(s..).collect();
                    *is_undo_remove = false;
                } else {
                    self.doc.project.events.append(events);
                    *is_undo_remove = true;
                }
                std::mem::swap(&mut self.doc.project.duration_ticks, duration_ticks);
                std::mem::swap(&mut self.sel.selected_idx, selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, multi_indices);
            }
            UndoEntry::ErasedSequence {
                steps,
                is_undo_restore,
                selected_idx,
                multi_indices,
            } => {
                if *is_undo_restore {
                    for (idx, ev) in steps.iter().rev() {
                        let pos = (*idx).min(self.doc.project.events.len());
                        self.doc.project.events.insert(pos, ev.clone());
                    }
                    *is_undo_restore = false;
                } else {
                    for (idx, _) in steps.iter() {
                        if *idx < self.doc.project.events.len() {
                            self.doc.project.events.remove(*idx);
                        }
                    }
                    *is_undo_restore = true;
                }
                std::mem::swap(&mut self.sel.selected_idx, selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, multi_indices);
            }
            UndoEntry::BatchErase {
                items,
                is_undo_restore,
                selected_idx,
                multi_indices,
            } => {
                if *is_undo_restore {
                    if items.len() <= 8 {
                        for (idx, ev) in items.iter() {
                            let pos = (*idx).min(self.doc.project.events.len());
                            self.doc.project.events.insert(pos, ev.clone());
                        }
                    } else {
                        let old_len = self.doc.project.events.len();
                        let total_len = old_len + items.len();
                        let mut out = Vec::with_capacity(total_len);
                        let mut existing = self.doc.project.events.drain(..);
                        let mut item_iter = items.iter().peekable();
                        for target_idx in 0..total_len {
                            if let Some(&&(item_idx, ref item_ev)) = item_iter.peek() {
                                if item_idx == target_idx {
                                    out.push(item_ev.clone());
                                    item_iter.next();
                                    continue;
                                }
                            }
                            if let Some(ev) = existing.next() {
                                out.push(ev);
                            }
                        }
                        for (_, item_ev) in item_iter {
                            out.push(item_ev.clone());
                        }
                        drop(existing);
                        self.doc.project.events = out;
                    }
                    *is_undo_restore = false;
                } else {
                    let mut cur_idx = 0usize;
                    let mut cursor = 0usize;
                    self.doc.project.events.retain(|_| {
                        let idx = cur_idx;
                        cur_idx += 1;
                        if cursor < items.len() && items[cursor].0 == idx {
                            cursor += 1;
                            false
                        } else {
                            true
                        }
                    });
                    *is_undo_restore = true;
                }
                std::mem::swap(&mut self.sel.selected_idx, selected_idx);
                std::mem::swap(&mut self.sel.multi_indices, multi_indices);
            }
        }
    }

    pub(super) fn undo(&mut self) {
        let Some(mut entry) = self.sel.undo_stack.pop_back() else {
            self.ui.status_text = "Nothing to undo.".to_string();
            return;
        };
        self.cancel_active_drag();
        if self.audio.borrow().is_playing() {
            self.stop_playback();
        }
        self.apply_undo_entry(&mut entry);
        self.sel.redo_stack.push_back(entry);
        self.mark_project_mutated();
        self.sync_ui_from_project();
        self.ui.status_text = "Undid last edit.".to_string();
    }

    pub(super) fn redo(&mut self) {
        let Some(mut entry) = self.sel.redo_stack.pop_back() else {
            self.ui.status_text = "Nothing to redo.".to_string();
            return;
        };
        self.cancel_active_drag();
        if self.audio.borrow().is_playing() {
            self.stop_playback();
        }
        self.apply_undo_entry(&mut entry);
        self.sel.undo_stack.push_back(entry);
        self.mark_project_mutated();
        self.sync_ui_from_project();
        self.ui.status_text = "Redid edit.".to_string();
    }

    /// Builds a direct quantized 14xW GMSF view snapshot from `self.doc.project` when `gmsf_dirty`.
    pub(super) fn ensure_gmsf_cache(&mut self) -> Result<&GMSFProject, String> {
        ensure_gmsf_cache_for(&mut self.doc, &self.timing_panel)
    }

    pub(super) fn build_render_data(&mut self) -> ArcRenderCache {
        if let Some(ref cached) = self.tools.render_cache {
            return cached.clone();
        }
        let st = self.active_step_ticks().max(1);
        let total_cols = self.total_project_cols();
        let mut range_start_col = self.sel.range_start_tick / st;
        let mut range_end_col = self
            .sel
            .range_end_tick
            .div_ceil(st)
            .max(range_start_col + 1);

        let mut data = if self.tools.vp.view_mode == SequencerViewMode::Gmsf {
            let mut d = SequencerRenderData {
                total_project_cols: total_cols,
                legacy_drums: self.doc.project.legacy_drums,
                ..Default::default()
            };
            match ensure_gmsf_cache_for(&mut self.doc, &self.timing_panel) {
                Ok(_) => {
                    let gmsf = self.doc.gmsf_cache.as_ref().unwrap();
                    let col_map = self.doc.gmsf_col_map.as_ref();
                    let mapped_sel = self.sel.selected_gmsf_cell.map(|(r, c)| {
                        let mapped_c = col_map
                            .map(|m| m.source_to_compressed(c as usize) as u32)
                            .unwrap_or(c);
                        (r, mapped_c)
                    });
                    let mapped_multi: Vec<(u8, u32)> = if let Some(m) = col_map {
                        self.sel
                            .multi_gmsf_cells
                            .iter()
                            .map(|&(r, c)| (r, m.source_to_compressed(c as usize) as u32))
                            .collect()
                    } else {
                        self.sel.multi_gmsf_cells.clone()
                    };
                    if let Some(m) = col_map {
                        let (mapped_start, mapped_end) = m.source_range_to_compressed_excl(
                            range_start_col as usize,
                            range_end_col as usize,
                        );
                        range_start_col = mapped_start as u32;
                        range_end_col = mapped_end as u32;
                    }
                    d.total_project_cols = gmsf.columns as u32;
                    d.populate_from_gmsf(gmsf, mapped_sel, &mapped_multi);
                    d
                }
                Err(msg) => {
                    self.tools.vp.view_mode = SequencerViewMode::Gmsu;
                    self.ui.status_text = msg;
                    SequencerRenderData::from_gmsu_project(
                        &self.doc.project,
                        self.sel.selected_idx,
                        &self.sel.multi_indices,
                        Some(st),
                    )
                }
            }
        } else {
            SequencerRenderData::from_gmsu_project(
                &self.doc.project,
                self.sel.selected_idx,
                &self.sel.multi_indices,
                Some(st),
            )
        };

        data.is_dragging_move = matches!(
            self.sel.drag_op,
            DragOperation::MoveNotes { moved: true, .. }
        );
        data.target_cols = self.compact5.c5_target_cols;
        data.world_limit_cols = self.doc.world_limit;
        data.range_start_tick = self.sel.range_start_tick;
        data.range_end_tick = self.sel.range_end_tick;
        data.range_start_col = range_start_col;
        data.range_end_col = range_end_col;
        data.telemetry_fps = self.ui.telemetry_fps;
        data.telemetry_frame_ms = self.ui.telemetry_frame_ms;
        data.adapter_name = self.ui.adapter_name.to_string();

        let arc = std::sync::Arc::new(data);
        self.tools.render_cache = Some(arc.clone());
        arc
    }
}
