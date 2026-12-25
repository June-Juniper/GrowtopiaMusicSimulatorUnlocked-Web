//! Sequencer viewport hit-testing, multi-touch zoom/pan, and pointer drag state machine.

use egui::{Modifiers, PointerButton, Pos2, Rect};
use gms_core_public::models::gmsu::GMSUEvent;
use gms_core_public::registry::{
    ID_AUDIO_GEAR, ID_BLANK, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS,
};
use gms_core_public::{round_half_up_clamped, vol_pct_to_midi_vel};
use gms_renderer::sequencer::{SequencerViewMode, SequencerViewportState};

use super::super::projection::GmsfColumnMap;
use super::super::state::{
    ensure_gmsf_cache_for, ensure_spatial_index_for, mark_project_mutated_fields,
    SPATIAL_INDEX_THRESHOLD,
};
use super::super::transforms::{
    cell_type_and_key_for_note_id, compute_gear_raw_midi, shift_gear_data_rows,
};
use super::super::{
    DragOperation, EventDurDelta, EventPosDelta, GmsWebStudioApp, StudioTool, UndoEntry,
    MAX_CLIENT_EVENTS,
};

#[inline]
fn event_gmsf_source_col(tick: u32, st: u32, use_floor: bool) -> usize {
    let st = st.max(1);
    if use_floor {
        tick as usize / st as usize
    } else {
        round_half_up_clamped(tick as f64 / st as f64).max(0) as usize
    }
}

#[inline]
fn event_gmsf_rendered_col(
    tick: u32,
    st: u32,
    use_floor: bool,
    col_map: Option<&GmsfColumnMap>,
) -> usize {
    let src_col = event_gmsf_source_col(tick, st, use_floor);
    match col_map {
        Some(map) => {
            let clamped = if map.source_to_compressed_col.is_empty() {
                src_col
            } else {
                src_col.min(map.source_to_compressed_col.len() - 1)
            };
            map.source_to_compressed(clamped)
        }
        None => src_col,
    }
}

struct HitTestCtx<'a> {
    vp: &'a SequencerViewportState,
    local_pos: Pos2,
    x_pad: f32,
    touch_slop: f32,
    st: u32,
    use_floor: bool,
    col_map: Option<&'a GmsfColumnMap>,
}

#[inline]
fn is_plain_musical_note(ev: &GMSUEvent) -> bool {
    ev.cell_type == 0
        && ev.note_id != ID_REPEAT_START
        && ev.note_id != ID_REPEAT_END
        && ev.note_id != ID_AUDIO_GEAR
}

#[inline]
fn eval_event_hit(ev: &GMSUEvent, ctx: &HitTestCtx<'_>) -> Option<bool> {
    let vp = ctx.vp;
    let (x0, x1) = match vp.view_mode {
        SequencerViewMode::Gmsu => {
            let x0 = vp.tick_to_x(ev.tick as f32);
            let x1 = vp
                .tick_to_x(ev.tick.saturating_add(ev.duration_ticks.max(1)) as f32)
                .max(x0 + 6.0);
            (x0, x1)
        }
        SequencerViewMode::Gmsf => {
            let c = event_gmsf_rendered_col(ev.tick, ctx.st, ctx.use_floor, ctx.col_map) as f32;
            let x0 = vp.col_to_x(c);
            (x0, x0 + vp.pixels_per_col)
        }
    };
    if ctx.local_pos.x >= x0 - ctx.x_pad && ctx.local_pos.x <= x1 + ctx.x_pad + 2.0 {
        let is_plain_note = is_plain_musical_note(ev);
        let resize_zone = 6.0 + ctx.touch_slop * 0.5;
        let near_right_edge =
            is_plain_note && (x1 - ctx.local_pos.x).abs() <= resize_zone && (x1 - x0) >= 14.0;
        Some(near_right_edge)
    } else {
        None
    }
}

impl GmsWebStudioApp {
    fn ensure_gmsf_col_map_fresh(&mut self) {
        if self.tools.vp.view_mode == SequencerViewMode::Gmsf
            && (self.doc.gmsf_dirty || self.doc.gmsf_cache.is_none())
        {
            let _ = ensure_gmsf_cache_for(&mut self.doc, &self.timing_panel);
        }
    }

    #[inline]
    fn gmsf_use_floor(&self) -> bool {
        self.timing_panel
            .q_mode
            .trim()
            .eq_ignore_ascii_case("floor")
    }

    /// Maps a viewport-local X coordinate in `SequencerViewMode::Gmsf` to its canonical
    /// uncompressed source column index, or `None` if it lands on a synthetic repeat column.
    #[inline]
    pub(in super::super) fn gmsf_x_to_source_col(&self, local_x: f32) -> Option<u32> {
        let rendered_col = self.tools.vp.x_to_col(local_x) as usize;
        match self.doc.gmsf_col_map.as_ref() {
            Some(map) => map.compressed_to_source(rendered_col).map(|c| c as u32),
            None => Some(rendered_col as u32),
        }
    }

