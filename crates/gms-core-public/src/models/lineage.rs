//! Polymorphic `LineageColumn` frame container and sub-frame event merger.
//! Exact port of `gms_studio/models/lineage.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::models::cells::{get_cell_id, is_musical_note, is_musical_note_id, AudioGearCell, Cell};
use crate::models::gmsu::GMSUEvent;
use crate::registry::{
    default_base_midi_for_key, note_id_to_instrument_key, DRUM_MIDI_NOTES, DRUM_ROWS_FIXED,
    GT_REGISTRY, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS, NATURAL_PITCHES, STAFF_ROWS,
};

fn compute_default_raw_midi(note_id: u8, row_y: usize) -> u8 {
    let r = row_y.min(STAFF_ROWS - 1);
    let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
    if ikey == "drum" || note_id == 7 {
        let d_idx = DRUM_ROWS_FIXED
            .iter()
            .position(|&dr| dr == r)
            .unwrap_or(r % DRUM_MIDI_NOTES.len());
        return DRUM_MIDI_NOTES[d_idx];
    }
    let pitches = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
        .unwrap_or(NATURAL_PITCHES);
    let semi = pitches.get(r).copied().unwrap_or(0) as i32;
    let lookup_key = if ikey == "other" { "piano" } else { ikey };
    let base_m = default_base_midi_for_key(lookup_key);
    base_m.saturating_add(semi).clamp(0, 127) as u8
}

fn extract_gear_slot_pairs(cells: &[Cell], num_rows: usize) -> BTreeSet<(u8, u8)> {
    let mut pairs = BTreeSet::new();
    for cell in cells.iter().take(num_rows.min(cells.len())) {
        if let Cell::AudioGear(gear) = cell {
            for s in 0..MAX_GEAR_SLOTS {
                let nid = gear.gear_data[s * 2];
                let s_row = gear.gear_data[s * 2 + 1];
                if is_musical_note_id(nid) {
                    pairs.insert((nid, s_row));
                }
            }
        }
    }
    pairs
}

fn extract_gear_cells_by_row(cells: &[Cell], num_rows: usize) -> BTreeMap<usize, AudioGearCell> {
    let mut gears = BTreeMap::new();
    for (r, cell) in cells.iter().take(num_rows.min(cells.len())).enumerate() {
        if let Cell::AudioGear(gear) = cell {
            gears.insert(r, *gear);
        }
    }
    gears
}

fn event_matches_cells(
    ev: &GMSUEvent,
    valid_cells_by_row: &BTreeMap<usize, Cell>,
    gear_slot_pairs: &BTreeSet<(u8, u8)>,
) -> bool {
    if ev.cell_type == 1 {
        let mut ev_pairs = BTreeSet::new();
        for s in 0..MAX_GEAR_SLOTS {
            let nid = ev.gear_data[s * 2];
            let s_row = ev.gear_data[s * 2 + 1];
            if is_musical_note_id(nid) {
                ev_pairs.insert((nid, s_row));
            }
        }
        if !ev_pairs.is_empty() {
            return ev_pairs.is_subset(gear_slot_pairs);
        }
        return matches!(
            valid_cells_by_row.get(&(ev.row_y as usize)),
            Some(Cell::AudioGear(_))
        );
    }

    let ry = ev.row_y as usize;
    if let Some(cell_val) = valid_cells_by_row.get(&ry) {
        match cell_val {
            Cell::AudioGear(_) => {
                if gear_slot_pairs.contains(&(ev.note_id, ev.row_y)) {
                    return true;
                }
            }
            Cell::Note(cid) => {
                if ev.cell_type == 0 && ev.note_id == *cid {
                    return true;
                }
            }
        }
    }
    ev.cell_type == 0 && gear_slot_pairs.contains(&(ev.note_id, ev.row_y))
}

fn sync_event_with_gear_volume(ev: &mut GMSUEvent, gears_by_row: &BTreeMap<usize, AudioGearCell>) {
    if ev.cell_type == 1 {
        if let Some(cell) = gears_by_row.get(&(ev.row_y as usize)) {
            if ev.vol_pct != cell.volume {
                ev.vol_pct = cell.volume;
                ev.raw_eff_vel = ((cell.volume as f64 * 127.0) / 100.0)
                    .round_ties_even()
                    .clamp(1.0, 127.0) as u8;
            }
        }
    }
}

