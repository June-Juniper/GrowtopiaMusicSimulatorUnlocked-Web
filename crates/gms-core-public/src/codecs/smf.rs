//! Standard MIDI File (SMF) VLQ, MThd/MTrk parser, Format 1 writer, and `GMSFside` sideband codec.
//! Exact port of `gms_studio/codecs/smf.py` and SMF/sideband export paths in `converters.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::codecs::gmsf_io::{parse_gmsf_bytes, serialize_gmsf_bytes, GMSFProject};
use crate::codecs::unroll::{
    compute_cell_midi_note, merge_base_midi_map, resolve_project_step_ticks, try_unroll_gmsu_events,
    unroll_repeat_grid_columns, unroll_tempo_map,
};
use crate::error::CodecError;
use crate::models::cells::{get_cell_id, is_musical_note_id, Cell};
use crate::models::gmsu::GMSUProject;
use crate::registry::{
    gm_program_for_key, is_valid_instrument_key, note_id_to_instrument_key, DRUM_ROWS_FIXED,
    DRUM_ROWS_LEGACY_BUGGY, GMSF_SIDEBAND_SIG, ID_REPEAT_END, ID_REPEAT_START, INSTRUMENT_KEYS,
    MAX_GEAR_SLOTS, STAFF_ROWS,
};

fn system_common_data_bytes(status: u8) -> Option<usize> {
    match status {
        0xF1 => Some(1),
        0xF2 => Some(2),
        0xF3 => Some(1),
        0xF4..=0xF6 => Some(0),
        _ => None,
    }
}

/// Reads a Standard MIDI Variable-Length Quantity (capped at 4 bytes).
/// Returns `(value, bytes_consumed)`.
pub fn read_vlq(data: &[u8], offset: usize) -> (u32, usize) {
    if offset >= data.len() {
        return (0, 0);
    }
    let mut val = 0u32;
    let mut length = 0usize;
    while offset + length < data.len() {
        let b = data[offset + length];
        val = (val << 7) | (b & 0x7F) as u32;
        length += 1;
        if (b & 0x80) == 0 || length >= 4 {
            break;
        }
    }
    if length == 0 {
        (0, 0)
    } else {
        (val, length)
    }
}

fn read_vlq_checked(data: &[u8], offset: usize) -> Result<(u32, usize), CodecError> {
    if offset >= data.len() {
        return Err(CodecError::Truncated(
            "Unexpected EOF reading MIDI VLQ.".to_string(),
        ));
    }
    let mut val = 0u32;
    let mut length = 0usize;
    let mut terminated = false;
    while let Some(&b) = offset.checked_add(length).and_then(|idx| data.get(idx)) {
        val = (val << 7) | (b & 0x7F) as u32;
        length += 1;
        if (b & 0x80) == 0 {
            terminated = true;
            break;
        }
        if length >= 4 {
            return Err(CodecError::InvalidData(
                "Non-standard MIDI VLQ exceeds 4 bytes.".to_string(),
            ));
        }
    }
    if length == 0 || !terminated {
        return Err(CodecError::Truncated(
            "Truncated MIDI VLQ in track stream.".to_string(),
        ));
    }
    Ok((val, length))
}

/// Encodes an integer into a 1..4 byte MIDI Variable-Length Quantity.
pub fn write_vlq(val: u32) -> Vec<u8> {
    let mut v = val.min(0x0FFF_FFFF);
    let mut out = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        out.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
    out.reverse();
    out
}