    pub(in super::super) fn hit_test_event(
        &mut self,
        local_pos: Pos2,
        touch_slop: f32,
    ) -> Option<(usize, bool)> {
        self.ensure_gmsf_col_map_fresh();
        let lw = self.tools.vp.sidebar_width;
        let hh = self.tools.vp.header_height;
        if local_pos.x < lw || local_pos.y < hh || local_pos.y > self.tools.vp.grid_bottom() {
            return None;
        }
        let target_row = self.tools.vp.y_to_row(local_pos.y);
        let st = self.tools.vp.step_ticks.max(1);
        let x_pad = 2.0 + touch_slop;
        let use_floor = self.gmsf_use_floor();

        if self.doc.project.events.len() > SPATIAL_INDEX_THRESHOLD {
            let _ = ensure_spatial_index_for(&mut self.doc);
            let events = &self.doc.project.events;
            let col_map = self.doc.gmsf_col_map.as_ref();
            if let Some(ref index) = self.doc.spatial_index {
                let r = target_row as usize;
                let row_entries = &index.rows[r];
                if row_entries.is_empty() {
                    return None;
                }
                let vp = &self.tools.vp;
                let (search_start_t, search_end_t) = match vp.view_mode {
                    SequencerViewMode::Gmsu => {
                        let min_end_t =
                            vp.x_to_tick(local_pos.x - x_pad - 8.0)
                                .clamp(0, u32::MAX as i64) as u32;
                        let start_t = min_end_t.saturating_sub(index.row_max_dur[r]);
                        let end_t = (vp.x_to_tick(local_pos.x + x_pad).clamp(0, u32::MAX as i64)
                            as u32)
                            .saturating_add(2);
                        (start_t, end_t)
                    }
                    SequencerViewMode::Gmsf => {
                        let ppc = vp.pixels_per_col.max(1.0);
                        let c_min = ((local_pos.x - x_pad - 2.0 - ppc - vp.sidebar_width) / ppc
                            + vp.scroll_x_units
                            - 1.0)
                            .floor()
                            .max(0.0) as u32;
                        let c_max = ((local_pos.x + x_pad - vp.sidebar_width) / ppc
                            + vp.scroll_x_units
                            + 1.0)
                            .ceil()
                            .max(0.0) as u32;
                        let (src_min, src_max) = match col_map {
                            Some(map) => {
                                let (a, b) = map.compressed_range_to_source_bounds(
                                    c_min as usize,
                                    c_max as usize,
                                );
                                (a as u32, b as u32)
                            }
                            None => (c_min, c_max),
                        };
                        (
                            src_min.saturating_mul(st).saturating_sub(st),
                            src_max.saturating_add(1).saturating_mul(st),
                        )
                    }
                };
                let lo = row_entries.partition_point(|&i| events[i].tick < search_start_t);
                let hi = row_entries.partition_point(|&i| events[i].tick <= search_end_t);
                let hit_ctx = HitTestCtx {
                    vp,
                    local_pos,
                    x_pad,
                    touch_slop,
                    st,
                    use_floor,
                    col_map,
                };
                let mut best: Option<(usize, bool)> = None;
                if lo < hi {
                    for &idx in &row_entries[lo..hi] {
                        if let Some(near_right) = eval_event_hit(&events[idx], &hit_ctx) {
                            if best.is_none_or(|(b_idx, _)| idx > b_idx) {
                                best = Some((idx, near_right));
                            }
                        }
                    }
                }
                return best;
            }
        }

        let hit_ctx = HitTestCtx {
            vp: &self.tools.vp,
            local_pos,
            x_pad,
            touch_slop,
            st,
            use_floor,
            col_map: self.doc.gmsf_col_map.as_ref(),
        };
        // Search in reverse so topmost drawn item matches first
        for (idx, ev) in self.doc.project.events.iter().enumerate().rev() {
            if ev.row_y != target_row {
                continue;
            }
            if let Some(near_right) = eval_event_hit(ev, &hit_ctx) {
                return Some((idx, near_right));
            }
        }
        None
    }

    pub(in super::super) fn cancel_accidental_touch_drag(&mut self, time_now: f64) {
        self.sel.pending_drag_undo = None;
        self.tools.vp.marquee_rect = None;
        match std::mem::replace(&mut self.sel.drag_op, DragOperation::None) {
            DragOperation::DrawNote { event_idx, .. }
                if (time_now - self.ui.last_primary_press_time) < 0.25 =>
            {
                if event_idx + 1 == self.doc.project.events.len() {
                    self.doc.project.events.pop();
                    if let Some(UndoEntry::TailEvents { duration_ticks, .. }) =
                        self.sel.undo_stack.pop_back()
                    {
                        self.doc.project.duration_ticks = duration_ticks;
                    }
                    self.sel.selected_idx = None;
                    self.sel.multi_indices.clear();
                    self.mark_project_mutated();
                }
            }
            DragOperation::DrawGmsfPaint {
                start_idx,
                prev_duration_ticks,
                prev_selected_idx,
                prev_multi_indices,
                ..
            } => {
                if self.doc.project.events.len() > start_idx {
                    self.doc.project.events.truncate(start_idx);
                    self.doc.project.duration_ticks = prev_duration_ticks;
                    self.sel.selected_idx = prev_selected_idx;
                    self.sel.multi_indices = prev_multi_indices;
                    self.mark_project_mutated();
                } else {
                    self.sel.selected_idx = prev_selected_idx;
                    self.sel.multi_indices = prev_multi_indices;
                }
                self.sync_selected_inspector();
            }
            DragOperation::EraseNotes {
                erased_any: true,
                steps,
                prev_selected_idx,
                prev_multi_indices,
            } => {
                for (idx, ev) in steps.into_iter().rev() {
                    let pos = idx.min(self.doc.project.events.len());
                    self.doc.project.events.insert(pos, ev);
                }
                self.sel.selected_idx = prev_selected_idx;
                self.sel.multi_indices = prev_multi_indices;
                self.mark_project_mutated();
                self.sync_selected_inspector();
            }
            DragOperation::MoveNotes {
                orig_positions,
                moved: true,
                ..
            } => {
                for (idx, ot, orow, orig_gd) in orig_positions {
                    let Some((cell_type, nid)) = self
                        .doc
                        .project
                        .events
                        .get(idx)
                        .map(|e| (e.cell_type, e.note_id))
                    else {
                        continue;
                    };
                    let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
                    let raw_midi = if is_gear {
                        compute_gear_raw_midi(&self.doc.project, nid, orow, &orig_gd)
                    } else {
                        self.doc
                            .project
                            .compute_raw_midi_for_cell(nid, orow as usize)
                    };
                    if let Some(ev) = self.doc.project.events.get_mut(idx) {
                        ev.tick = ot;
                        ev.row_y = orow;
                        ev.gear_data = orig_gd;
                        ev.raw_midi = raw_midi;
                    }
                }
                self.mark_project_mutated();
                self.sync_selected_inspector();
            }
            DragOperation::ResizeNotes {
                orig_durs,
                resized: true,
                ..
            } => {
                for (idx, od) in orig_durs {
                    if let Some(ev) = self.doc.project.events.get_mut(idx) {
                        ev.duration_ticks = od;
                    }
                }
                self.mark_project_mutated();
                self.sync_selected_inspector();
            }
            _ => {}
        }
    }

