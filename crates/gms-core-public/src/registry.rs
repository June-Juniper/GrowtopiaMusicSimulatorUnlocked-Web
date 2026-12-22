//! Growtopia Music Simulator note registry, pitch lookup tables, and BaseMIDI solver.
//! Exact port of `gms_studio/common/registry.py`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

pub const ID_EMPTY: u8 = 0;
pub const ID_BLANK: u8 = 8;
pub const ID_REPEAT_START: u8 = 12;
pub const ID_REPEAT_END: u8 = 13;
pub const ID_AUDIO_GEAR: u8 = 15;

pub const MAX_GEAR_SLOTS: usize = 5;
pub const STAFF_ROWS: usize = 14;

pub const DEFAULT_WORLD_LIMIT: usize = 300;
pub const DEFAULT_MAX_PASSES: usize = 6;
pub const SINGLE_WORLD_LIMIT: usize = DEFAULT_WORLD_LIMIT;

pub const GMSF_SIDEBAND_SIG: [u8; 8] = [71, 77, 83, 70, 115, 105, 100, 101]; // b"GMSFside"

pub const NATURAL_PITCHES: [u8; STAFF_ROWS] = [24, 22, 20, 18, 17, 15, 13, 12, 10, 8, 6, 5, 3, 1];
pub const SHARP_PITCHES: [u8; STAFF_ROWS] = [25, 23, 21, 19, 18, 16, 14, 13, 11, 9, 7, 6, 4, 2];
pub const FLAT_PITCHES: [u8; STAFF_ROWS] = [23, 21, 19, 17, 16, 14, 12, 11, 9, 7, 5, 4, 2, 0];
pub const DRUM_PITCHES: [u8; STAFF_ROWS] = [0, 1, 2, 3, 4, 5, 6, 0, 1, 2, 3, 4, 5, 6];

pub const GT_ROW_NOTE_LETTERS: [&str; STAFF_ROWS] = [
    "B", "A", "G", "F", "E", "D", "C", "b", "a", "g", "f", "e", "d", "c",
];

pub const DRUM_MIDI_NOTES: [u8; 7] = [36, 38, 42, 46, 41, 43, 49];
pub const DRUM_NAMES: [&str; 7] = ["Kick", "Snare", "CHat", "OHat", "LTom", "HTom", "Crash"];
pub const DRUM_ROWS_LEGACY_BUGGY: [usize; 7] = [13, 12, 11, 10, 9, 8, 7];
pub const DRUM_ROWS_FIXED: [usize; 7] = [7, 8, 9, 10, 11, 12, 13];

pub const INSTRUMENT_KEYS: [&str; 13] = [
    "piano", "bass", "drum", "sax", "flute", "guitar", "violin", "lyre", "eguitar", "trumpet",
    "spooky", "festive", "other",
];

pub const DEFAULT_BASE_MIDI: i32 = 50;

pub const DEFAULT_BASE_MIDI_BY_KEY: [(&str, i32); 13] = [
    ("piano", 50),
    ("bass", 28),
    ("drum", 0),
    ("sax", 54),
    ("flute", 66),
    ("guitar", 50),
    ("violin", 62),
    ("lyre", 54),
    ("eguitar", 50),
    ("trumpet", 54),
    ("spooky", 50),
    ("festive", 50),
    ("other", 50),
];

pub const GM_PROGRAM_BY_KEY: [(&str, u8); 12] = [
    ("piano", 0),
    ("bass", 32),
    ("sax", 65),
    ("flute", 73),
    ("guitar", 24),
    ("violin", 40),
    ("lyre", 46),
    ("eguitar", 27),
    ("trumpet", 56),
    ("spooky", 48),
    ("festive", 50),
    ("other", 0),
];

pub const LETTER_TO_KEY: [(char, &str); 10] = [
    ('P', "piano"),
    ('B', "bass"),
    ('D', "drum"),
    ('S', "sax"),
    ('F', "flute"),
    ('G', "guitar"),
    ('V', "violin"),
    ('L', "lyre"),
    ('E', "eguitar"),
    ('T', "trumpet"),
];

