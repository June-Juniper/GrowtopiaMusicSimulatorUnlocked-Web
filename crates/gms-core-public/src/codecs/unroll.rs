//! Repeat loop unrolling, step resolution, and GMSF <-> GMSU lifting helpers.
//! Exact port of repeat/unroll/lifting functions from `gms_studio/codecs/converters.py`.

use std::collections::BTreeMap;

use crate::codecs::gmsf_io::GMSFProject;
use crate::error::CodecError;
use crate::models::cells::{get_cell_id, is_musical_note_id, Cell};
use crate::models::gmsu::{GMSUEvent, GMSUProject};
use crate::registry::{
    default_base_midi_for_key, default_base_midi_map, note_id_to_instrument_key, DRUM_MIDI_NOTES,
    DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_REGISTRY, ID_REPEAT_END, ID_REPEAT_START,
    NATURAL_PITCHES, STAFF_ROWS,
};
use crate::round_half_up_clamped;

/// Maximum dense grid column width allowed during repeat-loop unrolling.
pub const MAX_UNROLL_GRID_COLS: usize = 200_000;
/// Maximum step timeline length emitted during repeat-loop unrolling.
pub const MAX_UNROLL_STEPS: usize = 1_000_000;

/// Extracts custom solved base MIDI mappings from metadata string (e.g. `'baseMidi: piano=50, guitar=52'`).
pub fn extract_base_midi_from_metadata(metadata: &str) -> BTreeMap<String, i32> {
    let mut res = BTreeMap::new();
    let Some(pos) = metadata.find("baseMidi:") else {
        return res;
    };
    let rest = &metadata[pos + "baseMidi:".len()..];
    let line = rest.split(['\n', '\r']).next().unwrap_or("");
    for pair in line.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            let k_trim = k.trim();
            let v_trim = v.trim();
            if !k_trim.is_empty() {
                if let Ok(parsed) = v_trim.parse::<i32>() {
                    res.insert(k_trim.to_string(), parsed);
                }
            }
        }
    }
    res
}

/// Merges `DEFAULT_BASE_MIDI_BY_KEY` with any `baseMidi:` tag embedded in `metadata`.
pub fn merge_base_midi_map(
    extra_map: Option<&BTreeMap<String, i32>>,
    metadata: &str,
) -> BTreeMap<String, i32> {
    let mut base_midi_by_key = default_base_midi_map();
    if let Some(extra) = extra_map {
        for (k, &v) in extra {
            base_midi_by_key.insert(k.clone(), v);
        }
    }
    for (k, v) in extract_base_midi_from_metadata(metadata) {
        base_midi_by_key.insert(k, v);
    }
    base_midi_by_key
}

/// Resolves `(instrument_key, midi_note)` for a plain/sub-slot cell, or `(ikey, None)` if out of pitch bounds.
pub fn compute_cell_midi_note(
    note_id: u8,
    row_y: usize,
    base_midi_by_key: &BTreeMap<String, i32>,
    drum_rows: &[usize; 7],
) -> (Option<&'static str>, Option<u8>) {
    let Some(ikey) = note_id_to_instrument_key(note_id) else {
        return (None, None);
    };
    if ikey == "drum" || note_id == 7 {
        let d_idx = drum_rows
            .iter()
            .position(|&dr| dr == row_y)
            .unwrap_or(row_y % DRUM_MIDI_NOTES.len());
        return (Some("drum"), Some(DRUM_MIDI_NOTES[d_idx]));
    }
    let Some(pitches) = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
    else {
        return (Some(ikey), None);
    };
    if row_y >= pitches.len() {
        return (Some(ikey), None);
    }
    let semi = pitches[row_y] as i32;
    let lookup_key = if ikey == "other" { "piano" } else { ikey };
    let base = base_midi_by_key
        .get(ikey)
        .or_else(|| base_midi_by_key.get(lookup_key))
        .copied()
        .unwrap_or_else(|| default_base_midi_for_key(lookup_key));
    let midi = (base + semi).clamp(0, 127) as u8;
    (Some(ikey), Some(midi))
}