    pub(in super::super) fn place_gmsf_cell_if_absent(
        &mut self,
        tick: u32,
        row: u8,
        defer_autosave: bool,
    ) -> bool {
        if self.doc.project.events.len() >= MAX_CLIENT_EVENTS {
            self.ui.status_text =
                format!("Cannot draw note: {MAX_CLIENT_EVENTS} note limit reached.");
            return false;
        }
        let st = self.tools.vp.step_ticks.max(1);
        let col = tick / st;
        let nid = if self.tools.active_note_id == ID_BLANK {
            1
        } else {
            self.tools.active_note_id
        };
        let use_floor = self.gmsf_use_floor();
        let already_exists = if self.doc.project.events.len() > SPATIAL_INDEX_THRESHOLD
            && (row as usize) < STAFF_ROWS
        {
            let _ = ensure_spatial_index_for(&mut self.doc);
            let events = &self.doc.project.events;
            if let Some(ref index) = self.doc.spatial_index {
                let row_entries = &index.rows[row as usize];
                let t_min = col.saturating_mul(st).saturating_sub(st);
                let t_max = col.saturating_add(1).saturating_mul(st);
                let lo = row_entries.partition_point(|&i| events[i].tick < t_min);
                let hi = row_entries.partition_point(|&i| events[i].tick <= t_max);
                lo < hi
                    && row_entries[lo..hi].iter().any(|&i| {
                        let ev = &events[i];
                        event_gmsf_source_col(ev.tick, st, use_floor) as u32 == col
                            && ev.note_id == nid
                    })
            } else {
                false
            }
        } else {
            self.doc.project.events.iter().any(|ev| {
                ev.row_y == row
                    && event_gmsf_source_col(ev.tick, st, use_floor) as u32 == col
                    && ev.note_id == nid
            })
        };
        if already_exists {
            return false;
        }
        let (cell_type, ikey) = cell_type_and_key_for_note_id(nid);
        let raw_midi = self
            .doc
            .project
            .compute_raw_midi_for_cell(nid, row as usize);
        let dur = st;
        let raw_vel =
            round_half_up_clamped((self.tools.draw_vol_pct as f64 * 127.0) / 100.0) as i32;
        let ev = GMSUEvent::new(
            (col * st) as i64,
            dur as i64,
            cell_type as i32,
            nid as i32,
            row as i32,
            self.tools.draw_vol_pct as i32,
            raw_midi as i32,
            raw_vel,
            Some(ikey),
            None,
        );
        self.audition_event(&ev);
        let idx = self.doc.project.events.len();
        self.doc.project.events.push(ev);
        let end_t = col.saturating_mul(st).saturating_add(dur);
        if end_t > self.doc.project.duration_ticks {
            self.doc.project.duration_ticks = end_t;
        }
        self.sel.selected_idx = Some(idx);
        self.sel.multi_indices = vec![idx];
        if defer_autosave {
            mark_project_mutated_fields(
                &mut self.doc,
                &mut self.tools,
                &mut self.note_panel,
                &self.timing_panel,
                &mut self.ui.busy_api,
            );
        } else {
            self.mark_project_mutated();
        }
        self.sync_selected_inspector();
        true
    }

    pub(in super::super) fn erase_event_at(
        &mut self,
        local: Pos2,
        touch_slop: f32,
        defer_autosave: bool,
    ) -> Option<(usize, GMSUEvent)> {
        if let Some((idx, _)) = self.hit_test_event(local, touch_slop) {
            let ev = self.doc.project.events.remove(idx);
            self.sel.selected_idx = None;
            self.sel.multi_indices.clear();
            if defer_autosave {
                mark_project_mutated_fields(
                    &mut self.doc,
                    &mut self.tools,
                    &mut self.note_panel,
                    &self.timing_panel,
                    &mut self.ui.busy_api,
                );
            } else {
                self.mark_project_mutated();
            }
            self.ui.status_text = "Erased note.".to_string();
            Some((idx, ev))
        } else {
            None
        }
    }

    pub(in super::super) fn handle_viewport_input(
        &mut self,
        rect: Rect,
        response: &egui::Response,
        ui: &egui::Ui,
    ) {
        self.ensure_gmsf_col_map_fresh();
        let lw = self.tools.vp.sidebar_width;
        let hh = self.tools.vp.header_height;
        let grid_bottom = self.tools.vp.grid_bottom();
        let (multi_touch, any_touches, time_now) =
            ui.input(|i| (i.multi_touch(), i.any_touches(), i.time));
        let touch_slop = if any_touches { 8.0 } else { 2.0 };

        if !any_touches {
            self.ui.multi_touch_active = false;
        }

        // Two-finger pan & pinch-zoom (works in any tool mode on touchscreens)
        if let Some(mt) = multi_touch {
            if rect.contains(mt.center_pos) || self.ui.multi_touch_active {
                if !self.ui.multi_touch_active {
                    self.cancel_accidental_touch_drag(time_now);
                    self.ui.multi_touch_active = true;
                }
                let px_per_unit = match self.tools.vp.view_mode {
                    SequencerViewMode::Gmsu => self.tools.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => self.tools.vp.pixels_per_col.max(1.0),
                };
                self.tools.vp.scroll_x_units =
                    (self.tools.vp.scroll_x_units - mt.translation_delta.x / px_per_unit).max(0.0);
                self.tools.vp.scroll_y_px -= mt.translation_delta.y;
                self.tools.vp.clamp_scroll_y(rect.height());

                if (mt.zoom_delta - 1.0).abs() > 0.001 {
                    let center_local_x = (mt.center_pos.x - rect.min.x).max(lw);
                    let anchor_unit =
                        self.tools.vp.scroll_x_units + (center_local_x - lw) / px_per_unit;
                    self.tools.vp.zoom_continuous(mt.zoom_delta);
                    let new_px_per_unit = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => self.tools.vp.pixels_per_tick.max(0.01),
                        SequencerViewMode::Gmsf => self.tools.vp.pixels_per_col.max(1.0),
                    };
                    self.tools.vp.scroll_x_units =
                        (anchor_unit - (center_local_x - lw) / new_px_per_unit).max(0.0);
                    self.tools.vp.clamp_scroll_y(rect.height());
                }
                return;
            }
        }

        if self.ui.multi_touch_active {
            return;
        }