pub const CLOSE_INSTRUMENT_FAMILIES: [(&str, &[&str]); 13] = [
    ("piano", &["lyre", "guitar"]),
    ("lyre", &["piano", "guitar"]),
    ("guitar", &["lyre", "piano"]),
    ("eguitar", &[]),
    ("bass", &["guitar"]),
    ("violin", &[]),
    ("flute", &[]),
    ("sax", &["trumpet"]),
    ("trumpet", &["sax"]),
    ("spooky", &[]),
    ("festive", &[]),
    ("drum", &[]),
    ("other", &["piano", "lyre", "guitar"]),
];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Accidental {
    Natural = 0,
    Sharp = 1,
    Flat = 2,
}

pub const PITCH_CLASS_ACCIDENTAL: [Accidental; 12] = [
    Accidental::Natural,
    Accidental::Sharp,
    Accidental::Natural,
    Accidental::Sharp,
    Accidental::Natural,
    Accidental::Natural,
    Accidental::Sharp,
    Accidental::Natural,
    Accidental::Sharp,
    Accidental::Natural,
    Accidental::Sharp,
    Accidental::Natural,
];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteInfo {
    pub id: u8,
    pub name: &'static str,
    pub pitches: Option<[u8; STAFF_ROWS]>,
    pub letter: Option<char>,
    pub accidental: Option<char>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PitchCandidate {
    pub note_id: u8,
    pub row_y: usize,
    pub accidental: Accidental,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GtRegistry {
    pub audio_gear_id: u8,
    pub repeat_start_id: u8,
    pub repeat_end_id: u8,
    pub max_note_id: u8,
    pub notes: [NoteInfo; 35],
    pub ui_order: [u8; 35],
}

pub const GT_REGISTRY: GtRegistry = build_gt_note_registry();

pub const fn build_gt_note_registry() -> GtRegistry {
    let mut notes = [NoteInfo {
        id: 0,
        name: "",
        pitches: None,
        letter: None,
        accidental: None,
    }; 35];

    let mut ui_order = [0u8; 35];
    let mut idx = 0usize;
    while idx < 35 {
        ui_order[idx] = idx as u8;
        idx += 1;
    }

    const fn set_single(
        notes: &mut [NoteInfo; 35],
        nid: usize,
        name: &'static str,
        pitches: Option<[u8; STAFF_ROWS]>,
        letter: Option<char>,
        acc: Option<char>,
    ) {
        notes[nid] = NoteInfo {
            id: nid as u8,
            name,
            pitches,
            letter,
            accidental: acc,
        };
    }

    const fn set_triad(
        notes: &mut [NoteInfo; 35],
        ui_order: &mut [u8; 35],
        base_id: usize,
        base_name: &'static str,
        sharp_name: &'static str,
        flat_name: &'static str,
        letter: char,
    ) {
        set_single(
            notes,
            base_id,
            base_name,
            Some(NATURAL_PITCHES),
            Some(letter),
            Some('-'),
        );
        set_single(
            notes,
            base_id + 1,
            sharp_name,
            Some(SHARP_PITCHES),
            Some(letter),
            Some('#'),
        );
        set_single(
            notes,
            base_id + 2,
            flat_name,
            Some(FLAT_PITCHES),
            Some(letter),
            Some('b'),
        );
        // Replicate _0x59b84a swap: [Flat, Natural, Sharp]
        #[allow(clippy::manual_swap)]
        {
            let t1 = ui_order[base_id];
            ui_order[base_id] = ui_order[base_id + 1];
            ui_order[base_id + 1] = t1;

            let t2 = ui_order[base_id];
            ui_order[base_id] = ui_order[base_id + 2];
            ui_order[base_id + 2] = t2;
        }
    }

    set_single(&mut notes, 0, "Empty", None, None, None);
    set_triad(
        &mut notes,
        &mut ui_order,
        1,
        "Piano",
        "Sharp Piano",
        "Flat Piano",
        'P',
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        4,
        "Bass",
        "Sharp Bass",
        "Flat Bass",
        'B',
    );
    set_single(
        &mut notes,
        7,
        "Drum",
        Some(DRUM_PITCHES),
        Some('D'),
        Some('-'),
    );
    set_single(&mut notes, ID_BLANK as usize, "Blank", None, None, None);
    set_triad(
        &mut notes,
        &mut ui_order,
        9,
        "Sax",
        "Sharp Sax",
        "Flat Sax",
        'S',
    );
    set_single(
        &mut notes,
        ID_REPEAT_START as usize,
        "Repeat Begin",
        None,
        None,
        None,
    );
    set_single(
        &mut notes,
        ID_REPEAT_END as usize,
        "Repeat End",
        None,
        None,
        None,
    );
    set_single(&mut notes, 14, "Spooky", Some(NATURAL_PITCHES), None, None);
    set_single(
        &mut notes,
        ID_AUDIO_GEAR as usize,
        "Audio Gear",
        None,
        None,
        None,
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        16,
        "Flute",
        "Sharp Flute",
        "Flat Flute",
        'F',
    );
    set_single(&mut notes, 19, "Festive", Some(NATURAL_PITCHES), None, None);
    set_triad(
        &mut notes,
        &mut ui_order,
        20,
        "Guitar",
        "Sharp Guitar",
        "Flat Guitar",
        'G',
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        23,
        "Violin",
        "Sharp Violin",
        "Flat Violin",
        'V',
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        26,
        "Lyre",
        "Sharp Lyre",
        "Flat Lyre",
        'L',
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        29,
        "Electric Guitar",
        "Sharp Electric Guitar",
        "Flat Electric Guitar",
        'E',
    );
    set_triad(
        &mut notes,
        &mut ui_order,
        32,
        "Mexican Trumpet",
        "Sharp Mexican Trumpet",
        "Flat Mexican Trumpet",
        'T',
    );

    GtRegistry {
        audio_gear_id: ID_AUDIO_GEAR,
        repeat_start_id: ID_REPEAT_START,
        repeat_end_id: ID_REPEAT_END,
        max_note_id: 34,
        notes,
        ui_order,
    }
}

pub const NOTE_ID_TO_INSTRUMENT_KEY: [Option<&'static str>; 35] = [
    None,            // 0: Empty
    Some("piano"),   // 1: Piano
    Some("piano"),   // 2: Sharp Piano
    Some("piano"),   // 3: Flat Piano
    Some("bass"),    // 4: Bass
    Some("bass"),    // 5: Sharp Bass
    Some("bass"),    // 6: Flat Bass
    Some("drum"),    // 7: Drum
    None,            // 8: Blank
    Some("sax"),     // 9: Sax
    Some("sax"),     // 10: Sharp Sax
    Some("sax"),     // 11: Flat Sax
    None,            // 12: Repeat Begin
    None,            // 13: Repeat End
    Some("spooky"),  // 14: Spooky
    None,            // 15: Audio Gear
    Some("flute"),   // 16: Flute
    Some("flute"),   // 17: Sharp Flute
    Some("flute"),   // 18: Flat Flute
    Some("festive"), // 19: Festive
    Some("guitar"),  // 20: Guitar
    Some("guitar"),  // 21: Sharp Guitar
    Some("guitar"),  // 22: Flat Guitar
    Some("violin"),  // 23: Violin
    Some("violin"),  // 24: Sharp Violin
    Some("violin"),  // 25: Flat Violin
    Some("lyre"),    // 26: Lyre
    Some("lyre"),    // 27: Sharp Lyre
    Some("lyre"),    // 28: Flat Lyre
    Some("eguitar"), // 29: Electric Guitar
    Some("eguitar"), // 30: Sharp Electric Guitar
    Some("eguitar"), // 31: Flat Electric Guitar
    Some("trumpet"), // 32: Mexican Trumpet
    Some("trumpet"), // 33: Sharp Mexican Trumpet
    Some("trumpet"), // 34: Flat Mexican Trumpet
];

/// Maps a canonical Growtopia instrument key to its index in `INSTRUMENT_KEYS` (`0..13`).
#[inline]
pub fn instrument_key_to_index(key: &str) -> Option<usize> {
    match key {
        "piano" => Some(0),
        "bass" => Some(1),
        "drum" => Some(2),
        "sax" => Some(3),
        "flute" => Some(4),
        "guitar" => Some(5),
        "violin" => Some(6),
        "lyre" => Some(7),
        "eguitar" => Some(8),
        "trumpet" => Some(9),
        "spooky" => Some(10),
        "festive" => Some(11),
        "other" => Some(12),
        _ => None,
    }
}

/// Returns the static `&'static str` for a canonical instrument key, if known.
#[inline]
pub fn static_instrument_key(key: &str) -> Option<&'static str> {
    instrument_key_to_index(key).map(|idx| INSTRUMENT_KEYS[idx])
}

/// Interns an instrument key into `Cow::Borrowed(&'static str)` for all 13 canonical
/// `INSTRUMENT_KEYS`, falling back to `Cow::Owned` for custom keys.
#[inline]
pub fn intern_instrument_key(s: &str) -> Cow<'static, str> {
    match static_instrument_key(s) {
        Some(k) => Cow::Borrowed(k),
        None => Cow::Owned(s.to_string()),
    }
}

