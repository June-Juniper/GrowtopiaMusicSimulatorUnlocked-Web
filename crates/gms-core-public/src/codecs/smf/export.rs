//! GMSF and GMSU to Standard MIDI Format 1 exporters.

use std::collections::{BTreeMap, BTreeSet};

use crate::codecs::gmsf_io::{serialize_gmsf_bytes, GMSFProject};
use crate::codecs::lift::merge_base_midi_map;
use crate::codecs::smf::sideband::{encode_gmsf_sideband_meta, write_gmsf_sideband_meta};
use crate::codecs::smf::writer::{meta_event, write_mthd_into, write_mtrk_slices_into};
use crate::codecs::unroll::{
    resolve_project_step_ticks, try_unroll_gmsu_events, unroll_repeat_grid_columns,
    unroll_tempo_map,
};
use crate::error::CodecError;
use crate::models::cells::{get_cell_id, is_musical_note_id, Cell};
use crate::models::gmsu::GMSUProject;
use crate::registry::{
    compute_cell_midi_note_fast, gm_program_for_key, is_valid_instrument_key,
    note_id_to_instrument_key, resolve_base_midi_table, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY,
    ID_REPEAT_END, ID_REPEAT_START, INSTRUMENT_KEYS, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use crate::{bpm_to_us_per_qn, vol_pct_to_midi_vel};

/// Maximum number of note spans emitted during SMF export before returning `CodecError::InvalidData`.
pub const MAX_EXPORT_NOTE_SPANS: usize = 1_000_000;

enum ExportEventData {
    Inline { len: u8, bytes: [u8; 3] },
    Heap(Vec<u8>),
}

impl ExportEventData {
    #[inline]
    fn inline2(b0: u8, b1: u8) -> Self {
        Self::Inline {
            len: 2,
            bytes: [b0, b1, 0],
        }
    }

    #[inline]
    fn inline3(b0: u8, b1: u8, b2: u8) -> Self {
        Self::Inline {
            len: 3,
            bytes: [b0, b1, b2],
        }
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline { len, bytes } => &bytes[..(*len as usize)],
            Self::Heap(v) => v.as_slice(),
        }
    }
}

struct ExportSmfEvent {
    tick: u32,
    prio: i32,
    data: ExportEventData,
}

fn allocate_midi_channel(
    ch_by_key: &mut BTreeMap<String, u8>,
    used_ch: &mut BTreeSet<u8>,
    key: &str,
) -> u8 {
    if let Some(&ch) = ch_by_key.get(key) {
        return ch;
    }
    for c in 0..16u8 {
        if !used_ch.contains(&c) {
            used_ch.insert(c);
            ch_by_key.insert(key.to_string(), c);
            return c;
        }
    }
    let mut fallback_c = (ch_by_key.len() % 15) as u8;
    if fallback_c >= 9 {
        fallback_c += 1;
    }
    ch_by_key.insert(key.to_string(), fallback_c);
    fallback_c
}

type ResolvedNoteSpan = (u8, u8, u32, u32, u8);
type PitchNoteWindow = (u32, u32, u8);

/// Resolves same-`(ch, note)` overlapping note spans so an earlier `NoteOff` never
/// prematurely cuts off a later `NoteOn`, and coalesces identical-start duplicates.
fn emit_resolved_notes(spans: Vec<ResolvedNoteSpan>, out: &mut Vec<ExportSmfEvent>) {
    let mut by_pitch: BTreeMap<(u8, u8), Vec<PitchNoteWindow>> = BTreeMap::new();
    for (ch, mn, t_on, t_off, vel) in spans {
        let clamped_mn = mn.min(127);
        let safe_on = t_on.min(u32::MAX - 1);
        let end = t_off.max(safe_on + 1);
        by_pitch.entry((ch & 0x0F, clamped_mn)).or_default().push((
            safe_on,
            end,
            vel.clamp(1, 127),
        ));
    }
    for ((ch, mn), mut notes) in by_pitch {
        notes.sort_by_key(|&(t_on, t_off, _)| (t_on, t_off));
        let mut resolved: Vec<(u32, u32, u8)> = Vec::with_capacity(notes.len());
        for (t_on, t_off, vel) in notes {
            if let Some(prev) = resolved.last_mut() {
                if prev.0 == t_on {
                    prev.1 = prev.1.max(t_off);
                    prev.2 = prev.2.max(vel);
                    continue;
                }
                if prev.1 > t_on {
                    prev.1 = t_on;
                }
            }
            resolved.push((t_on, t_off, vel));
        }
        out.reserve(resolved.len() * 2);
        for (t_on, t_off, vel) in resolved {
            out.push(ExportSmfEvent {
                tick: t_off,
                prio: 2,
                data: ExportEventData::inline3(0x80 | ch, mn, 0),
            });
            out.push(ExportSmfEvent {
                tick: t_on,
                prio: 10,
                data: ExportEventData::inline3(0x90 | ch, mn, vel),
            });
        }
    }
}

