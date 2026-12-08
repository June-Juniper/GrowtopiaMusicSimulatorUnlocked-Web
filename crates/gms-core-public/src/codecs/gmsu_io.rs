//! Binary serializer and parser for unquantized `.GMSU` v1 files.
//! Exact port of `gms_studio/codecs/gmsu_io.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::error::CodecError;
use crate::models::gmsu::{GMSUEvent, GMSUProject};
use crate::registry::{default_base_midi_map, INSTRUMENT_KEYS};
use crate::truncate_utf8_bytes;

fn decode_utf8_ignore(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    if let Ok(valid) = std::str::from_utf8(&bytes[i..i + valid_up_to]) {
                        out.push_str(valid);
                    }
                }
                let step = err.error_len().unwrap_or(1);
                i += valid_up_to + step;
            }
        }
    }
    out
}

#[inline]
fn read_u16_le(data: &[u8], offset: usize) -> Result<u16, CodecError> {
    let slice = data
        .get(offset..offset + 2)
        .ok_or_else(|| CodecError::Truncated("Unexpected EOF reading u16".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(data: &[u8], offset: usize) -> Result<u32, CodecError> {
    let slice = data
        .get(offset..offset + 4)
        .ok_or_else(|| CodecError::Truncated("Unexpected EOF reading u32".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Serializes a `GMSUProject` into binary `.GMSU` v1 format bytes.
pub fn serialize_gmsu_bytes(project: &GMSUProject) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + project.events.len() * 20);
    out.extend_from_slice(b"GMSU");
    out.push(1); // version 1
    out.push(project.audio_gear_id.clamp(1, 255));

    let flags: u8 = (if project.fold_octave { 1 } else { 0 })
        | (if project.legacy_drums { 2 } else { 0 });

    let max_tick: u32 = if project.events.is_empty() {
        project.duration_ticks
    } else {
        let max_ev = project
            .events
            .iter()
            .map(|e| e.tick as u64 + e.duration_ticks.max(1) as u64)
            .max()
            .unwrap_or(0);
        (project.duration_ticks as u64).max(max_ev).min(u32::MAX as u64) as u32
    };

    out.extend_from_slice(&project.ppqn.clamp(1, 65535).to_le_bytes());
    out.extend_from_slice(&project.bpm.clamp(1, 65535).to_le_bytes());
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
    let mut custom_keys: BTreeMap<String, String> = BTreeMap::new();
    let mut track_indices: BTreeMap<String, u32> = BTreeMap::new();
    let mut force_gears: Vec<usize> = Vec::new();

    for (idx, ev) in project.events.iter().take(ev_len).enumerate() {
        let k_idx = if let Some(pos) = INSTRUMENT_KEYS.iter().position(|&ik| ik == ev.key) {
            pos
        } else {
            custom_keys.insert(idx.to_string(), ev.key.clone());
            other_idx
        };

        if ev.source_track_idx != 0 {
            track_indices.insert(idx.to_string(), ev.source_track_idx);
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
    let mut ext = Map::new();
    if let Some(ref imp_params) = project.import_quantize_params {
        if !imp_params.is_empty() {
            let m: Map<String, Value> = imp_params
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            ext.insert("import_quantize_params".to_string(), Value::Object(m));
        }
    }
    if !project.mapping_stats.is_empty() {
        let m: Map<String, Value> = project
            .mapping_stats
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        ext.insert("mapping_stats".to_string(), Value::Object(m));
    }
    if !custom_keys.is_empty() {
        let m: Map<String, Value> = custom_keys
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        ext.insert("custom_keys".to_string(), Value::Object(m));
    }
    if !track_indices.is_empty() {
        let m: Map<String, Value> = track_indices
            .into_iter()
            .map(|(k, v)| (k, Value::from(v)))
            .collect();
        ext.insert("track_indices".to_string(), Value::Object(m));
    }
    if !force_gears.is_empty() {
        let arr: Vec<Value> = force_gears.into_iter().map(Value::from).collect();
        ext.insert("force_gears".to_string(), Value::Array(arr));
    }

    if !ext.is_empty() {
        if let Ok(ext_bytes) = serde_json::to_vec(&Value::Object(ext)) {
            out.extend_from_slice(b"EXT1");
            out.extend_from_slice(&(ext_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&ext_bytes);
        }
    }

    out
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
    if p + t_count * 8 > data_len {
        return Err(CodecError::Truncated(
            "Truncated tempo_map in GMSU stream.".to_string(),
        ));
    }
    let mut tempo_map = Vec::with_capacity(t_count);
    for _ in 0..t_count {
        let t_tick = read_u32_le(data, p)?;
        let us_qn = read_u32_le(data, p + 4)?;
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
        if p + k_len + 1 > data_len {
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
        if p + k_len > data_len {
            return Err(CodecError::Truncated(
                "Truncated force_gear_keys entry in GMSU stream.".to_string(),
            ));
        }
        let k_str = decode_utf8_ignore(&data[p..p + k_len]);
        p += k_len;
        force_gear_keys.insert(k_str);
    }

    let ev_count = read_u32_le(data, p)? as usize;
    p += 4;
    // Guard against bogus ev_count causing huge allocations on truncated streams
    if ev_count.saturating_mul(15) > data_len - p {
        return Err(CodecError::Truncated(
            "Truncated event table in GMSU stream.".to_string(),
        ));
    }
    let mut events = Vec::with_capacity(ev_count);
    for _ in 0..ev_count {
        if p + 15 > data_len {
            return Err(CodecError::Truncated(
                "Truncated event record in GMSU stream.".to_string(),
            ));
        }
        let tick = read_u32_le(data, p)?;
        let dur = read_u32_le(data, p + 4)?;
        let c_type = data[p + 8];
        let nid = data[p + 9];
        let ry = data[p + 10];
        let v_pct = data[p + 11];
        let r_midi = data[p + 12];
        let r_vel = data[p + 13];
        let k_idx = data[p + 14] as usize;
        p += 15;

        let k_str = INSTRUMENT_KEYS.get(k_idx).copied().unwrap_or("other");
        let g_data = if c_type == 1 {
            if p + 10 > data_len {
                return Err(CodecError::Truncated(
                    "Truncated AudioGear payload in GMSU stream.".to_string(),
                ));
            }
            let slice = &data[p..p + 10];
            p += 10;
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
    if p + 4 <= data_len && &data[p..p + 4] == b"META" {
        p += 4;
        let m_len = read_u16_le(data, p)? as usize;
        p += 2;
        if p + m_len > data_len {
            return Err(CodecError::Truncated(
                "Truncated metadata block in GMSU stream.".to_string(),
            ));
        }
        metadata = decode_utf8_ignore(&data[p..p + m_len]);
        p += m_len;
    }

    if p + 4 <= data_len && &data[p..p + 4] == b"USMG" {
        p += 4;
    }

    let mut mapping_stats: BTreeMap<String, Value> = BTreeMap::new();
    let mut imp_params: Option<BTreeMap<String, Value>> = None;
    if p + 8 <= data_len && &data[p..p + 4] == b"EXT1" {
        p += 4;
        let ext_len = read_u32_le(data, p)? as usize;
        p += 4;
        if p + ext_len <= data_len {
            if let Ok(ext_str) = std::str::from_utf8(&data[p..p + ext_len]) {
                if let Ok(Value::Object(ext)) = serde_json::from_str::<Value>(ext_str) {
                    if let Some(Value::Object(ms)) = ext.get("mapping_stats") {
                        mapping_stats = ms.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    }
                    if let Some(Value::Object(ip)) = ext.get("import_quantize_params") {
                        imp_params =
                            Some(ip.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                    }
                    if let Some(Value::Object(ck)) = ext.get("custom_keys") {
                        for (idx_s, c_val) in ck {
                            if let Ok(idx_i) = idx_s.parse::<usize>() {
                                if idx_i < events.len() {
                                    if let Some(s) = c_val.as_str() {
                                        events[idx_i].key = s.to_string();
                                    } else {
                                        events[idx_i].key = c_val.to_string();
                                    }
                                }
                            }
                        }
                    }
                    if let Some(Value::Object(ti)) = ext.get("track_indices") {
                        for (idx_s, trk_val) in ti {
                            if let (Ok(idx_i), Some(trk_i)) =
                                (idx_s.parse::<usize>(), trk_val.as_u64())
                            {
                                if idx_i < events.len() {
                                    events[idx_i].source_track_idx = trk_i as u32;
                                }
                            }
                        }
                    }
                    if let Some(Value::Array(fg)) = ext.get("force_gears") {
                        for idx_val in fg {
                            if let Some(idx_i) = idx_val.as_u64() {
                                let idx_u = idx_i as usize;
                                if idx_u < events.len() {
                                    events[idx_u].force_gear = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let us_default = (60_000_000.0 / bpm.max(1) as f64)
        .round_ties_even()
        .max(1.0) as u32;

    Ok(GMSUProject {
        ver: 1,
        ppqn: ppqn.max(1),
        bpm: bpm.clamp(1, 1000),
        audio_gear_id: audio_gear_id.clamp(1, 255),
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
    })
}
