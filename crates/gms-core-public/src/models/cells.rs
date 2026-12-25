//! AudioGearCell model, Cell enum, and cell inspection predicates.
//! Exact port of `gms_studio/models/cells.py`.

use serde::{Deserialize, Serialize};

use crate::registry::{ID_AUDIO_GEAR, ID_BLANK, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS};

/// Represents a 12-byte immutable Audio Rack cell: `id` (1B) + `gear_data` (10B) + `volume` (1B).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioGearCell {
    pub gear_id: u8,
    pub gear_data: [u8; 10],
    pub volume: u8,
}

impl AudioGearCell {
    /// Constructs a new `AudioGearCell`, padding/truncating `gear_data` to 10 bytes
    /// and clamping `volume` to `1..=100`.
    pub fn new(gear_id: u8, gear_data: &[u8], volume: i32) -> Self {
        let mut gd = [0u8; 10];
        let copy_len = gear_data.len().min(10);
        gd[..copy_len].copy_from_slice(&gear_data[..copy_len]);
        Self {
            gear_id,
            gear_data: gd,
            volume: volume.clamp(1, 100) as u8,
        }
    }

    /// Serializes to the 12-byte wire representation: `[gear_id, gear_data[0..10], volume]`.
    pub fn to_bytes(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0] = self.gear_id;
        out[1..11].copy_from_slice(&self.gear_data);
        out[11] = self.volume;
        out
    }

    /// Returns the `(note_id, row_y)` pair at gear slot `slot` (`0..MAX_GEAR_SLOTS`).
    pub fn slot(&self, slot: usize) -> Option<(u8, u8)> {
        if slot >= MAX_GEAR_SLOTS {
            return None;
        }
        Some((self.gear_data[slot * 2], self.gear_data[slot * 2 + 1]))
    }

    /// Returns `true` if any of the 5 gear slots holds a musical note ID.
    pub fn has_musical_note(&self) -> bool {
        (0..MAX_GEAR_SLOTS).any(|s| is_musical_note_id(self.gear_data[s * 2]))
    }
}

/// A single cell in a 14-row Growtopia Music Simulator staff grid.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cell {
    Note(u8),
    AudioGear(AudioGearCell),
}

impl Default for Cell {
    fn default() -> Self {
        Self::Note(0)
    }
}

impl Cell {
    /// Returns the numeric cell ID (`gear_id` for `AudioGear`, note/marker ID for `Note`).
    #[inline]
    pub fn id(&self) -> u8 {
        match self {
            Cell::Note(id) => *id,
            Cell::AudioGear(gear) => gear.gear_id,
        }
    }

    /// Returns `true` if this cell represents a musical note (or an AudioGear containing one).
    #[inline]
    pub fn is_musical_note(&self) -> bool {
        is_musical_note(self)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        matches!(self, Cell::Note(0))
    }

    #[inline]
    pub fn is_repeat(&self) -> bool {
        matches!(self, Cell::Note(ID_REPEAT_START | ID_REPEAT_END))
    }

    #[inline]
    pub fn as_audio_gear(&self) -> Option<&AudioGearCell> {
        match self {
            Cell::AudioGear(g) => Some(g),
            Cell::Note(_) => None,
        }
    }
}

impl From<u8> for Cell {
    fn from(id: u8) -> Self {
        Cell::Note(id)
    }
}

impl From<AudioGearCell> for Cell {
    fn from(gear: AudioGearCell) -> Self {
        Cell::AudioGear(gear)
    }
}

/// Returns `true` if a raw cell ID is a musical note (`1..=34`, excluding Blank/Repeat/AudioGear).
#[inline]
pub fn is_musical_note_id(val: u8) -> bool {
    (1..=34).contains(&val)
        && !matches!(
            val,
            ID_BLANK | ID_REPEAT_START | ID_REPEAT_END | ID_AUDIO_GEAR
        )
}

/// Returns the numeric ID of a `Cell`.
#[inline]
pub fn get_cell_id(cell: &Cell) -> u8 {
    cell.id()
}

/// Returns `true` if `cell` is a musical note or an `AudioGearCell` containing at least one musical note slot.
#[inline]
pub fn is_musical_note(cell: &Cell) -> bool {
    match cell {
        Cell::AudioGear(gear) => gear.has_musical_note(),
        Cell::Note(id) => is_musical_note_id(*id),
    }
}

/// Counts all musical note cells in a slice of columns (`[col][row]` or `&[Vec<Cell>]`).
pub fn count_musical_notes<C: AsRef<[Cell]>>(chunk: &[C]) -> usize {
    chunk
        .iter()
        .flat_map(|col| col.as_ref().iter())
        .filter(|cell| is_musical_note(cell))
        .count()
}
