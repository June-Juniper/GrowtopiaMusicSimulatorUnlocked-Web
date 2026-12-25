//! Repeat loop unrolling, step resolution, and unrolled tempo-timeline helpers.
//! Exact port of repeat/unroll functions from `gms_studio/codecs/converters.py`.

use std::collections::BTreeMap;

use crate::error::CodecError;
use crate::models::cells::Cell;
use crate::models::gmsu::{GMSUEvent, GMSUProject};
use crate::registry::{ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS};
use crate::{bpm_to_us_per_qn, round_half_up_clamped};

// Re-exports preserving backward-compatible paths from `codecs::unroll`.
pub use crate::codecs::lift::{extract_base_midi_from_metadata, gmsf_to_gmsu, merge_base_midi_map};
pub use crate::registry::compute_cell_midi_note;

/// Maximum dense grid column width allowed during repeat-loop unrolling.
pub const MAX_UNROLL_GRID_COLS: usize = 200_000;
/// Maximum step timeline length emitted during repeat-loop unrolling.
pub const MAX_UNROLL_STEPS: usize = 1_000_000;
/// Maximum number of unrolled `GMSUEvent` items emitted by `try_unroll_gmsu_events`.
pub const MAX_UNROLLED_EVENTS: usize = 1_000_000;
/// Maximum number of unrolled tempo map entries emitted by `unroll_tempo_map`.
pub const MAX_UNROLLED_TEMPO_EVENTS: usize = 200_000;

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

    let has_repeat_end = grid.iter().take(eff_rows).any(|row| {
        let row_end = limit_col.min(row.len());
        min_x < row_end
            && row[min_x..row_end]
                .iter()
                .any(|c| matches!(c, Cell::Note(ID_REPEAT_END)))
    });
    if !has_repeat_end {
        let count = limit_col.saturating_sub(min_x).min(max_s);
        return (min_x..min_x + count).collect();
    }

    let mut visited_repeats = vec![vec![false; eff_width]; eff_rows];

    let mut col_timeline = Vec::new();
    let mut loops = 0usize;

    while x < limit_col && loops < max_s {
        loops += 1;
        col_timeline.push(x);

        let mut repeat_row = None;
        for y in 0..eff_rows {
            let row_cells = &grid[y];
            if x < row_cells.len()
                && matches!(row_cells[x], Cell::Note(ID_REPEAT_END))
                && !visited_repeats[y][x]
                && repeat_row.is_none()
            {
                repeat_row = Some(y);
            }
        }

        if let Some(rep_y) = repeat_row {
            visited_repeats[rep_y][x] = true;
            let start_x = (min_x..x).rev().find(|&sx| {
                sx < grid[rep_y].len() && matches!(grid[rep_y][sx], Cell::Note(ID_REPEAT_START))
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

/// Flat 1-byte-per-cell repeat unroller used internally by `try_unroll_gmsu_events`.
fn unroll_repeat_flat_grid(
    grid: &[u8],
    width: usize,
    rows: usize,
    start_col: usize,
    end_col: Option<usize>,
    max_steps: Option<usize>,
) -> Vec<usize> {
    let eff_width = width.min(MAX_UNROLL_GRID_COLS);
    if eff_width == 0 || rows == 0 || grid.len() < rows.saturating_mul(eff_width) {
        return Vec::new();
    }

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

    let has_repeat_end = (0..rows).any(|y| {
        let row_start = y * eff_width;
        grid[row_start + min_x..row_start + limit_col].contains(&ID_REPEAT_END)
    });
    if !has_repeat_end {
        let count = limit_col.saturating_sub(min_x).min(max_s);
        return (min_x..min_x + count).collect();
    }

    let mut visited_repeats = vec![false; rows * eff_width];
    let mut col_timeline = Vec::new();
    let mut loops = 0usize;

    while x < limit_col && loops < max_s {
        loops += 1;
        col_timeline.push(x);

        let mut repeat_row = None;
        for y in 0..rows {
            let idx = y * eff_width + x;
            if grid[idx] == ID_REPEAT_END && !visited_repeats[idx] && repeat_row.is_none() {
                repeat_row = Some(y);
            }
        }

        if let Some(rep_y) = repeat_row {
            visited_repeats[rep_y * eff_width + x] = true;
            let row_base = rep_y * eff_width;
            let start_x = (min_x..x)
                .rev()
                .find(|&sx| grid[row_base + sx] == ID_REPEAT_START);
            let clear_from = if let Some(sx) = start_x {
                x = sx;
                sx + 1
            } else {
                x = min_x;
                min_x
            };
            let clear_to = col_timeline.last().copied().unwrap_or(0);
            if clear_from < clear_to {
                for y in 0..rows {
                    let rb = y * eff_width;
                    visited_repeats[rb + clear_from..rb + clear_to].fill(false);
                }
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
    let has_repeats = project.events.iter().any(GMSUEvent::is_repeat);

    if !has_repeats {
        let mut active: Vec<GMSUEvent> = Vec::new();
        for e in &project.events {
            if e.tick >= start_tick && end_tick.is_none_or(|et| e.tick <= et) && !e.is_repeat() {
                if active.len() >= MAX_UNROLLED_EVENTS {
                    return Err(CodecError::InvalidData(format!(
                        "Unrolled event count exceeds maximum {MAX_UNROLLED_EVENTS} events."
                    )));
                }
                active.push(e.clone());
            }
        }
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

    let mut rep_grid = vec![0u8; rows * width];
    for e in &project.events {
        if e.cell_type != 1 && (e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END) {
            let c = round_half_up_clamped(e.tick as f64 / st as f64).clamp(0, (width - 1) as i64)
                as usize;
            let r = (e.row_y as usize).min(rows - 1);
            let slot = &mut rep_grid[r * width + c];
            if *slot == 0 || e.note_id == ID_REPEAT_END {
                *slot = e.note_id;
            }
        }
    }

    if end_tick.is_some_and(|et| et < start_tick)
        || (start_tick as u64) >= (width as u64).saturating_mul(st as u64)
    {
        return Ok((Vec::new(), Vec::new(), 0));
    }

    let start_c = (start_tick / st).min((width - 1) as u32) as usize;
    let end_c = end_tick.map(|et| {
        round_half_up_clamped(et as f64 / st as f64).clamp(0, (width - 1) as i64) as usize
    });
    let col_timeline = unroll_repeat_flat_grid(&rep_grid, width, rows, start_c, end_c, None);

    let mut by_frame: Vec<(usize, i64, usize)> = Vec::with_capacity(project.events.len());
    for (ev_idx, e) in project.events.iter().enumerate() {
        if e.is_repeat() {
            continue;
        }
        let f_idx = round_half_up_clamped(e.tick as f64 / st as f64).max(0) as usize;
        let dt = e.tick as i64 - (f_idx as i64 * st as i64);
        by_frame.push((f_idx, dt, ev_idx));
    }
    by_frame.sort_by_key(|&(f_idx, _, _)| f_idx);

    let mut active_evs: Vec<GMSUEvent> = Vec::new();
    let origin_tick = start_c as i64 * st as i64;
    for (play_step, &f_idx) in col_timeline.iter().enumerate() {
        let base_t = origin_tick + play_step as i64 * st as i64;
        let start_pos = by_frame.partition_point(|&(f, _, _)| f < f_idx);
        for &(f, dt, ev_idx) in &by_frame[start_pos..] {
            if f != f_idx {
                break;
            }
            let e = &project.events[ev_idx];
            let ev_t = (base_t + dt).max(0);
            if ev_t < start_tick as i64 && start_tick > 0 {
                continue;
            }
            if let Some(et) = end_tick {
                if e.tick > et {
                    continue;
                }
            }
            if active_evs.len() >= MAX_UNROLLED_EVENTS {
                return Err(CodecError::InvalidData(format!(
                    "Unrolled event count exceeds maximum {MAX_UNROLLED_EVENTS} events."
                )));
            }
            let mut ec = e.clone();
            ec.tick = ev_t.min(u32::MAX as i64) as u32;
            active_evs.push(ec);
        }
    }

    active_evs.sort_by_key(|e| (e.tick, if e.cell_type == 2 { 0u8 } else { 1u8 }, e.row_y));
    let max_active_end = active_evs
        .iter()
        .map(|e| e.tick as u64 + e.duration_ticks.max(1) as u64)
        .max()
        .unwrap_or(0);
    let timeline_end =
        (origin_tick as u64).saturating_add((col_timeline.len() as u64).saturating_mul(st as u64));
    let unrolled_dur = timeline_end.max(max_active_end).min(u32::MAX as u64) as u32;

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
        let mut res: Vec<(u32, u32)> = tempo_map.iter().map(|&(t, u)| (t, u.max(1))).collect();
        res.sort_by_key(|&(t, _)| t);
        if res.is_empty() {
            return vec![(0, def_us)];
        }
        if res[0].0 > 0 {
            res.insert(0, (0, def_us));
        }
        if res.len() > MAX_UNROLLED_TEMPO_EVENTS {
            res.truncate(MAX_UNROLLED_TEMPO_EVENTS);
        }
        return res;
    }

    let mut baseline: Vec<(u32, u32)> = Vec::with_capacity(tempo_map.len() + 1);
    {
        let mut sorted_tm: Vec<(u32, u32)> =
            tempo_map.iter().map(|&(t, u)| (t, u.max(1))).collect();
        sorted_tm.sort_by_key(|&(t, _)| t);
        for (t, u) in sorted_tm {
            if let Some(last) = baseline.last_mut() {
                if last.0 == t {
                    last.1 = u;
                    continue;
                }
            }
            baseline.push((t, u));
        }
        if baseline.first().is_none_or(|&(t, _)| t > 0) {
            baseline.insert(0, (0, def_us));
        }
    }
    let baseline_tempo_at = |tick: u32| -> u32 {
        let idx = baseline
            .partition_point(|&(t, _)| t <= tick)
            .saturating_sub(1);
        baseline[idx].1
    };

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

    let push_tempo = |unrolled: &mut Vec<(u32, u32)>,
                      last_us: &mut Option<u32>,
                      ev_t: u32,
                      us_val: u32,
                      force_at_zero: bool|
     -> bool {
        if let Some(last) = unrolled.last_mut() {
            if last.0 == ev_t {
                last.1 = us_val;
                *last_us = Some(us_val);
                return true;
            }
        }
        if *last_us != Some(us_val) || (force_at_zero && ev_t == 0) {
            if unrolled.len() >= MAX_UNROLLED_TEMPO_EVENTS {
                return false;
            }
            unrolled.push((ev_t, us_val));
            *last_us = Some(us_val);
        }
        true
    };

    let mut unrolled: Vec<(u32, u32)> = Vec::new();
    let mut last_us: Option<u32> = None;
    let mut prev_f_idx: Option<usize> = None;
    'timeline: for (play_step, &f_idx) in col_timeline.iter().enumerate() {
        let base_t = play_step as i64 * st as i64;
        let is_jump = prev_f_idx.is_some_and(|prev| f_idx != prev.saturating_add(1));
        prev_f_idx = Some(f_idx);

        let entries = by_frame.get(&f_idx);
        if let Some(entries) = entries {
            for &(dt, us_val) in entries {
                if dt >= 0 {
                    break;
                }
                let ev_t = (base_t + dt).max(0).min(u32::MAX as i64) as u32;
                if !push_tempo(&mut unrolled, &mut last_us, ev_t, us_val, true) {
                    break 'timeline;
                }
            }
        }

        if is_jump {
            let frame_start_tick = (f_idx as u64)
                .saturating_mul(st as u64)
                .min(u32::MAX as u64) as u32;
            let active_us = baseline_tempo_at(frame_start_tick);
            if last_us.unwrap_or(def_us) != active_us {
                let ev_t = base_t.max(0).min(u32::MAX as i64) as u32;
                if !push_tempo(&mut unrolled, &mut last_us, ev_t, active_us, false) {
                    break 'timeline;
                }
            }
        }

        if let Some(entries) = entries {
            for &(dt, us_val) in entries {
                if dt < 0 {
                    continue;
                }
                let ev_t = (base_t + dt).max(0).min(u32::MAX as i64) as u32;
                if !push_tempo(&mut unrolled, &mut last_us, ev_t, us_val, true) {
                    break 'timeline;
                }
            }
        }
    }

    if unrolled.is_empty() {
        vec![(0, def_us)]
    } else {
        if unrolled[0].0 > 0 {
            if unrolled.len() >= MAX_UNROLLED_TEMPO_EVENTS {
                unrolled.pop();
            }
            unrolled.insert(0, (0, def_us));
        }
        unrolled
    }
}

/// Builds a lightweight `GMSUProject` carrying only the unrolled `tempo_map` for playhead
/// tick/second conversion across expanded repeat loops.
pub fn build_unrolled_tempo_project(
    project: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
) -> GMSUProject {
    let mut u_proj = GMSUProject::new(project.ppqn, project.bpm as f64);
    if col_timeline.is_empty() {
        u_proj.tempo_map = project.tempo_map.clone();
        return u_proj;
    }
    let base_segs = project.build_tempo_segments();
    let default_us = bpm_to_us_per_qn(project.bpm.max(1) as f64);
    let origin_tick = (col_timeline[0] as u64)
        .saturating_mul(step_ticks.max(1) as u64)
        .min(u32::MAX as u64) as u32;
    let init_us = if origin_tick > 0 {
        let idx = base_segs
            .partition_point(|s| s.start_tick <= origin_tick)
            .saturating_sub(1);
        base_segs[idx].us_per_qn
    } else {
        default_us
    };
    let mut unrolled_tmap = unroll_tempo_map(&project.tempo_map, col_timeline, step_ticks, init_us);
    if origin_tick > 0 {
        for (t, _) in &mut unrolled_tmap {
            *t = t.saturating_add(origin_tick);
        }
        if unrolled_tmap.first().is_none_or(|&(t, _)| t > 0) {
            unrolled_tmap.insert(0, (0, init_us));
        }
    }
    u_proj.tempo_map = unrolled_tmap;
    u_proj
}

/// Computes `(origin_sec, span_sec)` for an unrolled GMSU playback slice.
pub fn compute_unrolled_gmsu_span_sec(
    unrolled_proj: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
    start_tick: u32,
    rendered_duration_sec: f64,
    from_range: bool,
) -> (f64, f64) {
    let min_span = if from_range { 0.05 } else { 0.25 };
    if col_timeline.is_empty() {
        let origin_sec = unrolled_proj.tick_to_seconds(start_tick as f64);
        let musical_span = if unrolled_proj.duration_ticks > start_tick {
            (unrolled_proj.tick_to_seconds(unrolled_proj.duration_ticks as f64) - origin_sec)
                .max(0.0)
        } else {
            rendered_duration_sec.max(0.0)
        };
        let span_sec = musical_span
            .max(min_span)
            .min(rendered_duration_sec.max(min_span));
        return (origin_sec, span_sec);
    }
    let origin_tick = (col_timeline[0] as u64)
        .saturating_mul(step_ticks.max(1) as u64)
        .min(u32::MAX as u64) as u32;
    let eff_start_tick = start_tick.max(origin_tick);
    let origin_sec = unrolled_proj.tick_to_seconds(eff_start_tick as f64);
    let unrolled_end_tick = (origin_tick as u64)
        .saturating_add((col_timeline.len() as u64).saturating_mul(step_ticks.max(1) as u64))
        .min(u32::MAX as u64) as u32;
    let musical_span =
        (unrolled_proj.tick_to_seconds(unrolled_end_tick as f64) - origin_sec).max(0.0);
    let span_sec = musical_span
        .max(min_span)
        .min(rendered_duration_sec.max(min_span));
    (origin_sec, span_sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unroll_tempo_map_restores_baseline_tempo_on_repeat_jump() {
        // Tempo changes at col 0 (500k), col 1 (400k), col 3 (300k).
        // Repeat jumps from col 3 back to col 2, which has no tempo event of its own;
        // active tempo at col 2 (tick 240) is 400k and must be restored at play_step 4 (tick 480).
        let tempo_map = vec![(0, 500_000), (120, 400_000), (360, 300_000)];
        let col_timeline = vec![0, 1, 2, 3, 2, 3];
        let unrolled = unroll_tempo_map(&tempo_map, &col_timeline, 120, 500_000);
        assert_eq!(
            unrolled,
            vec![
                (0, 500_000),
                (120, 400_000),
                (360, 300_000),
                (480, 400_000),
                (600, 300_000),
            ]
        );
    }

    #[test]
    fn test_unroll_tempo_map_coalesces_baseline_and_preserves_monotonicity() {
        // Unsorted + duplicate tick 120 (last entry 420_000 wins); empty map has no spurious jump.
        let tempo_map = vec![
            (360, 300_000),
            (120, 450_000),
            (120, 420_000),
            (230, 410_000), // rounds to f_idx=2, dt=-10
        ];
        let col_timeline = vec![0, 1, 2, 3, 2, 3];
        let unrolled = unroll_tempo_map(&tempo_map, &col_timeline, 120, 500_000);
        assert_eq!(
            unrolled,
            vec![
                (0, 500_000),
                (120, 420_000),
                (230, 410_000),
                (360, 300_000),
                (470, 410_000),
                (600, 300_000),
            ]
        );
        for w in unrolled.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "tempo map ticks must be strictly increasing"
            );
        }

        // Empty tempo_map with repeat jump should not emit a redundant default_us entry.
        let flat = unroll_tempo_map(&[], &[0, 1, 0, 1], 120, 500_000);
        assert_eq!(flat, vec![(0, 500_000)]);
    }

    #[test]
    fn test_try_unroll_gmsu_events_filters_pre_start_tick_at_play_step_1() {
        // st = 120, start_tick = 100 -> start_c = 0, origin_tick = 0.
        // Event at tick 80 rounds to f_idx = 1 (dt = -40), so at play_step = 1 its ev_t = 80 < 100
        // and must be filtered out, while tick 110 (f_idx = 1, dt = -10, ev_t = 110 >= 100) stays.
        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = 360;
        proj.events = vec![
            GMSUEvent::new(
                0,
                120,
                2,
                ID_REPEAT_START as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
            GMSUEvent::new(
                240,
                120,
                2,
                ID_REPEAT_END as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
            GMSUEvent::new(80, 60, 0, 1, 2, 100, 60, 100, Some("piano"), None),
            GMSUEvent::new(110, 60, 0, 1, 3, 100, 62, 100, Some("piano"), None),
        ];

        let (events, timeline, _) = try_unroll_gmsu_events(&proj, 100, None, Some(120)).unwrap();
        assert_eq!(timeline, vec![0, 1, 2, 0, 1, 2]);
        assert!(
            events.iter().all(|e| e.tick >= 100),
            "no unrolled event should leak before start_tick=100; got {:?}",
            events.iter().map(|e| e.tick).collect::<Vec<_>>()
        );
        // First pass has only tick 110; second pass (offset +360) has 440 and 470.
        let ticks: Vec<u32> = events.iter().map(|e| e.tick).collect();
        assert_eq!(ticks, vec![110, 440, 470]);
    }

    #[test]
    fn test_try_unroll_gmsu_events_out_of_range_and_inverted_slice_return_empty() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = 360;
        proj.events = vec![
            GMSUEvent::new(
                0,
                120,
                2,
                ID_REPEAT_START as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
            GMSUEvent::new(
                240,
                120,
                2,
                ID_REPEAT_END as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
            GMSUEvent::new(0, 60, 0, 1, 2, 100, 60, 100, Some("piano"), None),
        ];

        // start_tick past EOF (width * st == 360)
        let (evs, tl, dur) = try_unroll_gmsu_events(&proj, 1000, None, Some(120)).unwrap();
        assert!(evs.is_empty());
        assert!(tl.is_empty());
        assert_eq!(dur, 0);

        // Inverted range end_tick < start_tick
        let (evs2, tl2, dur2) = try_unroll_gmsu_events(&proj, 240, Some(120), Some(120)).unwrap();
        assert!(evs2.is_empty());
        assert!(tl2.is_empty());
        assert_eq!(dur2, 0);
    }

    #[test]
    fn test_try_unroll_gmsu_events_ignores_malformed_repeat_note_id() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = 360;
        proj.events = vec![
            // Malformed cell_type == 2 with invalid note_id == 99 at col 1, row 0
            GMSUEvent::new(120, 120, 2, 99, 0, 100, 60, 127, Some("other"), None),
            // Valid repeat start at col 1, row 0 (must not be shadowed by note_id 99)
            GMSUEvent::new(
                120,
                120,
                2,
                ID_REPEAT_START as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
            GMSUEvent::new(
                240,
                120,
                2,
                ID_REPEAT_END as i32,
                0,
                100,
                60,
                127,
                Some("other"),
                None,
            ),
        ];

        let (_, tl, _) = try_unroll_gmsu_events(&proj, 0, None, Some(120)).unwrap();
        assert_eq!(tl, vec![0, 1, 2, 1, 2]);
    }
}
