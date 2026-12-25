//! Binary serializer and parser for unquantized `.GMSU` v1 files.
//! Exact port of `gms_studio/codecs/gmsu_io.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::error::CodecError;
use crate::models::gmsu::{intern_instrument_key, GMSUEvent, GMSUProject};
use crate::registry::{
    default_base_midi_map, instrument_key_to_index, ID_AUDIO_GEAR, INSTRUMENT_KEYS,
};
use crate::{bpm_to_us_per_qn, decode_utf8_ignore, truncate_utf8_bytes};

/// Maximum allowed size of an `EXT1` JSON extension chunk in `.GMSU` files (16 MiB).
pub const MAX_EXT1_BYTES: usize = 16 * 1024 * 1024;

#[inline]
fn read_u16_le(data: &[u8], offset: usize) -> Result<u16, CodecError> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| CodecError::Truncated("Offset overflow reading u16".to_string()))?;
    let slice = data
        .get(offset..end)
        .ok_or_else(|| CodecError::Truncated("Unexpected EOF reading u16".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(data: &[u8], offset: usize) -> Result<u32, CodecError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| CodecError::Truncated("Offset overflow reading u32".to_string()))?;
    let slice = data
        .get(offset..end)
        .ok_or_else(|| CodecError::Truncated("Unexpected EOF reading u32".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Serializes a `GMSUProject` into binary `.GMSU` v1 format bytes.
pub fn serialize_gmsu_bytes(project: &GMSUProject) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + project.events.len() * 20);
    out.extend_from_slice(b"GMSU");
    out.push(1); // version 1
    out.push(if project.audio_gear_id != 0 {
        project.audio_gear_id
    } else {
        ID_AUDIO_GEAR
    });

    let flags: u8 =
        (if project.fold_octave { 1 } else { 0 }) | (if project.legacy_drums { 2 } else { 0 });

    let max_tick: u32 = if project.events.is_empty() {
        project.duration_ticks
    } else {
        let max_ev = project
            .events
            .iter()
            .map(|e| e.tick as u64 + e.duration_ticks.max(1) as u64)
            .max()
            .unwrap_or(0);
        (project.duration_ticks as u64)
            .max(max_ev)
            .min(u32::MAX as u64) as u32
    };

    out.extend_from_slice(&project.ppqn.clamp(1, 65535).to_le_bytes());
    out.extend_from_slice(&project.bpm.clamp(1, 1000).to_le_bytes());
    out.push(project.rows.clamp(1, 255));
    out.push(flags);
    out.push(project.vel_tolerance.clamp(0, 50));
    out.extend_from_slice(&max_tick.to_le_bytes());

    // Tempo map
    let t_len = project.tempo_map.len().min(65535);
    out.extend_from_slice(&(t_len as u16).to_le_bytes());
    for &(t_tick, us_qn) in &project.tempo_map[..t_len] {
        out.extend_from_slice(&t_tick.to_le_bytes());
        out.extend_from_slice(&us_qn.max(1).to_le_bytes());
    }

    // BaseMIDI map
    let b_len = project.base_midi_by_key.len().min(255);
    out.push(b_len as u8);
    for (k, &v) in project.base_midi_by_key.iter().take(b_len) {
        let kb = truncate_utf8_bytes(k, 64);
        out.push(kb.len() as u8);
        out.extend_from_slice(kb);
        out.push(v.clamp(-128, 127) as i8 as u8);
    }

    // Forced Gear Keys
    let fg_len = project.force_gear_keys.len().min(255);
    out.push(fg_len as u8);
    for k in project.force_gear_keys.iter().take(fg_len) {
        let kb = truncate_utf8_bytes(k, 64);
        out.push(kb.len() as u8);
        out.extend_from_slice(kb);
    }

    // Events
    let ev_len = project.events.len().min(u32::MAX as usize);
    out.extend_from_slice(&(ev_len as u32).to_le_bytes());
    let other_idx = INSTRUMENT_KEYS.len() - 1;
    let mut custom_keys: BTreeMap<usize, &str> = BTreeMap::new();
    let mut track_indices: BTreeMap<usize, u32> = BTreeMap::new();
    let mut force_gears: Vec<usize> = Vec::new();

    for (idx, ev) in project.events.iter().take(ev_len).enumerate() {
        let k_idx = if let Some(pos) = instrument_key_to_index(ev.key.as_ref()) {
            pos
        } else {
            custom_keys.insert(idx, ev.key.as_ref());
            other_idx
        };

        if ev.source_track_idx != 0 {
            track_indices.insert(idx, ev.source_track_idx);
        }
        if ev.force_gear {
            force_gears.push(idx);
        }

        out.extend_from_slice(&ev.tick.to_le_bytes());
        out.extend_from_slice(&ev.duration_ticks.max(1).to_le_bytes());
        out.push(ev.cell_type.clamp(0, 2));
        out.push(ev.note_id);
        out.push(ev.row_y);
        out.push(ev.vol_pct.clamp(1, 100));
        out.push(ev.raw_midi.clamp(0, 127));
        out.push(ev.raw_eff_vel.clamp(1, 127));
        out.push(k_idx as u8);

        if ev.cell_type == 1 {
            out.extend_from_slice(&ev.gear_data);
        }
    }

    // Metadata & Trailer
    let meta_bytes = truncate_utf8_bytes(&project.metadata, 65535);
    out.extend_from_slice(b"META");
    out.extend_from_slice(&(meta_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(meta_bytes);
    out.extend_from_slice(b"USMG");

    // Optional backwards-compatible fidelity extension block after USMG trailer
    encode_ext1_trailer(
        &mut out,
        project.import_quantize_params.as_ref(),
        &project.mapping_stats,
        &custom_keys,
        &track_indices,
        &force_gears,
    );

    out
}

#[derive(Serialize)]
struct Ext1Payload<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_keys: Option<&'a BTreeMap<usize, &'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    force_gears: Option<&'a [usize]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    import_quantize_params: Option<&'a BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mapping_stats: Option<&'a BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_indices: Option<&'a BTreeMap<usize, u32>>,
}

/// Encodes the optional `EXT1` JSON fidelity extension trailer onto `out`.
fn encode_ext1_trailer(
    out: &mut Vec<u8>,
    import_quantize_params: Option<&BTreeMap<String, Value>>,
    mapping_stats: &BTreeMap<String, Value>,
    custom_keys: &BTreeMap<usize, &str>,
    track_indices: &BTreeMap<usize, u32>,
    force_gears: &[usize],
) {
    let payload = Ext1Payload {
        custom_keys: (!custom_keys.is_empty()).then_some(custom_keys),
        force_gears: (!force_gears.is_empty()).then_some(force_gears),
        import_quantize_params: import_quantize_params.filter(|m| !m.is_empty()),
        mapping_stats: (!mapping_stats.is_empty()).then_some(mapping_stats),
        track_indices: (!track_indices.is_empty()).then_some(track_indices),
    };

    if payload.custom_keys.is_none()
        && payload.force_gears.is_none()
        && payload.import_quantize_params.is_none()
        && payload.mapping_stats.is_none()
        && payload.track_indices.is_none()
    {
        return;
    }

    if let Ok(ext_bytes) = serde_json::to_vec(&payload) {
        out.extend_from_slice(b"EXT1");
        out.extend_from_slice(&(ext_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&ext_bytes);
    }
}

/// Decodes the optional `EXT1` JSON fidelity extension trailer at `data[p..]`,
/// patching per-event metadata fields on `events` and returning `(mapping_stats, import_quantize_params)`.
#[allow(clippy::type_complexity)]
fn decode_ext1_trailer(
    data: &[u8],
    mut p: usize,
    events: &mut [GMSUEvent],
) -> Result<(BTreeMap<String, Value>, Option<BTreeMap<String, Value>>), CodecError> {
    let data_len = data.len();
    let mut mapping_stats: BTreeMap<String, Value> = BTreeMap::new();
    let mut imp_params: Option<BTreeMap<String, Value>> = None;

    if p.checked_add(8).is_some_and(|end| end <= data_len) && &data[p..p + 4] == b"EXT1" {
        p += 4;
        let ext_len = read_u32_le(data, p)? as usize;
        p += 4;
        if ext_len > MAX_EXT1_BYTES {
            return Err(CodecError::InvalidData(format!(
                "EXT1 block length {ext_len} exceeds maximum {MAX_EXT1_BYTES} bytes."
            )));
        }
        let Some(ext_end) = p.checked_add(ext_len) else {
            return Err(CodecError::Truncated(
                "Truncated EXT1 block in GMSU stream.".to_string(),
            ));
        };
        if ext_end > data_len {
            return Err(CodecError::Truncated(
                "Truncated EXT1 block in GMSU stream.".to_string(),
            ));
        }
        let ext_str = std::str::from_utf8(&data[p..ext_end])
            .map_err(|e| CodecError::JsonError(format!("Invalid UTF-8 in GMSU EXT1 block: {e}")))?;
        let ext_val: Value = serde_json::from_str(ext_str)
            .map_err(|e| CodecError::JsonError(format!("Invalid JSON in GMSU EXT1 block: {e}")))?;
        if let Value::Object(ext) = ext_val {
            if let Some(Value::Object(ms)) = ext.get("mapping_stats") {
                mapping_stats = ms.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            }
            if let Some(Value::Object(ip)) = ext.get("import_quantize_params") {
                imp_params = Some(ip.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            }
            if let Some(Value::Object(ck)) = ext.get("custom_keys") {
                for (idx_s, c_val) in ck {
                    if let Ok(idx_i) = idx_s.parse::<usize>() {
                        if idx_i < events.len() {
                            if let Some(s) = c_val.as_str() {
                                events[idx_i].key = intern_instrument_key(s);
                            } else {
                                events[idx_i].key = intern_instrument_key(&c_val.to_string());
                            }
                        }
                    }
                }
            }
            if let Some(Value::Object(ti)) = ext.get("track_indices") {
                for (idx_s, trk_val) in ti {
                    if let (Ok(idx_i), Some(trk_i)) = (idx_s.parse::<usize>(), trk_val.as_u64()) {
                        if idx_i < events.len() {
                            events[idx_i].source_track_idx = trk_i.min(u32::MAX as u64) as u32;
                        }
                    }
                }
            }
            if let Some(Value::Array(fg)) = ext.get("force_gears") {
                for idx_val in fg {
                    if let Some(idx_i) = idx_val.as_u64() {
                        if let Ok(idx_u) = usize::try_from(idx_i) {
                            if idx_u < events.len() {
                                events[idx_u].force_gear = true;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok((mapping_stats, imp_params))
}

/// Reads binary `.GMSU` v1 bytes into a `GMSUProject` instance.
pub fn parse_gmsu_bytes(data: &[u8]) -> Result<GMSUProject, CodecError> {
    let data_len = data.len();
    if data_len < 20 || &data[..4] != b"GMSU" {
        return Err(CodecError::InvalidFormat(
            "Invalid GMSU file: Missing 'GMSU' header.".to_string(),
        ));
    }

    let ver = data[4];
    if ver != 1 {
        return Err(CodecError::UnsupportedVersion(ver));
    }

    let audio_gear_id = data[5];
    let ppqn = read_u16_le(data, 6)?;
    let bpm = read_u16_le(data, 8)?;
    let rows = data[10];
    let flags = data[11];
    let vel_tol = data[12];
    let dur_ticks = read_u32_le(data, 13)?;
    let fold_octave = (flags & 1) != 0;
    let legacy_drums = (flags & 2) != 0;

    let mut p = 17usize;
    let t_count = read_u16_le(data, p)? as usize;
    p += 2;
    let tempo_bytes = t_count
        .checked_mul(8)
        .ok_or_else(|| CodecError::Truncated("Truncated tempo_map in GMSU stream.".to_string()))?;
    let tempo_end = p
        .checked_add(tempo_bytes)
        .ok_or_else(|| CodecError::Truncated("Truncated tempo_map in GMSU stream.".to_string()))?;
    if tempo_end > data_len {
        return Err(CodecError::Truncated(
            "Truncated tempo_map in GMSU stream.".to_string(),
        ));
    }
    let mut tempo_map = Vec::with_capacity(t_count);
    for _ in 0..t_count {
        let t_tick = read_u32_le(data, p)?;
        let us_qn = read_u32_le(data, p + 4)?;
        if us_qn == 0 {
            return Err(CodecError::InvalidData(
                "Invalid zero us_per_qn in GMSU tempo_map.".to_string(),
            ));
        }
        p += 8;
        tempo_map.push((t_tick, us_qn));
    }

    if p >= data_len {
        return Err(CodecError::Truncated(
            "Truncated BaseMIDI count in GMSU stream.".to_string(),
        ));
    }
    let b_count = data[p] as usize;
    p += 1;
    let mut base_midi_by_key = default_base_midi_map();
    for _ in 0..b_count {
        if p >= data_len {
            return Err(CodecError::Truncated(
                "Truncated BaseMIDI entry in GMSU stream.".to_string(),
            ));
        }
        let k_len = data[p] as usize;
        p += 1;
        let Some(entry_end) = p.checked_add(k_len).and_then(|v| v.checked_add(1)) else {
            return Err(CodecError::Truncated(
                "Truncated BaseMIDI entry in GMSU stream.".to_string(),
            ));
        };
        if entry_end > data_len {
            return Err(CodecError::Truncated(
                "Truncated BaseMIDI entry in GMSU stream.".to_string(),
            ));
        }
        let k_str = decode_utf8_ignore(&data[p..p + k_len]);
        p += k_len;
        let b_val = (data[p] as i8) as i32;
        p += 1;
        base_midi_by_key.insert(k_str, b_val);
    }

    if p >= data_len {
        return Err(CodecError::Truncated(
            "Truncated force_gear_keys count in GMSU stream.".to_string(),
        ));
    }
    let fg_count = data[p] as usize;
    p += 1;
    let mut force_gear_keys = BTreeSet::new();
    for _ in 0..fg_count {
        if p >= data_len {
            return Err(CodecError::Truncated(
                "Truncated force_gear_keys entry in GMSU stream.".to_string(),
            ));
        }
        let k_len = data[p] as usize;
        p += 1;
        let Some(key_end) = p.checked_add(k_len) else {
            return Err(CodecError::Truncated(
                "Truncated force_gear_keys entry in GMSU stream.".to_string(),
            ));
        };
        if key_end > data_len {
            return Err(CodecError::Truncated(
                "Truncated force_gear_keys entry in GMSU stream.".to_string(),
            ));
        }
        let k_str = decode_utf8_ignore(&data[p..key_end]);
        p = key_end;
        force_gear_keys.insert(k_str);
    }

    let ev_count = read_u32_le(data, p)? as usize;
    p += 4;
    // Guard against bogus ev_count causing huge allocations on truncated streams
    let min_ev_bytes = ev_count.checked_mul(15).ok_or_else(|| {
        CodecError::Truncated("Truncated event table in GMSU stream.".to_string())
    })?;
    let min_ev_end = p.checked_add(min_ev_bytes).ok_or_else(|| {
        CodecError::Truncated("Truncated event table in GMSU stream.".to_string())
    })?;
    if min_ev_end > data_len {
        return Err(CodecError::Truncated(
            "Truncated event table in GMSU stream.".to_string(),
        ));
    }
    let mut events = Vec::with_capacity(ev_count);
    for _ in 0..ev_count {
        let Some(ev_end) = p.checked_add(15) else {
            return Err(CodecError::Truncated(
                "Truncated event record in GMSU stream.".to_string(),
            ));
        };
        if ev_end > data_len {
            return Err(CodecError::Truncated(
                "Truncated event record in GMSU stream.".to_string(),
            ));
        }
        let tick = read_u32_le(data, p)?;
        let dur = read_u32_le(data, p + 4)?;
        let c_type = data[p + 8];
        if c_type >= 3 {
            return Err(CodecError::InvalidData(format!(
                "Invalid GMSU event cell_type {c_type} (expected 0..=2)."
            )));
        }
        let nid = data[p + 9];
        let ry = data[p + 10];
        let v_pct = data[p + 11];
        let r_midi = data[p + 12];
        let r_vel = data[p + 13];
        let k_idx = data[p + 14] as usize;
        p = ev_end;

        let k_str = INSTRUMENT_KEYS.get(k_idx).copied().unwrap_or("other");
        let g_data = if c_type == 1 {
            let Some(gear_end) = p.checked_add(10) else {
                return Err(CodecError::Truncated(
                    "Truncated AudioGear payload in GMSU stream.".to_string(),
                ));
            };
            if gear_end > data_len {
                return Err(CodecError::Truncated(
                    "Truncated AudioGear payload in GMSU stream.".to_string(),
                ));
            }
            let slice = &data[p..gear_end];
            p = gear_end;
            Some(slice)
        } else {
            None
        };

        events.push(GMSUEvent::new(
            tick as i64,
            dur as i64,
            c_type as i32,
            nid as i32,
            ry as i32,
            v_pct as i32,
            r_midi as i32,
            r_vel as i32,
            Some(k_str),
            g_data,
        ));
    }

    let mut metadata = String::new();
    if p.checked_add(4).is_some_and(|end| end <= data_len) && &data[p..p + 4] == b"META" {
        p += 4;
        let m_len = read_u16_le(data, p)? as usize;
        p += 2;
        let Some(m_end) = p.checked_add(m_len) else {
            return Err(CodecError::Truncated(
                "Truncated metadata block in GMSU stream.".to_string(),
            ));
        };
        if m_end > data_len {
            return Err(CodecError::Truncated(
                "Truncated metadata block in GMSU stream.".to_string(),
            ));
        }
        metadata = decode_utf8_ignore(&data[p..m_end]);
        p = m_end;
    }

    if p.checked_add(4).is_some_and(|end| end <= data_len) && &data[p..p + 4] == b"USMG" {
        p += 4;
    }

    let (mapping_stats, imp_params) = decode_ext1_trailer(data, p, &mut events)?;

    let bpm_clamped = bpm.clamp(1, 1000);
    let us_default = bpm_to_us_per_qn(bpm_clamped as f64);

    let mut proj = GMSUProject {
        ver: 1,
        ppqn: ppqn.max(1),
        bpm: bpm_clamped,
        audio_gear_id: if audio_gear_id != 0 {
            audio_gear_id
        } else {
            ID_AUDIO_GEAR
        },
        rows: rows.clamp(1, crate::registry::STAFF_ROWS as u8),
        fold_octave,
        legacy_drums,
        vel_tolerance: vel_tol.clamp(0, 50),
        duration_ticks: dur_ticks,
        tempo_map: if tempo_map.is_empty() {
            vec![(0, us_default)]
        } else {
            tempo_map
        },
        base_midi_by_key,
        force_gear_keys,
        events,
        metadata,
        mapping_stats,
        import_quantize_params: imp_params,
    };
    proj.sanitize();
    Ok(proj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zero_audio_gear_id_maps_to_id_audio_gear() {
        let proj = GMSUProject {
            audio_gear_id: 0,
            ..Default::default()
        };

        let mut bytes = serialize_gmsu_bytes(&proj);
        assert_eq!(
            bytes[5], ID_AUDIO_GEAR,
            "serialize_gmsu_bytes must map audio_gear_id == 0 to ID_AUDIO_GEAR"
        );

        // Simulate an external/legacy GMSU stream whose header byte 5 is 0.
        bytes[5] = 0;
        let parsed = parse_gmsu_bytes(&bytes).expect("parse gmsu with zero audio_gear_id");
        assert_eq!(
            parsed.audio_gear_id, ID_AUDIO_GEAR,
            "parse_gmsu_bytes must map audio_gear_id == 0 to ID_AUDIO_GEAR"
        );
    }

    #[test]
    fn test_parse_gmsu_clamps_bpm_before_default_tempo_map() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.tempo_map.clear();
        let mut bytes = serialize_gmsu_bytes(&proj);
        // Header bytes 8..10 hold u16 LE bpm; set to 5000 (out of 1..=1000 range)
        bytes[8..10].copy_from_slice(&5000u16.to_le_bytes());

        let parsed = parse_gmsu_bytes(&bytes).expect("parse gmsu with unclamped bpm");
        assert_eq!(parsed.bpm, 1000);
        assert_eq!(parsed.tempo_map, vec![(0, bpm_to_us_per_qn(1000.0))]);
    }
}
