//! Standard MIDI File (`MThd` / `MTrk`) binary parser.

use serde::{Deserialize, Serialize};

use crate::codecs::smf::vlq::read_vlq_checked;
use crate::error::CodecError;
use crate::registry::GMSF_SIDEBAND_SIG;

fn system_common_data_bytes(status: u8) -> Option<usize> {
    match status {
        0xF1 => Some(1),
        0xF2 => Some(2),
        0xF3 => Some(1),
        0xF4..=0xF6 => Some(0),
        _ => None,
    }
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
    GmsfSideband { data: Box<Vec<u8>> },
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

    while raw_tracks.len() < num_tracks && offset.checked_add(8).is_some_and(|end| end <= data_len)
    {
        let chunk_id = &data[offset..offset + 4];
        let chunk_len = u32::from_be_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]) as usize;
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
        let remaining_budget =
            max_events.map_or(usize::MAX, |limit| limit.saturating_sub(total_events));
        let est_cap = (trk.len() / 4).min(remaining_budget).min(65_536);
        let mut events = Vec::with_capacity(est_cap);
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
                            data: Box::new(m_data[GMSF_SIDEBAND_SIG.len()..].to_vec()),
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
                    let us_per_qn = (((m_data[0] as u32) << 16)
                        | ((m_data[1] as u32) << 8)
                        | (m_data[2] as u32))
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