pub fn is_valid_instrument_key(key: &str) -> bool {
    instrument_key_to_index(key).is_some()
}

pub fn default_base_midi_map() -> BTreeMap<String, i32> {
    DEFAULT_BASE_MIDI_BY_KEY
        .iter()
        .map(|&(k, v)| (k.to_string(), v))
        .collect()
}

pub fn default_base_midi_for_key(key: &str) -> i32 {
    for &(k, v) in &DEFAULT_BASE_MIDI_BY_KEY {
        if k == key {
            return v;
        }
    }
    DEFAULT_BASE_MIDI
}

pub fn gm_program_for_key(key: &str) -> u8 {
    for &(k, v) in &GM_PROGRAM_BY_KEY {
        if k == key {
            return v;
        }
    }
    0
}

pub fn letter_to_instrument_key(letter: char) -> Option<&'static str> {
    for &(l, k) in &LETTER_TO_KEY {
        if l == letter {
            return Some(k);
        }
    }
    None
}

pub fn close_instrument_families(key: &str) -> &'static [&'static str] {
    for &(k, fam) in &CLOSE_INSTRUMENT_FAMILIES {
        if k == key {
            return fam;
        }
    }
    &[]
}

pub fn get_note_info(note_id: u8) -> Option<&'static NoteInfo> {
    GT_REGISTRY.notes.get(note_id as usize)
}