fn decode_track_name(raw_bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw_bytes) {
        return s.trim().to_string();
    }
    // Windows-1252 fallback (preserving ASCII and Latin-1 range cleanly)
    raw_bytes
        .iter()
        .map(|&b| char::from(b))
        .collect::<String>()
        .trim()
        .to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SmfEventKind {
    NoteOn { ch: u8, note: u8, vel: u8 },
    NoteOff { ch: u8, note: u8, vel: u8 },
    Program { ch: u8, program: u8 },
    ControlChange { ch: u8, cc: u8, val: u8 },
    Tempo { us_per_qn: u32 },
    GmsfSideband { data: Vec<u8> },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SmfEvent {
    pub tick: u32,
    pub kind: SmfEventKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SmfTrack {
    pub events: Vec<SmfEvent>,
    pub end_tick: u32,
    pub track_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SmfFile {
    pub format: u16,
    pub ppqn: u16,
    pub tracks: Vec<SmfTrack>,
}

/// Parses a Standard MIDI File into tracks and events.
/// Exact port of `gms_studio/codecs/smf.py::parse_smf_bytes`.
pub fn parse_smf_bytes(data: &[u8]) -> Result<SmfFile, CodecError> {
    parse_smf_bytes_inner(data, None, None)
}

/// Parses a Standard MIDI File into tracks and events while enforcing `max_tracks`
/// and cumulative `max_events` *during* parsing before allocating excess `SmfEvent` structs.
pub fn parse_smf_bytes_with_limits(
    bytes: &[u8],
    max_tracks: usize,
    max_events: usize,
) -> Result<SmfFile, CodecError> {
    parse_smf_bytes_inner(bytes, Some(max_tracks), Some(max_events))
}

fn parse_smf_bytes_inner(
    data: &[u8],
    max_tracks: Option<usize>,
    max_events: Option<usize>,
) -> Result<SmfFile, CodecError> {
    let data_len = data.len();
    if data_len < 14 || &data[0..4] != b"MThd" {
        return Err(CodecError::InvalidFormat(
            "Invalid MIDI file: Missing 'MThd' header.".to_string(),
        ));
    }

    let hdr_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let Some(hdr_end) = 8usize.checked_add(hdr_len) else {
        return Err(CodecError::InvalidFormat(
            "Invalid MIDI header length.".to_string(),
        ));
    };
    if hdr_len < 6 || hdr_end > data_len {
        return Err(CodecError::InvalidFormat(
            "Invalid MIDI header length.".to_string(),
        ));
    }

    let fmt = u16::from_be_bytes([data[8], data[9]]);
    let num_tracks = u16::from_be_bytes([data[10], data[11]]) as usize;
    if let Some(limit) = max_tracks {
        if num_tracks > limit {
            return Err(CodecError::InvalidData(format!(
                "SMF track count {num_tracks} exceeds maximum allowed ({limit})."
            )));
        }
    }
    let division = u16::from_be_bytes([data[12], data[13]]);
    if (division & 0x8000) != 0 {
        return Err(CodecError::InvalidFormat(
            "SMPTE timecode division not supported (PPQN required).".to_string(),
        ));
    }

    let ppqn = (division & 0x7FFF).max(1);
    let mut offset = hdr_end;
    let mut raw_tracks: Vec<&[u8]> = Vec::new();

    while raw_tracks.len() < num_tracks
        && offset.checked_add(8).is_some_and(|end| end <= data_len)
    {
        let chunk_id = &data[offset..offset + 4];
        let chunk_len =
            u32::from_be_bytes([data[offset + 4], data[offset + 5], data[offset + 6], data[offset + 7]])
                as usize;
        offset += 8;
        let chunk_end = data_len.min(offset.saturating_add(chunk_len));
        if chunk_id == b"MTrk" {
            if let Some(limit) = max_tracks {
                if raw_tracks.len() >= limit {
                    return Err(CodecError::InvalidData(format!(
                        "SMF track count exceeds maximum allowed ({limit})."
                    )));
                }
            }
            raw_tracks.push(&data[offset..chunk_end]);
        }
        offset = chunk_end;
    }

    let mut total_events = 0usize;
    let mut parsed_tracks = Vec::with_capacity(raw_tracks.len());
    for trk in raw_tracks {
        let mut events = Vec::new();
        let mut p = 0usize;
        let mut tick = 0u32;
        let mut running_status: Option<u8> = None;
        let mut end_tick: Option<u32> = None;
        let mut track_name = String::new();
        let t_len = trk.len();

        while p < t_len {
            let (delta, v_len) = read_vlq_checked(trk, p)?;
            tick = tick.saturating_add(delta);
            p += v_len;
            if p >= t_len {
                return Err(CodecError::Truncated(
                    "Truncated MIDI event after delta time.".to_string(),
                ));
            }

            let b = trk[p];
            let status = if b < 0x80 {
                let Some(rs) = running_status else {
                    return Err(CodecError::InvalidFormat(
                        "MIDI data byte encountered without running status.".to_string(),
                    ));
                };
                rs
            } else {
                p += 1;
                if b < 0xF0 {
                    running_status = Some(b);
                } else if b < 0xF8 || b == 0xFF {
                    running_status = None;
                }
                b
            };

            if status == 0xFF {
                running_status = None;
                if p >= t_len {
                    return Err(CodecError::Truncated(
                        "Truncated MIDI Meta event type.".to_string(),
                    ));
                }
                let meta_type = trk[p];
                p += 1;
                let (m_len_u32, v_len) = read_vlq_checked(trk, p)?;
                let m_len = m_len_u32 as usize;
                let m_start = p.checked_add(v_len).ok_or_else(|| {
                    CodecError::Truncated("MIDI Meta event length overflow.".to_string())
                })?;
                let m_end = m_start.checked_add(m_len).ok_or_else(|| {
                    CodecError::Truncated("MIDI Meta event length overflow.".to_string())
                })?;
                if m_end > t_len {
                    return Err(CodecError::Truncated(
                        "Truncated MIDI Meta event payload.".to_string(),
                    ));
                }
                let m_data = &trk[m_start..m_end];
                p = m_end;

                if meta_type == 0x03 && track_name.is_empty() {
                    track_name = decode_track_name(m_data);
                } else if meta_type == 0x7F
                    && m_data.len() >= GMSF_SIDEBAND_SIG.len()
                    && m_data[..GMSF_SIDEBAND_SIG.len()] == GMSF_SIDEBAND_SIG
                {
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    events.push(SmfEvent {
                        tick,
                        kind: SmfEventKind::GmsfSideband {
                            data: m_data[GMSF_SIDEBAND_SIG.len()..].to_vec(),
                        },
                    });
                } else if meta_type == 0x51 && m_data.len() == 3 {
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    let us_per_qn =
                        (((m_data[0] as u32) << 16) | ((m_data[1] as u32) << 8) | (m_data[2] as u32))
                            .max(1);
                    events.push(SmfEvent {
                        tick,
                        kind: SmfEventKind::Tempo { us_per_qn },
                    });
                } else if meta_type == 0x2F {
                    end_tick = Some(tick);
                    break;
                }
                continue;
            }

            if status == 0xF0 || status == 0xF7 {
                running_status = None;
                let (s_len_u32, v_len) = read_vlq_checked(trk, p)?;
                let s_len = s_len_u32 as usize;
                let s_start = p.checked_add(v_len).ok_or_else(|| {
                    CodecError::Truncated("MIDI SysEx event length overflow.".to_string())
                })?;
                let s_end = s_start.checked_add(s_len).ok_or_else(|| {
                    CodecError::Truncated("MIDI SysEx event length overflow.".to_string())
                })?;
                if s_end > t_len {
                    return Err(CodecError::Truncated(
                        "Truncated MIDI SysEx event payload.".to_string(),
                    ));
                }
                p = s_end;
                continue;
            }

            if let Some(skip_bytes) = system_common_data_bytes(status) {
                let Some(end) = p.checked_add(skip_bytes) else {
                    return Err(CodecError::Truncated(
                        "Truncated MIDI System Common event.".to_string(),
                    ));
                };
                if end > t_len {
                    return Err(CodecError::Truncated(
                        "Truncated MIDI System Common event.".to_string(),
                    ));
                }
                p = end;
                continue;
            }

            if (0xF8..=0xFE).contains(&status) {
                continue;
            }

            let high = status & 0xF0;
            let ch = status & 0x0F;

            match high {
                0x80 => {
                    if p.checked_add(2).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI NoteOff event.".to_string(),
                        ));
                    }
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    let note = trk[p] & 0x7F;
                    let vel = trk[p + 1] & 0x7F;
                    p += 2;
                    events.push(SmfEvent {
                        tick,
                        kind: SmfEventKind::NoteOff { ch, note, vel },
                    });
                }
                0x90 => {
                    if p.checked_add(2).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI NoteOn event.".to_string(),
                        ));
                    }
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    let note = trk[p] & 0x7F;
                    let vel = trk[p + 1] & 0x7F;
                    p += 2;
                    if vel == 0 {
                        events.push(SmfEvent {
                            tick,
                            kind: SmfEventKind::NoteOff { ch, note, vel: 0 },
                        });
                    } else {
                        events.push(SmfEvent {
                            tick,
                            kind: SmfEventKind::NoteOn { ch, note, vel },
                        });
                    }
                }
                0xC0 => {
                    if p.checked_add(1).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI Program Change event.".to_string(),
                        ));
                    }
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    let program = trk[p] & 0x7F;
                    p += 1;
                    events.push(SmfEvent {
                        tick,
                        kind: SmfEventKind::Program { ch, program },
                    });
                }
                0xB0 => {
                    if p.checked_add(2).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI Control Change event.".to_string(),
                        ));
                    }
                    if let Some(limit) = max_events {
                        if total_events >= limit {
                            return Err(CodecError::InvalidData(format!(
                                "SMF event count exceeds maximum allowed ({limit})."
                            )));
                        }
                    }
                    total_events += 1;
                    let cc = trk[p] & 0x7F;
                    let val = trk[p + 1] & 0x7F;
                    p += 2;
                    events.push(SmfEvent {
                        tick,
                        kind: SmfEventKind::ControlChange { ch, cc, val },
                    });
                }
                0xA0 | 0xE0 => {
                    if p.checked_add(2).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI 2-byte channel event.".to_string(),
                        ));
                    }
                    p += 2;
                }
                0xD0 => {
                    if p.checked_add(1).is_none_or(|end| end > t_len) {
                        return Err(CodecError::Truncated(
                            "Truncated MIDI Channel Pressure event.".to_string(),
                        ));
                    }
                    p += 1;
                }
                _ => {
                    return Err(CodecError::InvalidFormat(format!(
                        "Unsupported MIDI status byte 0x{status:02X}."
                    )));
                }
            }
        }

        parsed_tracks.push(SmfTrack {
            events,
            end_tick: end_tick.unwrap_or(tick),
            track_name,
        });
    }

    Ok(SmfFile {
        format: fmt,
        ppqn,
        tracks: parsed_tracks,
    })
}

