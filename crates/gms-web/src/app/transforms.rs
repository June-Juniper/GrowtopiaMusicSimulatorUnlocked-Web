//! Pure `GMSUProject` pitch, instrument, AudioGear, and song-settings transforms.

use gms_core_public::bpm_to_us_per_qn;
use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    choose_pitch_candidate, compute_raw_midi_for_cell, default_base_midi_for_key, get_note_info,
    instrument_key_to_default_note_id, instrument_pitch_lookup, note_id_to_instrument_key,
    DRUM_MIDI_NOTES, DRUM_NAMES, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS,
    ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use gms_renderer::sequencer::{SequencerViewMode, SequencerViewportState};

#[derive(Clone, Copy, Debug)]
pub(super) enum TimelineShiftOp {
    TrimKeepRange { start: u32, end: u32 },
    RippleDelete { start: u32, end: u32 },
    InsertSilence { at: u32, span: u32 },
}

/// Shifts/clamps `project.tempo_map` and `pinned_ranges` consistently for timeline edits.
pub(super) fn apply_timeline_shift_to_metadata(
    project: &mut GMSUProject,
    pinned_ranges: &mut Vec<(u32, u32)>,
    op: TimelineShiftOp,
) {
    match op {
        TimelineShiftOp::TrimKeepRange { start, end } => {
            if !project.tempo_map.is_empty() {
                let segs = project.build_tempo_segments();
                let idx_at_start = segs
                    .partition_point(|s| s.start_tick <= start)
                    .saturating_sub(1);
                let us_at_start = segs[idx_at_start].us_per_qn;
                let mut new_map = vec![(0u32, us_at_start)];
                for seg in segs {
                    if seg.start_tick > start && seg.start_tick < end {
                        let shifted = seg.start_tick - start;
                        if new_map.last().is_none_or(|&(_, u)| u != seg.us_per_qn) {
                            new_map.push((shifted, seg.us_per_qn));
                        }
                    }
                }
                project.tempo_map = new_map;
            }
            pinned_ranges.retain_mut(|(p0, p1)| {
                let np0 = (*p0).max(start).min(end) - start;
                let np1 = (*p1).max(start).min(end) - start;
                if np1 > np0 {
                    *p0 = np0;
                    *p1 = np1;
                    true
                } else {
                    false
                }
            });
        }
        TimelineShiftOp::RippleDelete { start, end } => {
            let span = end.saturating_sub(start);
            if span == 0 {
                return;
            }
            if !project.tempo_map.is_empty() {
                let segs = project.build_tempo_segments();
                let mut new_map: Vec<(u32, u32)> = Vec::with_capacity(segs.len());
                for seg in &segs {
                    if seg.start_tick < start {
                        new_map.push((seg.start_tick, seg.us_per_qn));
                    }
                }
                let idx_at_end = segs
                    .partition_point(|s| s.start_tick <= end)
                    .saturating_sub(1);
                let us_at_end = segs[idx_at_end].us_per_qn;
                if start == 0 || new_map.last().is_none_or(|&(_, u)| u != us_at_end) {
                    new_map.push((start, us_at_end));
                }
                for seg in &segs {
                    if seg.start_tick > end {
                        let shifted = seg.start_tick - span;
                        if new_map.last().is_none_or(|&(_, u)| u != seg.us_per_qn) {
                            new_map.push((shifted, seg.us_per_qn));
                        }
                    }
                }
                project.tempo_map = new_map;
            }
            let collapse_tick = |t: u32| -> u32 {
                if t <= start {
                    t
                } else if t < end {
                    start
                } else {
                    t - span
                }
            };
            pinned_ranges.retain_mut(|(p0, p1)| {
                let np0 = collapse_tick(*p0);
                let np1 = collapse_tick(*p1);
                if np1 > np0 {
                    *p0 = np0;
                    *p1 = np1;
                    true
                } else {
                    false
                }
            });
        }
        TimelineShiftOp::InsertSilence { at, span } => {
            if span == 0 {
                return;
            }
            if !project.tempo_map.is_empty() {
                let segs = project.build_tempo_segments();
                let mut new_map: Vec<(u32, u32)> = Vec::with_capacity(segs.len());
                for seg in segs {
                    if seg.start_tick < at || (at == 0 && seg.start_tick == 0) {
                        new_map.push((seg.start_tick, seg.us_per_qn));
                    } else {
                        new_map.push((seg.start_tick.saturating_add(span), seg.us_per_qn));
                    }
                }
                project.tempo_map = new_map;
            }
            for (p0, p1) in pinned_ranges.iter_mut() {
                if *p0 >= at {
                    *p0 = p0.saturating_add(span);
                }
                if *p1 > at {
                    *p1 = p1.saturating_add(span);
                }
            }
        }
    }
    pinned_ranges.dedup();
}