fn assemble_smf_tracks(
    ppqn: u16,
    t0: Vec<ExportSmfEvent>,
    mut track_events: BTreeMap<String, Vec<ExportSmfEvent>>,
    ch_by_key: &mut BTreeMap<String, u8>,
    used_ch: &mut BTreeSet<u8>,
) -> Vec<u8> {
    let mut tracks = vec![t0];
    let mut ordered_keys: Vec<String> = INSTRUMENT_KEYS.iter().map(|&s| s.to_string()).collect();
    let mut extra_keys: Vec<String> = track_events
        .keys()
        .filter(|k| !is_valid_instrument_key(k))
        .cloned()
        .collect();
    extra_keys.sort();
    ordered_keys.extend(extra_keys);

    for ikey in ordered_keys {
        let Some(mut evs) = track_events.remove(&ikey) else {
            continue;
        };
        if evs.is_empty() {
            continue;
        }
        let ch = allocate_midi_channel(ch_by_key, used_ch, &ikey);
        evs.push(ExportSmfEvent {
            tick: 0,
            prio: -20,
            data: ExportEventData::Heap(meta_event(0x03, ikey.as_bytes())),
        });
        if ikey != "drum" {
            let prog = gm_program_for_key(&ikey) & 0x7F;
            evs.push(ExportSmfEvent {
                tick: 0,
                prio: -15,
                data: ExportEventData::inline2(0xC0 | (ch & 0x0F), prog),
            });
        }
        tracks.push(evs);
    }

    let est_events: usize = tracks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(14 + tracks.len() * 12 + est_events * 6);
    write_mthd_into(&mut out, ppqn, tracks.len() as u16);
    for evs in &tracks {
        write_mtrk_slices_into(&mut out, evs, |e| (e.tick, e.prio), |e| e.data.as_slice());
    }
    out
}