/// A raw MIDI event queued for Format 1 `MTrk` writing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SmfWriteEvent {
    pub tick: u32,
    pub prio: i32,
    pub bytes: Vec<u8>,
}

/// Encodes a MIDI Meta event (`0xFF <mtype> <vlq(len)> <payload>`).
pub fn meta_event(mtype: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 4 + payload.len());
    out.push(0xFF);
    out.push(mtype & 0x7F);
    out.extend_from_slice(&write_vlq(payload.len() as u32));
    out.extend_from_slice(payload);
    out
}

/// Encodes a `GMSFside` Sequencer-Specific Meta event (`0xFF 0x7F <vlq> "GMSFside" <gmsf_bytes>`).
pub fn write_gmsf_sideband_meta(gmsf_bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(GMSF_SIDEBAND_SIG.len() + gmsf_bytes.len());
    payload.extend_from_slice(&GMSF_SIDEBAND_SIG);
    payload.extend_from_slice(gmsf_bytes);
    meta_event(0x7F, &payload)
}

/// Encodes a `GMSFProject` into a `GMSFside` Meta event (`0xFF 0x7F ...`).
pub fn encode_gmsf_sideband_meta(gmsf: &GMSFProject) -> Result<Vec<u8>, CodecError> {
    let raw_gmsf = serialize_gmsf_bytes(
        gmsf.bpm,
        gmsf.columns,
        &gmsf.grid,
        gmsf.audio_gear_id,
        &gmsf.metadata,
    )?;
    Ok(write_gmsf_sideband_meta(&raw_gmsf))
}