fn append_repeat_markers_from_cells(
    target_list: &mut Vec<(i64, GMSUEvent)>,
    cells: &[Cell],
    num_rows: usize,
    step_ticks: u32,
) {
    let dur = step_ticks.max(1) as i64;
    for (r, cell) in cells.iter().take(num_rows.min(cells.len())).enumerate() {
        let cid = get_cell_id(cell);
        if cid == ID_REPEAT_START || cid == ID_REPEAT_END {
            target_list.push((
                0,
                GMSUEvent::new(
                    0,
                    dur,
                    2,
                    cid as i32,
                    r as i32,
                    100,
                    60,
                    127,
                    Some("other"),
                    None,
                ),
            ));
        }
    }
}

/// Polymorphic column/frame container supporting both discrete `.GMSF` columns
/// and unquantized `.GMSU` virtual step frames (via `sub_events` storing `(delta_tick, GMSUEvent)`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LineageColumn {
    pub cells: Vec<Cell>,
    pub orig_indices: Vec<usize>,
    pub is_locked: bool,
    pub loop_row: Option<usize>,
    pub sub_events: Option<Vec<(i64, GMSUEvent)>>,
}

impl LineageColumn {
    pub fn new(
        cells: Vec<Cell>,
        orig_indices: Vec<usize>,
        is_locked: bool,
        loop_row: Option<usize>,
        sub_events: Option<Vec<(i64, GMSUEvent)>>,
    ) -> Self {
        Self {
            cells,
            orig_indices,
            is_locked,
            loop_row,
            sub_events,
        }
    }

    /// Synchronizes unquantized GMSU `sub_events` after loop boundary pruning,
    /// AudioGear volume updates, or repeat marker injection on `self.cells`.
    pub fn sync_sub_events_with_cells(&mut self, num_rows: usize, step_ticks: u32) {
        let Some(existing_subs) = self.sub_events.take() else {
            return;
        };
        let dur = step_ticks.max(1);
        let limit = num_rows.min(self.cells.len());
        let mut valid_musical_rows: BTreeMap<usize, Cell> = BTreeMap::new();
        for (r, &cell) in self.cells.iter().take(limit).enumerate() {
            if is_musical_note(&cell) {
                valid_musical_rows.insert(r, cell);
            }
        }
        let gear_slot_pairs = extract_gear_slot_pairs(&self.cells, num_rows);
        let gears_by_row = extract_gear_cells_by_row(&self.cells, num_rows);

        let mut filtered: Vec<(i64, GMSUEvent)> = Vec::new();
        let mut covered_plain: BTreeSet<(u8, u8)> = BTreeSet::new();
        let mut covered_gears: BTreeSet<u8> = BTreeSet::new();

        for (dt, mut ev) in existing_subs {
            if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
                continue;
            }
            if event_matches_cells(&ev, &valid_musical_rows, &gear_slot_pairs) {
                sync_event_with_gear_volume(&mut ev, &gears_by_row);
                if ev.cell_type == 1 {
                    covered_gears.insert(ev.row_y);
                } else {
                    covered_plain.insert((ev.row_y, ev.note_id));
                }
                filtered.push((dt, ev));
            }
        }