/// Maps a GMSF Note ID (1..34) to its instrument key via an O(1) const lookup table.
#[inline]
pub fn note_id_to_instrument_key(note_id: u8) -> Option<&'static str> {
    NOTE_ID_TO_INSTRUMENT_KEY
        .get(note_id as usize)
        .copied()
        .flatten()
}

pub type InstrumentPitchLookup = BTreeMap<&'static str, BTreeMap<i32, Vec<PitchCandidate>>>;

static INSTRUMENT_PITCH_LOOKUP_CACHE: LazyLock<InstrumentPitchLookup> =
    LazyLock::new(build_instrument_pitch_lookup);

pub fn instrument_pitch_lookup() -> &'static InstrumentPitchLookup {
    &INSTRUMENT_PITCH_LOOKUP_CACHE
}

/// Builds `Map<inst_key, Map<semitone_offset, Vec<PitchCandidate>>>` sorted by
/// accidental preference (`Natural -> Sharp -> Flat`) then ascending `row_y`.
pub fn build_instrument_pitch_lookup() -> InstrumentPitchLookup {
    let mut lookup: InstrumentPitchLookup = BTreeMap::new();

    for info in &GT_REGISTRY.notes {
        let Some(inst_key) = note_id_to_instrument_key(info.id) else {
            continue;
        };
        let Some(pitches) = info.pitches else {
            continue;
        };
        let acc_name = match info.accidental {
            Some('#') => Accidental::Sharp,
            Some('b') => Accidental::Flat,
            _ => Accidental::Natural,
        };

        let inst_map = lookup.entry(inst_key).or_default();
        let row_limit = if inst_key == "drum" { 7 } else { STAFF_ROWS };
        for (row_y, &semi) in pitches[..row_limit].iter().enumerate() {
            inst_map
                .entry(semi as i32)
                .or_default()
                .push(PitchCandidate {
                    note_id: info.id,
                    row_y,
                    accidental: acc_name,
                });
        }
    }

    for inst_map in lookup.values_mut() {
        for cand_list in inst_map.values_mut() {
            cand_list.sort_by_key(|c| (c.accidental, c.row_y));
        }
    }

    lookup
}

/// Selects natural/sharp/flat candidate based on MIDI pitch class.
pub fn choose_pitch_candidate(
    candidates: &[PitchCandidate],
    midi_note: i32,
) -> Option<PitchCandidate> {
    if candidates.is_empty() {
        return None;
    }
    let pc = midi_note.rem_euclid(12) as usize;
    let pref = PITCH_CLASS_ACCIDENTAL[pc];
    if pref == Accidental::Sharp {
        if let Some(&c) = candidates
            .iter()
            .find(|c| c.accidental == Accidental::Sharp)
        {
            return Some(c);
        }
        if let Some(&c) = candidates.iter().find(|c| c.accidental == Accidental::Flat) {
            return Some(c);
        }
    }
    Some(candidates[0])
}