/// Searches a parsed SMF byte stream for a `GMSFside` (`0xFF 0x7F` `"GMSFside"`) sideband payload
/// and decodes it as a `GMSFProject`.
pub fn read_gmsf_sideband_from_smf(smf_bytes: &[u8]) -> Result<Option<GMSFProject>, CodecError> {
    const SIDEBAND_MAX_TRACKS: usize = 256;
    const SIDEBAND_MAX_EVENTS: usize = 500_000;
    let smf = parse_smf_bytes_with_limits(smf_bytes, SIDEBAND_MAX_TRACKS, SIDEBAND_MAX_EVENTS)?;
    for trk in &smf.tracks {
        for ev in &trk.events {
            if let SmfEventKind::GmsfSideband { data } = &ev.kind {
                let parsed = parse_gmsf_bytes(data)?;
                return Ok(Some(parsed));
            }
        }
    }
    Ok(None)
}

/// Builds a single `MTrk` chunk from `(tick, prio, bytes)` events, appending `00 FF 2F 00`.
pub fn build_mtrk(events: &[SmfWriteEvent]) -> Vec<u8> {
    let mut sorted = events.to_vec();
    sorted.sort_by_key(|e| (e.tick, e.prio));

    let mut buf = Vec::with_capacity(sorted.len() * 6 + 4);
    let mut last_t = 0u32;
    for e in &sorted {
        let dt = e.tick.saturating_sub(last_t);
        last_t = e.tick;
        buf.extend_from_slice(&write_vlq(dt));
        buf.extend_from_slice(&e.bytes);
    }
    buf.extend_from_slice(&write_vlq(0));
    buf.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    let mut chunk = Vec::with_capacity(8 + buf.len());
    chunk.extend_from_slice(b"MTrk");
    chunk.extend_from_slice(&(buf.len() as u32).to_be_bytes());
    chunk.extend_from_slice(&buf);
    chunk
}