/// Exports a `GMSFProject` to Standard MIDI Format 1 (optionally embedding `GMSFside` sideband).
/// Exact port of `converters.py::gmsf_to_midi_bytes`.
pub fn gmsf_to_midi_bytes(
    gmsf: &GMSFProject,
    ppqn: u16,
    legacy_drums: bool,
    include_sideband: bool,
) -> Result<Vec<u8>, CodecError> {
    let drum_rows = if legacy_drums {
        &DRUM_ROWS_LEGACY_BUGGY
    } else {
        &DRUM_ROWS_FIXED
    };
    let ppqn_c = ppqn.clamp(24, 1920);
    let bpm_c = gmsf.bpm.clamp(1, 1000);
    let width = gmsf.columns;
    let rows = gmsf.rows.min(STAFF_ROWS).min(gmsf.grid.len());
    let audio_gear_id = gmsf.audio_gear_id;
    let step_ticks = (ppqn_c as u32 / 4).max(1);
    let dur_ticks = ((step_ticks as f64 * 0.95) as u32).max(1);
    let base_midi_by_key = merge_base_midi_map(None, &gmsf.metadata);
    let base_midi_table = resolve_base_midi_table(&base_midi_by_key);

    let mut ch_by_key = BTreeMap::from([("drum".to_string(), 9u8)]);
    let mut used_ch = BTreeSet::from([9u8]);
    let mut track_notes: BTreeMap<String, Vec<ResolvedNoteSpan>> = BTreeMap::new();
    let mut total_spans: usize = 0;

    let mut push_note =
        |key: &str, ch: u8, midi_note: u8, tick_on: u32, velocity: u8| -> Result<(), CodecError> {
            if total_spans >= MAX_EXPORT_NOTE_SPANS {
                return Err(CodecError::InvalidData(format!(
                    "GMSF MIDI export exceeds maximum {MAX_EXPORT_NOTE_SPANS} note spans."
                )));
            }
            total_spans += 1;
            track_notes.entry(key.to_string()).or_default().push((
                ch,
                midi_note,
                tick_on,
                tick_on.saturating_add(dur_ticks),
                velocity,
            ));
            Ok(())
        };

    let col_timeline = unroll_repeat_grid_columns(&gmsf.grid, width, rows, 0, None, None);
    for (play_step, &x) in col_timeline.iter().enumerate() {
        let tick_on = (play_step as u32).saturating_mul(step_ticks);
        for (y, row) in gmsf.grid.iter().enumerate().take(rows) {
            if x >= row.len() {
                continue;
            }
            let cell = row[x];
            if let Cell::AudioGear(gear) = cell {
                let vel = vol_pct_to_midi_vel(gear.volume);
                for s in 0..MAX_GEAR_SLOTS {
                    let sub_id = gear.gear_data[s * 2];
                    let sub_y = gear.gear_data[s * 2 + 1] as usize;
                    if sub_id == 0 {
                        continue;
                    }
                    let (Some(ikey), Some(midi_n)) =
                        compute_cell_midi_note_fast(sub_id, sub_y, &base_midi_table, drum_rows)
                    else {
                        continue;
                    };
                    let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
                    push_note(ikey, ch, midi_n, tick_on, vel)?;
                }
                continue;
            }
            let cid = get_cell_id(&cell);
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            let (Some(ikey), Some(midi_n)) =
                compute_cell_midi_note_fast(cid, y, &base_midi_table, drum_rows)
            else {
                continue;
            };
            let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
            push_note(ikey, ch, midi_n, tick_on, 127)?;
        }
    }

    let mut track_events: BTreeMap<String, Vec<ExportSmfEvent>> = BTreeMap::new();
    for (key, spans) in track_notes {
        emit_resolved_notes(spans, track_events.entry(key).or_default());
    }

    let us_per_qn = bpm_to_us_per_qn(bpm_c as f64).clamp(1, 0x00FF_FFFF);
    let mut t0 = vec![
        ExportSmfEvent {
            tick: 0,
            prio: -30,
            data: ExportEventData::Heap(meta_event(0x03, b"GMSF Export")),
        },
        ExportSmfEvent {
            tick: 0,
            prio: -20,
            data: ExportEventData::Heap(meta_event(0x58, &[4, 2, 24, 8])),
        },
        ExportSmfEvent {
            tick: 0,
            prio: -10,
            data: ExportEventData::Heap(meta_event(
                0x51,
                &[
                    ((us_per_qn >> 16) & 0xFF) as u8,
                    ((us_per_qn >> 8) & 0xFF) as u8,
                    (us_per_qn & 0xFF) as u8,
                ],
            )),
        },
    ];

    if include_sideband {
        let raw_gmsf =
            serialize_gmsf_bytes(bpm_c, width, &gmsf.grid, audio_gear_id, &gmsf.metadata)?;
        t0.push(ExportSmfEvent {
            tick: 0,
            prio: -5,
            data: ExportEventData::Heap(write_gmsf_sideband_meta(&raw_gmsf)),
        });
    }

    Ok(assemble_smf_tracks(
        ppqn_c,
        t0,
        track_events,
        &mut ch_by_key,
        &mut used_ch,
    ))
}

