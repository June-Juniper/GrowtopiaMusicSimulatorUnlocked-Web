//! Growtopia Music Simulator note registry, pitch lookup tables, and BaseMIDI solver.
//! Exact port of `gms_studio/common/registry.py`.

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
    set_single(
        &mut notes,
        14,
        "Spooky",
        Some(NATURAL_PITCHES),
        None,
        None,
    );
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
    set_single(
        &mut notes,
        19,
        "Festive",
        Some(NATURAL_PITCHES),
        None,
        None,
    );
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

pub fn is_valid_instrument_key(key: &str) -> bool {
    INSTRUMENT_KEYS.contains(&key)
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

/// Maps a GMSF Note ID (1..34) to its instrument key.
pub fn note_id_to_instrument_key(note_id: u8) -> Option<&'static str> {
    if note_id == 14 {
        return Some("spooky");
    }
    if note_id == 19 {
        return Some("festive");
    }
    let info = GT_REGISTRY.notes.get(note_id as usize)?;
    let letter = info.letter?;
    letter_to_instrument_key(letter)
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
            inst_map.entry(semi as i32).or_default().push(PitchCandidate {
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
        if let Some(&c) = candidates.iter().find(|c| c.accidental == Accidental::Sharp) {
            return Some(c);
        }
        if let Some(&c) = candidates.iter().find(|c| c.accidental == Accidental::Flat) {
            return Some(c);
        }
    }
    Some(candidates[0])
}