/// Basic Standard MIDI Format 1 writer: wraps `MTrk` track event lists with an `MThd` header.
pub fn write_smf_bytes(ppqn: u16, tracks: &[Vec<SmfWriteEvent>]) -> Vec<u8> {
    let tracks_bin: Vec<Vec<u8>> = tracks.iter().map(|evs| build_mtrk(evs)).collect();
    let total_len: usize = 14 + tracks_bin.iter().map(|t| t.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // Format 1
    out.extend_from_slice(&(tracks_bin.len() as u16).to_be_bytes());
    out.extend_from_slice(&ppqn.clamp(1, 0x7FFF).to_be_bytes());
    for t in tracks_bin {
        out.extend_from_slice(&t);
    }
    out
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

/// Resolves same-`(ch, note)` overlapping note spans so an earlier `NoteOff` never
/// prematurely cuts off a later `NoteOn`, and coalesces identical-start duplicates.
fn emit_resolved_notes(spans: Vec<(u8, u8, u32, u32, u8)>, out: &mut Vec<SmfWriteEvent>) {
    let mut by_pitch: BTreeMap<(u8, u8), Vec<(u32, u32, u8)>> = BTreeMap::new();
    for (ch, mn, t_on, t_off, vel) in spans {
        let clamped_mn = mn.min(127);
        let end = t_off.max(t_on.saturating_add(1));
        by_pitch
            .entry((ch & 0x0F, clamped_mn))
            .or_default()
            .push((t_on, end, vel.clamp(1, 127)));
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
        for (t_on, t_off, vel) in resolved {
            out.push(SmfWriteEvent {
                tick: t_off,
                prio: 2,
                bytes: vec![0x80 | ch, mn, 0],
            });
            out.push(SmfWriteEvent {
                tick: t_on,
                prio: 10,
                bytes: vec![0x90 | ch, mn, vel],
            });
        }
    }
}

fn assemble_smf_tracks(
    ppqn: u16,
    t0: Vec<SmfWriteEvent>,
    mut track_events: BTreeMap<String, Vec<SmfWriteEvent>>,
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
        evs.push(SmfWriteEvent {
            tick: 0,
            prio: -20,
            bytes: meta_event(0x03, ikey.as_bytes()),
        });
        if ikey != "drum" {
            let prog = gm_program_for_key(&ikey) & 0x7F;
            evs.push(SmfWriteEvent {
                tick: 0,
                prio: -15,
                bytes: vec![0xC0 | (ch & 0x0F), prog],
            });
        }
        tracks.push(evs);
    }

    write_smf_bytes(ppqn, &tracks)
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

    let mut ch_by_key = BTreeMap::from([("drum".to_string(), 9u8)]);
    let mut used_ch = BTreeSet::from([9u8]);
    let mut track_notes: BTreeMap<String, Vec<(u8, u8, u32, u32, u8)>> = BTreeMap::new();

    let mut push_note = |key: &str, ch: u8, midi_note: u8, tick_on: u32, velocity: u8| {
        track_notes.entry(key.to_string()).or_default().push((
            ch,
            midi_note,
            tick_on,
            tick_on.saturating_add(dur_ticks),
            velocity,
        ));
    };

    let col_timeline = unroll_repeat_grid_columns(&gmsf.grid, width, rows, 0, None, None);
    for (play_step, &x) in col_timeline.iter().enumerate() {
        let tick_on = (play_step as u32).saturating_mul(step_ticks);
        for (y, row) in gmsf.grid.iter().enumerate().take(rows) {
            if x >= row.len() {
                continue;
            }
            let cell = row[x];
            let cid = get_cell_id(&cell);
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            if cid == audio_gear_id {
                if let Cell::AudioGear(gear) = cell {
                    let vel = ((gear.volume as f64 / 100.0) * 127.0)
                        .round_ties_even()
                        .clamp(1.0, 127.0) as u8;
                    for s in 0..MAX_GEAR_SLOTS {
                        let sub_id = gear.gear_data[s * 2];
                        let sub_y = gear.gear_data[s * 2 + 1] as usize;
                        if sub_id == 0 {
                            continue;
                        }
                        let (Some(ikey), Some(midi_n)) =
                            compute_cell_midi_note(sub_id, sub_y, &base_midi_by_key, drum_rows)
                        else {
                            continue;
                        };
                        let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
                        push_note(ikey, ch, midi_n, tick_on, vel);
                    }
                    continue;
                }
            }
            let (Some(ikey), Some(midi_n)) =
                compute_cell_midi_note(cid, y, &base_midi_by_key, drum_rows)
            else {
                continue;
            };
            let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
            push_note(ikey, ch, midi_n, tick_on, 127);
        }
    }

    let mut track_events: BTreeMap<String, Vec<SmfWriteEvent>> = BTreeMap::new();
    for (key, spans) in track_notes {
        emit_resolved_notes(spans, track_events.entry(key).or_default());
    }

    let us_per_qn = (60_000_000.0 / bpm_c as f64)
        .round_ties_even()
        .max(1.0) as u32;
    let mut t0 = vec![
        SmfWriteEvent {
            tick: 0,
            prio: -30,
            bytes: meta_event(0x03, b"GMSF Export"),
        },
        SmfWriteEvent {
            tick: 0,
            prio: -20,
            bytes: meta_event(0x58, &[4, 2, 24, 8]),
        },
        SmfWriteEvent {
            tick: 0,
            prio: -10,
            bytes: meta_event(
                0x51,
                &[
                    ((us_per_qn >> 16) & 0xFF) as u8,
                    ((us_per_qn >> 8) & 0xFF) as u8,
                    (us_per_qn & 0xFF) as u8,
                ],
            ),
        },
    ];

    if include_sideband {
        let raw_gmsf = serialize_gmsf_bytes(
            bpm_c,
            width,
            &gmsf.grid,
            audio_gear_id,
            &gmsf.metadata,
        )?;
        t0.push(SmfWriteEvent {
            tick: 0,
            prio: -5,
            bytes: write_gmsf_sideband_meta(&raw_gmsf),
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
            .filter(|e| {
                e.cell_type != 2
                    && e.note_id != ID_REPEAT_START
                    && e.note_id != ID_REPEAT_END
            })
            .cloned()
            .collect();
        (evs, Vec::new())
    };

    let mut ch_by_key = BTreeMap::from([("drum".to_string(), 9u8)]);
    let mut used_ch = BTreeSet::from([9u8]);
    let mut track_notes: BTreeMap<String, Vec<(u8, u8, u32, u32, u8)>> = BTreeMap::new();

    let mut push_note = |key: &str, ch: u8, midi_note: u8, tick_on: u32, dur_t: u32, velocity: u8| {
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
    };

    for ev in &events_to_export {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            continue;
        }
        if ev.cell_type == 1 {
            let vel = if (1..=127).contains(&ev.raw_eff_vel) {
                ev.raw_eff_vel
            } else {
                ((ev.vol_pct as f64 / 100.0) * 127.0)
                    .round_ties_even()
                    .clamp(1.0, 127.0) as u8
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
                push_note(ikey, ch, midi_n, ev.tick, ev.duration_ticks, vel);
            }
            continue;
        }

        if !is_musical_note_id(ev.note_id) {
            continue;
        }
        let ikey = note_id_to_instrument_key(ev.note_id).unwrap_or(
            if ev.key.is_empty() {
                "piano"
            } else {
                ev.key.as_str()
            },
        );
        let ch = allocate_midi_channel(&mut ch_by_key, &mut used_ch, ikey);
        let midi_n = if ev.raw_midi <= 127 {
            ev.raw_midi
        } else {
            project.compute_raw_midi_for_cell(ev.note_id, ev.row_y as usize)
        };
        let vel = if (1..=127).contains(&ev.raw_eff_vel) {
            ev.raw_eff_vel
        } else {
            ((ev.vol_pct as f64 / 100.0) * 127.0)
                .round_ties_even()
                .clamp(1.0, 127.0) as u8
        };
        push_note(ikey, ch, midi_n, ev.tick, ev.duration_ticks, vel);
    }

    let mut track_events: BTreeMap<String, Vec<SmfWriteEvent>> = BTreeMap::new();
    for (key, spans) in track_notes {
        emit_resolved_notes(spans, track_events.entry(key).or_default());
    }

    let us_per_qn = (60_000_000.0 / bpm as f64)
        .round_ties_even()
        .max(1.0) as u32;
    let default_tmap = [(0u32, us_per_qn)];
    let src_tmap = if project.tempo_map.is_empty() {
        &default_tmap[..]
    } else {
        &project.tempo_map[..]
    };
    let export_tmap = if unroll_loops {
        unroll_tempo_map(src_tmap, &col_timeline, st, us_per_qn)
    } else {
        src_tmap.to_vec()
    };

    let mut t0 = vec![
        SmfWriteEvent {
            tick: 0,
            prio: -30,
            bytes: meta_event(0x03, b"GMSU Unquantized Export"),
        },
        SmfWriteEvent {
            tick: 0,
            prio: -20,
            bytes: meta_event(0x58, &[4, 2, 24, 8]),
        },
    ];
    for (t_tick, t_us) in export_tmap {
        let us_c = t_us.clamp(1, 0x00FF_FFFF);
        let scaled_t = (t_tick as f64 * ppqn_scale).round_ties_even().max(0.0) as u32;
        t0.push(SmfWriteEvent {
            tick: scaled_t,
            prio: -10,
            bytes: meta_event(
                0x51,
                &[
                    ((us_c >> 16) & 0xFF) as u8,
                    ((us_c >> 8) & 0xFF) as u8,
                    (us_c & 0xFF) as u8,
                ],
            ),
        });
    }

    if let Some(sb) = sideband_gmsf {
        t0.push(SmfWriteEvent {
            tick: 0,
            prio: -5,
            bytes: encode_gmsf_sideband_meta(sb)?,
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
