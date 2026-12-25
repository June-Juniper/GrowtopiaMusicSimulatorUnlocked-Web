//! Polymorphic `LineageColumn` frame container and sub-frame event merger.
//! Exact port of `gms_studio/models/lineage.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::models::cells::{get_cell_id, is_musical_note, is_musical_note_id, AudioGearCell, Cell};
use crate::models::gmsu::GMSUEvent;
use crate::registry::{
    compute_raw_midi_for_cell, note_id_to_instrument_key, ID_REPEAT_END, ID_REPEAT_START,
    MAX_GEAR_SLOTS, STAFF_ROWS,
};
use crate::vol_pct_to_midi_vel;

const MAX_COLUMN_GEAR_PAIRS: usize = STAFF_ROWS * MAX_GEAR_SLOTS; // 70
const MAX_COLUMN_COVERED_PLAIN: usize = STAFF_ROWS + MAX_COLUMN_GEAR_PAIRS; // 84

struct StackPairSet<const N: usize> {
    items: [(u8, u8); N],
    len: usize,
}

impl<const N: usize> StackPairSet<N> {
    #[inline]
    fn new() -> Self {
        Self {
            items: [(0, 0); N],
            len: 0,
        }
    }

    #[inline]
    fn contains(&self, pair: (u8, u8)) -> bool {
        self.items[..self.len].contains(&pair)
    }

    #[inline]
    fn insert(&mut self, pair: (u8, u8)) {
        if !self.contains(pair) && self.len < N {
            self.items[self.len] = pair;
            self.len += 1;
        }
    }
}

fn compute_default_raw_midi(note_id: u8, row_y: usize) -> u8 {
    compute_raw_midi_for_cell(STAFF_ROWS, false, &BTreeMap::new(), note_id, row_y)
}

fn extract_column_state(
    cells: &[Cell],
    num_rows: usize,
) -> (
    [Option<Cell>; STAFF_ROWS],
    [Option<AudioGearCell>; STAFF_ROWS],
    StackPairSet<MAX_COLUMN_GEAR_PAIRS>,
) {
    let mut valid_rows = [None; STAFF_ROWS];
    let mut gears_by_row = [None; STAFF_ROWS];
    let mut gear_slot_pairs = StackPairSet::<MAX_COLUMN_GEAR_PAIRS>::new();
    let limit = num_rows.min(cells.len()).min(STAFF_ROWS);

    for (r, &cell) in cells.iter().take(limit).enumerate() {
        if is_musical_note(&cell) {
            valid_rows[r] = Some(cell);
        }
        if let Cell::AudioGear(gear) = cell {
            gears_by_row[r] = Some(gear);
            for s in 0..MAX_GEAR_SLOTS {
                let nid = gear.gear_data[s * 2];
                let s_row = gear.gear_data[s * 2 + 1];
                if is_musical_note_id(nid) {
                    gear_slot_pairs.insert((nid, s_row));
                }
            }
        }
    }

    (valid_rows, gears_by_row, gear_slot_pairs)
}

fn event_matches_cells(
    ev: &GMSUEvent,
    valid_cells_by_row: &[Option<Cell>; STAFF_ROWS],
    gear_slot_pairs: &StackPairSet<MAX_COLUMN_GEAR_PAIRS>,
) -> bool {
    if ev.cell_type == 1 {
        let mut has_any = false;
        for s in 0..MAX_GEAR_SLOTS {
            let nid = ev.gear_data[s * 2];
            let s_row = ev.gear_data[s * 2 + 1];
            if is_musical_note_id(nid) {
                has_any = true;
                if !gear_slot_pairs.contains((nid, s_row)) {
                    return false;
                }
            }
        }
        if has_any {
            return true;
        }
        let ry = ev.row_y as usize;
        return ry < STAFF_ROWS && matches!(valid_cells_by_row[ry], Some(Cell::AudioGear(_)));
    }

    let ry = ev.row_y as usize;
    if ry < STAFF_ROWS {
        if let Some(cell_val) = valid_cells_by_row[ry] {
            match cell_val {
                Cell::AudioGear(_) => {
                    if gear_slot_pairs.contains((ev.note_id, ev.row_y)) {
                        return true;
                    }
                }
                Cell::Note(cid) => {
                    if ev.cell_type == 0 && ev.note_id == cid {
                        return true;
                    }
                }
            }
        }
    }
    ev.cell_type == 0 && gear_slot_pairs.contains((ev.note_id, ev.row_y))
}