        // Synthesize fallback sub_events for any musical cell added directly on self.cells
        for (&r, &cell) in &valid_musical_rows {
            match cell {
                Cell::AudioGear(gear) => {
                    let any_covered_slot = (0..MAX_GEAR_SLOTS).any(|s| {
                        let nid = gear.gear_data[s * 2];
                        let s_row = gear.gear_data[s * 2 + 1];
                        is_musical_note_id(nid) && covered_plain.contains(&(s_row, nid))
                    });
                    if !covered_gears.contains(&(r as u8)) && !any_covered_slot {
                        let (first_nid, first_row) = (0..MAX_GEAR_SLOTS)
                            .filter_map(|s| {
                                let nid = gear.gear_data[s * 2];
                                let s_row = gear.gear_data[s * 2 + 1] as usize;
                                is_musical_note_id(nid).then_some((nid, s_row))
                            })
                            .next()
                            .unwrap_or((1, r));
                        let ikey = note_id_to_instrument_key(first_nid).unwrap_or("piano");
                        let raw_midi = compute_default_raw_midi(first_nid, first_row);
                        let raw_vel = ((gear.volume as f64 * 127.0) / 100.0)
                            .round_ties_even()
                            .clamp(1.0, 127.0) as i32;
                        filtered.push((
                            0,
                            GMSUEvent::new(
                                0,
                                dur as i64,
                                1,
                                gear.gear_id as i32,
                                r as i32,
                                gear.volume as i32,
                                raw_midi as i32,
                                raw_vel,
                                Some(ikey),
                                Some(&gear.gear_data),
                            ),
                        ));
                    }
                }
                Cell::Note(cid) => {
                    let r_u8 = r as u8;
                    if !covered_plain.contains(&(r_u8, cid))
                        && !gear_slot_pairs.contains(&(cid, r_u8))
                    {
                        let ikey = note_id_to_instrument_key(cid).unwrap_or("piano");
                        let raw_midi = compute_default_raw_midi(cid, r);
                        filtered.push((
                            0,
                            GMSUEvent::new(
                                0,
                                dur as i64,
                                0,
                                cid as i32,
                                r as i32,
                                100,
                                raw_midi as i32,
                                127,
                                Some(ikey),
                                None,
                            ),
                        ));
                    }
                }
            }
        }

        append_repeat_markers_from_cells(&mut filtered, &self.cells, num_rows, dur);
        self.sub_events = Some(filtered);
    }
}

/// Merges unquantized `sub_events` across a span of `LineageColumn` frames,
/// affine-scaling sub-frame offsets into `[0, step_ticks)` (preserving negative lead-in
/// offsets on the first frame) while filtering out collided notes evicted from `merged_cells`.
pub fn merge_window_sub_events(
    window: &[LineageColumn],
    merged_cells: &[Cell],
    step_ticks: u32,
    num_rows: usize,
) -> Option<Vec<(i64, GMSUEvent)>> {
    if window.is_empty() || window.iter().any(|c| c.sub_events.is_none()) {
        return None;
    }
    let span = window.len().max(1);
    let eff_step_ticks = step_ticks.max(1);
    let step_i = eff_step_ticks as i64;
    let limit = num_rows.min(merged_cells.len());
    let mut valid_rows: BTreeMap<usize, Cell> = BTreeMap::new();
    for (r, &cell) in merged_cells.iter().take(limit).enumerate() {
        if is_musical_note(&cell) {
            valid_rows.insert(r, cell);
        }
    }
    let gear_slot_pairs = extract_gear_slot_pairs(merged_cells, num_rows);
    let gears_by_row = extract_gear_cells_by_row(merged_cells, num_rows);

    let mut merged_subs: Vec<(i64, GMSUEvent)> = Vec::new();
    let mut seen_sigs: BTreeSet<(i64, u8, u8, u8)> = BTreeSet::new();
    let max_dt = (step_i - 1).max(0);

    for (w_idx, col) in window.iter().enumerate() {
        let Some(subs) = col.sub_events.as_ref() else {
            continue;
        };
        for (dt, ev) in subs {
            if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
                continue;
            }
            if !event_matches_cells(ev, &valid_rows, &gear_slot_pairs) {
                continue;
            }
            let raw_scaled = (((w_idx as i64) * step_i + dt) as f64 / span as f64)
                .round_ties_even() as i64;
            let min_dt = if w_idx == 0 && *dt < 0 { -step_i } else { 0 };
            let scaled_dt = if min_dt > max_dt {
                min_dt
            } else {
                raw_scaled.clamp(min_dt, max_dt)
            };

            let sig = (scaled_dt, ev.row_y, ev.note_id, ev.raw_midi);
            if span > 1 && seen_sigs.contains(&sig) {
                continue;
            }
            seen_sigs.insert(sig);

            let mut cloned = ev.clone();
            sync_event_with_gear_volume(&mut cloned, &gears_by_row);
            cloned.duration_ticks = (cloned.duration_ticks / span as u32).max(1);
            merged_subs.push((scaled_dt, cloned));
        }
    }

    append_repeat_markers_from_cells(
        &mut merged_subs,
        merged_cells,
        if num_rows == 0 { STAFF_ROWS } else { num_rows },
        eff_step_ticks,
    );
    Some(merged_subs)
}