/// Resolves the canonical step grid resolution (in MIDI ticks per step frame) for a `GMSUProject`.
/// Priority:
/// 1. Explicit `step_ticks` argument (if > 0)
/// 2. `project.import_quantize_params["step_ticks"]` (if > 0)
/// 3. `stepTicks:(\d+)` tag inside `project.metadata`
/// 4. Default standard 16th grid `max(1, project.ppqn / 4)`
pub fn resolve_project_step_ticks(project: &GMSUProject, step_ticks: Option<u32>) -> u32 {
    if let Some(st) = step_ticks {
        if st > 0 {
            return st;
        }
    }
    if let Some(ref imp) = project.import_quantize_params {
        if let Some(val) = imp.get("step_ticks") {
            if let Some(st) = val.as_u64() {
                if let Some(valid) = u32::try_from(st).ok().filter(|&v| v > 0 && v <= 19_200) {
                    return valid;
                }
            } else if let Some(s) = val.as_str() {
                if let Ok(st) = s.trim().parse::<u32>() {
                    if (1..=19_200).contains(&st) {
                        return st;
                    }
                }
            }
        }
    }
    if let Some(pos) = project.metadata.find("stepTicks:") {
        let rest = project.metadata[pos + "stepTicks:".len()..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            if let Ok(st) = digits.parse::<u32>() {
                if (1..=19_200).contains(&st) {
                    return st;
                }
            }
        }
    }
    (project.ppqn as u32 / 4).max(1)
}

/// Canonical 2D repeat state machine for Growtopia's 14-row staff.
/// Traverses columns from `start_col` to `end_col`, following `ID_REPEAT_START` (12)
/// and `ID_REPEAT_END` (13) markers across all rows.
pub fn unroll_repeat_grid_columns(
    grid: &[Vec<Cell>],
    width: usize,
    rows: usize,
    start_col: usize,
    end_col: Option<usize>,
    max_steps: Option<usize>,
) -> Vec<usize> {
    let eff_width = width.min(MAX_UNROLL_GRID_COLS);
    if eff_width == 0 || grid.is_empty() {
        return Vec::new();
    }
    let eff_rows = rows.min(grid.len());
    if eff_rows == 0 {
        return Vec::new();
    }

    let mut visited_repeats = vec![vec![false; eff_width]; eff_rows];
    let min_x = start_col.min(eff_width.saturating_sub(1));
    let mut x = min_x;
    let limit_col = match end_col {
        None => eff_width,
        Some(ec) => eff_width.min(x.max(ec).saturating_add(1)),
    };
    let max_s = match max_steps {
        Some(ms) if ms > 0 => ms.min(MAX_UNROLL_STEPS),
        _ => eff_width.saturating_mul(50).clamp(4000, MAX_UNROLL_STEPS),
    };

    let mut col_timeline = Vec::new();
    let mut loops = 0usize;

    while x < limit_col && loops < max_s {
        loops += 1;
        col_timeline.push(x);

        let mut repeat_row = None;
        for y in 0..eff_rows {
            let row_cells = &grid[y];
            if x < row_cells.len() {
                let cid = get_cell_id(&row_cells[x]);
                if cid == ID_REPEAT_END && !visited_repeats[y][x] && repeat_row.is_none() {
                    repeat_row = Some(y);
                }
            }
        }

        if let Some(rep_y) = repeat_row {
            visited_repeats[rep_y][x] = true;
            let start_x = (min_x..x).rev().find(|&sx| {
                sx < grid[rep_y].len() && get_cell_id(&grid[rep_y][sx]) == ID_REPEAT_START
            });
            if let Some(sx) = start_x {
                for row_vis in visited_repeats.iter_mut().take(eff_rows) {
                    for flag in row_vis.iter_mut().take(x).skip(sx + 1) {
                        *flag = false;
                    }
                }
                x = sx;
            } else {
                for row_vis in visited_repeats.iter_mut().take(eff_rows) {
                    for flag in row_vis.iter_mut().take(x).skip(min_x) {
                        *flag = false;
                    }
                }
                x = min_x;
            }
        } else {
            x += 1;
        }
    }

    col_timeline
}