fn gear_contains_event_slots(gear: &AudioGearCell, ev: &GMSUEvent) -> bool {
    for s in 0..MAX_GEAR_SLOTS {
        let nid = ev.gear_data[s * 2];
        let s_row = ev.gear_data[s * 2 + 1];
        if is_musical_note_id(nid) {
            let found = (0..MAX_GEAR_SLOTS)
                .any(|gs| gear.gear_data[gs * 2] == nid && gear.gear_data[gs * 2 + 1] == s_row);
            if !found {
                return false;
            }
        }
    }
    true
}

fn find_matching_gear(
    ev: &GMSUEvent,
    gears_by_row: &[Option<AudioGearCell>; STAFF_ROWS],
) -> Option<(usize, AudioGearCell)> {
    if ev.cell_type != 1 {
        return None;
    }
    let has_any = (0..MAX_GEAR_SLOTS).any(|s| is_musical_note_id(ev.gear_data[s * 2]));
    let ry = ev.row_y as usize;
    if ry < STAFF_ROWS {
        if let Some(gear) = gears_by_row[ry] {
            if !has_any || gear_contains_event_slots(&gear, ev) {
                return Some((ry, gear));
            }
        }
    }
    if !has_any {
        return None;
    }
    for (r, gear_opt) in gears_by_row.iter().enumerate() {
        if r == ry {
            continue;
        }
        if let Some(gear) = *gear_opt {
            if gear_contains_event_slots(&gear, ev) {
                return Some((r, gear));
            }
        }
    }
    None
}

#[inline]
fn apply_matched_gear(ev: &mut GMSUEvent, matched_row: usize, cell: AudioGearCell) {
    ev.row_y = matched_row as u8;
    if ev.vol_pct != cell.volume {
        ev.vol_pct = cell.volume;
        ev.raw_eff_vel = vol_pct_to_midi_vel(cell.volume);
    }
}