#[inline]
pub(super) fn cell_type_and_key_for_note_id(nid: u8) -> (u8, &'static str) {
    if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
        (2, "other")
    } else if nid == ID_AUDIO_GEAR {
        (1, "audio_gear")
    } else {
        (0, note_id_to_instrument_key(nid).unwrap_or("other"))
    }
}

pub(super) fn shift_gear_data_rows(orig_gd: &[u8; 10], delta_row: i32) -> [u8; 10] {
    let mut gd = *orig_gd;
    if delta_row != 0 {
        for s in 0..MAX_GEAR_SLOTS {
            if gd[s * 2] != 0 {
                gd[s * 2 + 1] =
                    (gd[s * 2 + 1] as i32 + delta_row).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
            }
        }
    }
    gd
}

pub(super) fn compute_gear_raw_midi(
    project: &GMSUProject,
    ev_nid: u8,
    ev_row: u8,
    gd: &[u8; 10],
) -> u8 {
    for s in 0..MAX_GEAR_SLOTS {
        let sub_id = gd[s * 2];
        if sub_id != 0 && is_musical_note_id(sub_id) {
            return project.compute_raw_midi_for_cell(sub_id, gd[s * 2 + 1] as usize);
        }
    }
    project.compute_raw_midi_for_cell(ev_nid, ev_row as usize)
}

pub(super) fn transpose_project_events(
    project: &mut GMSUProject,
    semi: i32,
    transpose_key: &str,
    in_range: bool,
    range_start_tick: u32,
    range_end_tick: u32,
) -> usize {
    if semi == 0 {
        return 0;
    }
    let lookup = instrument_pitch_lookup();
    let mut moved = 0usize;
    let base_map = project.base_midi_by_key.clone();
    let legacy_drums = project.legacy_drums;
    let rows = project.rows;

    let find_cand = |key: &str, cur_midi: u8| -> Option<(u8, u8, u8)> {
        let new_midi = (cur_midi as i32 + semi).clamp(0, 127) as u8;
        let lookup_key = if key == "other" { "piano" } else { key };
        let base = base_map
            .get(key)
            .or_else(|| base_map.get(lookup_key))
            .copied()
            .unwrap_or_else(|| default_base_midi_for_key(lookup_key));
        let rel = new_midi as i32 - base;
        lookup
            .get(lookup_key)
            .and_then(|m| m.get(&rel))
            .and_then(|cands| choose_pitch_candidate(cands, new_midi as i32))
            .map(|cand| (new_midi, cand.note_id, cand.row_y as u8))
    };

    // Resolve slot MIDI directly without borrowing `project.events` or cloning `GMSUProject`
    let compute_slot_midi = |sub_id: u8, sub_row: u8| -> u8 {
        compute_raw_midi_for_cell(
            rows as usize,
            legacy_drums,
            &base_map,
            sub_id,
            sub_row as usize,
        )
    };

    for ev in &mut project.events {
        if in_range && (ev.tick < range_start_tick || ev.tick >= range_end_tick) {
            continue;
        }
        if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            let mut slot0_midi: Option<u8> = None;
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_row = ev.gear_data[s * 2 + 1];
                if sub_id == 0 || !is_musical_note_id(sub_id) {
                    continue;
                }
                let sub_key = note_id_to_instrument_key(sub_id).unwrap_or("other");
                if sub_key == "drum" {
                    continue;
                }
                if transpose_key != "ALL" && sub_key != transpose_key {
                    continue;
                }
                let cur_midi = compute_slot_midi(sub_id, sub_row);
                if let Some((new_midi, new_id, new_row)) = find_cand(sub_key, cur_midi) {
                    ev.gear_data[s * 2] = new_id;
                    ev.gear_data[s * 2 + 1] = new_row;
                    if s == 0 {
                        slot0_midi = Some(new_midi);
                    }
                    moved += 1;
                }
            }
            if let Some(m) = slot0_midi {
                ev.raw_midi = m;
            }
            continue;
        }
        if ev.cell_type != 0 || ev.key == "drum" || !is_musical_note_id(ev.note_id) {
            continue;
        }
        if transpose_key != "ALL" && ev.key != transpose_key {
            continue;
        }
        if let Some((new_midi, new_id, new_row)) = find_cand(&ev.key, ev.raw_midi) {
            ev.raw_midi = new_midi;
            ev.note_id = new_id;
            ev.row_y = new_row;
            moved += 1;
        }
    }
    moved
}

