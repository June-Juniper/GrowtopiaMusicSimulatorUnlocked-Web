//! Binary serializer, parser, and file prober for quantized `.GMSF` v1 files.
//! Exact port of `gms_studio/codecs/gmsf_io.py`.

use serde::{Deserialize, Serialize};

use crate::codecs::gmsu_io::parse_gmsu_bytes;
use crate::codecs::unroll::{resolve_project_step_ticks, unroll_gmsu_events};
use crate::error::CodecError;
use crate::models::cells::{AudioGearCell, Cell};
use crate::registry::{ID_AUDIO_GEAR, STAFF_ROWS};
use crate::truncate_utf8_bytes;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GMSFProject {
    pub ver: u8,
    pub magic: u16,
    pub audio_gear_id: u8,
    pub bpm: u16,
    pub columns: usize,
    pub rows: usize,
    pub grid: Vec<Vec<Cell>>,
    pub metadata: String,
}

pub type GMSFData = GMSFProject;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProbeInfo {
    pub format: String,
    pub ver: u8,
    pub magic: u16,
    pub audio_gear_id: u8,
    pub bpm: u16,
    pub ppqn: Option<u16>,
    pub columns: usize,
    pub rows: usize,
    pub events_count: Option<usize>,
    pub racks_count: usize,
    pub has_racks: bool,
    pub metadata: String,
}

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

/// Parses binary `.GMSF` v1 bytes into a `GMSFProject`.
/// Only checks for the `META` trailer after consuming the full `read_rows * total_cols` grid,
/// ensuring `b"META"` inside `AudioGearCell.gear_data` is never misparsed as the trailer.
pub fn parse_gmsf_bytes(data: &[u8]) -> Result<GMSFProject, CodecError> {
    let data_len = data.len();
    if data_len < 12 || &data[..4] != b"GMSF" {
        return Err(CodecError::InvalidFormat(
            "Invalid GMSF data: Header signature 'GMSF' missing or truncated.".to_string(),
        ));
    }

    let ver = data[4];
    if ver != 1 {
        return Err(CodecError::UnsupportedVersion(ver));
    }

    let audio_gear_id = if data[5] != 0 { data[5] } else { ID_AUDIO_GEAR };
    let bpm = u16::from_le_bytes([data[6], data[7]]);
    let total_cols = u16::from_le_bytes([data[8], data[9]]) as usize;
    let file_rows = u16::from_le_bytes([data[10], data[11]]) as usize;
    let rows = STAFF_ROWS;
    let read_rows = if file_rows > 0 { file_rows } else { STAFF_ROWS };

    // Each grid cell consumes at least 1 byte (12 bytes for AudioGear).
    // Validate remaining payload bytes before pre-allocating the `rows * total_cols` grid.
    let remaining = data_len.saturating_sub(12);
    let min_grid_bytes = read_rows.checked_mul(total_cols).ok_or_else(|| {
        CodecError::Truncated("Corrupted or truncated GMSF grid body.".to_string())
    })?;
    if remaining < min_grid_bytes {
        return Err(CodecError::Truncated(
            "Corrupted or truncated GMSF grid body.".to_string(),
        ));
    }

    let mut offset = 12usize;
    let mut grid = vec![vec![Cell::Note(0); total_cols]; rows];

    for r in 0..read_rows {
        for c in 0..total_cols {
            if offset >= data_len {
                return Err(CodecError::Truncated(
                    "Corrupted or truncated GMSF grid body.".to_string(),
                ));
            }
            let cell_id = data[offset];
            offset += 1;
            if cell_id == audio_gear_id {
                if offset + 11 > data_len {
                    return Err(CodecError::Truncated(
                        "Corrupted or truncated GMSF AudioGear payload.".to_string(),
                    ));
                }
                let gear_data = &data[offset..offset + 10];
                offset += 10;
                let volume = data[offset];
                offset += 1;
                if let Some(row) = grid.get_mut(r) {
                    row[c] = Cell::AudioGear(AudioGearCell::new(
                        cell_id,
                        gear_data,
                        volume as i32,
                    ));
                }
            } else if let Some(row) = grid.get_mut(r) {
                row[c] = Cell::Note(cell_id);
            }
        }
    }

    let mut metadata_str = String::new();
    if offset + 5 <= data_len && &data[offset..offset + 4] == b"META" {
        let meta_len = data[offset + 4] as usize;
        let meta_start = offset + 5;
        if meta_start + meta_len > data_len {
            return Err(CodecError::Truncated(
                "Corrupted or truncated GMSF metadata block.".to_string(),
            ));
        }
        metadata_str = decode_utf8_ignore(&data[meta_start..meta_start + meta_len]);
        let trailer_pos = meta_start + meta_len;
        if trailer_pos + 4 <= data_len && &data[trailer_pos..trailer_pos + 4] != b"FSMG" {
            return Err(CodecError::InvalidFormat(
                "Invalid GMSF trailer: expected 'FSMG'.".to_string(),
            ));
        }
    }

    Ok(GMSFProject {
        ver,
        magic: u16::from_le_bytes([data[0], data[1]]),
        audio_gear_id,
        bpm,
        columns: total_cols,
        rows,
        grid,
        metadata: metadata_str,
    })
}