/// Maps any General MIDI percussion pitch (35..81) to one of the 7 Growtopia drum notes.
pub fn remap_gm_drum_to_gt(midi_note: i32) -> u8 {
    match midi_note {
        36 | 38 | 42 | 46 | 41 | 43 | 49 => midi_note as u8,
        35 => 36,
        37 | 39 | 40 => 38,
        44 | 69 | 70 | 73 | 74 | 75 => 42,
        51 | 53 | 59 | 71 | 72 => 46,
        45 | 47 | 62..=68 | 78 => 41,
        48 | 50 | 60 | 61 | 76 | 77 | 79 => 43,
        52 | 54..=58 | 80 | 81 => 49,
        n if n < 37 => 36,
        n if n <= 40 => 38,
        _ => 49,
    }
}

/// Maps a canonical Growtopia instrument key to its default (natural) Note ID.
pub fn instrument_key_to_default_note_id(key: &str) -> u8 {
    match key {
        "piano" | "other" => 1,
        "bass" => 4,
        "drum" => 7,
        "sax" => 9,
        "spooky" => 14,
        "flute" => 16,
        "festive" => 19,
        "guitar" => 20,
        "violin" => 23,
        "lyre" => 26,
        "eguitar" => 29,
        "trumpet" => 32,
        _ => 1,
    }
}

/// Maps a Growtopia Note ID (`1..=34`) to `(letter, accidental)` matching `registry.py` + `gui.py`.
pub fn note_letter_and_accidental(note_id: u8) -> (&'static str, &'static str) {
    match note_id {
        1 => ("P", ""),
        2 => ("P", "#"),
        3 => ("P", "b"),
        4 => ("B", ""),
        5 => ("B", "#"),
        6 => ("B", "b"),
        7 => ("D", ""),
        9 => ("S", ""),
        10 => ("S", "#"),
        11 => ("S", "b"),
        12 => ("|:", ""),
        13 => (":|", ""),
        14 => ("S", ""),
        15 => ("@G", ""),
        16 => ("F", ""),
        17 => ("F", "#"),
        18 => ("F", "b"),
        19 => ("F", ""),
        20 => ("G", ""),
        21 => ("G", "#"),
        22 => ("G", "b"),
        23 => ("V", ""),
        24 => ("V", "#"),
        25 => ("V", "b"),
        26 => ("L", ""),
        27 => ("L", "#"),
        28 => ("L", "b"),
        29 => ("E", ""),
        30 => ("E", "#"),
        31 => ("E", "b"),
        32 => ("T", ""),
        33 => ("T", "#"),
        34 => ("T", "b"),
        _ => ("?", ""),
    }
}

/// Pre-resolves `base_midi_by_key` into a flat `[i32; 13]` table indexed by `instrument_key_to_index`.
pub fn resolve_base_midi_table(base_midi_by_key: &BTreeMap<String, i32>) -> [i32; 13] {
    let mut table = [DEFAULT_BASE_MIDI; 13];
    for (idx, &(k, def)) in DEFAULT_BASE_MIDI_BY_KEY.iter().enumerate() {
        let lookup_key = if k == "other" { "piano" } else { k };
        table[idx] = base_midi_by_key
            .get(k)
            .or_else(|| base_midi_by_key.get(lookup_key))
            .copied()
            .unwrap_or_else(|| {
                if k == "other" {
                    default_base_midi_for_key("piano")
                } else {
                    def
                }
            });
    }
    table
}

/// Fast table-backed variant of [`compute_cell_midi_note`] using a pre-resolved `[i32; 13]` table.
#[inline]
pub fn compute_cell_midi_note_fast(
    note_id: u8,
    row_y: usize,
    base_midi_table: &[i32; 13],
    drum_rows: &[usize; 7],
) -> (Option<&'static str>, Option<u8>) {
    let Some(ikey) = note_id_to_instrument_key(note_id) else {
        return (None, None);
    };
    if ikey == "drum" || note_id == 7 {
        let d_idx = drum_rows
            .iter()
            .position(|&dr| dr == row_y)
            .unwrap_or(row_y % DRUM_MIDI_NOTES.len());
        return (Some("drum"), Some(DRUM_MIDI_NOTES[d_idx]));
    }
    let Some(pitches) = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
    else {
        return (Some(ikey), None);
    };
    if row_y >= pitches.len() {
        return (Some(ikey), None);
    }
    let semi = pitches[row_y] as i32;
    let base = instrument_key_to_index(ikey)
        .map(|idx| base_midi_table[idx])
        .unwrap_or_else(|| default_base_midi_for_key(ikey));
    let midi = base.saturating_add(semi).clamp(0, 127) as u8;
    (Some(ikey), Some(midi))
}