pub(super) fn map_note_id_to_instrument(old_nid: u8, to_key: &str) -> u8 {
    let base_id = instrument_key_to_default_note_id(to_key);
    if matches!(to_key, "drum" | "spooky" | "festive") {
        return base_id;
    }
    let offset = match get_note_info(old_nid).and_then(|info| info.accidental) {
        Some('#') => 1,
        Some('b') => 2,
        _ => 0,
    };
    base_id + offset
}

pub(super) fn resolve_reassigned_note_and_row(
    project: &GMSUProject,
    to_key: &str,
    src_raw_midi: u8,
    src_row_y: u8,
) -> Option<(u8, u8)> {
    if to_key == "drum" {
        let d_idx = DRUM_MIDI_NOTES
            .iter()
            .position(|&d| d == src_raw_midi)
            .unwrap_or((src_row_y as usize) % DRUM_MIDI_NOTES.len());
        let row_y = if project.legacy_drums {
            DRUM_ROWS_LEGACY_BUGGY[d_idx]
        } else {
            DRUM_ROWS_FIXED[d_idx]
        };
        return Some((7, row_y as u8));
    }

    let lookup = instrument_pitch_lookup();
    let lookup_key = if to_key == "other" { "piano" } else { to_key };
    let pmap = lookup.get(lookup_key).or_else(|| lookup.get("piano"))?;
    let base_m = project
        .base_midi_by_key
        .get(to_key)
        .or_else(|| project.base_midi_by_key.get(lookup_key))
        .copied()
        .unwrap_or_else(|| default_base_midi_for_key(lookup_key));

    let mut rel = (src_raw_midi as i32).saturating_sub(base_m);
    if project.fold_octave && !pmap.contains_key(&rel) {
        if let (Some(&min_s), Some(&max_s)) = (pmap.keys().next(), pmap.keys().next_back()) {
            if rel < min_s {
                let steps = (min_s as i64 - rel as i64 + 11) / 12;
                rel = (rel as i64 + steps * 12) as i32;
            }
            if rel > max_s {
                let steps = (rel as i64 - max_s as i64 + 11) / 12;
                rel = (rel as i64 - steps * 12) as i32;
            }
        }
    }

    let cands = pmap.get(&rel)?;
    let chosen = choose_pitch_candidate(cands, src_raw_midi as i32)?;
    Some((chosen.note_id, chosen.row_y as u8))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reassign_project_instrument(
    project: &mut GMSUProject,
    from_key: &str,
    to_key: &str,
    remap_pitch: bool,
    include_gear: bool,
    in_range: bool,
    range_start_tick: u32,
    range_end_tick: u32,
) -> (usize, usize) {
    let mut reassigned = 0usize;
    let mut skipped_oob = 0usize;

    for idx in 0..project.events.len() {
        let within = {
            let ev = &project.events[idx];
            !in_range
                || range_end_tick <= range_start_tick
                || (ev.tick >= range_start_tick && ev.tick < range_end_tick)
        };
        if !within {
            continue;
        }

        let (cell_type, note_id, row_y, raw_midi) = {
            let ev = &project.events[idx];
            (ev.cell_type, ev.note_id, ev.row_y, ev.raw_midi)
        };

        if cell_type == 2 || note_id == ID_REPEAT_START || note_id == ID_REPEAT_END {
            continue;
        }

        if cell_type == 1 || note_id == ID_AUDIO_GEAR {
            if !include_gear {
                continue;
            }
            let mut new_gd = project.events[idx].gear_data;
            let mut slot_mutated = false;
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = new_gd[s * 2];
                let sub_row = new_gd[s * 2 + 1];
                if sub_id == 0 || !is_musical_note_id(sub_id) {
                    continue;
                }
                let sub_key = note_id_to_instrument_key(sub_id).unwrap_or("other");
                if from_key != "ALL" && sub_key != from_key {
                    continue;
                }
                if remap_pitch {
                    let src_midi = project.compute_raw_midi_for_cell(sub_id, sub_row as usize);
                    if let Some((new_id, new_row)) =
                        resolve_reassigned_note_and_row(project, to_key, src_midi, sub_row)
                    {
                        if new_id != sub_id || new_row != sub_row {
                            new_gd[s * 2] = new_id;
                            new_gd[s * 2 + 1] = new_row;
                            slot_mutated = true;
                            reassigned += 1;
                        }
                    } else {
                        skipped_oob += 1;
                    }
                } else {
                    let new_id = map_note_id_to_instrument(sub_id, to_key);
                    if new_id != sub_id {
                        new_gd[s * 2] = new_id;
                        slot_mutated = true;
                        reassigned += 1;
                    }
                }
            }
            if slot_mutated {
                let new_gear_midi = compute_gear_raw_midi(project, note_id, row_y, &new_gd);
                let ev = &mut project.events[idx];
                ev.gear_data = new_gd;
                ev.raw_midi = new_gear_midi;
            }
            continue;
        }

        if cell_type != 0 || !is_musical_note_id(note_id) {
            continue;
        }

        let key_already_to = {
            let ev_key = project.events[idx].key.as_ref();
            let src_key = if ev_key.is_empty() {
                note_id_to_instrument_key(note_id).unwrap_or("other")
            } else {
                ev_key
            };
            if from_key != "ALL" && src_key != from_key {
                continue;
            }
            ev_key == to_key
        };

        if remap_pitch {
            if let Some((new_id, new_row)) =
                resolve_reassigned_note_and_row(project, to_key, raw_midi, row_y)
            {
                if new_id != note_id || new_row != row_y || !key_already_to {
                    let ev = &mut project.events[idx];
                    ev.note_id = new_id;
                    ev.row_y = new_row;
                    ev.key = gms_core_public::models::intern_instrument_key(to_key);
                    reassigned += 1;
                }
            } else {
                skipped_oob += 1;
            }
        } else {
            let new_id = map_note_id_to_instrument(note_id, to_key);
            let new_midi = project.compute_raw_midi_for_cell(new_id, row_y as usize);
            if new_id != note_id || !key_already_to || raw_midi != new_midi {
                let ev = &mut project.events[idx];
                ev.note_id = new_id;
                ev.key = gms_core_public::models::intern_instrument_key(to_key);
                ev.raw_midi = new_midi;
                reassigned += 1;
            }
        }
    }

    (reassigned, skipped_oob)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_song_settings_to_project(
    project: &mut GMSUProject,
    new_bpm: u16,
    new_ppqn: u16,
    vel_tolerance: u8,
    fold_octave: bool,
    legacy_drums: bool,
    range_start_tick: &mut u32,
    range_end_tick: &mut u32,
    c5_pinned_ranges: &mut Vec<(u32, u32)>,
    q_step_ticks: &mut u32,
    vp: &mut SequencerViewportState,
) {
    let old_bpm = project.bpm;
    let old_ppqn = project.ppqn.max(1);
    let clamped_bpm = new_bpm.clamp(1, 1000);
    let clamped_ppqn = new_ppqn.clamp(24, 1920);

    if clamped_bpm != old_bpm {
        let new_default_us = bpm_to_us_per_qn(clamped_bpm as f64);
        if project.tempo_map.is_empty()
            || (project.tempo_map.len() == 1 && project.tempo_map[0].0 == 0)
        {
            project.tempo_map = vec![(0, new_default_us)];
        } else if old_bpm > 0 {
            let ratio = old_bpm as f64 / clamped_bpm as f64;
            for (_, us_qn) in &mut project.tempo_map {
                *us_qn = ((*us_qn as f64) * ratio).round_ties_even().max(1.0) as u32;
            }
        }
    }

    if clamped_ppqn != old_ppqn {
        let scale = clamped_ppqn as f64 / old_ppqn as f64;
        let rescale_tick = |t: u32| -> u32 {
            ((t as f64 * scale)
                .round_ties_even()
                .clamp(0.0, u32::MAX as f64)) as u32
        };
        for ev in &mut project.events {
            ev.tick = rescale_tick(ev.tick);
            ev.duration_ticks = rescale_tick(ev.duration_ticks).max(1);
        }
        for (t_tick, _) in &mut project.tempo_map {
            *t_tick = rescale_tick(*t_tick);
        }
        if let Some(ref mut imp) = project.import_quantize_params {
            if let Some(val) = imp.get_mut("step_ticks") {
                if let Some(old_st) = val.as_u64() {
                    let scaled_st = ((old_st as f64 * scale)
                        .round_ties_even()
                        .clamp(1.0, 19_200.0)) as u64;
                    *val = serde_json::json!(scaled_st);
                }
            }
        }
        *range_start_tick = rescale_tick(*range_start_tick);
        *range_end_tick = rescale_tick(*range_end_tick);
        for (p0, p1) in c5_pinned_ranges.iter_mut() {
            *p0 = rescale_tick(*p0);
            *p1 = rescale_tick(*p1);
        }
        c5_pinned_ranges.retain(|&(p0, p1)| p1 > p0);
        if *q_step_ticks > 0 {
            *q_step_ticks = rescale_tick(*q_step_ticks).max(1);
        }
        if vp.view_mode == SequencerViewMode::Gmsu {
            if let Some(ref mut unit) = vp.playhead_unit {
                *unit = (*unit as f64 * scale) as f32;
            }
            vp.scroll_x_units = (vp.scroll_x_units as f64 * scale) as f32;
        }
    }

    project.bpm = clamped_bpm;
    project.ppqn = clamped_ppqn;
    project.vel_tolerance = vel_tolerance.min(50);
    project.fold_octave = fold_octave;
    project.legacy_drums = legacy_drums;
}

pub(super) fn format_note_label(nid: u8) -> String {
    if let Some(info) = get_note_info(nid) {
        match (info.letter, info.accidental) {
            (Some(l), Some(a)) => format!("[{nid:02}] {} ({l}{a})", info.name),
            (Some(l), None) => format!("[{nid:02}] {} ({l})", info.name),
            _ => format!("[{nid:02}] {}", info.name),
        }
    } else {
        format!("[{nid:02}] Note {nid}")
    }
}

pub(super) fn format_gear_slot_label(nid: u8) -> String {
    if nid == 0 || !is_musical_note_id(nid) {
        return "Empty".to_string();
    }
    get_note_info(nid)
        .map(|info| info.name.to_string())
        .unwrap_or_else(|| "Empty".to_string())
}

pub(super) fn format_cursor_drum_label(row: u8, legacy_drums: bool) -> &'static str {
    let drum_order = if legacy_drums {
        DRUM_ROWS_LEGACY_BUGGY
    } else {
        DRUM_ROWS_FIXED
    };
    drum_order
        .iter()
        .position(|&dr| dr == row as usize)
        .map(|d_idx| DRUM_NAMES[d_idx])
        .unwrap_or("-")
}

pub(super) fn format_gear_row_label(nid: u8, row: u8, legacy_drums: bool) -> String {
    let r = (row as usize).min(STAFF_ROWS - 1);
    if nid == 0 || !is_musical_note_id(nid) {
        return "—".to_string();
    }
    if note_id_to_instrument_key(nid) == Some("drum") {
        let drum_order = if legacy_drums {
            DRUM_ROWS_LEGACY_BUGGY
        } else {
            DRUM_ROWS_FIXED
        };
        let d_idx = drum_order
            .iter()
            .position(|&dr| dr == r)
            .unwrap_or(r % DRUM_NAMES.len());
        return format!("{r}: {}", DRUM_NAMES[d_idx]);
    }
    let acc = match get_note_info(nid).and_then(|i| i.accidental) {
        Some('#') => "#",
        Some('b') => "b",
        _ => "",
    };
    format!("{r}: {}{acc}", GT_ROW_NOTE_LETTERS[r])
}