#[inline]
fn sync_event_with_gear(
    ev: &mut GMSUEvent,
    gears_by_row: &[Option<AudioGearCell>; STAFF_ROWS],
) -> Option<usize> {
    let (matched_row, cell) = find_matching_gear(ev, gears_by_row)?;
    apply_matched_gear(ev, matched_row, cell);
    Some(matched_row)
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
        let (valid_musical_rows, gears_by_row, gear_slot_pairs) =
            extract_column_state(&self.cells, num_rows);

        let mut filtered: Vec<(i64, GMSUEvent)> = Vec::with_capacity(existing_subs.len());
        let mut covered_plain = StackPairSet::<MAX_COLUMN_COVERED_PLAIN>::new();
        let mut covered_gears: u16 = 0;

        for (dt, mut ev) in existing_subs {
            if ev.is_repeat() {
                continue;
            }
            if ev.cell_type == 1 {
                if let Some(matched_row) = sync_event_with_gear(&mut ev, &gears_by_row) {
                    if matched_row < STAFF_ROWS {
                        covered_gears |= 1u16 << matched_row;
                    }
                    filtered.push((dt, ev));
                }
            } else if event_matches_cells(&ev, &valid_musical_rows, &gear_slot_pairs) {
                covered_plain.insert((ev.row_y, ev.note_id));
                filtered.push((dt, ev));
            }
        }

        // Synthesize fallback sub_events for any musical cell added directly on self.cells
        for (r, cell_opt) in valid_musical_rows.iter().enumerate() {
            let Some(&cell) = cell_opt.as_ref() else {
                continue;
            };
            match cell {
                Cell::AudioGear(gear) => {
                    let any_covered_slot = (0..MAX_GEAR_SLOTS).any(|s| {
                        let nid = gear.gear_data[s * 2];
                        let s_row = gear.gear_data[s * 2 + 1];
                        is_musical_note_id(nid) && covered_plain.contains((s_row, nid))
                    });
                    if (covered_gears & (1u16 << r)) == 0 && !any_covered_slot {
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
                        let raw_vel = vol_pct_to_midi_vel(gear.volume) as i32;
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
                    if !covered_plain.contains((r_u8, cid))
                        && !gear_slot_pairs.contains((cid, r_u8))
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
    let eff_rows = if num_rows == 0 { STAFF_ROWS } else { num_rows };
    let (valid_rows, gears_by_row, gear_slot_pairs) = extract_column_state(merged_cells, eff_rows);

    let mut merged_subs: Vec<(i64, GMSUEvent)> = Vec::new();
    let mut seen_sigs: BTreeSet<(i64, u8, u8, u8, u8, [u8; 10])> = BTreeSet::new();
    let max_dt = (step_i - 1).max(0);

    for (w_idx, col) in window.iter().enumerate() {
        let Some(subs) = col.sub_events.as_ref() else {
            continue;
        };
        for (dt, ev) in subs {
            if ev.is_repeat() {
                continue;
            }
            let matched_gear = if ev.cell_type == 1 {
                let Some(found) = find_matching_gear(ev, &gears_by_row) else {
                    continue;
                };
                Some(found)
            } else {
                if !event_matches_cells(ev, &valid_rows, &gear_slot_pairs) {
                    continue;
                }
                None
            };
            let raw_scaled =
                (((w_idx as i64) * step_i + dt) as f64 / span as f64).round_ties_even() as i64;
            let min_dt = if w_idx == 0 && *dt < 0 { -step_i } else { 0 };
            let scaled_dt = if min_dt > max_dt {
                min_dt
            } else {
                raw_scaled.clamp(min_dt, max_dt)
            };

            let resolved_row_y = matched_gear.map_or(ev.row_y, |(r, _)| r as u8);

            if span > 1 {
                let gear_sig = if ev.cell_type == 1 {
                    ev.gear_data
                } else {
                    [0u8; 10]
                };
                let sig = (
                    scaled_dt,
                    ev.cell_type,
                    resolved_row_y,
                    ev.note_id,
                    ev.raw_midi,
                    gear_sig,
                );
                if !seen_sigs.insert(sig) {
                    continue;
                }
            }

            let mut cloned = ev.clone();
            if let Some((matched_row, cell)) = matched_gear {
                apply_matched_gear(&mut cloned, matched_row, cell);
            }
            cloned.duration_ticks = (cloned.duration_ticks / span as u32).max(1);
            merged_subs.push((scaled_dt, cloned));
        }
    }

    append_repeat_markers_from_cells(&mut merged_subs, merged_cells, eff_rows, eff_step_ticks);
    Some(merged_subs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_merge_window_sub_events_preserves_distinct_audiogears() {
        let gear_a_data = [1, 0, 2, 1, 0, 0, 0, 0, 0, 0];
        let gear_b_data = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0];

        // Both AudioGears share (row_y=0, note_id=50, raw_midi=60) and scale to scaled_dt=30,
        // but carry distinct gear_data payloads.
        let ev_a = GMSUEvent::new(
            0,
            120,
            1,
            50,
            0,
            100,
            60,
            127,
            Some("piano"),
            Some(&gear_a_data),
        );
        let ev_b = GMSUEvent::new(
            0,
            120,
            1,
            50,
            0,
            100,
            60,
            127,
            Some("piano"),
            Some(&gear_b_data),
        );
        let ev_a_dup = ev_a.clone();

        let col0 = LineageColumn::new(
            vec![Cell::Note(0); STAFF_ROWS],
            vec![0],
            false,
            None,
            Some(vec![(60, ev_a), (60, ev_a_dup)]),
        );
        let col1 = LineageColumn::new(
            vec![Cell::Note(0); STAFF_ROWS],
            vec![1],
            false,
            None,
            Some(vec![(-60, ev_b)]),
        );

        let mut merged_cells = vec![Cell::Note(0); STAFF_ROWS];
        merged_cells[0] = Cell::AudioGear(AudioGearCell {
            gear_id: 50,
            volume: 100,
            gear_data: gear_a_data,
        });
        merged_cells[1] = Cell::AudioGear(AudioGearCell {
            gear_id: 50,
            volume: 100,
            gear_data: gear_b_data,
        });

        let merged = merge_window_sub_events(&[col0, col1], &merged_cells, 120, STAFF_ROWS)
            .expect("merged sub_events");
        assert_eq!(
            merged.len(),
            2,
            "distinct AudioGears must not collide; duplicate must dedup"
        );
        assert_eq!(merged[0].0, 30);
        assert_eq!(merged[1].0, 30);
        assert_eq!(merged[0].1.gear_data, gear_a_data);
        assert_eq!(merged[1].1.gear_data, gear_b_data);
    }

    #[test]
    fn test_merge_window_sub_events_zero_num_rows_uses_staff_rows() {
        let note_ev = GMSUEvent::new(0, 120, 0, 1, 2, 100, 60, 127, Some("piano"), None);
        let col = LineageColumn::new(
            vec![Cell::Note(0); STAFF_ROWS],
            vec![0],
            false,
            None,
            Some(vec![(0, note_ev)]),
        );

        let mut merged_cells = vec![Cell::Note(0); STAFF_ROWS];
        merged_cells[2] = Cell::Note(1);
        merged_cells[5] = Cell::Note(ID_REPEAT_START);

        let merged =
            merge_window_sub_events(&[col], &merged_cells, 120, 0).expect("merged sub_events");
        assert!(
            merged
                .iter()
                .any(|(_, e)| e.cell_type == 0 && e.note_id == 1 && e.row_y == 2),
            "musical note must be preserved when num_rows == 0"
        );
        assert!(
            merged
                .iter()
                .any(|(_, e)| e.is_repeat() && e.note_id == ID_REPEAT_START && e.row_y == 5),
            "repeat marker must be appended when num_rows == 0"
        );
    }

    #[test]
    fn test_sync_sub_events_relocated_and_swapped_audiogears() {
        let gear_a_data = [1, 0, 2, 1, 0, 0, 0, 0, 0, 0];
        let gear_b_data = [3, 4, 4, 5, 0, 0, 0, 0, 0, 0];

        // Originally ev_a was on row 0 (vol 100) and ev_b was on row 1 (vol 80).
        let ev_a = GMSUEvent::new(
            0,
            120,
            1,
            15,
            0,
            100,
            60,
            127,
            Some("piano"),
            Some(&gear_a_data),
        );
        let ev_b = GMSUEvent::new(
            0,
            120,
            1,
            15,
            1,
            80,
            64,
            102,
            Some("bass"),
            Some(&gear_b_data),
        );

        // In cells: gear_b moved to row 0 (vol 50), gear_a moved to row 6 (vol 70).
        let mut cells = vec![Cell::Note(0); STAFF_ROWS];
        cells[0] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 50,
            gear_data: gear_b_data,
        });
        cells[6] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 70,
            gear_data: gear_a_data,
        });

        let mut col = LineageColumn::new(
            cells,
            vec![0],
            false,
            None,
            Some(vec![(12, ev_a), (24, ev_b)]),
        );
        col.sync_sub_events_with_cells(STAFF_ROWS, 120);

        let subs = col.sub_events.expect("sub_events");
        // Must have exactly 2 AudioGear events (no duplicate synthesis for row 6).
        assert_eq!(subs.len(), 2);

        let sub_a = subs
            .iter()
            .find(|(_, e)| e.gear_data == gear_a_data)
            .expect("gear_a");
        assert_eq!(sub_a.0, 12);
        assert_eq!(sub_a.1.row_y, 6);
        assert_eq!(sub_a.1.vol_pct, 70);
        assert_eq!(sub_a.1.raw_eff_vel, vol_pct_to_midi_vel(70));

        let sub_b = subs
            .iter()
            .find(|(_, e)| e.gear_data == gear_b_data)
            .expect("gear_b");
        assert_eq!(sub_b.0, 24);
        assert_eq!(sub_b.1.row_y, 0);
        assert_eq!(sub_b.1.vol_pct, 50);
        assert_eq!(sub_b.1.raw_eff_vel, vol_pct_to_midi_vel(50));
    }

    #[test]
    fn test_merge_window_sub_events_relocated_audiogear_updates_row_and_volume() {
        let gear_a_data = [1, 0, 2, 1, 0, 0, 0, 0, 0, 0];
        let gear_b_data = [3, 4, 4, 5, 0, 0, 0, 0, 0, 0];

        let ev_a = GMSUEvent::new(
            0,
            120,
            1,
            15,
            0,
            100,
            60,
            127,
            Some("piano"),
            Some(&gear_a_data),
        );
        let ev_b = GMSUEvent::new(
            0,
            120,
            1,
            15,
            0,
            100,
            64,
            127,
            Some("bass"),
            Some(&gear_b_data),
        );

        let col0 = LineageColumn::new(
            vec![Cell::Note(0); STAFF_ROWS],
            vec![0],
            false,
            None,
            Some(vec![(0, ev_a)]),
        );
        let col1 = LineageColumn::new(
            vec![Cell::Note(0); STAFF_ROWS],
            vec![1],
            false,
            None,
            Some(vec![(0, ev_b)]),
        );

        // In merged_cells: gear_a is at row 0 (vol 40), gear_b was relocated to row 3 (vol 75).
        let mut merged_cells = vec![Cell::Note(0); STAFF_ROWS];
        merged_cells[0] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 40,
            gear_data: gear_a_data,
        });
        merged_cells[3] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 75,
            gear_data: gear_b_data,
        });

        let merged = merge_window_sub_events(&[col0, col1], &merged_cells, 120, STAFF_ROWS)
            .expect("merged sub_events");
        assert_eq!(merged.len(), 2);

        let sub_a = merged
            .iter()
            .find(|(_, e)| e.gear_data == gear_a_data)
            .expect("gear_a");
        assert_eq!(sub_a.1.row_y, 0);
        assert_eq!(sub_a.1.vol_pct, 40);
        assert_eq!(sub_a.1.raw_eff_vel, vol_pct_to_midi_vel(40));

        let sub_b = merged
            .iter()
            .find(|(_, e)| e.gear_data == gear_b_data)
            .expect("gear_b");
        assert_eq!(sub_b.1.row_y, 3);
        assert_eq!(sub_b.1.vol_pct, 75);
        assert_eq!(sub_b.1.raw_eff_vel, vol_pct_to_midi_vel(75));
    }

    #[test]
    fn test_sync_sub_events_does_not_duplicate_when_gear_split_across_rows() {
        let combined_data = [1, 0, 2, 1, 0, 0, 0, 0, 0, 0];
        let split_a = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let split_b = [2, 1, 0, 0, 0, 0, 0, 0, 0, 0];

        let stale_ev = GMSUEvent::new(
            0,
            120,
            1,
            15,
            0,
            100,
            60,
            127,
            Some("piano"),
            Some(&combined_data),
        );

        let mut cells = vec![Cell::Note(0); STAFF_ROWS];
        cells[0] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 60,
            gear_data: split_a,
        });
        cells[1] = Cell::AudioGear(AudioGearCell {
            gear_id: 15,
            volume: 80,
            gear_data: split_b,
        });

        let mut col = LineageColumn::new(cells, vec![0], false, None, Some(vec![(5, stale_ev)]));
        col.sync_sub_events_with_cells(STAFF_ROWS, 120);

        let subs = col.sub_events.expect("sub_events");
        // Must synthesize the 2 split gears without retaining the stale combined event.
        assert_eq!(subs.len(), 2);
        assert!(subs
            .iter()
            .any(|(_, e)| e.gear_data == split_a && e.vol_pct == 60));
        assert!(subs
            .iter()
            .any(|(_, e)| e.gear_data == split_b && e.vol_pct == 80));
    }
}