/// Fallible variant of [`unroll_gmsu_events`] that rejects timelines whose unroll grid
/// would exceed `MAX_UNROLL_GRID_COLS` before allocating `rep_grid`.
pub fn try_unroll_gmsu_events(
    project: &GMSUProject,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<(Vec<GMSUEvent>, Vec<usize>, u32), CodecError> {
    let st = resolve_project_step_ticks(project, step_ticks);
    let rows = (project.rows as usize).clamp(1, STAFF_ROWS);
    let has_repeats = project
        .events
        .iter()
        .any(|e| e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END);

    if !has_repeats {
        let active: Vec<GMSUEvent> = project
            .events
            .iter()
            .filter(|e| {
                e.tick >= start_tick
                    && end_tick.is_none_or(|et| e.tick <= et)
                    && e.cell_type != 2
                    && e.note_id != ID_REPEAT_START
                    && e.note_id != ID_REPEAT_END
            })
            .cloned()
            .collect();
        return Ok((active, Vec::new(), project.duration_ticks));
    }

    let max_ev_t = project
        .events
        .iter()
        .map(|e| e.tick as u64 + e.duration_ticks.max(1) as u64)
        .max()
        .unwrap_or(0);
    let total_t = (project.duration_ticks as u64).max(max_ev_t);
    let width_f = (total_t as f64 / st as f64).ceil();
    if !width_f.is_finite() || width_f > MAX_UNROLL_GRID_COLS as f64 {
        return Err(CodecError::InvalidData(format!(
            "Unroll grid width exceeds maximum {MAX_UNROLL_GRID_COLS} columns."
        )));
    }
    let max_frame = project
        .events
        .iter()
        .map(|e| round_half_up_clamped(e.tick as f64 / st as f64).max(0))
        .max()
        .unwrap_or(0);
    if max_frame >= MAX_UNROLL_GRID_COLS as i64 {
        return Err(CodecError::InvalidData(format!(
            "Unroll grid max frame {max_frame} exceeds maximum {MAX_UNROLL_GRID_COLS} columns."
        )));
    }
    let width = (width_f as usize).max(max_frame as usize + 1).max(1);
    if width > MAX_UNROLL_GRID_COLS {
        return Err(CodecError::InvalidData(format!(
            "Unroll grid width {width} exceeds maximum {MAX_UNROLL_GRID_COLS} columns."
        )));
    }

    let mut rep_grid = vec![vec![Cell::Note(0); width]; rows];
    for e in &project.events {
        if e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END {
            let c = round_half_up_clamped(e.tick as f64 / st as f64)
                .clamp(0, (width - 1) as i64) as usize;
            let r = (e.row_y as usize).min(rows - 1);
            if rep_grid[r][c].id() == 0 || e.note_id == ID_REPEAT_END {
                rep_grid[r][c] = Cell::Note(e.note_id);
            }
        }
    }

    let start_c = (start_tick / st).min((width - 1) as u32) as usize;
    let end_c = end_tick.map(|et| (et / st).min((width - 1) as u32) as usize);
    let col_timeline = unroll_repeat_grid_columns(&rep_grid, width, rows, start_c, end_c, None);

    let mut by_frame: BTreeMap<usize, Vec<(i64, &GMSUEvent)>> = BTreeMap::new();
    for e in &project.events {
        if e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END {
            continue;
        }
        let f_idx = round_half_up_clamped(e.tick as f64 / st as f64).max(0) as usize;
        let dt = e.tick as i64 - (f_idx as i64 * st as i64);
        by_frame.entry(f_idx).or_default().push((dt, e));
    }

    let mut active_evs: Vec<GMSUEvent> = Vec::new();
    let origin_tick = start_c as i64 * st as i64;
    for (play_step, &f_idx) in col_timeline.iter().enumerate() {
        let base_t = origin_tick + play_step as i64 * st as i64;
        if let Some(frame_evs) = by_frame.get(&f_idx) {
            for &(dt, e) in frame_evs {
                let ev_t = (base_t + dt).max(0);
                if ev_t < start_tick as i64 && play_step == 0 && start_tick > 0 {
                    continue;
                }
                if let Some(et) = end_tick {
                    if e.tick > et {
                        continue;
                    }
                }
                let mut ec = e.clone();
                ec.tick = ev_t.min(u32::MAX as i64) as u32;
                active_evs.push(ec);
            }
        }
    }

    active_evs.sort_by_key(|e| (e.tick, if e.cell_type == 2 { 0u8 } else { 1u8 }, e.row_y));
    let max_active_end = active_evs
        .iter()
        .map(|e| e.tick as u64 + e.duration_ticks.max(1) as u64)
        .max()
        .unwrap_or(0);
    let unrolled_dur = ((col_timeline.len() as u64 * st as u64).max(max_active_end))
        .min(u32::MAX as u64) as u32;

    Ok((active_evs, col_timeline, unrolled_dur))
}

/// Unrolls unquantized `GMSUProject` events through its repeat loops (`|:` 12 and `:|` 13).
/// Preserves exact sub-frame micro-timing (`dt`) and note durations (`duration_ticks`)
/// across repeated loop passes.
///
/// Returns `(unrolled_events, col_timeline, total_ticks)`.
pub fn unroll_gmsu_events(
    project: &GMSUProject,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> (Vec<GMSUEvent>, Vec<usize>, u32) {
    try_unroll_gmsu_events(project, start_tick, end_tick, step_ticks)
        .unwrap_or_else(|_| (Vec::new(), Vec::new(), 0))
}

/// Maps original `tempo_map` entries onto the unrolled `col_timeline` when repeat loops expand playback.
/// Exact port of `converters.py::_unroll_tempo_map`.
pub fn unroll_tempo_map(
    tempo_map: &[(u32, u32)],
    col_timeline: &[usize],
    step_ticks: u32,
    default_us: u32,
) -> Vec<(u32, u32)> {
    let st = step_ticks.max(1);
    let def_us = default_us.max(1);
    if col_timeline.is_empty() {
        let mut res: Vec<(u32, u32)> = tempo_map
            .iter()
            .map(|&(t, u)| (t, u.max(1)))
            .collect();
        res.sort_by_key(|&(t, _)| t);
        if res.is_empty() {
            return vec![(0, def_us)];
        }
        if res[0].0 > 0 {
            res.insert(0, (0, def_us));
        }
        return res;
    }

    let mut by_frame: BTreeMap<usize, Vec<(i64, u32)>> = BTreeMap::new();
    for &(t_tick, us_qn) in tempo_map {
        let us_val = us_qn.max(1);
        let f_idx = round_half_up_clamped(t_tick as f64 / st as f64).max(0) as usize;
        let dt = t_tick as i64 - (f_idx as i64 * st as i64);
        by_frame.entry(f_idx).or_default().push((dt, us_val));
    }
    for entries in by_frame.values_mut() {
        entries.sort_by_key(|&(dt, _)| dt);
    }

    let mut unrolled: Vec<(u32, u32)> = Vec::new();
    let mut last_us: Option<u32> = None;
    for (play_step, &f_idx) in col_timeline.iter().enumerate() {
        let base_t = play_step as i64 * st as i64;
        if let Some(entries) = by_frame.get(&f_idx) {
            for &(dt, us_val) in entries {
                let ev_t = (base_t + dt).max(0).min(u32::MAX as i64) as u32;
                if let Some(last) = unrolled.last_mut() {
                    if last.0 == ev_t {
                        last.1 = us_val;
                        last_us = Some(us_val);
                        continue;
                    }
                }
                if last_us != Some(us_val) || ev_t == 0 {
                    unrolled.push((ev_t, us_val));
                    last_us = Some(us_val);
                }
            }
        }
    }

    if unrolled.is_empty() {
        vec![(0, def_us)]
    } else {
        if unrolled[0].0 > 0 {
            unrolled.insert(0, (0, def_us));
        }
        unrolled
    }
}

/// Lifts a quantized `GMSFProject` into an unquantized `GMSUProject` for editing.
pub fn gmsf_to_gmsu(gmsf: &GMSFProject, ppqn: u16, legacy_drums: bool) -> GMSUProject {
    let drum_rows = if legacy_drums {
        &DRUM_ROWS_LEGACY_BUGGY
    } else {
        &DRUM_ROWS_FIXED
    };
    let ppqn_val = ppqn.max(1);
    let step_ticks = (ppqn_val as u32 / 4).max(1);
    let rows = gmsf.rows.min(STAFF_ROWS);
    let cols = gmsf.columns;
    let bpm = gmsf.bpm;
    let base_midi_by_key = merge_base_midi_map(None, &gmsf.metadata);
    let mut events = Vec::new();

    for c in 0..cols {
        let tick = (c as u32).saturating_mul(step_ticks);
        for (r, row) in gmsf.grid.iter().enumerate().take(rows) {
            let cell = row.get(c).copied().unwrap_or(Cell::Note(0));
            match cell {
                Cell::AudioGear(gear) => {
                    for s in 0..crate::registry::MAX_GEAR_SLOTS {
                        let nid = gear.gear_data[s * 2];
                        let s_row = (gear.gear_data[s * 2 + 1] as usize).min(rows.saturating_sub(1));
                        if !is_musical_note_id(nid) {
                            continue;
                        }
                        let (ikey_opt, raw_midi_opt) =
                            compute_cell_midi_note(nid, s_row, &base_midi_by_key, drum_rows);
                        let ikey = ikey_opt.unwrap_or("piano");
                        let raw_midi = raw_midi_opt.unwrap_or_else(|| {
                            let pitches = GT_REGISTRY
                                .notes
                                .get(nid as usize)
                                .and_then(|n| n.pitches)
                                .unwrap_or(NATURAL_PITCHES);
                            let semi = pitches.get(s_row).copied().unwrap_or(0) as i32;
                            let base = base_midi_by_key
                                .get(ikey)
                                .copied()
                                .unwrap_or_else(|| default_base_midi_for_key(ikey));
                            (base + semi).clamp(0, 127) as u8
                        });
                        let raw_vel = ((gear.volume as f64 * 127.0) / 100.0)
                            .round_ties_even()
                            .clamp(1.0, 127.0) as i32;
                        events.push(GMSUEvent::new(
                            tick as i64,
                            step_ticks as i64,
                            0,
                            nid as i32,
                            s_row as i32,
                            gear.volume as i32,
                            raw_midi as i32,
                            raw_vel,
                            Some(ikey),
                            None,
                        ));
                    }
                }
                Cell::Note(cid) if cid == ID_REPEAT_START || cid == ID_REPEAT_END => {
                    events.push(GMSUEvent::new(
                        tick as i64,
                        step_ticks as i64,
                        2,
                        cid as i32,
                        r as i32,
                        100,
                        60,
                        127,
                        Some("other"),
                        None,
                    ));
                }
                Cell::Note(nid) if is_musical_note_id(nid) => {
                    let (ikey_opt, raw_midi_opt) =
                        compute_cell_midi_note(nid, r, &base_midi_by_key, drum_rows);
                    let ikey = ikey_opt.unwrap_or("piano");
                    let raw_midi = raw_midi_opt.unwrap_or_else(|| {
                        let pitches = GT_REGISTRY
                            .notes
                            .get(nid as usize)
                            .and_then(|n| n.pitches)
                            .unwrap_or(NATURAL_PITCHES);
                        let semi = pitches.get(r).copied().unwrap_or(0) as i32;
                        let base = base_midi_by_key
                            .get(ikey)
                            .copied()
                            .unwrap_or_else(|| default_base_midi_for_key(ikey));
                        (base + semi).clamp(0, 127) as u8
                    });
                    events.push(GMSUEvent::new(
                        tick as i64,
                        step_ticks as i64,
                        0,
                        nid as i32,
                        r as i32,
                        100,
                        raw_midi as i32,
                        127,
                        Some(ikey),
                        None,
                    ));
                }
                _ => {}
            }
        }
    }

    let mut proj = GMSUProject::new(ppqn_val, bpm as f64);
    proj.audio_gear_id = gmsf.audio_gear_id;
    proj.rows = rows as u8;
    proj.legacy_drums = legacy_drums;
    proj.duration_ticks = (cols as u32).saturating_mul(step_ticks);
    proj.base_midi_by_key = base_midi_by_key;
    proj.events = events;
    proj.metadata = gmsf.metadata.clone();
    proj
}