/// Exports an unquantized `GMSUProject` directly to Standard MIDI Format 1.
/// Unrolls repeat loops (including `tempo_map`) when `unroll_loops` is true.
pub fn gmsu_to_midi_bytes(
    project: &GMSUProject,
    step_ticks: Option<u32>,
    unroll_loops: bool,
    sideband_gmsf: Option<&GMSFProject>,
) -> Result<Vec<u8>, CodecError> {
    let raw_ppqn = project.ppqn.max(1);
    let ppqn = raw_ppqn.clamp(24, 1920);
    let ppqn_scale = if ppqn != raw_ppqn {
        ppqn as f64 / raw_ppqn as f64
    } else {
        1.0
    };
    let bpm = project.bpm.clamp(1, 1000);
    let st = resolve_project_step_ticks(project, step_ticks);

    let (events_to_export, col_timeline) = if unroll_loops {
        let (evs, tl, _) = try_unroll_gmsu_events(project, 0, None, Some(st))?;
        (evs, tl)
    } else {
        let evs = project
            .events
            .iter()
            .filter(|e| !e.is_repeat())
            .cloned()
            .collect();
        (evs, Vec::new())
    };

    let mut ch_by_key = BTreeMap::from([("drum".to_string(), 9u8)]);
    let mut used_ch = BTreeSet::from([9u8]);
    let mut track_notes: BTreeMap<String, Vec<ResolvedNoteSpan>> = BTreeMap::new();
    let mut total_spans: usize = 0;

    let mut push_note = |key: &str,
                         ch: u8,
                         midi_note: u8,
                         tick_on: u32,
                         dur_t: u32,
                         velocity: u8|
     -> Result<(), CodecError> {
        if total_spans >= MAX_EXPORT_NOTE_SPANS {
            return Err(CodecError::InvalidData(format!(
                "GMSU MIDI export exceeds maximum {MAX_EXPORT_NOTE_SPANS} note spans."
            )));
        }
        total_spans += 1;
        let t_on = (tick_on as f64 * ppqn_scale).round_ties_even().max(0.0) as u32;
        let eff_dur = (dur_t.max(1) as f64 * ppqn_scale)
            .round_ties_even()
            .max(1.0) as u32;
        track_notes.entry(key.to_string()).or_default().push((
            ch,
            midi_note,
            t_on,
            t_on.saturating_add(eff_dur),
            velocity,
        ));
        Ok(())
    };

    for ev in &events_to_export {
        if ev.is_repeat() {
            continue;
        }
        if ev.cell_type == 1 {
            let vel = if (1..=127).contains(&ev.raw_eff_vel) {
                ev.raw_eff_vel
            } else {
                vol_pct_to_midi_vel(ev.vol_pct)
            };
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1] as usize;
                if !is_musical_note_id(sub_id) {
                    continue;
                }
                let ikey = note_id_to_instrument_key(sub_id).unwrap_or("piano");
                let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
                let midi_n = project.compute_raw_midi_for_cell(sub_id, sub_y.min(STAFF_ROWS - 1));
                push_note(ikey, ch, midi_n, ev.tick, ev.duration_ticks, vel)?;
            }
            continue;
        }

        if !is_musical_note_id(ev.note_id) {
            continue;
        }
        let ikey = note_id_to_instrument_key(ev.note_id).unwrap_or(if ev.key.is_empty() {
            "piano"
        } else {
            ev.key.as_ref()
        });
        let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
        let midi_n = if ev.raw_midi <= 127 {
            ev.raw_midi
        } else {
            project.compute_raw_midi_for_cell(ev.note_id, ev.row_y as usize)
        };
        let vel = if (1..=127).contains(&ev.raw_eff_vel) {
            ev.raw_eff_vel
        } else {
            vol_pct_to_midi_vel(ev.vol_pct)
        };
        push_note(ikey, ch, midi_n, ev.tick, ev.duration_ticks, vel)?;
    }

    let mut track_events: BTreeMap<String, Vec<ExportSmfEvent>> = BTreeMap::new();
    for (key, spans) in track_notes {
        emit_resolved_notes(spans, track_events.entry(key).or_default());
    }

    let us_per_qn = bpm_to_us_per_qn(bpm as f64);
    let default_tmap = [(0u32, us_per_qn)];
    let src_tmap = if project.tempo_map.is_empty() {
        &default_tmap[..]
    } else {
        &project.tempo_map[..]
    };
    let export_tmap = if unroll_loops {
        unroll_tempo_map(src_tmap, &col_timeline, st, us_per_qn)
    } else {
        let mut tmap = src_tmap.to_vec();
        tmap.sort_by_key(|&(t, _)| t);
        if tmap.first().is_none_or(|&(t, _)| t > 0) {
            tmap.insert(0, (0, us_per_qn));
        }
        tmap
    };

    let mut t0 = vec![
        ExportSmfEvent {
            tick: 0,
            prio: -30,
            data: ExportEventData::Heap(meta_event(0x03, b"GMSU Unquantized Export")),
        },
        ExportSmfEvent {
            tick: 0,
            prio: -20,
            data: ExportEventData::Heap(meta_event(0x58, &[4, 2, 24, 8])),
        },
    ];
    for (t_tick, t_us) in export_tmap {
        let us_c = t_us.clamp(1, 0x00FF_FFFF);
        let scaled_t = (t_tick as f64 * ppqn_scale).round_ties_even().max(0.0) as u32;
        t0.push(ExportSmfEvent {
            tick: scaled_t,
            prio: -10,
            data: ExportEventData::Heap(meta_event(
                0x51,
                &[
                    ((us_c >> 16) & 0xFF) as u8,
                    ((us_c >> 8) & 0xFF) as u8,
                    (us_c & 0xFF) as u8,
                ],
            )),
        });
    }

    if let Some(sb) = sideband_gmsf {
        t0.push(ExportSmfEvent {
            tick: 0,
            prio: -5,
            data: ExportEventData::Heap(encode_gmsf_sideband_meta(sb)?),
        });
    }

    Ok(assemble_smf_tracks(
        ppqn,
        t0,
        track_events,
        &mut ch_by_key,
        &mut used_ch,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::smf::parser::{parse_smf_bytes, SmfEventKind};
    use crate::models::cells::AudioGearCell;
    use crate::registry::{ID_AUDIO_GEAR, STAFF_ROWS};

    #[test]
    fn test_gmsf_to_midi_exports_audio_gear_with_zero_or_mismatched_gear_id() {
        let mut grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
        // Col 0, row 0: AudioGear with gear_id == 0 (previously dropped by cid == 0 check).
        // Slot 0: Piano (id=1) at row 2, volume 50%.
        grid[0][0] = Cell::AudioGear(AudioGearCell::new(0, &[1, 2, 0, 0, 0, 0, 0, 0, 0, 0], 50));
        // Col 1, row 0: AudioGear with mismatched gear_id == 1 (Piano ID, previously
        // misexported as a plain Piano note at row 0 with velocity 127).
        // Slot 0: Bass (id=3) at row 4, volume 75%.
        grid[0][1] = Cell::AudioGear(AudioGearCell::new(1, &[3, 4, 0, 0, 0, 0, 0, 0, 0, 0], 75));

        let gmsf = GMSFProject {
            ver: 1,
            magic: 0x4D47,
            audio_gear_id: ID_AUDIO_GEAR,
            bpm: 120,
            columns: 2,
            rows: STAFF_ROWS,
            grid,
            metadata: String::new(),
        };

        let midi_bytes = gmsf_to_midi_bytes(&gmsf, 480, false, false).expect("export gmsf to midi");
        let smf = parse_smf_bytes(&midi_bytes).expect("parse exported midi");

        let mut note_ons: Vec<(u32, u8, u8)> = Vec::new();
        for trk in &smf.tracks {
            for ev in &trk.events {
                if let SmfEventKind::NoteOn { note, vel, .. } = ev.kind {
                    if vel > 0 {
                        note_ons.push((ev.tick, note, vel));
                    }
                }
            }
        }
        note_ons.sort_by_key(|&(tick, note, _)| (tick, note));

        let base_midi_by_key = merge_base_midi_map(None, &gmsf.metadata);
        let base_midi_table = resolve_base_midi_table(&base_midi_by_key);
        let (_, expected_note_0) =
            compute_cell_midi_note_fast(1, 2, &base_midi_table, &DRUM_ROWS_FIXED);
        let (_, expected_note_1) =
            compute_cell_midi_note_fast(3, 4, &base_midi_table, &DRUM_ROWS_FIXED);

        assert_eq!(
            note_ons,
            vec![
                (0, expected_note_0.unwrap(), vol_pct_to_midi_vel(50)),
                (120, expected_note_1.unwrap(), vol_pct_to_midi_vel(75)),
            ],
            "AudioGear cells with gear_id == 0 or mismatched gear_id must export their gear sub-notes and volumes"
        );
    }

    #[test]
    fn test_smf_writer_preserves_delta_exceeding_max_vlq_and_avoids_stuck_note_at_u32_max() {
        use crate::codecs::smf::writer::{write_smf_bytes, SmfWriteEvent};
        use crate::models::gmsu::GMSUEvent;

        let large_tick = 300_000_000u32;
        let smf_bytes = write_smf_bytes(
            480,
            &[vec![
                SmfWriteEvent {
                    tick: 0,
                    prio: 0,
                    bytes: vec![0x90, 60, 100],
                },
                SmfWriteEvent {
                    tick: large_tick,
                    prio: 0,
                    bytes: vec![0x80, 60, 0],
                },
            ]],
        );
        let parsed = parse_smf_bytes(&smf_bytes).expect("parse large-delta smf");
        let off_tick = parsed.tracks[0]
            .events
            .iter()
            .find_map(|e| matches!(e.kind, SmfEventKind::NoteOff { .. }).then_some(e.tick))
            .expect("NoteOff present");
        assert_eq!(off_tick, large_tick);

        // Verify note starting at u32::MAX has NoteOn strictly before NoteOff.
        let mut proj = GMSUProject::new(480, 120.0);
        proj.events.push(GMSUEvent::new(
            u32::MAX as i64,
            120,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
        let midi = gmsu_to_midi_bytes(&proj, None, false, None).expect("export u32::MAX note");
        let parsed_max = parse_smf_bytes(&midi).expect("parse u32::MAX midi");
        let mut on_tick = None;
        let mut off_tick_max = None;
        for trk in &parsed_max.tracks {
            for ev in &trk.events {
                match ev.kind {
                    SmfEventKind::NoteOn { .. } => on_tick = Some(ev.tick),
                    SmfEventKind::NoteOff { .. } => off_tick_max = Some(ev.tick),
                    _ => {}
                }
            }
        }
        assert_eq!(on_tick, Some(u32::MAX - 1));
        assert_eq!(off_tick_max, Some(u32::MAX));
    }
}