        if let Some(hover) = response.hover_pos() {
            let local = hover - rect.min;
            if local.y >= hh && local.y <= grid_bottom {
                let row = self.tools.vp.y_to_row(local.y);
                self.tools.vp.hover_row = Some(row);
                if local.x >= lw {
                    self.tools.vp.hover_local_pos = Some([local.x, local.y]);
                    let st = self.tools.vp.step_ticks.max(1);
                    match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => {
                            let raw_t = self.tools.vp.x_to_tick(local.x);
                            let snapped = self.snap_tick(raw_t);
                            self.tools.vp.hover_tick = Some(snapped);
                            self.tools.vp.hover_col = Some(snapped / st);
                        }
                        SequencerViewMode::Gmsf => {
                            let col = self.tools.vp.x_to_col(local.x);
                            self.tools.vp.hover_col = Some(col);
                            self.tools.vp.hover_tick = self
                                .gmsf_x_to_source_col(local.x)
                                .map(|src_col| src_col.saturating_mul(st));
                        }
                    }
                } else {
                    self.tools.vp.hover_col = None;
                    self.tools.vp.hover_tick = None;
                    self.tools.vp.hover_local_pos = None;
                }
            } else {
                self.tools.vp.hover_row = None;
                self.tools.vp.hover_col = None;
                self.tools.vp.hover_tick = None;
                self.tools.vp.hover_local_pos = None;
            }
        } else {
            self.tools.vp.hover_row = None;
            self.tools.vp.hover_col = None;
            self.tools.vp.hover_tick = None;
            self.tools.vp.hover_local_pos = None;
        }

        // Scroll Wheel handling (Zoom, Volume, Duration, Pan)
        if response.hovered() {
            let (scroll_delta, modifiers) = ui.input(|i| (i.raw_scroll_delta, i.modifiers));
            let wheel = if scroll_delta.y.abs() > 0.01 {
                scroll_delta.y
            } else {
                scroll_delta.x
            };
            if wheel.abs() > 0.01 {
                if modifiers.ctrl || modifiers.command {
                    let factor = if wheel > 0.0 { 1.15 } else { 0.87 };
                    self.tools.vp.zoom(factor);
                    self.tools.vp.clamp_scroll_y(rect.height());
                } else if modifiers.alt {
                    let dv = if wheel > 0.0 { 5 } else { -5 };
                    let targets = self.active_selection_indices();
                    if !targets.is_empty() {
                        self.push_undo();
                        for idx in targets {
                            if let Some(ev) = self.doc.project.events.get_mut(idx) {
                                ev.vol_pct = (ev.vol_pct as i32 + dv).clamp(1, 100) as u8;
                                ev.raw_eff_vel = vol_pct_to_midi_vel(ev.vol_pct);
                            }
                        }
                        self.mark_project_mutated();
                        self.sync_selected_inspector();
                    } else {
                        self.tools.draw_vol_pct =
                            (self.tools.draw_vol_pct as i32 + dv).clamp(1, 100) as u8;
                    }
                } else if modifiers.shift
                    && (self.sel.selected_idx.is_some() || !self.sel.multi_indices.is_empty())
                {
                    let dir = if wheel > 0.0 { 1 } else { -1 };
                    self.action_adjust_duration(dir, false);
                } else {
                    let pan_units = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => {
                            -(wheel / self.tools.vp.pixels_per_tick.max(0.01)) * 0.65
                        }
                        SequencerViewMode::Gmsf => {
                            -(wheel / self.tools.vp.pixels_per_col.max(1.0)) * 0.65
                        }
                    };
                    self.tools.vp.scroll_x_units =
                        (self.tools.vp.scroll_x_units + pan_units).max(0.0);
                }
            }
        }

        // Middle mouse drag pan
        if matches!(self.sel.drag_op, DragOperation::None)
            && response.drag_started_by(PointerButton::Middle)
        {
            if let Some(pos) = response.interact_pointer_pos() {
                self.sel.drag_op = DragOperation::Pan {
                    start_x: pos.x,
                    start_y: pos.y,
                    orig_scroll_x: self.tools.vp.scroll_x_units,
                    orig_scroll_y: self.tools.vp.scroll_y_px,
                };
            }
        }

        // Right click deletes note under pointer
        if matches!(self.sel.drag_op, DragOperation::None) && response.secondary_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let local = pos - rect.min;
                if let Some((idx, _)) = self.hit_test_event(Pos2::new(local.x, local.y), 2.0) {
                    let prev_sel = self.sel.selected_idx;
                    let prev_multi = self.sel.multi_indices.clone();
                    let ev = self.doc.project.events.remove(idx);
                    self.sel.selected_idx = None;
                    self.sel.multi_indices.clear();
                    self.push_undo_entry(UndoEntry::ErasedSequence {
                        steps: vec![(idx, ev)],
                        is_undo_restore: true,
                        selected_idx: prev_sel,
                        multi_indices: prev_multi,
                    });
                    self.mark_project_mutated();
                    self.ui.status_text = "Removed note.".to_string();
                }
            }
        }

        // Primary pointer down
        let mut started_primary_this_frame = false;
        if matches!(self.sel.drag_op, DragOperation::None)
            && (response.drag_started_by(PointerButton::Primary)
                || response.clicked_by(PointerButton::Primary))
        {
            if let Some(pos) = response.interact_pointer_pos() {
                self.ui.last_primary_press_time = time_now;
                let local = Pos2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                if local.x < lw && local.y >= hh && local.y <= grid_bottom {
                    // Sticky sidebar click -> audition active note on that staff row
                    let row = self.tools.vp.y_to_row(local.y);
                    let nid = self.tools.active_note_id;
                    let mut eng = self.audio.borrow_mut();
                    eng.resume_on_gesture();
                    eng.audition_cell(nid, row, self.tools.draw_vol_pct, None, None, None, None);
                    return;
                }

                if local.x >= lw && local.y < hh {
                    // Ruler click -> set range start cursor
                    let st = self.tools.vp.step_ticks.max(1);
                    let tick = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => {
                            Some(self.snap_tick(self.tools.vp.x_to_tick(local.x)))
                        }
                        SequencerViewMode::Gmsf => self
                            .gmsf_x_to_source_col(local.x)
                            .map(|src_col| src_col.saturating_mul(st)),
                    };
                    if let Some(tick) = tick {
                        let span = self
                            .sel
                            .range_end_tick
                            .saturating_sub(self.sel.range_start_tick)
                            .max(st);
                        self.sel.range_start_tick = tick;
                        self.sel.range_end_tick = tick.saturating_add(span);
                        self.tools.render_cache = None;
                    }
                    return;
                }

                if local.x >= lw && local.y >= hh && local.y <= grid_bottom {
                    let row = self.tools.vp.y_to_row(local.y);
                    let st = self.tools.vp.step_ticks.max(1);
                    let tick = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => self.snap_tick(self.tools.vp.x_to_tick(local.x)),
                        SequencerViewMode::Gmsf => self
                            .gmsf_x_to_source_col(local.x)
                            .unwrap_or(0)
                            .saturating_mul(st),
                    };

                    if response.drag_started_by(PointerButton::Primary) {
                        started_primary_this_frame = true;
                        self.handle_primary_press(
                            pos,
                            local,
                            tick,
                            row,
                            ui.input(|i| i.modifiers),
                            touch_slop,
                        );
                    } else {
                        // Single click / tap without drag
                        self.handle_primary_press(
                            pos,
                            local,
                            tick,
                            row,
                            ui.input(|i| i.modifiers),
                            touch_slop,
                        );
                        self.finish_drag_op();
                    }
                }
            }
        }

        // Ongoing middle-mouse or Pan-tool drag
        if response.dragged_by(PointerButton::Middle) {
            if let (
                Some(pos),
                DragOperation::Pan {
                    start_x,
                    start_y,
                    orig_scroll_x,
                    orig_scroll_y,
                },
            ) = (response.interact_pointer_pos(), &self.sel.drag_op)
            {
                let dx = pos.x - *start_x;
                let dy = pos.y - *start_y;
                let units = match self.tools.vp.view_mode {
                    SequencerViewMode::Gmsu => dx / self.tools.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => dx / self.tools.vp.pixels_per_col.max(1.0),
                };
                self.tools.vp.scroll_x_units = (*orig_scroll_x - units).max(0.0);
                self.tools.vp.scroll_y_px = *orig_scroll_y - dy;
                self.tools.vp.clamp_scroll_y(rect.height());
            }
        }

        if !started_primary_this_frame && response.dragged_by(PointerButton::Primary) {
            if let Some(pos) = response.interact_pointer_pos() {
                let local = Pos2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                self.handle_primary_drag(pos, local, rect.height(), touch_slop);
            }
        }

        if response.drag_stopped_by(PointerButton::Primary)
            || response.drag_stopped_by(PointerButton::Middle)
        {
            self.finish_drag_op();
        }
    }

    pub(in super::super) fn handle_primary_press(
        &mut self,
        screen_pos: Pos2,
        local: Pos2,
        tick: u32,
        row: u8,
        modifiers: Modifiers,
        touch_slop: f32,
    ) {
        self.ensure_gmsf_col_map_fresh();
        let st = self.tools.vp.step_ticks.max(1);
        match self.tools.tool {
            StudioTool::Pan => {
                self.sel.drag_op = DragOperation::Pan {
                    start_x: screen_pos.x,
                    start_y: screen_pos.y,
                    orig_scroll_x: self.tools.vp.scroll_x_units,
                    orig_scroll_y: self.tools.vp.scroll_y_px,
                };
            }
            StudioTool::Erase => {
                self.sel.pending_drag_undo = None;
                let prev_selected_idx = self.sel.selected_idx;
                let prev_multi_indices = self.sel.multi_indices.clone();
                let mut steps = Vec::new();
                let mut erased_any = false;
                if let Some(item) = self.erase_event_at(local, touch_slop, true) {
                    steps.push(item);
                    erased_any = true;
                }
                self.sel.drag_op = DragOperation::EraseNotes {
                    erased_any,
                    steps,
                    prev_selected_idx,
                    prev_multi_indices,
                };
            }
            StudioTool::Draw => {
                if self.doc.project.events.len() >= MAX_CLIENT_EVENTS {
                    self.ui.status_text =
                        format!("Cannot draw note: {MAX_CLIENT_EVENTS} note limit reached.");
                    return;
                }
                if self.tools.vp.view_mode == SequencerViewMode::Gmsf {
                    let start_idx = self.doc.project.events.len();
                    let prev_duration_ticks = self.doc.project.duration_ticks;
                    let prev_selected_idx = self.sel.selected_idx;
                    let prev_multi_indices = self.sel.multi_indices.clone();
                    let last_cell = if let Some(src_col) = self.gmsf_x_to_source_col(local.x) {
                        let _ =
                            self.place_gmsf_cell_if_absent(src_col.saturating_mul(st), row, true);
                        Some((row, src_col))
                    } else {
                        None
                    };
                    self.sel.drag_op = DragOperation::DrawGmsfPaint {
                        last_cell,
                        start_idx,
                        prev_duration_ticks,
                        prev_selected_idx,
                        prev_multi_indices,
                    };
                } else {
                    let start_idx = self.doc.project.events.len();
                    let prev_duration_ticks = self.doc.project.duration_ticks;
                    let prev_selected_idx = self.sel.selected_idx;
                    let prev_multi_indices = self.sel.multi_indices.clone();
                    let nid = if self.tools.active_note_id == ID_BLANK {
                        1
                    } else {
                        self.tools.active_note_id
                    };
                    let (cell_type, ikey) = cell_type_and_key_for_note_id(nid);
                    let raw_midi = self
                        .doc
                        .project
                        .compute_raw_midi_for_cell(nid, row as usize);
                    let dur = self.tools.vp.draw_duration_ticks.max(1);
                    let raw_vel =
                        round_half_up_clamped((self.tools.draw_vol_pct as f64 * 127.0) / 100.0)
                            as i32;
                    let ev = GMSUEvent::new(
                        tick as i64,
                        dur as i64,
                        cell_type as i32,
                        nid as i32,
                        row as i32,
                        self.tools.draw_vol_pct as i32,
                        raw_midi as i32,
                        raw_vel,
                        Some(ikey),
                        None,
                    );
                    self.audition_event(&ev);
                    let idx = self.doc.project.events.len();
                    self.doc.project.events.push(ev);
                    if tick.saturating_add(dur) > self.doc.project.duration_ticks {
                        self.doc.project.duration_ticks = tick.saturating_add(dur);
                    }
                    self.sel.selected_idx = Some(idx);
                    self.sel.multi_indices = vec![idx];
                    self.push_undo_entry(UndoEntry::TailEvents {
                        start_idx,
                        events: Vec::new(),
                        is_undo_remove: true,
                        duration_ticks: prev_duration_ticks,
                        selected_idx: prev_selected_idx,
                        multi_indices: prev_multi_indices,
                    });
                    mark_project_mutated_fields(
                        &mut self.doc,
                        &mut self.tools,
                        &mut self.note_panel,
                        &self.timing_panel,
                        &mut self.ui.busy_api,
                    );
                    self.sync_selected_inspector();
                    self.sel.drag_op = DragOperation::DrawNote {
                        event_idx: idx,
                        anchor_tick: tick,
                        anchor_local_x: local.x,
                        stretched: false,
                        last_dur: dur,
                    };
                }
            }
            StudioTool::Select => {
                if let Some((idx, near_right)) = self.hit_test_event(local, touch_slop) {
                    let mut start_drag = true;
                    if modifiers.shift {
                        match self.sel.multi_indices.binary_search(&idx) {
                            Ok(pos) => {
                                self.sel.multi_indices.remove(pos);
                                self.sel.selected_idx = self.sel.multi_indices.last().copied();
                                start_drag = false;
                            }
                            Err(pos) => {
                                self.sel.multi_indices.insert(pos, idx);
                                self.sel.selected_idx = Some(idx);
                            }
                        }
                    } else if self.sel.multi_indices.binary_search(&idx).is_err() {
                        self.sel.selected_idx = Some(idx);
                        self.sel.multi_indices = vec![idx];
                    } else {
                        self.sel.selected_idx = Some(idx);
                    }
                    if start_drag {
                        if let Some(ev) = self.doc.project.events.get(idx).cloned() {
                            self.audition_event(&ev);
                        }
                    }
                    self.sync_selected_inspector();
                    self.tools.render_cache = None;
                    self.sel.pending_drag_undo = None;

                    if !start_drag {
                        return;
                    }

                    let cur_tick = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => self.tools.vp.x_to_tick(local.x),
                        SequencerViewMode::Gmsf => {
                            let use_floor = self.gmsf_use_floor();
                            let src_col = self.gmsf_x_to_source_col(local.x).unwrap_or_else(|| {
                                self.doc
                                    .project
                                    .events
                                    .get(idx)
                                    .map(|e| event_gmsf_source_col(e.tick, st, use_floor) as u32)
                                    .unwrap_or_else(|| self.tools.vp.x_to_col(local.x))
                            });
                            src_col.saturating_mul(st) as i64
                        }
                    };

                    if near_right && self.tools.vp.view_mode == SequencerViewMode::Gmsu {
                        let orig_durs = self
                            .sel
                            .multi_indices
                            .iter()
                            .filter_map(|&i| {
                                self.doc.project.events.get(i).and_then(|e| {
                                    is_plain_musical_note(e).then_some((i, e.duration_ticks))
                                })
                            })
                            .collect();
                        self.sel.drag_op = DragOperation::ResizeNotes {
                            orig_durs,
                            start_tick: cur_tick,
                            last_applied_dt: 0,
                            resized: false,
                        };
                    } else {
                        let orig_positions = self
                            .sel
                            .multi_indices
                            .iter()
                            .filter_map(|&i| {
                                self.doc
                                    .project
                                    .events
                                    .get(i)
                                    .map(|e| (i, e.tick, e.row_y, e.gear_data))
                            })
                            .collect();
                        self.sel.drag_op = DragOperation::MoveNotes {
                            orig_positions,
                            start_tick: cur_tick,
                            start_row: row as i32,
                            last_applied_dt: 0,
                            last_applied_dr: 0,
                            moved: false,
                        };
                    }
                } else {
                    let base_indices = if modifiers.shift {
                        self.sel.multi_indices.clone()
                    } else {
                        self.sel.selected_idx = None;
                        self.sel.multi_indices.clear();
                        Vec::new()
                    };
                    self.sel.selected_gmsf_cell = match self.tools.vp.view_mode {
                        SequencerViewMode::Gmsu => Some((row, tick / st)),
                        SequencerViewMode::Gmsf => {
                            self.gmsf_x_to_source_col(local.x).map(|c| (row, c))
                        }
                    };
                    self.tools.render_cache = None;
                    self.sel.drag_op = DragOperation::Marquee {
                        origin_local: local,
                        current_local: local,
                        base_indices,
                    };
                    self.tools.vp.marquee_rect = Some([local.x, local.y, local.x, local.y]);
                }
            }
            StudioTool::Range => {
                let range_tick = match self.tools.vp.view_mode {
                    SequencerViewMode::Gmsu => Some(tick),
                    SequencerViewMode::Gmsf => self
                        .gmsf_x_to_source_col(local.x)
                        .map(|src_col| src_col.saturating_mul(st)),
                };
                if let Some(t) = range_tick {
                    self.sel.range_start_tick = t;
                    self.sel.range_end_tick = t.saturating_add(st);
                    self.tools.render_cache = None;
                    self.sel.drag_op = DragOperation::RangeSelect { anchor_tick: t };
                }
            }
        }
    }

    pub(in super::super) fn handle_primary_drag(
        &mut self,
        screen_pos: Pos2,
        local: Pos2,
        vp_height_pt: f32,
        touch_slop: f32,
    ) {
        self.ensure_gmsf_col_map_fresh();
        let st = self.tools.vp.step_ticks.max(1);
        let cur_raw_tick: Option<i64> = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => Some(self.tools.vp.x_to_tick(local.x)),
            SequencerViewMode::Gmsf => self
                .gmsf_x_to_source_col(local.x)
                .map(|src_col| src_col.saturating_mul(st) as i64),
        };
        let cur_snapped_tick = cur_raw_tick.map(|t| self.snap_tick(t));
        let snap_div = if self.tools.snap_to_grid {
            self.tools.vp.snap_step_ticks.max(1) as i64
        } else {
            1
        };
        let cur_row = self.tools.vp.y_to_row(local.y) as i32;
        let use_floor = self.gmsf_use_floor();

        if matches!(self.sel.drag_op, DragOperation::EraseNotes { .. }) {
            if let Some(item) = self.erase_event_at(local, touch_slop, true) {
                if let DragOperation::EraseNotes {
                    erased_any, steps, ..
                } = &mut self.sel.drag_op
                {
                    *erased_any = true;
                    steps.push(item);
                }
            }
            return;
        }
        if let DragOperation::DrawGmsfPaint { last_cell, .. } = self.sel.drag_op {
            if local.x >= self.tools.vp.sidebar_width && local.y >= self.tools.vp.header_height {
                let row = self.tools.vp.y_to_row(local.y);
                if let Some(src_col) = self.gmsf_x_to_source_col(local.x) {
                    if last_cell != Some((row, src_col)) {
                        if let DragOperation::DrawGmsfPaint { last_cell: lc, .. } =
                            &mut self.sel.drag_op
                        {
                            *lc = Some((row, src_col));
                        }
                        let _ =
                            self.place_gmsf_cell_if_absent(src_col.saturating_mul(st), row, true);
                    }
                }
            }
            return;
        }

        match &mut self.sel.drag_op {
            DragOperation::Pan {
                start_x,
                start_y,
                orig_scroll_x,
                orig_scroll_y,
            } => {
                let dx = screen_pos.x - *start_x;
                let dy = screen_pos.y - *start_y;
                let units = match self.tools.vp.view_mode {
                    SequencerViewMode::Gmsu => dx / self.tools.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => dx / self.tools.vp.pixels_per_col.max(1.0),
                };
                self.tools.vp.scroll_x_units = (*orig_scroll_x - units).max(0.0);
                self.tools.vp.scroll_y_px = *orig_scroll_y - dy;
                self.tools.vp.clamp_scroll_y(vp_height_pt);
            }
            DragOperation::DrawNote {
                event_idx,
                anchor_tick,
                anchor_local_x,
                stretched,
                last_dur,
            } => {
                let Some(cur_snapped_tick) = cur_snapped_tick else {
                    return;
                };
                if !*stretched {
                    let drag_thresh = touch_slop.max(4.0);
                    if cur_snapped_tick == *anchor_tick
                        || (local.x - *anchor_local_x).abs() < drag_thresh
                    {
                        return;
                    }
                    *stretched = true;
                }
                let end_t = if snap_div > 1 {
                    let step = snap_div as u32;
                    cur_snapped_tick
                        .saturating_add(step)
                        .max(anchor_tick.saturating_add(step))
                } else {
                    cur_snapped_tick.max(anchor_tick.saturating_add(1))
                };
                let new_dur = end_t.saturating_sub(*anchor_tick).max(1);
                if new_dur == *last_dur {
                    return;
                }
                *last_dur = new_dur;
                if let Some(ev) = self.doc.project.events.get_mut(*event_idx) {
                    ev.duration_ticks = new_dur;
                }
                mark_project_mutated_fields(
                    &mut self.doc,
                    &mut self.tools,
                    &mut self.note_panel,
                    &self.timing_panel,
                    &mut self.ui.busy_api,
                );
            }
            DragOperation::MoveNotes {
                orig_positions,
                start_tick,
                start_row,
                last_applied_dt,
                last_applied_dr,
                moved,
            } => {
                let dr = cur_row - *start_row;
                let snapped_dt = if let Some(raw_t) = cur_raw_tick {
                    let dt = raw_t - *start_tick;
                    round_half_up_clamped(dt as f64 / snap_div as f64) * snap_div
                } else {
                    *last_applied_dt
                };
                if snapped_dt == *last_applied_dt && dr == *last_applied_dr {
                    return;
                }
                *last_applied_dt = snapped_dt;
                *last_applied_dr = dr;
                if snapped_dt != 0 || dr != 0 {
                    *moved = true;
                }
                if *moved && self.sel.pending_drag_undo.is_none() {
                    let deltas = orig_positions
                        .iter()
                        .filter_map(|&(idx, _, _, _)| {
                            self.doc.project.events.get(idx).map(|ev| EventPosDelta {
                                idx,
                                tick: ev.tick,
                                row_y: ev.row_y,
                                gear_data: ev.gear_data,
                                raw_midi: ev.raw_midi,
                            })
                        })
                        .collect();
                    self.sel.pending_drag_undo = Some(UndoEntry::MoveEvents {
                        deltas,
                        selected_idx: self.sel.selected_idx,
                        multi_indices: self.sel.multi_indices.clone(),
                    });
                }
                for &(idx, ot, orow, orig_gd) in orig_positions.iter() {
                    let ny = (orow as i32 + dr).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
                    let actual_delta = ny as i32 - orow as i32;
                    let Some((cell_type, nid)) = self
                        .doc
                        .project
                        .events
                        .get(idx)
                        .map(|e| (e.cell_type, e.note_id))
                    else {
                        continue;
                    };
                    let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
                    let new_gd = if is_gear {
                        shift_gear_data_rows(&orig_gd, actual_delta)
                    } else {
                        orig_gd
                    };
                    let raw_midi = if is_gear {
                        compute_gear_raw_midi(&self.doc.project, nid, ny, &new_gd)
                    } else {
                        self.doc.project.compute_raw_midi_for_cell(nid, ny as usize)
                    };
                    if let Some(ev) = self.doc.project.events.get_mut(idx) {
                        ev.tick = (ot as i64 + snapped_dt).clamp(0, u32::MAX as i64) as u32;
                        ev.row_y = ny;
                        ev.gear_data = new_gd;
                        ev.raw_midi = raw_midi;
                    }
                }
                mark_project_mutated_fields(
                    &mut self.doc,
                    &mut self.tools,
                    &mut self.note_panel,
                    &self.timing_panel,
                    &mut self.ui.busy_api,
                );
            }
            DragOperation::ResizeNotes {
                orig_durs,
                start_tick,
                last_applied_dt,
                resized,
            } => {
                let Some(raw_t) = cur_raw_tick else {
                    return;
                };
                let raw_dt = raw_t - *start_tick;
                let dt = if snap_div > 1 {
                    round_half_up_clamped(raw_dt as f64 / snap_div as f64) * snap_div
                } else {
                    raw_dt
                };
                if dt == *last_applied_dt {
                    return;
                }
                *last_applied_dt = dt;
                if dt != 0 {
                    *resized = true;
                }
                if *resized && self.sel.pending_drag_undo.is_none() {
                    let deltas = orig_durs
                        .iter()
                        .filter_map(|&(idx, _)| {
                            self.doc.project.events.get(idx).map(|ev| EventDurDelta {
                                idx,
                                duration_ticks: ev.duration_ticks,
                            })
                        })
                        .collect();
                    self.sel.pending_drag_undo = Some(UndoEntry::ResizeEvents {
                        deltas,
                        selected_idx: self.sel.selected_idx,
                        multi_indices: self.sel.multi_indices.clone(),
                    });
                }
                for &(idx, od) in orig_durs.iter() {
                    if let Some(ev) = self.doc.project.events.get_mut(idx) {
                        ev.duration_ticks = (od as i64 + dt).clamp(1, u32::MAX as i64) as u32;
                    }
                }
                mark_project_mutated_fields(
                    &mut self.doc,
                    &mut self.tools,
                    &mut self.note_panel,
                    &self.timing_panel,
                    &mut self.ui.busy_api,
                );
            }
            DragOperation::Marquee {
                origin_local,
                current_local,
                base_indices,
            } => {
                *current_local = local;
                let r = [
                    origin_local.x,
                    origin_local.y,
                    current_local.x,
                    current_local.y,
                ];
                self.tools.vp.marquee_rect = Some(r);
                let x0 = r[0].min(r[2]);
                let x1 = r[0].max(r[2]);
                let y0 = r[1].min(r[3]);
                let y1 = r[1].max(r[3]);

                let mut hits = Vec::new();
                if self.doc.project.events.len() > SPATIAL_INDEX_THRESHOLD {
                    let _ = ensure_spatial_index_for(&mut self.doc);
                    let events = &self.doc.project.events;
                    let col_map = self.doc.gmsf_col_map.as_ref();
                    if let Some(ref index) = self.doc.spatial_index {
                        let vp = &self.tools.vp;
                        let top_y = vp.row_to_y(0);
                        let bot_y = vp.grid_bottom();
                        if y1 >= top_y && y0 <= bot_y {
                            let ra = vp.y_to_row(y0) as usize;
                            let rb = vp.y_to_row(y1) as usize;
                            let (r_min, r_max) = (ra.min(rb), ra.max(rb));
                            for row_idx in r_min..=r_max {
                                let ey0 = vp.row_to_y(row_idx as u8);
                                let ey1 = ey0 + vp.row_height;
                                if ey1 < y0 || ey0 > y1 {
                                    continue;
                                }
                                let row_entries = &index.rows[row_idx];
                                if row_entries.is_empty() {
                                    continue;
                                }
                                let (search_start_t, search_end_t) = match vp.view_mode {
                                    SequencerViewMode::Gmsu => {
                                        let min_end_t =
                                            vp.x_to_tick(x0).clamp(0, u32::MAX as i64) as u32;
                                        let start_t =
                                            min_end_t.saturating_sub(index.row_max_dur[row_idx]);
                                        let end_t = (vp.x_to_tick(x1).clamp(0, u32::MAX as i64)
                                            as u32)
                                            .saturating_add(2);
                                        (start_t, end_t)
                                    }
                                    SequencerViewMode::Gmsf => {
                                        let ppc = vp.pixels_per_col.max(1.0);
                                        let c_min = ((x0 - ppc - vp.sidebar_width) / ppc
                                            + vp.scroll_x_units
                                            - 1.0)
                                            .floor()
                                            .max(0.0)
                                            as u32;
                                        let c_max = ((x1 - vp.sidebar_width) / ppc
                                            + vp.scroll_x_units
                                            + 1.0)
                                            .ceil()
                                            .max(0.0)
                                            as u32;
                                        let (src_min, src_max) = match col_map {
                                            Some(map) => {
                                                let (a, b) = map.compressed_range_to_source_bounds(
                                                    c_min as usize,
                                                    c_max as usize,
                                                );
                                                (a as u32, b as u32)
                                            }
                                            None => (c_min, c_max),
                                        };
                                        (
                                            src_min.saturating_mul(st).saturating_sub(st),
                                            src_max.saturating_add(1).saturating_mul(st),
                                        )
                                    }
                                };
                                let lo = row_entries
                                    .partition_point(|&i| events[i].tick < search_start_t);
                                let hi = row_entries
                                    .partition_point(|&i| events[i].tick <= search_end_t);
                                if lo < hi {
                                    for &idx in &row_entries[lo..hi] {
                                        let ev = &events[idx];
                                        let (ex0, ex1) = match vp.view_mode {
                                            SequencerViewMode::Gmsu => (
                                                vp.tick_to_x(ev.tick as f32),
                                                vp.tick_to_x(
                                                    ev.tick.saturating_add(ev.duration_ticks)
                                                        as f32,
                                                ),
                                            ),
                                            SequencerViewMode::Gmsf => {
                                                let c = event_gmsf_rendered_col(
                                                    ev.tick, st, use_floor, col_map,
                                                )
                                                    as f32;
                                                let cx = vp.col_to_x(c);
                                                (cx, cx + vp.pixels_per_col)
                                            }
                                        };
                                        if ex1 >= x0 && ex0 <= x1 {
                                            hits.push(idx);
                                        }
                                    }
                                }
                            }
                        }
                        hits.sort_unstable();
                        hits.dedup();
                    }
                } else {
                    let col_map = self.doc.gmsf_col_map.as_ref();
                    for (idx, ev) in self.doc.project.events.iter().enumerate() {
                        let ey0 = self.tools.vp.row_to_y(ev.row_y);
                        let ey1 = ey0 + self.tools.vp.row_height;
                        let (ex0, ex1) = match self.tools.vp.view_mode {
                            SequencerViewMode::Gmsu => (
                                self.tools.vp.tick_to_x(ev.tick as f32),
                                self.tools
                                    .vp
                                    .tick_to_x(ev.tick.saturating_add(ev.duration_ticks) as f32),
                            ),
                            SequencerViewMode::Gmsf => {
                                let c =
                                    event_gmsf_rendered_col(ev.tick, st, use_floor, col_map) as f32;
                                let cx = self.tools.vp.col_to_x(c);
                                (cx, cx + self.tools.vp.pixels_per_col)
                            }
                        };
                        if ex1 >= x0 && ex0 <= x1 && ey1 >= y0 && ey0 <= y1 {
                            hits.push(idx);
                        }
                    }
                }
                if !base_indices.is_empty() {
                    hits.extend_from_slice(base_indices);
                    hits.sort_unstable();
                    hits.dedup();
                }
                if hits != self.sel.multi_indices {
                    self.sel.multi_indices = hits;
                    self.sel.selected_idx = self.sel.multi_indices.first().copied();
                    self.tools.render_cache = None;
                }
            }
            DragOperation::RangeSelect { anchor_tick } => {
                let Some(t) = cur_snapped_tick else {
                    return;
                };
                let (a, b) = if t >= *anchor_tick {
                    (*anchor_tick, t.max(anchor_tick.saturating_add(st)))
                } else {
                    (t, anchor_tick.saturating_add(st))
                };
                if (a, b) != (self.sel.range_start_tick, self.sel.range_end_tick) {
                    self.sel.range_start_tick = a;
                    self.sel.range_end_tick = b;
                    self.tools.render_cache = None;
                }
            }
            DragOperation::None
            | DragOperation::EraseNotes { .. }
            | DragOperation::DrawGmsfPaint { .. } => {}
        }
    }

    pub(in super::super) fn finish_drag_op(&mut self) {
        let clear_cache = match std::mem::replace(&mut self.sel.drag_op, DragOperation::None) {
            DragOperation::MoveNotes { moved: true, .. }
            | DragOperation::ResizeNotes { resized: true, .. } => {
                if let Some(entry) = self.sel.pending_drag_undo.take() {
                    self.push_undo_entry(entry);
                }
                self.ui.autosave_pending = true;
                self.sync_selected_inspector();
                true
            }
            DragOperation::EraseNotes {
                erased_any: true,
                steps,
                prev_selected_idx,
                prev_multi_indices,
            } => {
                self.sel.pending_drag_undo = None;
                if !steps.is_empty() {
                    self.push_undo_entry(UndoEntry::ErasedSequence {
                        steps,
                        is_undo_restore: true,
                        selected_idx: prev_selected_idx,
                        multi_indices: prev_multi_indices,
                    });
                }
                self.ui.autosave_pending = true;
                self.sync_selected_inspector();
                true
            }
            DragOperation::DrawNote { .. } => {
                self.sel.pending_drag_undo = None;
                self.ui.autosave_pending = true;
                self.sync_selected_inspector();
                true
            }
            DragOperation::DrawGmsfPaint {
                start_idx,
                prev_duration_ticks,
                prev_selected_idx,
                prev_multi_indices,
                ..
            } => {
                self.sel.pending_drag_undo = None;
                if self.doc.project.events.len() > start_idx {
                    self.push_undo_entry(UndoEntry::TailEvents {
                        start_idx,
                        events: Vec::new(),
                        is_undo_remove: true,
                        duration_ticks: prev_duration_ticks,
                        selected_idx: prev_selected_idx,
                        multi_indices: prev_multi_indices,
                    });
                    self.ui.autosave_pending = true;
                    true
                } else {
                    false
                }
            }
            DragOperation::RangeSelect { .. } => true,
            DragOperation::Marquee { .. } => {
                self.sel.pending_drag_undo = None;
                self.sync_selected_inspector();
                false
            }
            DragOperation::Pan { .. }
            | DragOperation::None
            | DragOperation::MoveNotes { moved: false, .. }
            | DragOperation::ResizeNotes { resized: false, .. }
            | DragOperation::EraseNotes {
                erased_any: false, ..
            } => {
                self.sel.pending_drag_undo = None;
                false
            }
        };
        self.tools.vp.marquee_rect = None;
        if clear_cache {
            self.tools.render_cache = None;
        }
    }
}
