//! Binary serializer, parser, and file prober for quantized `.GMSF` v1 files.
//! Exact port of `gms_studio/codecs/gmsf_io.py`.

use serde::{Deserialize, Serialize};

use crate::codecs::gmsu_io::parse_gmsu_bytes;
use crate::codecs::unroll::{resolve_project_step_ticks, unroll_gmsu_events};
use crate::error::CodecError;
use crate::models::cells::{AudioGearCell, Cell};
use crate::registry::{ID_AUDIO_GEAR, STAFF_ROWS};
use crate::{decode_utf8_ignore, truncate_utf8_bytes};

#[derive(Deserialize)]
struct GMSFProjectRaw {
    ver: u8,
    magic: u16,
    audio_gear_id: u8,
    bpm: u16,
    columns: usize,
    rows: usize,
    grid: Vec<Vec<Cell>>,
    metadata: String,
}

impl From<GMSFProjectRaw> for GMSFProject {
    fn from(raw: GMSFProjectRaw) -> Self {
        let mut proj = Self {
            ver: raw.ver,
            magic: raw.magic,
            audio_gear_id: raw.audio_gear_id,
            bpm: raw.bpm,
            columns: raw.columns,
            rows: raw.rows,
            grid: raw.grid,
            metadata: raw.metadata,
        };
        proj.sanitize();
        proj
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(from = "GMSFProjectRaw")]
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

impl GMSFProject {
    /// Clamps header fields and normalizes jagged grid rows into safe invariants.
    pub fn sanitize(&mut self) {
        self.ver = 1;
        self.bpm = self.bpm.clamp(1, 1000);
        if self.audio_gear_id == 0 {
            self.audio_gear_id = ID_AUDIO_GEAR;
        }
        self.rows = self.rows.clamp(1, STAFF_ROWS);
        self.columns = self.columns.min(65_535);
        if self.columns == 0 {
            self.columns = self
                .grid
                .iter()
                .map(|r| r.len())
                .max()
                .unwrap_or(0)
                .clamp(1, 65_535);
        }
        if self.grid.len() < self.rows {
            self.grid
                .resize(self.rows, vec![Cell::Note(0); self.columns]);
        } else if self.grid.len() > self.rows {
            self.grid.truncate(self.rows);
        }
        for row in self.grid.iter_mut().take(self.rows) {
            if row.len() < self.columns {
                row.resize(self.columns, Cell::Note(0));
            } else if row.len() > self.columns {
                row.truncate(self.columns);
            }
            for cell in row.iter_mut().take(self.columns) {
                if let Cell::AudioGear(gear) = cell {
                    gear.gear_id = self.audio_gear_id;
                    gear.volume = gear.volume.clamp(1, 100);
                }
            }
        }
    }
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

/// Parses binary `.GMSF` v1 bytes into a `GMSFProject`.
/// Only checks for the `META` trailer after consuming the full `read_rows * total_cols` grid,
/// ensuring `b"META"` inside `AudioGearCell.gear_data` is never misparsed as the trailer.
pub fn parse_gmsf_bytes(data: &[u8]) -> Result<GMSFProject, CodecError> {
    parse_gmsf_bytes_with_max_cols(data, usize::MAX)
}

/// Parses binary `.GMSF` v1 bytes into a `GMSFProject`, rejecting headers whose declared
/// `columns` exceeds `max_cols` before allocating the 14-row grid.
pub fn parse_gmsf_bytes_with_max_cols(
    data: &[u8],
    max_cols: usize,
) -> Result<GMSFProject, CodecError> {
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
    if total_cols == 0 {
        return Err(CodecError::InvalidData(
            "Invalid GMSF file: columns must be >= 1.".to_string(),
        ));
    }
    if total_cols > max_cols {
        return Err(CodecError::InvalidData(format!(
            "GMSF column count ({total_cols}) exceeds maximum allowed ({max_cols})."
        )));
    }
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
                let Some(gear_end) = offset.checked_add(11) else {
                    return Err(CodecError::Truncated(
                        "Corrupted or truncated GMSF AudioGear payload.".to_string(),
                    ));
                };
                if gear_end > data_len {
                    return Err(CodecError::Truncated(
                        "Corrupted or truncated GMSF AudioGear payload.".to_string(),
                    ));
                }
                let gear_data = &data[offset..offset + 10];
                offset += 10;
                let volume = data[offset];
                offset += 1;
                if let Some(row) = grid.get_mut(r) {
                    row[c] = Cell::AudioGear(AudioGearCell::new(cell_id, gear_data, volume as i32));
                }
            } else if let Some(row) = grid.get_mut(r) {
                row[c] = Cell::Note(cell_id);
            }
        }
    }

    let mut metadata_str = String::new();
    if offset
        .checked_add(4)
        .is_some_and(|end| end <= data_len && &data[offset..end] == b"META")
    {
        let Some(meta_start) = offset.checked_add(5) else {
            return Err(CodecError::Truncated(
                "Corrupted or truncated GMSF metadata block.".to_string(),
            ));
        };
        if meta_start > data_len {
            return Err(CodecError::Truncated(
                "Corrupted or truncated GMSF metadata block.".to_string(),
            ));
        }
        let meta_len = data[offset + 4] as usize;
        let Some(trailer_pos) = meta_start.checked_add(meta_len) else {
            return Err(CodecError::Truncated(
                "Corrupted or truncated GMSF metadata block.".to_string(),
            ));
        };
        if trailer_pos > data_len {
            return Err(CodecError::Truncated(
                "Corrupted or truncated GMSF metadata block.".to_string(),
            ));
        }
        metadata_str = decode_utf8_ignore(&data[meta_start..trailer_pos]);
        if let Some(trailer_end) = trailer_pos.checked_add(4) {
            if trailer_end <= data_len && &data[trailer_pos..trailer_end] != b"FSMG" {
                return Err(CodecError::InvalidFormat(
                    "Invalid GMSF trailer: expected 'FSMG'.".to_string(),
                ));
            }
        }
    }

    let mut proj = GMSFProject {
        ver,
        magic: u16::from_le_bytes([data[0], data[1]]),
        audio_gear_id,
        bpm,
        columns: total_cols,
        rows,
        grid,
        metadata: metadata_str,
    };
    proj.sanitize();
    Ok(proj)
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
    if cols == 0 {
        return Err(CodecError::InvalidData(
            "Invalid GMSF grid: columns must be >= 1.".to_string(),
        ));
    }
    if grid.is_empty() {
        return Err(CodecError::InvalidData(
            "Invalid GMSF grid: rows must be >= 1.".to_string(),
        ));
    }
    let rows = grid.len();
    let cols_i = cols.min(65535);
    let rows_i = rows.min(65535);
    let bpm_i = bpm.clamp(1, 1000);
    let gear_id_i = if audio_gear_id != 0 {
        audio_gear_id
    } else {
        ID_AUDIO_GEAR
    };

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
                    out.push(gear.volume.clamp(1, 100));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_serialize_gmsf_zero_audio_gear_id_maps_to_id_audio_gear() {
        let mut grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
        grid[0][0] = Cell::Note(1); // Piano note must NOT be treated as AudioGear
        grid[1][0] = Cell::AudioGear(AudioGearCell::new(0, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0], 80));

        let bytes = serialize_gmsf_bytes(120, 2, &grid, 0, "").expect("serialize gmsf");
        assert_eq!(
            bytes[5], ID_AUDIO_GEAR,
            "serialize_gmsf_bytes must map audio_gear_id == 0 to ID_AUDIO_GEAR"
        );

        let parsed = parse_gmsf_bytes(&bytes).expect("parse gmsf");
        assert_eq!(parsed.audio_gear_id, ID_AUDIO_GEAR);
        assert_eq!(parsed.grid[0][0], Cell::Note(1));
        assert!(
            matches!(parsed.grid[1][0], Cell::AudioGear(g) if g.gear_id == ID_AUDIO_GEAR && g.volume == 80)
        );
    }

    #[test]
    fn test_gmsf_sanitize_normalizes_audio_gear_ids() {
        let mut grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
        grid[0][0] = Cell::AudioGear(AudioGearCell::new(0, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0], 50));
        grid[0][1] = Cell::AudioGear(AudioGearCell::new(1, &[2, 1, 0, 0, 0, 0, 0, 0, 0, 0], 150));

        let mut proj = GMSFProject {
            ver: 1,
            magic: 0x4D47,
            audio_gear_id: 0,
            bpm: 120,
            columns: 2,
            rows: STAFF_ROWS,
            grid,
            metadata: String::new(),
        };
        proj.sanitize();

        assert_eq!(proj.audio_gear_id, ID_AUDIO_GEAR);
        assert!(
            matches!(proj.grid[0][0], Cell::AudioGear(g) if g.gear_id == ID_AUDIO_GEAR && g.volume == 50)
        );
        assert!(
            matches!(proj.grid[0][1], Cell::AudioGear(g) if g.gear_id == ID_AUDIO_GEAR && g.volume == 100)
        );
    }

    #[test]
    fn test_serialize_gmsf_rejects_empty_dims_and_clamps_gear_volume() {
        let grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
        assert!(matches!(
            serialize_gmsf_bytes(120, 0, &grid, ID_AUDIO_GEAR, ""),
            Err(CodecError::InvalidData(_))
        ));
        assert!(matches!(
            serialize_gmsf_bytes(120, 2, &[], ID_AUDIO_GEAR, ""),
            Err(CodecError::InvalidData(_))
        ));

        let mut vol_grid = vec![vec![Cell::Note(0); 1]; STAFF_ROWS];
        vol_grid[0][0] = Cell::AudioGear(AudioGearCell {
            gear_id: ID_AUDIO_GEAR,
            gear_data: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            volume: 250,
        });
        let bytes = serialize_gmsf_bytes(120, 1, &vol_grid, ID_AUDIO_GEAR, "").unwrap();
        // Header is 12 bytes; row 0 col 0 is gear_id (1B) + gear_data (10B) + volume (1B)
        assert_eq!(bytes[12 + 11], 100);
        let parsed = parse_gmsf_bytes(&bytes).unwrap();
        assert!(matches!(parsed.grid[0][0], Cell::AudioGear(g) if g.volume == 100));
    }

    #[test]
    fn test_gmsf_sanitize_truncates_rows_and_normalizes_ver_and_gear_volume() {
        let mut grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
        grid[0][0] = Cell::AudioGear(AudioGearCell {
            gear_id: ID_AUDIO_GEAR,
            gear_data: [1, 3, 2, 5, 0, 0, 0, 0, 0, 0],
            volume: 0,
        });
        let mut proj = GMSFProject {
            ver: 9,
            magic: 0x4D47,
            audio_gear_id: ID_AUDIO_GEAR,
            bpm: 120,
            columns: 2,
            rows: STAFF_ROWS,
            grid,
            metadata: String::new(),
        };
        proj.sanitize();
        assert_eq!(proj.ver, 1);
        assert!(proj.grid.iter().all(|r| r.len() == 2));
        match proj.grid[0][0] {
            Cell::AudioGear(g) => {
                assert_eq!(g.volume, 1);
                assert_eq!(g.gear_data, [1, 3, 2, 5, 0, 0, 0, 0, 0, 0]);
            }
            _ => panic!("expected AudioGear"),
        }
    }
}