/// Serializes a quantized 14-row grid into binary `.GMSF` v1 bytes.
/// - Mismatched `AudioGearCell.gear_id != audio_gear_id` forces the header `audio_gear_id`.
/// - A raw `Cell::Note(id)` where `id == audio_gear_id` writes a blank 12-byte gear (`volume=100`).
pub fn serialize_gmsf_bytes(
    bpm: u16,
    cols: usize,
    grid: &[Vec<Cell>],
    audio_gear_id: u8,
    metadata: &str,
) -> Result<Vec<u8>, CodecError> {
    let rows = grid.len();
    let cols_i = cols.min(65535);
    let rows_i = rows.min(65535);
    let bpm_i = bpm.clamp(1, 65535);
    let gear_id_i = audio_gear_id.clamp(1, 255);

    for (r, row) in grid.iter().take(rows_i).enumerate() {
        if row.len() < cols_i {
            return Err(CodecError::InvalidData(format!(
                "GMSF grid row {r} has {} columns, expected at least {cols_i}.",
                row.len()
            )));
        }
    }

    let mut out = Vec::with_capacity(12 + rows_i * cols_i + 16);
    out.extend_from_slice(b"GMSF");
    out.push(1);
    out.push(gear_id_i);
    out.extend_from_slice(&bpm_i.to_le_bytes());
    out.extend_from_slice(&(cols_i as u16).to_le_bytes());
    out.extend_from_slice(&(rows_i as u16).to_le_bytes());

    for row in grid.iter().take(rows_i) {
        for &cell in row.iter().take(cols_i) {
            match cell {
                Cell::AudioGear(gear) => {
                    // Force header audio_gear_id so parser always reads the 12-byte payload.
                    out.push(gear_id_i);
                    out.extend_from_slice(&gear.gear_data);
                    out.push(gear.volume);
                }
                Cell::Note(id) if id == gear_id_i => {
                    let blank = AudioGearCell::new(gear_id_i, &[0u8; 10], 100);
                    out.extend_from_slice(&blank.to_bytes());
                }
                Cell::Note(id) => {
                    out.push(id);
                }
            }
        }
    }

    let meta_bytes = truncate_utf8_bytes(metadata, 255);
    out.extend_from_slice(b"META");
    out.push(meta_bytes.len() as u8);
    out.extend_from_slice(meta_bytes);
    out.extend_from_slice(b"FSMG");

    Ok(out)
}

/// Convenience wrapper to serialize a `GMSFProject`.
pub fn serialize_gmsf_project(project: &GMSFProject) -> Result<Vec<u8>, CodecError> {
    serialize_gmsf_bytes(
        project.bpm,
        project.columns,
        &project.grid,
        project.audio_gear_id,
        &project.metadata,
    )
}

/// Formats estimated `.GMSF` playback duration as `"Mm SSs (TotalS)"`.
pub fn parse_duration(columns: usize, bpm: u16) -> String {
    if bpm == 0 || columns == 0 {
        return "unknown".to_string();
    }
    let total_sec = ((columns as f64 * 15.0) / bpm as f64).round_ties_even() as u64;
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins}m {secs:02}s ({total_sec}s)")
}

/// Probes either `.GMSF` or `.GMSU` bytes and returns unified track inspection metadata.
pub fn probe_gms_bytes(data: &[u8]) -> Option<ProbeInfo> {
    if data.len() < 4 {
        return None;
    }
    if &data[..4] == b"GMSU" {
        let proj = parse_gmsu_bytes(data).ok()?;
        let step_ticks = resolve_project_step_ticks(&proj, None);
        let (_, _, total_t) = unroll_gmsu_events(&proj, 0, None, Some(step_ticks));
        let max_ev_t = proj
            .events
            .iter()
            .map(|e| e.tick.saturating_add(e.duration_ticks))
            .max()
            .unwrap_or(0);
        let eff_t = if proj.events.is_empty() {
            proj.duration_ticks
        } else {
            total_t.max(proj.duration_ticks).max(max_ev_t)
        };
        let est_cols = ((eff_t as f64 / step_ticks as f64).ceil() as usize).max(1);
        let racks_count = proj.events.iter().filter(|e| e.cell_type == 1).count();
        return Some(ProbeInfo {
            format: "GMSU".to_string(),
            ver: proj.ver,
            magic: 0x5553,
            audio_gear_id: proj.audio_gear_id,
            bpm: proj.bpm,
            ppqn: Some(proj.ppqn),
            columns: est_cols,
            rows: proj.rows as usize,
            events_count: Some(proj.events.len()),
            racks_count,
            has_racks: racks_count > 0,
            metadata: proj.metadata,
        });
    }

    let parsed = parse_gmsf_bytes(data).ok()?;
    let racks_count = parsed
        .grid
        .iter()
        .take(parsed.rows)
        .flat_map(|row| row.iter().take(parsed.columns))
        .filter(|cell| matches!(cell, Cell::AudioGear(_)))
        .count();

    Some(ProbeInfo {
        format: "GMSF".to_string(),
        ver: parsed.ver,
        magic: parsed.magic,
        audio_gear_id: parsed.audio_gear_id,
        bpm: parsed.bpm,
        ppqn: None,
        columns: parsed.columns,
        rows: parsed.rows,
        events_count: None,
        racks_count,
        has_racks: racks_count > 0,
        metadata: parsed.metadata,
    })
}
