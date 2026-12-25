//! Local public editing actions: selection, clipboard, nudge, duration, chords, columns, and pitch/instrument transforms.

use std::collections::BTreeSet;

use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::models::gmsu::GMSUEvent;
use gms_core_public::registry::{
    choose_pitch_candidate, default_base_midi_for_key, instrument_pitch_lookup, ID_AUDIO_GEAR,
    ID_BLANK, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use gms_core_public::vol_pct_to_midi_vel;
use gms_renderer::sequencer::SequencerViewMode;

use super::transforms::{
    apply_timeline_shift_to_metadata, cell_type_and_key_for_note_id, compute_gear_raw_midi,
    reassign_project_instrument, shift_gear_data_rows, transpose_project_events, TimelineShiftOp,
};
use super::{
    ActiveCompactTickRanges, EventDurDelta, EventPosDelta, GmsWebStudioApp, UndoEntry,
    MAX_CLIENT_EVENTS,
};

impl GmsWebStudioApp {
    pub(super) fn explicit_selected_note_indices(&self) -> Vec<usize> {
        let len = self.doc.project.events.len();
        let mut out: Vec<usize> = self
            .sel
            .multi_indices
            .iter()
            .copied()
            .filter(|&i| i < len)
            .collect();
        let is_sorted_unique = out.windows(2).all(|w| w[0] < w[1]);
        if !is_sorted_unique {
            out.sort_unstable();
            out.dedup();
        }
        if let Some(i) = self.sel.selected_idx {
            if i < len {
                if let Err(pos) = out.binary_search(&i) {
                    out.insert(pos, i);
                }
            }
        }
        out
    }

    /// Sets `range_start_tick..range_end_tick` to the step-aligned bounding span of selected notes.
    pub fn set_range_from_selected_notes(&mut self) {
        let indices = self.explicit_selected_note_indices();
        if indices.is_empty() {
            return;
        }
        let st = self.active_step_ticks().max(1);
        let mut min_tick = u32::MAX;
        let mut max_end_tick = 0u32;
        for idx in indices {
            let ev = &self.doc.project.events[idx];
            min_tick = min_tick.min(ev.tick);
            let ev_end = ev.tick.saturating_add(ev.duration_ticks.max(1));
            max_end_tick = max_end_tick.max(ev_end);
        }
        let start_col = min_tick / st;
        let aligned_start = start_col.saturating_mul(st);
        let end_col = max_end_tick.div_ceil(st).max(start_col.saturating_add(1));
        let aligned_end = end_col.saturating_mul(st);
        self.sel.range_start_tick = aligned_start;
        self.sel.range_end_tick = aligned_end;
        self.tools.render_cache = None;
    }

    /// Resolves `(tick_range, tick_ranges)` for Compact 5.1 requests based on UI mode & pins.
    pub fn active_compact_tick_ranges(&self) -> ActiveCompactTickRanges {
        if !self.compact5.c5_selected_range_only {
            return (None, None);
        }
        if !self.compact5.c5_pinned_ranges.is_empty() {
            return (None, Some(self.compact5.c5_pinned_ranges.clone()));
        }
        if self.sel.range_end_tick > self.sel.range_start_tick {
            return (
                Some((self.sel.range_start_tick, self.sel.range_end_tick)),
                None,
            );
        }
        (None, None)
    }

    pub(super) fn active_selection_indices(&self) -> Vec<usize> {
        let out = self.explicit_selected_note_indices();
        if !out.is_empty() {
            return out;
        }
        if self.sel.range_end_tick > self.sel.range_start_tick {
            return self
                .doc
                .project
                .events
                .iter()
                .enumerate()
                .filter_map(|(idx, ev)| {
                    (ev.tick >= self.sel.range_start_tick && ev.tick < self.sel.range_end_tick)
                        .then_some(idx)
                })
                .collect();
        }
        Vec::new()
    }

    pub(super) fn action_smart_delete(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            self.ui.status_text = "No notes selected or in range to delete.".to_string();
            return;
        }
        let prev_sel = self.sel.selected_idx;
        let prev_multi = self.sel.multi_indices.clone();
        let mut removed = Vec::with_capacity(targets.len());
        let mut cur_idx = 0usize;
        let mut del_cursor = 0usize;
        self.doc.project.events.retain(|ev| {
            let idx = cur_idx;
            cur_idx += 1;
            if del_cursor < targets.len() && targets[del_cursor] == idx {
                del_cursor += 1;
                removed.push((idx, ev.clone()));
                false
            } else {
                true
            }
        });
        let removed_count = removed.len();
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.push_undo_entry(UndoEntry::BatchErase {
            items: removed,
            is_undo_restore: true,
            selected_idx: prev_sel,
            multi_indices: prev_multi,
        });
        self.mark_project_mutated();
        self.ui.status_text = format!("Deleted {removed_count} note(s).");
    }

    pub(super) fn action_delete_range(&mut self) {
        if self.sel.range_end_tick <= self.sel.range_start_tick {
            return;
        }
        self.push_undo();
        let before = self.doc.project.events.len();
        let (r0, r1) = (self.sel.range_start_tick, self.sel.range_end_tick);
        self.doc
            .project
            .events
            .retain(|e| e.tick < r0 || e.tick >= r1);
        let removed = before - self.doc.project.events.len();
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.ui.status_text = format!("Cleared {removed} note(s) in range [{r0}..{r1}].");
    }

    pub(super) fn action_ripple_delete_range(&mut self) {
        if self.sel.range_end_tick <= self.sel.range_start_tick {
            return;
        }
        let span = self.sel.range_end_tick - self.sel.range_start_tick;
        let (r0, r1) = (self.sel.range_start_tick, self.sel.range_end_tick);
        self.push_undo();
        self.doc
            .project
            .events
            .retain(|e| e.tick < r0 || e.tick >= r1);
        for ev in &mut self.doc.project.events {
            if ev.tick >= r1 {
                ev.tick -= span;
            }
        }
        self.doc.project.duration_ticks =
            self.doc.project.duration_ticks.saturating_sub(span).max(1);
        apply_timeline_shift_to_metadata(
            &mut self.doc.project,
            &mut self.compact5.c5_pinned_ranges,
            TimelineShiftOp::RippleDelete { start: r0, end: r1 },
        );
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.ui.status_text = format!("Ripple-deleted {span} ticks.");
    }

    pub(super) fn action_insert_silence_range(&mut self) {
        let span = self
            .sel
            .range_end_tick
            .saturating_sub(self.sel.range_start_tick)
            .max(self.active_step_ticks());
        let r0 = self.sel.range_start_tick;
        self.push_undo();
        for ev in &mut self.doc.project.events {
            if ev.tick >= r0 {
                ev.tick = ev.tick.saturating_add(span);
            }
        }
        self.doc.project.duration_ticks = self.doc.project.duration_ticks.saturating_add(span);
        apply_timeline_shift_to_metadata(
            &mut self.doc.project,
            &mut self.compact5.c5_pinned_ranges,
            TimelineShiftOp::InsertSilence { at: r0, span },
        );
        self.mark_project_mutated();
        self.ui.status_text = format!("Inserted {span} ticks of space at {r0}.");
    }

    pub(super) fn action_copy(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            self.ui.status_text = "Nothing selected to copy.".to_string();
            return;
        }
        let min_tick = targets
            .iter()
            .filter_map(|&i| self.doc.project.events.get(i))
            .map(|e| e.tick)
            .min()
            .unwrap_or(0);
        self.sel.clipboard = targets
            .iter()
            .filter_map(|&i| self.doc.project.events.get(i).cloned())
            .map(|mut e| {
                e.tick = e.tick.saturating_sub(min_tick);
                e
            })
            .collect();
        self.ui.status_text = format!("Copied {} note(s) to clipboard.", self.sel.clipboard.len());
    }

    pub(super) fn action_cut(&mut self) {
        self.action_copy();
        if !self.sel.clipboard.is_empty() {
            self.action_smart_delete();
        }
    }

    pub(super) fn action_paste(&mut self) {
        if self.sel.clipboard.is_empty() {
            self.ui.status_text = "Clipboard is empty.".to_string();
            return;
        }
        if self
            .doc
            .project
            .events
            .len()
            .saturating_add(self.sel.clipboard.len())
            > MAX_CLIENT_EVENTS
        {
            self.ui.status_text =
                format!("Cannot paste: would exceed {MAX_CLIENT_EVENTS} note limit.");
            return;
        }
        let anchor = self.sel.range_start_tick;
        self.push_undo();
        let mut new_indices = Vec::with_capacity(self.sel.clipboard.len());
        for ev in &self.sel.clipboard {
            let mut copy = ev.clone();
            copy.tick = anchor.saturating_add(copy.tick);
            let idx = self.doc.project.events.len();
            self.doc.project.events.push(copy);
            new_indices.push(idx);
        }
        self.sel.selected_idx = new_indices.first().copied();
        self.sel.multi_indices = new_indices;
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = format!(
            "Pasted {} note(s) at tick {anchor}.",
            self.sel.clipboard.len()
        );
    }

    pub(super) fn action_duplicate(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        if self.doc.project.events.len().saturating_add(targets.len()) > MAX_CLIENT_EVENTS {
            self.ui.status_text =
                format!("Cannot duplicate: would exceed {MAX_CLIENT_EVENTS} note limit.");
            return;
        }
        let min_t = targets
            .iter()
            .filter_map(|&i| self.doc.project.events.get(i))
            .map(|e| e.tick)
            .min()
            .unwrap_or(0);
        let max_t = targets
            .iter()
            .filter_map(|&i| self.doc.project.events.get(i))
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(min_t);
        let st = self.active_step_ticks();
        let shift = (max_t.saturating_sub(min_t)).max(st);

        self.push_undo();
        let mut clones = Vec::with_capacity(targets.len());
        let mut new_indices = Vec::new();
        for &i in &targets {
            if let Some(mut ev) = self.doc.project.events.get(i).cloned() {
                ev.tick = ev.tick.saturating_add(shift);
                clones.push(ev);
            }
        }
        for c in clones {
            new_indices.push(self.doc.project.events.len());
            self.doc.project.events.push(c);
        }
        self.sel.selected_idx = new_indices.first().copied();
        self.sel.multi_indices = new_indices;
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = format!("Duplicated {} note(s) (+{shift} ticks).", targets.len());
    }

    pub(super) fn action_select_all(&mut self) {
        self.sel.multi_indices = (0..self.doc.project.events.len()).collect();
        self.sel.selected_idx = self.sel.multi_indices.first().copied();
        self.tools.render_cache = None;
        self.sync_selected_inspector();
        self.ui.status_text = format!("Selected all {} event(s).", self.sel.multi_indices.len());
    }

    pub(super) fn action_clear_all_notes(&mut self) {
        if self.doc.project.events.is_empty() {
            return;
        }
        self.push_undo();
        self.doc.project.events.clear();
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.ui.status_text = "Cleared all notes from song.".to_string();
    }

    pub(super) fn action_nudge_horizontal(&mut self, dir: i32, fine: bool) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let step = if fine {
            1i64
        } else {
            self.tools.vp.snap_step_ticks.max(1) as i64
        };
        let delta = dir as i64 * step;
        let deltas: Vec<EventPosDelta> = targets
            .iter()
            .filter_map(|&i| {
                self.doc.project.events.get(i).map(|ev| EventPosDelta {
                    idx: i,
                    tick: ev.tick,
                    row_y: ev.row_y,
                    gear_data: ev.gear_data,
                    raw_midi: ev.raw_midi,
                })
            })
            .collect();
        self.push_undo_entry(UndoEntry::MoveEvents {
            deltas,
            selected_idx: self.sel.selected_idx,
            multi_indices: self.sel.multi_indices.clone(),
        });
        for i in targets {
            if let Some(ev) = self.doc.project.events.get_mut(i) {
                ev.tick = (ev.tick as i64 + delta).max(0) as u32;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    pub(super) fn action_nudge_vertical(&mut self, dir: i32) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let deltas: Vec<EventPosDelta> = targets
            .iter()
            .filter_map(|&i| {
                self.doc.project.events.get(i).map(|ev| EventPosDelta {
                    idx: i,
                    tick: ev.tick,
                    row_y: ev.row_y,
                    gear_data: ev.gear_data,
                    raw_midi: ev.raw_midi,
                })
            })
            .collect();
        self.push_undo_entry(UndoEntry::MoveEvents {
            deltas,
            selected_idx: self.sel.selected_idx,
            multi_indices: self.sel.multi_indices.clone(),
        });
        for i in targets {
            let Some((cell_type, nid, cur_row, cur_gd)) = self
                .doc
                .project
                .events
                .get(i)
                .map(|e| (e.cell_type, e.note_id, e.row_y, e.gear_data))
            else {
                continue;
            };
            let ny = (cur_row as i32 + dir).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
            let actual_delta = ny as i32 - cur_row as i32;
            let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
            let new_gd = if is_gear {
                shift_gear_data_rows(&cur_gd, actual_delta)
            } else {
                cur_gd
            };
            let raw_midi = if is_gear {
                compute_gear_raw_midi(&self.doc.project, nid, ny, &new_gd)
            } else {
                self.doc.project.compute_raw_midi_for_cell(nid, ny as usize)
            };
            if let Some(ev) = self.doc.project.events.get_mut(i) {
                ev.row_y = ny;
                ev.gear_data = new_gd;
                ev.raw_midi = raw_midi;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    pub(super) fn action_adjust_duration(&mut self, dir: i32, fine: bool) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let step = if fine {
            1i64
        } else {
            self.tools.vp.snap_step_ticks.max(1) as i64
        };
        let delta = dir as i64 * step;
        let deltas: Vec<EventDurDelta> = targets
            .iter()
            .filter_map(|&i| {
                self.doc.project.events.get(i).map(|ev| EventDurDelta {
                    idx: i,
                    duration_ticks: ev.duration_ticks,
                })
            })
            .collect();
        self.push_undo_entry(UndoEntry::ResizeEvents {
            deltas,
            selected_idx: self.sel.selected_idx,
            multi_indices: self.sel.multi_indices.clone(),
        });
        for i in targets {
            if let Some(ev) = self.doc.project.events.get_mut(i) {
                ev.duration_ticks = (ev.duration_ticks as i64 + delta).max(1) as u32;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    pub(super) fn action_slice_long_notes_to_steps(&mut self) {
        let st = self.active_step_ticks().max(1);
        let targets: BTreeSet<usize> = self.active_selection_indices().into_iter().collect();
        if targets.is_empty() {
            return;
        }
        let mut projected_total = self.doc.project.events.len();
        for (i, ev) in self.doc.project.events.iter().enumerate() {
            if targets.contains(&i) && ev.cell_type != 2 && ev.duration_ticks > st {
                let steps = (ev.duration_ticks / st).max(1) as usize;
                projected_total = projected_total.saturating_add(steps.saturating_sub(1));
                if projected_total > MAX_CLIENT_EVENTS {
                    self.ui.status_text =
                        format!("Cannot slice notes: would exceed {MAX_CLIENT_EVENTS} note limit.");
                    return;
                }
            }
        }
        self.push_undo();
        let mut out = Vec::with_capacity(projected_total);
        let mut added = 0usize;
        for (i, ev) in self.doc.project.events.iter().enumerate() {
            if !targets.contains(&i) || ev.cell_type == 2 || ev.duration_ticks <= st {
                out.push(ev.clone());
                continue;
            }
            let steps = (ev.duration_ticks / st).max(1);
            for s in 0..steps {
                let mut piece = ev.clone();
                piece.tick = ev.tick.saturating_add(s.saturating_mul(st));
                piece.duration_ticks = st;
                out.push(piece);
                if s > 0 {
                    added += 1;
                }
            }
        }
        self.doc.project.events = out;
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.ui.status_text = format!("Sliced held notes into {st}-tick steps (+{added} notes).");
    }

    pub(super) fn action_stack_chord(&mut self, mode: &str) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let intervals: &[i32] = match mode {
            "octave" => &[12],
            "fifth" => &[7],
            "triad" => &[4, 7],
            _ => &[],
        };
        let projected = self
            .doc
            .project
            .events
            .len()
            .saturating_add(targets.len().saturating_mul(intervals.len()));
        if projected > MAX_CLIENT_EVENTS {
            self.ui.status_text =
                format!("Cannot stack chord: would exceed {MAX_CLIENT_EVENTS} note limit.");
            return;
        }
        self.push_undo();
        let mut created = 0usize;
        let orig_evs: Vec<GMSUEvent> = targets
            .iter()
            .filter_map(|&i| self.doc.project.events.get(i).cloned())
            .collect();
        for ev in orig_evs {
            if ev.cell_type != 0 || !is_musical_note_id(ev.note_id) || ev.key == "drum" {
                continue;
            }
            let base_midi = self
                .doc
                .project
                .compute_raw_midi_for_cell(ev.note_id, ev.row_y as usize)
                as i32;
            for &iv in intervals {
                let target_midi = (base_midi + iv).clamp(0, 127) as u8;
                let mut copy = ev.clone();
                copy.raw_midi = target_midi;
                // Map target MIDI back to best row/accidental for this instrument
                let base = self
                    .doc
                    .project
                    .base_midi_by_key
                    .get(copy.key.as_ref())
                    .copied()
                    .unwrap_or_else(|| default_base_midi_for_key(&copy.key));
                let rel = target_midi as i32 - base;
                if let Some(cand) = instrument_pitch_lookup()
                    .get(copy.key.as_ref())
                    .and_then(|m| m.get(&rel))
                    .and_then(|cands| choose_pitch_candidate(cands, target_midi as i32))
                {
                    copy.note_id = cand.note_id;
                    copy.row_y = cand.row_y as u8;
                    self.doc.project.events.push(copy);
                    created += 1;
                }
            }
        }
        self.mark_project_mutated();
        self.ui.status_text = format!("Added {created} chord harmony note(s).");
    }

    pub(super) fn action_set_total_columns(&mut self, new_cols: u32) {
        let cols = new_cols.clamp(1, 10000);
        let st = self.active_step_ticks().max(1);
        self.push_undo();
        self.doc.project.duration_ticks = cols.saturating_mul(st);
        self.note_panel.ui_total_cols = cols;
        self.mark_project_mutated();
        self.ui.status_text = format!("Set song length to {cols} steps.");
    }

    pub(super) fn action_append_columns(&mut self, add_cols: u32) {
        let cur = self.total_project_cols();
        self.action_set_total_columns(cur.saturating_add(add_cols));
    }

    pub(super) fn action_insert_col_at_cursor(&mut self) {
        let st = self.active_step_ticks().max(1);
        let at_tick = (self.sel.range_start_tick / st) * st;
        self.push_undo();
        for ev in &mut self.doc.project.events {
            if ev.tick >= at_tick {
                ev.tick = ev.tick.saturating_add(st);
            }
        }
        self.doc.project.duration_ticks = self.doc.project.duration_ticks.saturating_add(st);
        apply_timeline_shift_to_metadata(
            &mut self.doc.project,
            &mut self.compact5.c5_pinned_ranges,
            TimelineShiftOp::InsertSilence {
                at: at_tick,
                span: st,
            },
        );
        self.mark_project_mutated();
        self.ui.status_text = format!("Inserted 1 step at tick {at_tick}.");
    }

    pub(super) fn action_remove_col_at_cursor(&mut self) {
        let st = self.active_step_ticks().max(1);
        let at_tick = (self.sel.range_start_tick / st) * st;
        let end_tick = at_tick.saturating_add(st);
        self.push_undo();
        self.doc
            .project
            .events
            .retain(|e| e.tick < at_tick || e.tick >= end_tick);
        for ev in &mut self.doc.project.events {
            if ev.tick >= end_tick {
                ev.tick -= st;
            }
        }
        self.doc.project.duration_ticks =
            self.doc.project.duration_ticks.saturating_sub(st).max(st);
        apply_timeline_shift_to_metadata(
            &mut self.doc.project,
            &mut self.compact5.c5_pinned_ranges,
            TimelineShiftOp::RippleDelete {
                start: at_tick,
                end: end_tick,
            },
        );
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.ui.status_text = format!("Removed step at tick {at_tick}.");
    }

    pub(super) fn action_trim_to_selected_range(&mut self) {
        if self.sel.range_end_tick <= self.sel.range_start_tick {
            return;
        }
        let (r0, r1) = (self.sel.range_start_tick, self.sel.range_end_tick);
        self.push_undo();
        self.doc
            .project
            .events
            .retain(|e| e.tick >= r0 && e.tick < r1);
        for ev in &mut self.doc.project.events {
            ev.tick -= r0;
        }
        self.doc.project.duration_ticks = (r1 - r0).max(1);
        apply_timeline_shift_to_metadata(
            &mut self.doc.project,
            &mut self.compact5.c5_pinned_ranges,
            TimelineShiftOp::TrimKeepRange { start: r0, end: r1 },
        );
        self.sel.range_start_tick = 0;
        self.sel.range_end_tick = self.doc.project.duration_ticks;
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.mark_project_mutated();
        self.sync_ui_from_project();
        self.ui.status_text = format!("Trimmed song to range [{r0}..{r1}].");
    }

    pub(super) fn apply_selected_note_panel_edits(&mut self) {
        let Some(idx) = self.sel.selected_idx else {
            return;
        };
        if idx >= self.doc.project.events.len() {
            return;
        }
        self.push_undo();
        let mut nid = self.note_panel.ev_nid.clamp(1, 34);
        if nid == ID_BLANK {
            nid = 7;
            self.note_panel.ev_nid = nid;
        }
        let row = self.note_panel.ev_row.min((STAFF_ROWS - 1) as u8);
        let (cell_type, key) = cell_type_and_key_for_note_id(nid);
        let is_gear = cell_type == 1;
        let raw_midi = if is_gear {
            let gd = self.doc.project.events[idx].gear_data;
            compute_gear_raw_midi(&self.doc.project, nid, row, &gd)
        } else {
            self.doc
                .project
                .compute_raw_midi_for_cell(nid, row as usize)
        };
        if let Some(ev) = self.doc.project.events.get_mut(idx) {
            ev.tick = self.note_panel.ev_tick;
            ev.duration_ticks = self.note_panel.ev_dur.max(1);
            ev.note_id = nid;
            ev.row_y = row;
            ev.vol_pct = self.note_panel.ev_vol.clamp(1, 100);
            ev.raw_eff_vel = vol_pct_to_midi_vel(ev.vol_pct);
            ev.raw_midi = raw_midi;
            ev.cell_type = cell_type;
            if !is_gear {
                ev.gear_data = [0u8; 10];
            }
            ev.key = std::borrow::Cow::Borrowed(key);
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = "Updated selected event.".to_string();
    }

    pub(super) fn action_trim_empty_end(&mut self) {
        let st = self.active_step_ticks().max(1);
        let max_ev = self
            .doc
            .project
            .events
            .iter()
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(st);
        let cols = max_ev.div_ceil(st).max(1);
        self.action_set_total_columns(cols);
    }

    pub(super) fn action_transpose(&mut self) {
        if self.transpose_panel.transpose_semi == 0 {
            return;
        }
        self.push_undo();
        let moved = transpose_project_events(
            &mut self.doc.project,
            self.transpose_panel.transpose_semi,
            &self.transpose_panel.transpose_key,
            self.transpose_panel.transpose_in_range,
            self.sel.range_start_tick,
            self.sel.range_end_tick,
        );
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = format!(
            "Transposed {moved} note(s) by {:+} semitones.",
            self.transpose_panel.transpose_semi
        );
    }

    pub(super) fn action_save_gear_slots(&mut self) {
        let Some(idx) = self.sel.selected_idx else {
            return;
        };
        let Some(ev_row) = self.doc.project.events.get(idx).map(|ev| ev.row_y) else {
            return;
        };
        let mut gd = [0u8; 10];
        for s in 0..MAX_GEAR_SLOTS {
            let (sub_id, row) = self.note_panel.gear_slots[s];
            if is_musical_note_id(sub_id) {
                gd[s * 2] = sub_id;
                gd[s * 2 + 1] = row.min((STAFF_ROWS - 1) as u8);
            }
        }
        self.push_undo();
        let raw_midi = compute_gear_raw_midi(&self.doc.project, ID_AUDIO_GEAR, ev_row, &gd);
        if let Some(ev) = self.doc.project.events.get_mut(idx) {
            ev.cell_type = 1;
            ev.note_id = ID_AUDIO_GEAR;
            ev.key = std::borrow::Cow::Borrowed("audio_gear");
            ev.gear_data = gd;
            ev.vol_pct = self.note_panel.gear_vol.clamp(1, 100);
            ev.raw_eff_vel = gms_core_public::vol_pct_to_midi_vel(ev.vol_pct);
            ev.raw_midi = raw_midi;
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = "Saved 5-slot AudioGear rack.".to_string();
    }

    pub(super) fn action_reassign_instrument(&mut self) {
        let from_key = self.transpose_panel.rep_from_key.clone();
        let to_key = self.transpose_panel.rep_to_key.clone();
        let snap = self.capture_undo_snapshot();
        let (reassigned, skipped_oob) = reassign_project_instrument(
            &mut self.doc.project,
            &from_key,
            &to_key,
            self.transpose_panel.rep_remap_pitch,
            self.transpose_panel.rep_include_gear,
            self.transpose_panel.replace_in_range,
            self.sel.range_start_tick,
            self.sel.range_end_tick,
        );
        if reassigned == 0 {
            self.ui.status_text = if skipped_oob > 0 {
                format!(
                    "No notes reassigned from '{from_key}' to '{to_key}' ({skipped_oob} skipped out of range)."
                )
            } else {
                format!("No matching '{from_key}' notes to reassign to '{to_key}'.")
            };
            return;
        }
        self.push_undo_snapshot(snap);
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.ui.status_text = if skipped_oob > 0 {
            format!(
                "Reassigned {reassigned} note(s) from '{from_key}' to '{to_key}' ({skipped_oob} skipped out of range)."
            )
        } else {
            format!("Reassigned {reassigned} note(s) from '{from_key}' to '{to_key}'.")
        };
    }

    pub(super) fn action_switch_page(&mut self, delta: i32) {
        let total_pages = self
            .total_project_cols()
            .div_ceil(self.tools.vp.page_size_cols.max(1))
            .max(1);
        let next =
            (self.tools.vp.current_page as i32 + delta).clamp(0, total_pages as i32 - 1) as u32;
        self.tools.vp.current_page = next;
        let start_col = next.saturating_mul(self.tools.vp.page_size_cols);
        self.tools.vp.scroll_x_units = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => start_col.saturating_mul(self.tools.vp.step_ticks) as f32,
            SequencerViewMode::Gmsf => start_col as f32,
        };
    }
}
