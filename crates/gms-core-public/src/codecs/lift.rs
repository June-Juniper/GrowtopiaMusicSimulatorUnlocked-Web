//! Metadata BaseMIDI parsing and `.GMSF` -> `.GMSU` lifting helpers.
//! Exact port of lifting functions from `gms_studio/codecs/converters.py`.

use std::collections::BTreeMap;

use crate::codecs::gmsf_io::GMSFProject;
use crate::models::cells::{is_musical_note_id, Cell};
use crate::models::gmsu::{GMSUEvent, GMSUProject};
use crate::registry::{
    compute_cell_midi_note_fast, compute_raw_midi_for_cell_fast, default_base_midi_map,
    resolve_base_midi_table, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, ID_REPEAT_END,
    ID_REPEAT_START, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use crate::vol_pct_to_midi_vel;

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
    let base_midi_table = resolve_base_midi_table(&base_midi_by_key);
    let mut events = Vec::new();

    for c in 0..cols {
        let tick = (c as u32).saturating_mul(step_ticks);
        for (r, row) in gmsf.grid.iter().enumerate().take(rows) {
            let cell = row.get(c).copied().unwrap_or(Cell::Note(0));
            match cell {
                Cell::AudioGear(gear) => {
                    for s in 0..MAX_GEAR_SLOTS {
                        let nid = gear.gear_data[s * 2];
                        let s_row =
                            (gear.gear_data[s * 2 + 1] as usize).min(rows.saturating_sub(1));
                        if !is_musical_note_id(nid) {
                            continue;
                        }
                        let (ikey_opt, raw_midi_opt) =
                            compute_cell_midi_note_fast(nid, s_row, &base_midi_table, drum_rows);
                        let ikey = ikey_opt.unwrap_or("piano");
                        let raw_midi = raw_midi_opt.unwrap_or_else(|| {
                            compute_raw_midi_for_cell_fast(
                                rows,
                                legacy_drums,
                                &base_midi_table,
                                nid,
                                s_row,
                            )
                        });
                        let raw_vel = vol_pct_to_midi_vel(gear.volume) as i32;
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
                        compute_cell_midi_note_fast(nid, r, &base_midi_table, drum_rows);
                    let ikey = ikey_opt.unwrap_or("piano");
                    let raw_midi = raw_midi_opt.unwrap_or_else(|| {
                        compute_raw_midi_for_cell_fast(rows, legacy_drums, &base_midi_table, nid, r)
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