/// Fast table-backed variant of [`compute_raw_midi_for_cell`] using a pre-resolved `[i32; 13]` table.
#[inline]
pub fn compute_raw_midi_for_cell_fast(
    rows: usize,
    legacy_drums: bool,
    base_midi_table: &[i32; 13],
    note_id: u8,
    row_y: usize,
) -> u8 {
    let max_row = rows.min(STAFF_ROWS).saturating_sub(1);
    let r = row_y.min(max_row);
    let drum_rows = if legacy_drums {
        &DRUM_ROWS_LEGACY_BUGGY
    } else {
        &DRUM_ROWS_FIXED
    };
    if let (_, Some(midi)) = compute_cell_midi_note_fast(note_id, r, base_midi_table, drum_rows) {
        return midi;
    }
    let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
    let pitches = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
        .unwrap_or(NATURAL_PITCHES);
    let semi = pitches.get(r).copied().unwrap_or(0) as i32;
    let base_m = instrument_key_to_index(ikey)
        .map(|idx| base_midi_table[idx])
        .unwrap_or_else(|| default_base_midi_for_key(ikey));
    base_m.saturating_add(semi).clamp(0, 127) as u8
}

/// Resolves `(instrument_key, midi_note)` for a plain/sub-slot cell, or `(ikey, None)` if out of pitch bounds.
pub fn compute_cell_midi_note(
    note_id: u8,
    row_y: usize,
    base_midi_by_key: &BTreeMap<String, i32>,
    drum_rows: &[usize; 7],
) -> (Option<&'static str>, Option<u8>) {
    let Some(ikey) = note_id_to_instrument_key(note_id) else {
        return (None, None);
    };
    if ikey == "drum" || note_id == 7 {
        let d_idx = drum_rows
            .iter()
            .position(|&dr| dr == row_y)
            .unwrap_or(row_y % DRUM_MIDI_NOTES.len());
        return (Some("drum"), Some(DRUM_MIDI_NOTES[d_idx]));
    }
    let Some(pitches) = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
    else {
        return (Some(ikey), None);
    };
    if row_y >= pitches.len() {
        return (Some(ikey), None);
    }
    let semi = pitches[row_y] as i32;
    let lookup_key = if ikey == "other" { "piano" } else { ikey };
    let base = base_midi_by_key
        .get(ikey)
        .or_else(|| base_midi_by_key.get(lookup_key))
        .copied()
        .unwrap_or_else(|| default_base_midi_for_key(lookup_key));
    let midi = base.saturating_add(semi).clamp(0, 127) as u8;
    (Some(ikey), Some(midi))
}

/// Resolves the raw MIDI note number (`0..=127`) for a `(note_id, row_y)` cell,
/// clamping `row_y` to `rows` and falling back to piano/`NATURAL_PITCHES` when `note_id` has no pitch table.
pub fn compute_raw_midi_for_cell(
    rows: usize,
    legacy_drums: bool,
    base_midi_by_key: &BTreeMap<String, i32>,
    note_id: u8,
    row_y: usize,
) -> u8 {
    let max_row = rows.min(STAFF_ROWS).saturating_sub(1);
    let r = row_y.min(max_row);
    let drum_rows = if legacy_drums {
        &DRUM_ROWS_LEGACY_BUGGY
    } else {
        &DRUM_ROWS_FIXED
    };
    if let (_, Some(midi)) = compute_cell_midi_note(note_id, r, base_midi_by_key, drum_rows) {
        return midi;
    }
    let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
    let pitches = GT_REGISTRY
        .notes
        .get(note_id as usize)
        .and_then(|n| n.pitches)
        .unwrap_or(NATURAL_PITCHES);
    let semi = pitches.get(r).copied().unwrap_or(0) as i32;
    let lookup_key = if ikey == "other" { "piano" } else { ikey };
    let base_m = base_midi_by_key
        .get(ikey)
        .or_else(|| base_midi_by_key.get(lookup_key))
        .copied()
        .unwrap_or_else(|| default_base_midi_for_key(lookup_key));
    base_m.saturating_add(semi).clamp(0, 127) as u8
}
