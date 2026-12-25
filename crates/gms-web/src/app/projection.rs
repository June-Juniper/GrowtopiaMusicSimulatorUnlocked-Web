//! Client-side GPLv3 dual-projection (`GMSUProject` -> 14-row `GMSFProject` sheet grid).

use std::collections::{BTreeSet, HashMap, HashSet};

use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::models::cells::{is_musical_note_id, AudioGearCell, Cell};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{
    ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use gms_core_public::round_half_up_clamped;

use super::MAX_GMSF_CACHE_COLS;

pub(super) fn normalize_sustain_roll_mode(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("hold 1") || lower == "hold_1" {
        "hold_1"
    } else if lower.starts_with("decay 1") || lower == "decay_1" {
        "decay_1"
    } else if lower.starts_with("hold 2") || lower == "hold_2" {
        "hold_2"
    } else {
        "off"
    }
}

pub(super) fn is_repeat_cell(cell: Cell) -> bool {
    matches!(
        cell,
        Cell::Note(ID_REPEAT_START) | Cell::Note(ID_REPEAT_END)
    )
}

fn spill_note_into_column(
    grid: &mut [Vec<Cell>],
    audio_gear_id: u8,
    col: usize,
    target_row: usize,
    note_id: u8,
    vol_pct: u8,
) {
    // Pass 1: Prefer an empty cell or a non-full AudioGear on another row.
    for alt_row in grid.iter_mut().take(STAFF_ROWS) {
        if is_repeat_cell(alt_row[col]) {
            continue;
        }
        match alt_row[col] {
            Cell::Note(0) => {
                let mut gd = [0u8; 10];
                gd[0] = note_id;
                gd[1] = target_row as u8;
                alt_row[col] =
                    Cell::AudioGear(AudioGearCell::new(audio_gear_id, &gd, vol_pct as i32));
                return;
            }
            Cell::AudioGear(mut g) => {
                for slot in 0..MAX_GEAR_SLOTS {
                    if g.gear_data[slot * 2] == 0 {
                        g.gear_data[slot * 2] = note_id;
                        g.gear_data[slot * 2 + 1] = target_row as u8;
                        alt_row[col] = Cell::AudioGear(AudioGearCell::new(
                            audio_gear_id,
                            &g.gear_data,
                            g.volume.max(vol_pct) as i32,
                        ));
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    // Pass 2: If every non-repeat row is occupied and all AudioGears are full, convert a plain
    // musical note on another row into a 2-slot AudioGear preserving both notes' pitches.
    for (alt_r, alt_row) in grid.iter_mut().enumerate().take(STAFF_ROWS) {
        if alt_r == target_row || is_repeat_cell(alt_row[col]) {
            continue;
        }
        if let Cell::Note(prev_id) = alt_row[col] {
            if is_musical_note_id(prev_id) {
                let mut gd = [0u8; 10];
                gd[0] = prev_id;
                gd[1] = alt_r as u8;
                gd[2] = note_id;
                gd[3] = target_row as u8;
                alt_row[col] = Cell::AudioGear(AudioGearCell::new(audio_gear_id, &gd, 100));
                return;
            }
        }
    }
}

pub(super) fn place_note_into_grid_column(
    grid: &mut [Vec<Cell>],
    audio_gear_id: u8,
    col: usize,
    row: usize,
    note_id: u8,
    vol_pct: u8,
    force_gear: bool,
) {
    if is_repeat_cell(grid[row][col]) {
        // Never overwrite or pack repeat markers into AudioGear; place into an available row's AudioGear.
        spill_note_into_column(grid, audio_gear_id, col, row, note_id, vol_pct);
        return;
    }

    if let Cell::Note(0) = grid[row][col] {
        if vol_pct < 100 || force_gear {
            let mut gd = [0u8; 10];
            gd[0] = note_id;
            gd[1] = row as u8;
            grid[row][col] =
                Cell::AudioGear(AudioGearCell::new(audio_gear_id, &gd, vol_pct as i32));
        } else {
            grid[row][col] = Cell::Note(note_id);
        }
    } else {
        let (mut existing_gd, existing_vol) = match grid[row][col] {
            Cell::AudioGear(g) => (g.gear_data, g.volume),
            Cell::Note(prev_id) => {
                if !is_musical_note_id(prev_id) {
                    return;
                }
                let mut gd = [0u8; 10];
                gd[0] = prev_id;
                gd[1] = row as u8;
                (gd, 100u8)
            }
        };
        let mut filled = false;
        for slot in 0..MAX_GEAR_SLOTS {
            if existing_gd[slot * 2] == 0 {
                existing_gd[slot * 2] = note_id;
                existing_gd[slot * 2 + 1] = row as u8;
                filled = true;
                break;
            }
        }
        if filled {
            grid[row][col] = Cell::AudioGear(AudioGearCell::new(
                audio_gear_id,
                &existing_gd,
                existing_vol.max(vol_pct) as i32,
            ));
        } else {
            spill_note_into_column(grid, audio_gear_id, col, row, note_id, vol_pct);
        }
    }
}

/// Bidirectional column index mapping between a canonical uncompressed GMSF grid
/// and a rendered grid whose long empty rests were collapsed by `compress_grid_empty_repeats`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GmsfColumnMap {
    /// For each rendered (compressed) column index:
    /// - `Some(src_col)` if the column maps 1:1 to source column `src_col`.
    /// - `None` if the column is a synthetic repeat-marker column (`|:` or `:|`).
    pub compressed_to_source_col: Vec<Option<usize>>,
    /// For each canonical source column index: the rendered (compressed) column index.
    /// Source columns collapsed into a synthetic repeat pair map to its `|:` start column.
    pub source_to_compressed_col: Vec<usize>,
}

impl GmsfColumnMap {
    pub(super) fn identity(cols: usize) -> Self {
        Self {
            compressed_to_source_col: (0..cols).map(Some).collect(),
            source_to_compressed_col: (0..cols).collect(),
        }
    }

    /// Maps a rendered (compressed) column index to its canonical source column index.
    /// Returns `None` if `compressed_col` is a synthetic repeat-marker column (`|:` or `:|`).
    #[inline]
    pub(super) fn compressed_to_source(&self, compressed_col: usize) -> Option<usize> {
        if let Some(&mapped) = self.compressed_to_source_col.get(compressed_col) {
            mapped
        } else {
            let extra = compressed_col - self.compressed_to_source_col.len();
            Some(self.source_to_compressed_col.len().saturating_add(extra))
        }
    }

    /// Maps a canonical source column index to its rendered (compressed) column index.
    #[inline]
    pub(super) fn source_to_compressed(&self, source_col: usize) -> usize {
        if let Some(&mapped) = self.source_to_compressed_col.get(source_col) {
            mapped
        } else {
            let extra = source_col - self.source_to_compressed_col.len();
            self.compressed_to_source_col.len().saturating_add(extra)
        }
    }

    /// Maps an exclusive uncompressed column range `[src_start, src_end_excl)` to an exclusive
    /// compressed range `(comp_start, comp_end_excl)`, keeping any trailing synthetic `|:`/`:|`
    /// repeat pair intact.
    pub(super) fn source_range_to_compressed_excl(
        &self,
        src_start: usize,
        src_end_excl: usize,
    ) -> (usize, usize) {
        let comp_start = self.source_to_compressed(src_start);
        let last_src = src_end_excl.saturating_sub(1);
        let last_comp = self.source_to_compressed(last_src);
        let comp_end_excl = if self.compressed_to_source_col.get(last_comp) == Some(&None)
            && self.compressed_to_source_col.get(last_comp + 1) == Some(&None)
        {
            last_comp + 2
        } else {
            last_comp + 1
        };
        (comp_start, comp_end_excl.max(comp_start + 1))
    }

    /// Maps an inclusive rendered (compressed) column range `[c_min, c_max]` to an inclusive
    /// bounding range of canonical source columns `(src_min, src_max)` for spatial-index search.
    pub(super) fn compressed_range_to_source_bounds(
        &self,
        c_min: usize,
        c_max: usize,
    ) -> (usize, usize) {
        let comp_len = self.compressed_to_source_col.len();
        let src_len = self.source_to_compressed_col.len();
        if comp_len == 0 || src_len == 0 {
            return (c_min, c_max);
        }
        let src_min = if c_min < comp_len {
            self.source_to_compressed_col
                .partition_point(|&c| c < c_min)
        } else {
            src_len.saturating_add(c_min - comp_len)
        };
        let src_max = if c_max < comp_len {
            self.source_to_compressed_col
                .partition_point(|&c| c <= c_max)
                .saturating_sub(1)
        } else {
            src_len.saturating_add(c_max - comp_len)
        };
        (src_min.min(src_max), src_max)
    }
}

pub(super) fn compress_grid_empty_repeats(
    grid: Vec<Vec<Cell>>,
) -> (Vec<Vec<Cell>>, usize, GmsfColumnMap) {
    let width = grid.first().map(|r| r.len()).unwrap_or(0);
    if width == 0 {
        return (grid, 0, GmsfColumnMap::identity(0));
    }
    let mut occupied_repeat_rows = BTreeSet::new();
    for (r, row_cells) in grid.iter().enumerate().take(STAFF_ROWS) {
        for cell in row_cells.iter().take(width) {
            if is_repeat_cell(*cell) {
                occupied_repeat_rows.insert(r);
            }
        }
    }
    let avail_rows: Vec<usize> = (0..STAFF_ROWS)
        .rev()
        .filter(|r| !occupied_repeat_rows.contains(r))
        .collect();
    let max_chunk_cols = 2 * (avail_rows.len() + 1);
    let is_col_empty = |c: usize| -> bool { (0..STAFF_ROWS).all(|r| grid[r][c].id() == 0) };

    let mut out_cols: Vec<Vec<Cell>> = Vec::with_capacity(width);
    let mut compressed_to_source_col: Vec<Option<usize>> = Vec::with_capacity(width);
    let mut source_to_compressed_col: Vec<usize> = vec![0; width];
    let mut x = 0usize;
    while x < width {
        if !is_col_empty(x) {
            let out_c = out_cols.len();
            source_to_compressed_col[x] = out_c;
            compressed_to_source_col.push(Some(x));
            out_cols.push((0..STAFF_ROWS).map(|r| grid[r][x]).collect());
            x += 1;
            continue;
        }
        let run_start = x;
        while x < width && is_col_empty(x) {
            x += 1;
        }
        let mut cur_src = run_start;
        let mut rem = x - run_start;
        if x < width && !avail_rows.is_empty() {
            while rem >= 4 {
                let mut chunk = rem.min(max_chunk_cols);
                if chunk % 2 == 1 {
                    chunk -= 1;
                }
                if chunk < 4 {
                    break;
                }
                let stack_height = avail_rows.len().min((chunk / 2) - 1);
                if stack_height == 0 {
                    break;
                }
                let mut col_start = vec![Cell::Note(0); STAFF_ROWS];
                let mut col_end = vec![Cell::Note(0); STAFF_ROWS];
                for &r_idx in avail_rows.iter().take(stack_height) {
                    col_start[r_idx] = Cell::Note(ID_REPEAT_START);
                    col_end[r_idx] = Cell::Note(ID_REPEAT_END);
                }
                let out_c = out_cols.len();
                for slot in source_to_compressed_col
                    .iter_mut()
                    .skip(cur_src)
                    .take(chunk)
                {
                    *slot = out_c;
                }
                compressed_to_source_col.push(None);
                compressed_to_source_col.push(None);
                out_cols.push(col_start);
                out_cols.push(col_end);
                cur_src += chunk;
                rem -= chunk;
            }
        }
        for _ in 0..rem {
            let out_c = out_cols.len();
            source_to_compressed_col[cur_src] = out_c;
            compressed_to_source_col.push(Some(cur_src));
            out_cols.push(vec![Cell::Note(0); STAFF_ROWS]);
            cur_src += 1;
        }
    }
    let new_width = out_cols.len().max(1);
    let new_grid = (0..STAFF_ROWS)
        .map(|r| (0..new_width).map(|c| out_cols[c][r]).collect())
        .collect();
    let col_map = GmsfColumnMap {
        compressed_to_source_col,
        source_to_compressed_col,
    };
    (new_grid, new_width, col_map)
}

#[cfg(test)]
pub(super) fn build_gmsf_grid_from_project(
    project: &GMSUProject,
    step_ticks: u32,
    cols_u32: u32,
) -> Result<GMSFProject, String> {
    build_gmsf_grid_from_project_with_opts(project, step_ticks, cols_u32, "round", "off", false)
}

#[cfg(test)]
pub(super) fn build_gmsf_grid_from_project_with_opts(
    project: &GMSUProject,
    step_ticks: u32,
    cols_u32: u32,
    quant_mode: &str,
    sustain_roll: &str,
    compress_empty_repeats: bool,
) -> Result<GMSFProject, String> {
    build_gmsf_grid_with_col_map_opts(
        project,
        step_ticks,
        cols_u32,
        quant_mode,
        sustain_roll,
        compress_empty_repeats,
    )
    .map(|(gmsf, _)| gmsf)
}

pub(super) fn build_gmsf_grid_with_col_map_opts(
    project: &GMSUProject,
    step_ticks: u32,
    cols_u32: u32,
    quant_mode: &str,
    sustain_roll: &str,
    compress_empty_repeats: bool,
) -> Result<(GMSFProject, Option<GmsfColumnMap>), String> {
    let st = step_ticks.max(1);
    let cols = cols_u32 as usize;
    if cols > MAX_GMSF_CACHE_COLS {
        return Err(format!(
            "Project has {cols} step columns, exceeding maximum {MAX_GMSF_CACHE_COLS} columns for 14-row GMSF grid"
        ));
    }
    let audio_gear_id = if project.audio_gear_id == 0 {
        ID_AUDIO_GEAR
    } else {
        project.audio_gear_id
    };
    let mut grid = vec![vec![Cell::Note(0); cols]; STAFF_ROWS];
    let use_floor = quant_mode.trim().eq_ignore_ascii_case("floor");
    let quantize_col = |tick: u32| -> usize {
        if use_floor {
            (tick as usize / st as usize).min(cols.saturating_sub(1))
        } else {
            (round_half_up_clamped(tick as f64 / st as f64).max(0) as usize)
                .min(cols.saturating_sub(1))
        }
    };

    // Pass 1: Place repeat markers first so musical notes never overwrite or pack them into AudioGear.
    for ev in &project.events {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            let c = quantize_col(ev.tick);
            let r = (ev.row_y as usize).min(STAFF_ROWS - 1);
            grid[r][c] = Cell::Note(ev.note_id);
        }
    }

    // Pass 2: Place pre-bundled AudioGear and musical note onsets, tracking onset cells for sustain rolls.
    let mut onset_cells: HashSet<(usize, u8, u8)> = HashSet::new();
    let mut sustain_candidates: Vec<(usize, &GMSUEvent)> = Vec::new();
    for ev in &project.events {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            continue;
        }
        let c = quantize_col(ev.tick);
        let r = (ev.row_y as usize).min(STAFF_ROWS - 1);
        if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            for slot in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[slot * 2];
                let sub_r = (ev.gear_data[slot * 2 + 1] as usize).min(STAFF_ROWS - 1);
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    onset_cells.insert((c, sub_id, sub_r as u8));
                }
            }
            if matches!(grid[r][c], Cell::Note(0)) {
                grid[r][c] = Cell::AudioGear(AudioGearCell::new(
                    audio_gear_id,
                    &ev.gear_data,
                    ev.vol_pct as i32,
                ));
            } else {
                for slot in 0..MAX_GEAR_SLOTS {
                    let sub_id = ev.gear_data[slot * 2];
                    let sub_r = (ev.gear_data[slot * 2 + 1] as usize).min(STAFF_ROWS - 1);
                    if sub_id != 0 && is_musical_note_id(sub_id) {
                        place_note_into_grid_column(
                            &mut grid,
                            audio_gear_id,
                            c,
                            sub_r,
                            sub_id,
                            ev.vol_pct,
                            true,
                        );
                    }
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            onset_cells.insert((c, ev.note_id, r as u8));
            let force_gear = ev.force_gear || project.force_gear_keys.contains(ev.key.as_ref());
            place_note_into_grid_column(
                &mut grid,
                audio_gear_id,
                c,
                r,
                ev.note_id,
                ev.vol_pct,
                force_gear,
            );
            if ev.cell_type == 0 && ev.key != "drum" {
                sustain_candidates.push((c, ev));
            }
        }
    }

    // Pass 3: Expand sustain rolls if enabled (deduplicated per (onset_col, note_id, row_y),
    // merged via farthest rolled column per (note_id, row_y, parity), and capped linearly).
    let roll_mode = normalize_sustain_roll_mode(sustain_roll);
    if roll_mode != "off" && !sustain_candidates.is_empty() {
        #[derive(Clone, Copy)]
        struct SustainCandidate {
            onset_col: usize,
            note_id: u8,
            row_y: u8,
            vol_pct: u8,
            force_gear: bool,
            span_steps: u64,
            end_col: usize,
        }

        let stride: usize = if roll_mode == "hold_2" { 2 } else { 1 };
        let st_f = st as f64;
        let mut deduped: Vec<SustainCandidate> = Vec::new();
        let mut dedup_idx: HashMap<(usize, u8, u8), usize> = HashMap::new();

        for (onset_col, ev) in sustain_candidates {
            let span_steps_i = (ev.duration_ticks as f64 / st_f).round_ties_even() as i64;
            if span_steps_i < 2 {
                continue;
            }
            let span_steps = span_steps_i as u64;
            if span_steps <= stride as u64 {
                continue;
            }
            let end_col = (onset_col as u64)
                .saturating_add(span_steps)
                .min(cols as u64) as usize;
            if onset_col.saturating_add(stride) >= end_col {
                continue;
            }
            let row_y = (ev.row_y as usize).min(STAFF_ROWS - 1) as u8;
            let force_gear = ev.force_gear || project.force_gear_keys.contains(ev.key.as_ref());
            let key = (onset_col, ev.note_id, row_y);
            if let Some(&slot_idx) = dedup_idx.get(&key) {
                if span_steps > deduped[slot_idx].span_steps {
                    deduped[slot_idx].span_steps = span_steps;
                    deduped[slot_idx].end_col = end_col;
                    deduped[slot_idx].vol_pct = ev.vol_pct;
                    deduped[slot_idx].force_gear = force_gear;
                }
            } else {
                dedup_idx.insert(key, deduped.len());
                deduped.push(SustainCandidate {
                    onset_col,
                    note_id: ev.note_id,
                    row_y,
                    vol_pct: ev.vol_pct,
                    force_gear,
                    span_steps,
                    end_col,
                });
            }
        }

        // Process chronologically so farthest_rolled_col skips already-covered prefixes accurately.
        deduped.sort_by_key(|c| c.onset_col);

        let max_sustain_iters = cols
            .saturating_mul(STAFF_ROWS * MAX_GEAR_SLOTS * 2)
            .max(4_096);
        let mut total_iters: usize = 0;
        let mut farthest_rolled_col: HashMap<(u8, u8, usize), usize> = HashMap::new();

        for cand in deduped {
            let parity = cand.onset_col % stride;
            let track_key = (cand.note_id, cand.row_y, parity);
            let first_col = cand.onset_col.saturating_add(stride);
            let start_col = match farthest_rolled_col.get(&track_key) {
                Some(&prev_max) => first_col.max(prev_max.saturating_add(stride)),
                None => first_col,
            };
            if start_col >= cand.end_col {
                continue;
            }
            let span_denom = cand.span_steps.max(2) as f64;
            let mut roll_col = start_col;
            let mut last_visited = start_col;
            while roll_col < cand.end_col {
                if total_iters >= max_sustain_iters {
                    break;
                }
                total_iters += 1;
                last_visited = roll_col;
                if !onset_cells.contains(&(roll_col, cand.note_id, cand.row_y)) {
                    onset_cells.insert((roll_col, cand.note_id, cand.row_y));
                    let offset_s = roll_col - cand.onset_col;
                    let roll_vol = if roll_mode == "decay_1" {
                        let progress = offset_s as f64 / span_denom;
                        let raw_decay = cand.vol_pct as f64 * (1.0 - 0.55 * progress);
                        let min_floor = (cand.vol_pct as i64).min(20);
                        (round_half_up_clamped(raw_decay / 10.0) * 10).clamp(min_floor, 100) as u8
                    } else {
                        cand.vol_pct
                    };
                    place_note_into_grid_column(
                        &mut grid,
                        audio_gear_id,
                        roll_col,
                        cand.row_y as usize,
                        cand.note_id,
                        roll_vol,
                        cand.force_gear,
                    );
                }
                roll_col = roll_col.saturating_add(stride);
            }
            farthest_rolled_col.insert(track_key, last_visited);
            if total_iters >= max_sustain_iters {
                break;
            }
        }
    }

    let (final_grid, final_cols, col_map) = if compress_empty_repeats {
        let (g, w, map) = compress_grid_empty_repeats(grid);
        (g, w, Some(map))
    } else {
        (grid, cols, None)
    };

    let std_step_ticks = (project.ppqn as u32 / 4).max(1);
    let eff_bpm = if st != std_step_ticks {
        let bpm_ratio = std_step_ticks as f64 / st as f64;
        round_half_up_clamped(project.bpm as f64 * bpm_ratio).clamp(1, 1000) as u16
    } else {
        project.bpm.clamp(1, 1000)
    };

    Ok((
        GMSFProject {
            ver: 1,
            magic: 0x0500,
            audio_gear_id,
            bpm: eff_bpm,
            columns: final_cols,
            rows: STAFF_ROWS,
            grid: final_grid,
            metadata: project.metadata.clone(),
        },
        col_map,
    ))
}
