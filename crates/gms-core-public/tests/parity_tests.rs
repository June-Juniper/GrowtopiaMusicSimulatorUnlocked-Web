use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::json;

use gms_core_public::codecs::gmsf_io::{
    parse_duration, parse_gmsf_bytes, probe_gms_bytes, serialize_gmsf_bytes,
    serialize_gmsf_project, GMSFProject,
};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes};
use gms_core_public::codecs::smf::{
    gmsf_to_midi_bytes, gmsu_to_midi_bytes, meta_event, parse_smf_bytes,
    parse_smf_bytes_with_limits, read_gmsf_sideband_from_smf, read_vlq, write_smf_bytes, write_vlq,
    SmfEventKind, SmfWriteEvent,
};
use gms_core_public::codecs::unroll::{
    compute_cell_midi_note, extract_base_midi_from_metadata, gmsf_to_gmsu,
    resolve_project_step_ticks, try_unroll_gmsu_events, unroll_gmsu_events,
    unroll_repeat_grid_columns, unroll_tempo_map,
};
use gms_core_public::error::CodecError;
use gms_core_public::models::cells::{
    count_musical_notes, is_musical_note, is_musical_note_id, AudioGearCell, Cell,
};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::models::lineage::{merge_window_sub_events, LineageColumn};
use gms_core_public::registry::{
    choose_pitch_candidate, instrument_pitch_lookup, note_id_to_instrument_key, Accidental,
    DRUM_MIDI_NOTES, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, FLAT_PITCHES, GT_REGISTRY,
    ID_AUDIO_GEAR, ID_BLANK, ID_EMPTY, ID_REPEAT_END, ID_REPEAT_START, INSTRUMENT_KEYS,
    MAX_GEAR_SLOTS, NATURAL_PITCHES, SHARP_PITCHES, STAFF_ROWS,
};
use gms_core_public::settings::{deep_merge_defaults, AppSettings, BaseMidiSetting};
use gms_core_public::{round_half_up, truncate_utf8_bytes};

fn archive_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../_archive")
}

#[test]
fn test_registry_constants_and_ui_order() {
    assert_eq!(STAFF_ROWS, 14);
    assert_eq!(MAX_GEAR_SLOTS, 5);
    assert_eq!(ID_EMPTY, 0);
    assert_eq!(ID_BLANK, 8);
    assert_eq!(ID_REPEAT_START, 12);
    assert_eq!(ID_REPEAT_END, 13);
    assert_eq!(ID_AUDIO_GEAR, 15);
    assert_eq!(INSTRUMENT_KEYS.len(), 13);

    // Expected _0x59b84a swap: [Flat, Natural, Sharp] for each triad
    let expected_ui_order: [u8; 35] = [
        0, 3, 1, 2, 6, 4, 5, 7, 8, 11, 9, 10, 12, 13, 14, 15, 18, 16, 17, 19, 22, 20, 21, 25, 23,
        24, 28, 26, 27, 31, 29, 30, 34, 32, 33,
    ];
    assert_eq!(GT_REGISTRY.ui_order, expected_ui_order);
    assert_eq!(GT_REGISTRY.notes[1].name, "Piano");
    assert_eq!(GT_REGISTRY.notes[2].name, "Sharp Piano");
    assert_eq!(GT_REGISTRY.notes[3].name, "Flat Piano");
    assert_eq!(GT_REGISTRY.notes[14].name, "Spooky");
    assert_eq!(GT_REGISTRY.notes[19].name, "Festive");
    assert_eq!(GT_REGISTRY.notes[34].name, "Flat Mexican Trumpet");

    assert_eq!(GT_REGISTRY.notes[1].pitches, Some(NATURAL_PITCHES));
    assert_eq!(GT_REGISTRY.notes[2].pitches, Some(SHARP_PITCHES));
    assert_eq!(GT_REGISTRY.notes[3].pitches, Some(FLAT_PITCHES));
    assert_eq!(GT_REGISTRY.notes[0].pitches, None);

    assert_eq!(note_id_to_instrument_key(0), None);
    assert_eq!(note_id_to_instrument_key(8), None);
    assert_eq!(note_id_to_instrument_key(12), None);
    assert_eq!(note_id_to_instrument_key(13), None);
    assert_eq!(note_id_to_instrument_key(15), None);
    assert_eq!(note_id_to_instrument_key(1), Some("piano"));
    assert_eq!(note_id_to_instrument_key(7), Some("drum"));
    assert_eq!(note_id_to_instrument_key(14), Some("spooky"));
    assert_eq!(note_id_to_instrument_key(19), Some("festive"));
    assert_eq!(note_id_to_instrument_key(34), Some("trumpet"));

    let lookup = instrument_pitch_lookup();
    let piano_map = lookup.get("piano").unwrap();
    let cands_13 = piano_map.get(&13).unwrap();
    // C#5 (midi 61 -> pc 1 -> sharp preference) chooses sharp; D5 (midi 62 -> pc 2 -> natural) chooses natural
    let chosen_sharp = choose_pitch_candidate(cands_13, 61).unwrap();
    assert_eq!(chosen_sharp.accidental, Accidental::Sharp);
    let chosen_nat = choose_pitch_candidate(cands_13, 62).unwrap();
    assert_eq!(chosen_nat.accidental, Accidental::Natural);
}

#[test]
fn test_cells_and_musical_note_predicates() {
    let gear = AudioGearCell::new(15, &[1, 6, 4, 10], 150);
    assert_eq!(gear.volume, 100);
    assert_eq!(gear.gear_data, [1, 6, 4, 10, 0, 0, 0, 0, 0, 0]);
    assert_eq!(gear.to_bytes(), [15, 1, 6, 4, 10, 0, 0, 0, 0, 0, 0, 100]);

    let zero_gear = AudioGearCell::new(15, &[0u8; 10], 0);
    assert_eq!(zero_gear.volume, 1);
    assert!(!is_musical_note(&Cell::AudioGear(zero_gear)));
    assert!(is_musical_note(&Cell::AudioGear(gear)));

    assert!(!is_musical_note_id(0));
    assert!(!is_musical_note_id(8));
    assert!(!is_musical_note_id(12));
    assert!(!is_musical_note_id(13));
    assert!(!is_musical_note_id(15));
    assert!(!is_musical_note_id(35));
    assert!(is_musical_note_id(1));
    assert!(is_musical_note_id(7));
    assert!(is_musical_note_id(14));
    assert!(is_musical_note_id(34));

    let cols = vec![
        vec![
            Cell::Note(0),
            Cell::Note(1),
            Cell::Note(12),
            Cell::AudioGear(gear),
        ],
        vec![Cell::Note(8), Cell::Note(15), Cell::AudioGear(zero_gear)],
    ];
    assert_eq!(count_musical_notes(&cols), 2);
}

#[test]
fn test_gmsu_tempo_map_coalescing_and_time_conversions() {
    let mut proj = GMSUProject::new(480, 120.0);
    // Duplicate tick 480: last entry (250_000 us = 240 BPM) must win!
    proj.tempo_map = vec![(0, 500_000), (480, 1_000_000), (480, 250_000)];
    let segs = proj.build_tempo_segments();
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].start_tick, 0);
    assert!((segs[0].start_sec - 0.0).abs() < 1e-12);
    assert_eq!(segs[0].us_per_qn, 500_000);
    assert_eq!(segs[1].start_tick, 480);
    assert!((segs[1].start_sec - 0.5).abs() < 1e-12);
    assert_eq!(segs[1].us_per_qn, 250_000);

    assert!((proj.tick_to_seconds(960.0) - 0.75).abs() < 1e-12);
    assert!((proj.seconds_to_tick(0.75) - 960.0).abs() < 1e-9);
    assert!((proj.tick_to_seconds(240.0) - 0.25).abs() < 1e-12);
    assert!((proj.seconds_to_tick(0.25) - 240.0).abs() < 1e-9);

    // Drum raw midi fixed vs legacy
    proj.legacy_drums = false;
    assert_eq!(
        proj.compute_raw_midi_for_cell(7, DRUM_ROWS_FIXED[0]),
        DRUM_MIDI_NOTES[0]
    );
    proj.legacy_drums = true;
    assert_eq!(
        proj.compute_raw_midi_for_cell(7, DRUM_ROWS_LEGACY_BUGGY[0]),
        DRUM_MIDI_NOTES[0]
    );

    // Remap pitches
    proj.legacy_drums = false;
    proj.fold_octave = true;
    proj.events = vec![
        GMSUEvent::new(0, 120, 0, 1, 6, 98, 63, 124, Some("piano"), None),
        GMSUEvent::new(120, 120, 0, 7, 7, 80, 36, 100, Some("drum"), None),
    ];
    let dropped = proj.remap_all_pitches("keep");
    assert_eq!(dropped, 0);
    // 98 >= 100 - 5 -> snapped to 100
    assert_eq!(proj.events[0].vol_pct, 100);
    // Drum 36 -> row 7 (fixed)
    assert_eq!(proj.events[1].row_y as usize, DRUM_ROWS_FIXED[0]);
}

#[test]
fn test_lineage_sync_and_merge_window() {
    let mut cells = vec![Cell::Note(0); STAFF_ROWS];
    cells[5] = Cell::Note(1);
    cells[10] = Cell::AudioGear(AudioGearCell::new(15, &[4, 8, 0, 0], 60));
    cells[13] = Cell::Note(ID_REPEAT_END);

    let sub_ev_plain = GMSUEvent::new(0, 120, 0, 1, 5, 100, 62, 127, Some("piano"), None);
    let sub_ev_pruned = GMSUEvent::new(0, 120, 0, 1, 2, 100, 65, 127, Some("piano"), None);
    let sub_ev_gear = GMSUEvent::new(10, 120, 1, 15, 10, 80, 60, 102, Some("bass"), Some(&[4, 8]));
    let mut col0 = LineageColumn::new(
        cells.clone(),
        vec![0],
        false,
        None,
        Some(vec![
            (-12, sub_ev_plain),
            (0, sub_ev_pruned),
            (10, sub_ev_gear),
        ]),
    );
    col0.sync_sub_events_with_cells(STAFF_ROWS, 120);
    let subs = col0.sub_events.as_ref().unwrap();
    // Pruned note on row 2 removed; gear volume updated from 80 -> 60; repeat marker appended
    assert!(subs.iter().any(|(dt, e)| *dt == -12 && e.row_y == 5));
    assert!(!subs.iter().any(|(_, e)| e.row_y == 2));
    assert!(subs
        .iter()
        .any(|(_, e)| e.cell_type == 1 && e.vol_pct == 60));
    assert!(subs
        .iter()
        .any(|(_, e)| e.cell_type == 2 && e.note_id == ID_REPEAT_END));

    // Merge 2-column window
    let mut cells1 = vec![Cell::Note(0); STAFF_ROWS];
    cells1[6] = Cell::Note(1);
    let col1 = LineageColumn::new(
        cells1,
        vec![1],
        false,
        None,
        Some(vec![(
            40,
            GMSUEvent::new(120, 120, 0, 1, 6, 100, 63, 127, Some("piano"), None),
        )]),
    );
    let mut merged_cells = vec![Cell::Note(0); STAFF_ROWS];
    merged_cells[5] = Cell::Note(1);
    merged_cells[6] = Cell::Note(1);
    merged_cells[10] = cells[10];

    let merged = merge_window_sub_events(&[col0, col1], &merged_cells, 120, STAFF_ROWS).unwrap();
    // Frame 0 negative dt -12 / 2 = -6 (preserved since w_idx == 0 and dt < 0)
    assert!(merged.iter().any(|(dt, e)| *dt == -6 && e.row_y == 5));
    // Frame 1 dt (120 + 40) / 2 = 80
    assert!(merged
        .iter()
        .any(|(dt, e)| *dt == 80 && e.row_y == 6 && e.duration_ticks == 60));
}

#[test]
fn test_settings_schema_validation_and_deep_merge() {
    let mut s = AppSettings::default();
    assert_eq!(s.version, 1);
    assert_eq!(s.ui.theme, "dark");
    assert_eq!(
        s.project_defaults.base_midi,
        BaseMidiSetting::Mode("auto".to_string())
    );

    let raw = json!({
        "ui": {
            "theme": "invalid_theme",
            "row_height": 999,
            "pixels_per_col": 1.0,
            "default_active_note_id": 12.5,
            "square_grid": "not_a_bool"
        },
        "gpu": {
            "preferred_gpu": "   ",
            "target_fps": 5000
        },
        "project_defaults": {
            "base_midi": 200,
            "bpm": 0
        },
        "quantizer": {
            "quant_mode": "ceil",
            "swing": 0.99
        },
        "compact5": {
            "h_spans": [4, -1],
            "micro_chunk_sizes": [],
            "balance_mode": "custom"
        },
        "custom_extra": 42
    });

    let merged_val = deep_merge_defaults(&raw);
    assert_eq!(merged_val["custom_extra"], json!(42));
    assert_eq!(merged_val["ui"]["theme"], json!("dark"));
    assert_eq!(merged_val["ui"]["row_height"], json!(128));
    assert_eq!(merged_val["ui"]["pixels_per_col"], json!(4.0));
    assert_eq!(merged_val["ui"]["default_active_note_id"], json!(1));
    assert_eq!(merged_val["ui"]["square_grid"], json!(true));
    assert_eq!(merged_val["gpu"]["preferred_gpu"], json!("auto"));
    assert_eq!(merged_val["gpu"]["target_fps"], json!(1000));
    assert_eq!(merged_val["project_defaults"]["base_midi"], json!(127));
    assert_eq!(merged_val["project_defaults"]["bpm"], json!(1));
    assert_eq!(merged_val["quantizer"]["quant_mode"], json!("round"));
    assert_eq!(merged_val["quantizer"]["swing"], json!(0.75));
    assert_eq!(merged_val["compact5"]["h_spans"], json!([4, 3, 2]));
    assert_eq!(
        merged_val["compact5"]["micro_chunk_sizes"],
        json!([24, 16, 12, 8, 4])
    );
    assert_eq!(merged_val["compact5"]["balance_mode"], json!("custom"));

    let parsed = AppSettings::from_json_value_merged(&raw);
    assert_eq!(parsed.ui.row_height, 128);
    assert_eq!(
        parsed.project_defaults.base_midi,
        BaseMidiSetting::Fixed(127)
    );
    assert_eq!(parsed.compact5.balance_mode, "custom");

    s.set("ui.theme", json!("light")).unwrap();
    assert_eq!(s.get("ui.theme"), Some(json!("light")));
    let pretty = s.to_json_string_pretty().unwrap();
    let rt = AppSettings::from_json_str(&pretty).unwrap();
    assert_eq!(rt, s);
}

#[test]
fn test_rounding_and_utf8_invariants() {
    // round_half_up vs round_ties_even (Python round())
    assert_eq!(round_half_up(0.5).unwrap(), 1);
    assert_eq!(round_half_up(1.5).unwrap(), 2);
    assert_eq!(round_half_up(2.5).unwrap(), 3);
    assert_eq!(round_half_up(-0.5).unwrap(), -1);
    assert_eq!(0.5_f64.round_ties_even(), 0.0);
    assert_eq!(1.5_f64.round_ties_even(), 2.0);
    assert_eq!(2.5_f64.round_ties_even(), 2.0);
    assert!(round_half_up(f64::NAN).is_err());

    // Multi-byte UTF-8 boundary-safe truncation
    let s = "abc🎵def";
    assert_eq!(truncate_utf8_bytes(s, 5), b"abc");
    assert_eq!(truncate_utf8_bytes(s, 7), "abc🎵".as_bytes());
}

#[test]
fn test_gmsf_byte_invariants() {
    // 1. Mismatched AudioGearCell.gear_id != audio_gear_id forces header ID
    // 2. Raw Cell::Note(audio_gear_id) writes blank 12B gear (volume=100)
    // 3. b"META\x04FAKE\x00" inside gear_data is never misparsed as trailer
    let mut grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
    grid[2][0] = Cell::AudioGear(AudioGearCell::new(99, &[1, 6, 4, 10], 77));
    grid[5][1] = Cell::Note(ID_AUDIO_GEAR);
    grid[13][3] = Cell::AudioGear(AudioGearCell::new(ID_AUDIO_GEAR, b"META\x04FAKE\x00", 100));

    let bytes = serialize_gmsf_bytes(120, 4, &grid, ID_AUDIO_GEAR, "Real Meta").unwrap();
    let parsed = parse_gmsf_bytes(&bytes).unwrap();
    assert_eq!(parsed.audio_gear_id, ID_AUDIO_GEAR);
    assert_eq!(parsed.metadata, "Real Meta");

    // Cell [2][0] forced to header audio_gear_id
    match parsed.grid[2][0] {
        Cell::AudioGear(g) => {
            assert_eq!(g.gear_id, ID_AUDIO_GEAR);
            assert_eq!(g.volume, 77);
            assert_eq!(&g.gear_data[..4], &[1, 6, 4, 10]);
        }
        other => panic!("Expected AudioGear at [2][0], got {other:?}"),
    }

    // Cell [5][1] raw Note(15) became blank 12B AudioGearCell with volume 100
    assert_eq!(
        parsed.grid[5][1],
        Cell::AudioGear(AudioGearCell::new(ID_AUDIO_GEAR, &[0u8; 10], 100))
    );

    // Cell [13][3] preserved exact META bytes inside gear_data
    match parsed.grid[13][3] {
        Cell::AudioGear(g) => assert_eq!(&g.gear_data, b"META\x04FAKE\x00"),
        other => panic!("Expected AudioGear at [13][3], got {other:?}"),
    }

    // Custom audio_gear_id roundtrip
    let mut custom_grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
    custom_grid[3][1] = Cell::AudioGear(AudioGearCell::new(ID_AUDIO_GEAR, &[1, 2, 3, 4], 55));
    let custom_bytes = serialize_gmsf_bytes(135, 2, &custom_grid, 42, "Custom").unwrap();
    let custom_parsed = parse_gmsf_bytes(&custom_bytes).unwrap();
    assert_eq!(custom_parsed.audio_gear_id, 42);
    assert_eq!(
        custom_parsed.grid[3][1],
        Cell::AudioGear(AudioGearCell::new(42, &[1, 2, 3, 4], 55))
    );

    assert_eq!(parse_duration(240, 120), "0m 30s (30s)");
    assert_eq!(parse_duration(0, 120), "unknown");
}

#[test]
fn test_gmsu_ext1_round_trip() {
    let mut proj = GMSUProject::new(480, 140.0);
    proj.fold_octave = true;
    proj.legacy_drums = true;
    proj.vel_tolerance = 10;
    proj.tempo_map = vec![(0, 428_571), (960, 300_000)];
    proj.force_gear_keys.insert("violin".to_string());
    proj.metadata = "EXT1 Roundtrip Test\nstepTicks: 120".to_string();

    let mut ev0 = GMSUEvent::new(0, 120, 0, 1, 6, 95, 62, 120, Some("custom_lead"), None);
    ev0.source_track_idx = 3;
    ev0.force_gear = true;
    let ev1 = GMSUEvent::new(
        240,
        240,
        1,
        15,
        8,
        75,
        64,
        95,
        Some("piano"),
        Some(&[1, 6, 20, 8]),
    );
    proj.events = vec![ev0, ev1];
    proj.duration_ticks = 480;
    proj.mapping_stats.insert("mapped".to_string(), json!(2));
    proj.mapping_stats
        .insert("droppedRange".to_string(), json!(0));
    let mut imp = BTreeMap::new();
    imp.insert("subdivision".to_string(), json!("1/16"));
    imp.insert("step_ticks".to_string(), json!(120));
    proj.import_quantize_params = Some(imp);

    let encoded = serialize_gmsu_bytes(&proj);
    assert!(encoded.windows(4).any(|w| w == b"EXT1"));
    let decoded = parse_gmsu_bytes(&encoded).unwrap();
    assert_eq!(decoded, proj);
    assert_eq!(decoded.events[0].key, "custom_lead");
    assert_eq!(decoded.events[0].source_track_idx, 3);
    assert!(decoded.events[0].force_gear);
    assert_eq!(decoded.mapping_stats.get("mapped"), Some(&json!(2)));
    assert_eq!(
        decoded
            .import_quantize_params
            .as_ref()
            .and_then(|m| m.get("step_ticks")),
        Some(&json!(120))
    );
}

#[test]
fn test_unroll_and_smf_sideband_round_trip() {
    // Unroll grid with |: (12) at col 1 and :| (13) at col 3
    let mut grid = vec![vec![Cell::Note(0); 5]; STAFF_ROWS];
    grid[0][1] = Cell::Note(ID_REPEAT_START);
    grid[0][3] = Cell::Note(ID_REPEAT_END);
    grid[5][2] = Cell::Note(1);

    let timeline = unroll_repeat_grid_columns(&grid, 5, STAFF_ROWS, 0, None, None);
    assert_eq!(timeline, vec![0, 1, 2, 3, 1, 2, 3, 4]);

    let unrolled_tmap = unroll_tempo_map(&[(0, 500_000), (240, 250_000)], &timeline, 120, 500_000);
    assert_eq!(unrolled_tmap[0], (0, 500_000));
    assert!(unrolled_tmap.iter().any(|&(t, u)| t == 240 && u == 250_000));

    // GMSF -> SMF with GMSFside sideband -> extract sideband
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0x4D47,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 5,
        rows: STAFF_ROWS,
        grid,
        metadata: "Sideband Parity".to_string(),
    };
    let midi_bytes = gmsf_to_midi_bytes(&gmsf, 480, false, true).unwrap();
    let smf = parse_smf_bytes(&midi_bytes).unwrap();
    assert_eq!(smf.format, 1);
    assert_eq!(smf.ppqn, 480);
    let extracted = read_gmsf_sideband_from_smf(&midi_bytes)
        .unwrap()
        .expect("GMSFside sideband present");
    assert_eq!(extracted.bpm, 120);
    assert_eq!(extracted.columns, 5);
    assert_eq!(extracted.metadata, "Sideband Parity");
    assert_eq!(extracted.grid[5][2], Cell::Note(1));
    assert_eq!(extracted.grid[0][1], Cell::Note(ID_REPEAT_START));

    // GMSU unrolling & MIDI export
    let mut g_proj = gmsf_to_gmsu(&gmsf, 480, false);
    g_proj.tempo_map = vec![(0, 500_000), (240, 250_000)];
    assert_eq!(resolve_project_step_ticks(&g_proj, None), 120);
    let (u_evs, u_tl, _) = unroll_gmsu_events(&g_proj, 0, None, None);
    assert_eq!(u_tl, vec![0, 1, 2, 3, 1, 2, 3, 4]);
    // Note at col 2 plays twice (at play_step 2 -> tick 240, and play_step 5 -> tick 600)
    assert_eq!(u_evs.len(), 2);
    assert_eq!(u_evs[0].tick, 240);
    assert_eq!(u_evs[1].tick, 600);

    let g_midi = gmsu_to_midi_bytes(&g_proj, None, true, Some(&gmsf)).unwrap();
    let g_smf = parse_smf_bytes(&g_midi).unwrap();
    assert!(g_smf.tracks.iter().any(|t| t
        .events
        .iter()
        .any(|e| matches!(e.kind, SmfEventKind::GmsfSideband { .. }))));

    // VLQ & generic write_smf_bytes test
    for v in [0u32, 127, 128, 16383, 16384, 0x0FFF_FFFF] {
        let enc = write_vlq(v);
        let (dec, used) = read_vlq(&enc, 0);
        assert_eq!(dec, v);
        assert_eq!(used, enc.len());
    }
    let raw_smf = write_smf_bytes(
        480,
        &[vec![SmfWriteEvent {
            tick: 0,
            prio: 0,
            bytes: meta_event(0x03, b"Test"),
        }]],
    );
    let parsed_raw = parse_smf_bytes(&raw_smf).unwrap();
    assert_eq!(parsed_raw.tracks[0].track_name, "Test");

    let parsed_bm = extract_base_midi_from_metadata("baseMidi: piano=52, guitar=48");
    assert_eq!(parsed_bm.get("piano"), Some(&52));
    assert_eq!(parsed_bm.get("guitar"), Some(&48));
}

#[test]
fn test_archive_real_fixtures() {
    let dir = archive_dir();
    if !dir.is_dir() {
        panic!("Expected _archive directory at {}", dir.display());
    }

    let mut gmsu_count = 0usize;
    let mut gmsf_count = 0usize;
    let mut mid_count = 0usize;

    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        let data = std::fs::read(&path).unwrap();

        if ext_lower == "gmsu" {
            gmsu_count += 1;
            let proj = parse_gmsu_bytes(&data)
                .unwrap_or_else(|e| panic!("Failed to parse {}: {e}", path.display()));
            assert_eq!(proj.ver, 1);
            assert!(!proj.events.is_empty());

            let re_bytes = serialize_gmsu_bytes(&proj);
            let re_proj = parse_gmsu_bytes(&re_bytes).unwrap();
            assert_eq!(
                re_proj,
                proj,
                "GMSU roundtrip mismatch on {}",
                path.display()
            );

            let probe = probe_gms_bytes(&data).expect("probe_gms_bytes should succeed for GMSU");
            assert_eq!(probe.format, "GMSU");
            assert_eq!(probe.events_count, Some(proj.events.len()));
        } else if ext_lower == "gmsf" {
            gmsf_count += 1;
            let gmsf = parse_gmsf_bytes(&data)
                .unwrap_or_else(|e| panic!("Failed to parse {}: {e}", path.display()));
            assert_eq!(gmsf.ver, 1);
            assert_eq!(gmsf.rows, STAFF_ROWS);
            assert!(gmsf.columns > 0);

            let re_bytes = serialize_gmsf_project(&gmsf).unwrap();
            let re_gmsf = parse_gmsf_bytes(&re_bytes).unwrap();
            assert_eq!(
                re_gmsf,
                gmsf,
                "GMSF roundtrip mismatch on {}",
                path.display()
            );
            assert_eq!(
                re_bytes,
                data,
                "GMSF byte-exact parity on {}",
                path.display()
            );

            let probe = probe_gms_bytes(&data).expect("probe_gms_bytes should succeed for GMSF");
            assert_eq!(probe.format, "GMSF");
            assert_eq!(probe.columns, gmsf.columns);
        } else if ext_lower == "mid" {
            mid_count += 1;
            let smf = parse_smf_bytes(&data)
                .unwrap_or_else(|e| panic!("Failed to parse {}: {e}", path.display()));
            assert!(!smf.tracks.is_empty());
            // Ensure sideband check never errors on valid SMFs
            let _ = read_gmsf_sideband_from_smf(&data).unwrap();
        }
    }

    assert!(
        gmsu_count >= 1,
        "Expected at least 1 .gmsu fixture in _archive"
    );
    assert!(
        gmsf_count >= 1,
        "Expected at least 1 .gmsf fixture in _archive"
    );
    assert!(
        mid_count >= 1,
        "Expected at least 1 .mid fixture in _archive"
    );

    // Specifically verify Dance_me_to_the_end_of_love.GMSF known values
    let dance_gmsf_path =
        dir.join("Dance_me_to_the_end_of_love_–_Leonard_Cohen_Dance_Me_to_the_End_of_Love.GMSF");
    let dance_data = std::fs::read(&dance_gmsf_path).unwrap();
    let dance_parsed = parse_gmsf_bytes(&dance_data).unwrap();
    assert_eq!(dance_parsed.bpm, 86);
    assert_eq!(dance_parsed.columns, 260);
    assert_eq!(dance_parsed.rows, 14);
    assert_eq!(dance_parsed.audio_gear_id, 15);
}

#[test]
fn test_parse_smf_bytes_with_limits_enforces_tracks_and_events() {
    // 1. Track count cap enforced before parsing track bodies
    let empty_mtrk = b"MTrk\x00\x00\x00\x00";
    let mut multi_trk = Vec::new();
    multi_trk.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x01\x00\x04\x01\xE0");
    for _ in 0..4 {
        multi_trk.extend_from_slice(empty_mtrk);
    }
    assert!(parse_smf_bytes_with_limits(&multi_trk, 3, 100).is_err());
    let ok_tracks = parse_smf_bytes_with_limits(&multi_trk, 4, 100).unwrap();
    assert_eq!(ok_tracks.tracks.len(), 4);

    // 2. Cumulative event cap enforced during running-status parsing
    let mut trk_body = vec![0x00, 0xC0, 0x00]; // 1st Program Change
    for _ in 1..10 {
        trk_body.extend_from_slice(&[0x00, 0x01]); // running status Program Change
    }
    let mut dense_midi = Vec::new();
    dense_midi.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    dense_midi.extend_from_slice(b"MTrk");
    dense_midi.extend_from_slice(&(trk_body.len() as u32).to_be_bytes());
    dense_midi.extend_from_slice(&trk_body);

    let ok_ev = parse_smf_bytes_with_limits(&dense_midi, 16, 10).unwrap();
    assert_eq!(ok_ev.tracks[0].events.len(), 10);
    assert!(parse_smf_bytes_with_limits(&dense_midi, 16, 9).is_err());

    // 3. Cumulative event cap across multiple tracks
    let mut trk2_body = vec![0x00, 0xC0, 0x00];
    for _ in 1..5 {
        trk2_body.extend_from_slice(&[0x00, 0x02]);
    }
    let mut two_trk = Vec::new();
    two_trk.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x01\x00\x02\x01\xE0");
    for _ in 0..2 {
        two_trk.extend_from_slice(b"MTrk");
        two_trk.extend_from_slice(&(trk2_body.len() as u32).to_be_bytes());
        two_trk.extend_from_slice(&trk2_body);
    }
    assert_eq!(
        parse_smf_bytes_with_limits(&two_trk, 16, 10)
            .unwrap()
            .tracks
            .iter()
            .map(|t| t.events.len())
            .sum::<usize>(),
        10
    );
    assert!(parse_smf_bytes_with_limits(&two_trk, 16, 9).is_err());
}

#[test]
fn test_parse_gmsf_bytes_rejects_truncated_large_grid_before_allocation() {
    // 12-byte header claiming 65,535 columns x 14 rows with 0 body bytes
    let mut tiny_hdr = Vec::new();
    tiny_hdr.extend_from_slice(b"GMSF");
    tiny_hdr.push(1);
    tiny_hdr.push(15);
    tiny_hdr.extend_from_slice(&120u16.to_le_bytes());
    tiny_hdr.extend_from_slice(&65_535u16.to_le_bytes());
    tiny_hdr.extend_from_slice(&14u16.to_le_bytes());

    assert!(matches!(
        parse_gmsf_bytes(&tiny_hdr),
        Err(CodecError::Truncated(_))
    ));

    // Partial body claiming 100 columns x 14 rows with only 50 body bytes
    let mut partial = Vec::new();
    partial.extend_from_slice(b"GMSF");
    partial.push(1);
    partial.push(15);
    partial.extend_from_slice(&120u16.to_le_bytes());
    partial.extend_from_slice(&100u16.to_le_bytes());
    partial.extend_from_slice(&14u16.to_le_bytes());
    partial.extend_from_slice(&[0u8; 50]);

    assert!(matches!(
        parse_gmsf_bytes(&partial),
        Err(CodecError::Truncated(_))
    ));
}

#[test]
fn test_gmsu_remap_all_pitches_extreme_base_midi_no_spin_or_overflow() {
    for extreme_base in [i32::MIN, -2_000_000_000, 2_000_000_000, i32::MAX] {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.fold_octave = true;
        proj.base_midi_by_key
            .insert("piano".to_string(), extreme_base);
        proj.events.push(GMSUEvent::new(
            0,
            120,
            0,
            1,
            0,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
        let _ = proj.remap_all_pitches("keep");
        let _ = proj.compute_raw_midi_for_cell(1, 0);
    }
}

#[test]
fn test_c1_h1_lineage_sync_unpacked_audiogear_and_real_raw_midi() {
    // C1: AudioGear with unpacked plain cell_type == 0 sub-events where nid != row_y
    // must NOT synthesize a duplicate cell_type == 1 AudioGear event.
    let mut cells = vec![Cell::Note(0); STAFF_ROWS];
    cells[10] = Cell::AudioGear(AudioGearCell::new(15, &[4, 8, 1, 5], 80));

    let ev_bass = GMSUEvent::new(0, 120, 0, 4, 8, 80, 38, 102, Some("bass"), None);
    let ev_piano = GMSUEvent::new(0, 120, 0, 1, 5, 80, 65, 102, Some("piano"), None);
    let mut col = LineageColumn::new(
        cells,
        vec![0],
        false,
        None,
        Some(vec![(0, ev_bass), (0, ev_piano)]),
    );
    col.sync_sub_events_with_cells(STAFF_ROWS, 120);
    let subs = col.sub_events.as_ref().unwrap();
    assert_eq!(subs.len(), 2);
    assert!(subs.iter().all(|(_, e)| e.cell_type == 0));

    // H1: Fallback synthesis must compute real raw_midi from (note_id, row_y), not 60.
    let mut fb_cells = vec![Cell::Note(0); STAFF_ROWS];
    fb_cells[0] = Cell::Note(1); // Piano row 0: 50 + 24 = 74
    fb_cells[8] = Cell::Note(4); // Bass row 8: 28 + 10 = 38
    fb_cells[7] = Cell::Note(7); // Drum row 7 (fixed): Kick = 36
    fb_cells[10] = Cell::AudioGear(AudioGearCell::new(15, &[4, 9, 0, 0], 75)); // Bass row 9 -> 36

    let mut fb_col = LineageColumn::new(fb_cells, vec![0], false, None, Some(Vec::new()));
    fb_col.sync_sub_events_with_cells(STAFF_ROWS, 120);
    let fb_subs = fb_col.sub_events.as_ref().unwrap();
    assert_eq!(fb_subs.len(), 4);
    assert_eq!(
        fb_subs
            .iter()
            .find(|(_, e)| e.cell_type == 0 && e.note_id == 1)
            .unwrap()
            .1
            .raw_midi,
        74
    );
    assert_eq!(
        fb_subs
            .iter()
            .find(|(_, e)| e.cell_type == 0 && e.note_id == 4)
            .unwrap()
            .1
            .raw_midi,
        38
    );
    assert_eq!(
        fb_subs
            .iter()
            .find(|(_, e)| e.cell_type == 0 && e.note_id == 7)
            .unwrap()
            .1
            .raw_midi,
        36
    );
    assert_eq!(
        fb_subs
            .iter()
            .find(|(_, e)| e.cell_type == 1)
            .unwrap()
            .1
            .raw_midi,
        36
    );

    // SMF export fallback when raw_midi > 127 (direct struct mutation) uses compute_raw_midi_for_cell
    let mut proj = GMSUProject::new(480, 120.0);
    let mut ev_mut = GMSUEvent::new(0, 120, 0, 1, 0, 100, 74, 127, Some("piano"), None);
    ev_mut.raw_midi = 200;
    proj.events.push(ev_mut);
    let midi = gmsu_to_midi_bytes(&proj, None, false, None).unwrap();
    let smf = parse_smf_bytes(&midi).unwrap();
    let has_d5 = smf.tracks.iter().any(|t| {
        t.events
            .iter()
            .any(|e| matches!(e.kind, SmfEventKind::NoteOn { note: 74, .. }))
    });
    assert!(has_d5);
}

#[test]
fn test_h2_fallback_base_midi_uses_instrument_default() {
    let empty_map = BTreeMap::new();
    // Bass nid=4, row 7 (semi 12): default bass base = 28 -> MIDI 40 (not 50 + 12 = 62)
    assert_eq!(
        compute_cell_midi_note(4, 7, &empty_map, &DRUM_ROWS_FIXED),
        (Some("bass"), Some(40))
    );
    // Flute nid=16, row 6 (semi 13): default flute base = 66 -> MIDI 79
    assert_eq!(
        compute_cell_midi_note(16, 6, &empty_map, &DRUM_ROWS_FIXED),
        (Some("flute"), Some(79))
    );

    let mut proj = GMSUProject::new(480, 120.0);
    proj.base_midi_by_key.clear();
    proj.fold_octave = false;
    proj.events = vec![
        GMSUEvent::new(0, 120, 0, 4, 0, 100, 40, 127, Some("bass"), None),
        GMSUEvent::new(120, 120, 0, 16, 0, 100, 79, 127, Some("flute"), None),
    ];
    let dropped = proj.remap_all_pitches("keep");
    assert_eq!(dropped, 0);
    assert_eq!(proj.events[0].row_y, 7);
    assert_eq!(proj.events[1].row_y, 6);
}

#[test]
fn test_h3_unroll_gmsu_events_with_repeats_and_end_tick() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events = vec![
        GMSUEvent::new(
            120,
            120,
            2,
            ID_REPEAT_START as i32,
            0,
            100,
            60,
            127,
            Some("other"),
            None,
        ),
        GMSUEvent::new(240, 120, 0, 1, 5, 100, 65, 127, Some("piano"), None),
        GMSUEvent::new(
            360,
            120,
            2,
            ID_REPEAT_END as i32,
            0,
            100,
            60,
            127,
            Some("other"),
            None,
        ),
        GMSUEvent::new(480, 120, 0, 1, 6, 100, 63, 127, Some("piano"), None),
        GMSUEvent::new(520, 120, 0, 1, 7, 100, 62, 127, Some("piano"), None), // > end_tick 500
        GMSUEvent::new(600, 120, 0, 1, 8, 100, 60, 127, Some("piano"), None), // col 5 > end_c 4
    ];
    proj.duration_ticks = 720;

    let (evs, tl, _) = try_unroll_gmsu_events(&proj, 0, Some(500), Some(120)).unwrap();
    assert_eq!(tl, vec![0, 1, 2, 3, 1, 2, 3, 4]);
    let ticks: Vec<u32> = evs.iter().map(|e| e.tick).collect();
    // Col 2 plays twice (240 and 600), Col 4 tick 480 plays once (840), while tick 520 & col 5 are excluded.
    assert_eq!(ticks, vec![240, 600, 840]);
}

#[test]
fn test_m1_fractional_bpm_and_validation_bounds() {
    let proj = GMSUProject::new(480, 120.5);
    assert_eq!(proj.bpm, 120);
    let expected_us = (60_000_000.0_f64 / 120.5).round_ties_even() as u32;
    assert_eq!(proj.tempo_map[0], (0, expected_us));

    let mut sanitized = GMSUProject::new(480, 120.0);
    sanitized.vel_tolerance = 90;
    sanitized.bpm = 5000;
    sanitized.sanitize();
    assert_eq!(sanitized.vel_tolerance, 50);
    assert_eq!(sanitized.bpm, 1000);

    let mut over_bpm = GMSUProject::new(480, 120.0);
    over_bpm.bpm = 5000;
    let encoded = serialize_gmsu_bytes(&over_bpm);
    let decoded = parse_gmsu_bytes(&encoded).unwrap();
    assert_eq!(decoded.bpm, 1000);

    let grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
    let gmsf_bytes = serialize_gmsf_bytes(5000, 2, &grid, ID_AUDIO_GEAR, "").unwrap();
    let gmsf_decoded = parse_gmsf_bytes(&gmsf_bytes).unwrap();
    assert_eq!(gmsf_decoded.bpm, 1000);
}

#[test]
fn test_l1_m11_settings_base_midi_u32_overflow_and_manual_balance() {
    let raw = json!({
        "ui": { "theme": "light" },
        "project_defaults": { "base_midi": "bogus_mode" },
        "compact5": {
            "balance_mode": "manual",
            "h_spans": [4, 5_000_000_000i64],
            "micro_chunk_sizes": [16, 4_294_967_296i64]
        }
    });
    let parsed = AppSettings::from_json_value_merged(&raw);
    assert_eq!(parsed.ui.theme, "light");
    assert_eq!(
        parsed.project_defaults.base_midi,
        BaseMidiSetting::Mode("auto".to_string())
    );
    assert_eq!(parsed.compact5.balance_mode, "manual");
    assert_eq!(parsed.compact5.h_spans, vec![4, 3, 2]);
    assert_eq!(parsed.compact5.micro_chunk_sizes, vec![24, 16, 12, 8, 4]);

    for valid_mode in ["auto", "default", "keep"] {
        let mut s = AppSettings::default();
        s.project_defaults.base_midi = BaseMidiSetting::Mode(valid_mode.to_string());
        s.validate();
        assert_eq!(
            s.project_defaults.base_midi,
            BaseMidiSetting::Mode(valid_mode.to_string())
        );
    }

    let mut bad = AppSettings::default();
    bad.project_defaults.base_midi = BaseMidiSetting::Mode("not_valid".to_string());
    bad.compact5.balance_mode = "manual".to_string();
    bad.validate();
    assert_eq!(
        bad.project_defaults.base_midi,
        BaseMidiSetting::Mode("auto".to_string())
    );
    assert_eq!(bad.compact5.balance_mode, "manual");
}

#[test]
fn test_smf_overlapping_same_pitch_notes_and_5byte_vlq() {
    // 1. Overlapping same-pitch notes [0..480] and [240..720] must truncate first at 240,
    //    not cut off the second note early at 480.
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events = vec![
        GMSUEvent::new(0, 480, 0, 1, 8, 100, 60, 127, Some("piano"), None),
        GMSUEvent::new(240, 480, 0, 1, 8, 100, 60, 100, Some("piano"), None),
    ];
    let midi = gmsu_to_midi_bytes(&proj, None, false, None).unwrap();
    let smf = parse_smf_bytes(&midi).unwrap();
    let piano_evs: Vec<(u32, SmfEventKind)> = smf.tracks[1]
        .events
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                SmfEventKind::NoteOn { .. } | SmfEventKind::NoteOff { .. }
            )
        })
        .map(|e| (e.tick, e.kind.clone()))
        .collect();
    assert_eq!(
        piano_evs,
        vec![
            (
                0,
                SmfEventKind::NoteOn {
                    ch: 0,
                    note: 60,
                    vel: 127
                }
            ),
            (
                240,
                SmfEventKind::NoteOff {
                    ch: 0,
                    note: 60,
                    vel: 0
                }
            ),
            (
                240,
                SmfEventKind::NoteOn {
                    ch: 0,
                    note: 60,
                    vel: 100
                }
            ),
            (
                720,
                SmfEventKind::NoteOff {
                    ch: 0,
                    note: 60,
                    vel: 0
                }
            ),
        ]
    );

    // Identical start-tick duplicate [0..480] + [0..240] coalesces cleanly
    proj.events = vec![
        GMSUEvent::new(0, 480, 0, 1, 8, 100, 60, 127, Some("piano"), None),
        GMSUEvent::new(0, 240, 0, 1, 8, 80, 60, 90, Some("piano"), None),
    ];
    let midi_dup = gmsu_to_midi_bytes(&proj, None, false, None).unwrap();
    let smf_dup = parse_smf_bytes(&midi_dup).unwrap();
    let dup_evs: Vec<(u32, SmfEventKind)> = smf_dup.tracks[1]
        .events
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                SmfEventKind::NoteOn { .. } | SmfEventKind::NoteOff { .. }
            )
        })
        .map(|e| (e.tick, e.kind.clone()))
        .collect();
    assert_eq!(
        dup_evs,
        vec![
            (
                0,
                SmfEventKind::NoteOn {
                    ch: 0,
                    note: 60,
                    vel: 127
                }
            ),
            (
                480,
                SmfEventKind::NoteOff {
                    ch: 0,
                    note: 60,
                    vel: 0
                }
            ),
        ]
    );

    // 2. Non-standard 5-byte VLQ (4th byte with 0x80 set) must be rejected
    let trk_5byte_vlq = [0x81, 0x81, 0x81, 0x81, 0x00, 0xFF, 0x2F, 0x00];
    let mut bad_midi = Vec::new();
    bad_midi.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    bad_midi.extend_from_slice(b"MTrk");
    bad_midi.extend_from_slice(&(trk_5byte_vlq.len() as u32).to_be_bytes());
    bad_midi.extend_from_slice(&trk_5byte_vlq);
    assert!(matches!(
        parse_smf_bytes(&bad_midi),
        Err(CodecError::InvalidData(_))
    ));
}

#[test]
fn test_unroll_tempo_map_leading_default_and_intra_frame_sort() {
    // First entry at tick 240 > 0 must emit (0, default_us) first, and jumping back from
    // frame 2 to frame 1 (play_step=3, tick 360) must restore the baseline tempo (500_000)
    // before re-applying 250_000 on frame 2 (play_step=4, tick 480).
    let tl = vec![0, 1, 2, 1, 2, 3];
    let tmap = unroll_tempo_map(&[(240, 250_000)], &tl, 120, 500_000);
    assert_eq!(
        tmap,
        vec![(0, 500_000), (240, 250_000), (360, 500_000), (480, 250_000)]
    );

    // Intra-frame entries (both rounding to frame 1 at st=120) must be sorted by dt
    let tmap_unsorted =
        unroll_tempo_map(&[(140, 300_000), (110, 400_000)], &[0, 1, 2], 120, 500_000);
    assert_eq!(
        tmap_unsorted,
        vec![(0, 500_000), (110, 400_000), (140, 300_000)]
    );

    // merge_window_sub_events with step_ticks = 0 clamps to 1 cleanly
    let mut cells = vec![Cell::Note(0); STAFF_ROWS];
    cells[5] = Cell::Note(1);
    let col0 = LineageColumn::new(
        cells.clone(),
        vec![0],
        false,
        None,
        Some(vec![(
            -5,
            GMSUEvent::new(0, 120, 0, 1, 5, 100, 62, 127, Some("piano"), None),
        )]),
    );
    let merged = merge_window_sub_events(&[col0], &cells, 0, STAFF_ROWS).unwrap();
    assert_eq!(merged[0].0, -1);
}

#[test]
fn test_c1_instrument_key_interning() {
    use gms_core_public::models::intern_instrument_key;
    use std::borrow::Cow;

    for &k in &INSTRUMENT_KEYS {
        let interned = intern_instrument_key(k);
        assert!(
            matches!(interned, Cow::Borrowed(_)),
            "Expected Cow::Borrowed for canonical key {k}"
        );
        assert_eq!(interned.as_ref(), k);
    }

    let custom = intern_instrument_key("custom_synth");
    assert!(matches!(custom, Cow::Owned(_)));
    assert_eq!(custom.as_ref(), "custom_synth");

    // GMSUEvent::new interns canonical keys
    let ev = GMSUEvent::new(0, 120, 0, 1, 5, 100, 62, 127, Some("piano"), None);
    assert!(matches!(ev.key, Cow::Borrowed("piano")));

    // sanitize interns an owned canonical key back to Borrowed
    let mut ev_owned = ev.clone();
    ev_owned.key = Cow::Owned("violin".to_string());
    ev_owned.sanitize();
    assert!(matches!(ev_owned.key, Cow::Borrowed("violin")));

    // JSON deserialization interns canonical keys
    let json = serde_json::to_string(&ev).unwrap();
    let parsed_json: GMSUEvent = serde_json::from_str(&json).unwrap();
    assert!(matches!(parsed_json.key, Cow::Borrowed("piano")));

    // Binary .GMSU roundtrip interns canonical keys and preserves custom keys
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events.push(ev);
    proj.events.push(GMSUEvent::new(
        120,
        120,
        0,
        1,
        5,
        100,
        62,
        127,
        Some("custom_lead"),
        None,
    ));
    let bin = serialize_gmsu_bytes(&proj);
    let parsed_bin = parse_gmsu_bytes(&bin).unwrap();
    assert!(matches!(parsed_bin.events[0].key, Cow::Borrowed("piano")));
    assert!(matches!(parsed_bin.events[1].key, Cow::Owned(_)));
    assert_eq!(parsed_bin.events[1].key.as_ref(), "custom_lead");
}

#[test]
fn test_c2_single_tempo_fast_path_and_timeline_parity() {
    use gms_core_public::models::{build_tempo_segments_from_map, TempoTimeline};

    let cases: &[Vec<(u32, u32)>] = &[
        vec![],
        vec![(0, 500_000)],
        vec![(480, 300_000)],
        vec![(0, 500_000), (960, 400_000), (1920, 600_000)],
        vec![(960, 400_000), (0, 500_000), (960, 350_000)],
    ];

    for tmap in cases {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.tempo_map = tmap.clone();
        let timeline = TempoTimeline::from_project(&proj);
        let segs = build_tempo_segments_from_map(&proj.tempo_map, proj.bpm as f64, proj.ppqn);
        assert_eq!(timeline.segments(), segs.as_slice());

        for &tick in &[0.0, 120.0, 480.0, 720.0, 960.0, 1500.0, 2400.0] {
            let s_proj = proj.tick_to_seconds(tick);
            let s_tl = timeline.tick_to_seconds(tick);
            assert!(
                (s_proj - s_tl).abs() < 1e-12,
                "tick_to_seconds mismatch for tmap={tmap:?} tick={tick}: {s_proj} vs {s_tl}"
            );
            let rt_proj = proj.seconds_to_tick(s_proj);
            let rt_tl = timeline.seconds_to_tick(s_tl);
            assert!(
                (rt_proj - rt_tl).abs() < 1e-9,
                "seconds_to_tick mismatch for tmap={tmap:?} sec={s_proj}: {rt_proj} vs {rt_tl}"
            );
            assert!((rt_proj - tick).abs() < 1e-9);
        }
    }
}

#[test]
fn test_c3_unroll_repeat_free_fast_path_and_flat_grid() {
    let grid = vec![vec![Cell::Note(1); 10]; STAFF_ROWS];
    assert_eq!(
        unroll_repeat_grid_columns(&grid, 10, STAFF_ROWS, 0, None, None),
        (0..10).collect::<Vec<_>>()
    );
    assert_eq!(
        unroll_repeat_grid_columns(&grid, 10, STAFF_ROWS, 2, Some(6), None),
        vec![2, 3, 4, 5, 6]
    );
    assert_eq!(
        unroll_repeat_grid_columns(&grid, 10, STAFF_ROWS, 2, Some(8), Some(3)),
        vec![2, 3, 4]
    );

    // GMSU with repeat markers uses flat Vec<u8> grid + sorted-by-frame grouping
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 480;
    proj.events = vec![
        GMSUEvent::new(
            0,
            120,
            2,
            ID_REPEAT_START as i32,
            0,
            100,
            60,
            127,
            Some("other"),
            None,
        ),
        GMSUEvent::new(10, 120, 0, 1, 5, 100, 62, 127, Some("piano"), None),
        GMSUEvent::new(
            240,
            120,
            2,
            ID_REPEAT_END as i32,
            0,
            100,
            60,
            127,
            Some("other"),
            None,
        ),
        GMSUEvent::new(360, 120, 0, 4, 6, 100, 45, 127, Some("bass"), None),
    ];
    let (evs, tl, _dur) = try_unroll_gmsu_events(&proj, 0, None, Some(120)).unwrap();
    assert_eq!(tl, vec![0, 1, 2, 0, 1, 2, 3]);
    let piano_ticks: Vec<u32> = evs
        .iter()
        .filter(|e| e.note_id == 1)
        .map(|e| e.tick)
        .collect();
    assert_eq!(piano_ticks, vec![10, 370]);
    let bass_ticks: Vec<u32> = evs
        .iter()
        .filter(|e| e.note_id == 4)
        .map(|e| e.tick)
        .collect();
    assert_eq!(bass_ticks, vec![720]);
}

#[test]
fn test_c5_smf_event_size_compact() {
    use gms_core_public::codecs::smf::{SmfEvent, SmfEventKind};
    assert!(
        std::mem::size_of::<SmfEventKind>() <= 16,
        "Expected SmfEventKind <= 16 bytes, got {}",
        std::mem::size_of::<SmfEventKind>()
    );
    assert!(
        std::mem::size_of::<SmfEvent>() <= 24,
        "Expected SmfEvent <= 24 bytes, got {}",
        std::mem::size_of::<SmfEvent>()
    );
}

#[test]
fn test_c7_note_id_lut_and_key_index_parity() {
    use gms_core_public::registry::{
        compute_cell_midi_note, compute_cell_midi_note_fast, default_base_midi_map,
        instrument_key_to_index, letter_to_instrument_key, resolve_base_midi_table,
        DRUM_ROWS_FIXED, GT_REGISTRY,
    };

    for nid in 0u8..=255 {
        let expected = if nid == 14 {
            Some("spooky")
        } else if nid == 19 {
            Some("festive")
        } else {
            GT_REGISTRY
                .notes
                .get(nid as usize)
                .and_then(|info| info.letter)
                .and_then(letter_to_instrument_key)
        };
        assert_eq!(
            note_id_to_instrument_key(nid),
            expected,
            "LUT mismatch for note_id={nid}"
        );
    }

    for (idx, &k) in INSTRUMENT_KEYS.iter().enumerate() {
        assert_eq!(instrument_key_to_index(k), Some(idx));
    }
    assert_eq!(instrument_key_to_index("nonexistent"), None);

    let mut base_map = default_base_midi_map();
    base_map.insert("piano".to_string(), 52);
    base_map.insert("guitar".to_string(), 48);
    let table = resolve_base_midi_table(&base_map);

    for nid in 0u8..=34 {
        for r in 0..STAFF_ROWS {
            assert_eq!(
                compute_cell_midi_note_fast(nid, r, &table, &DRUM_ROWS_FIXED),
                compute_cell_midi_note(nid, r, &base_map, &DRUM_ROWS_FIXED),
                "compute_cell_midi_note_fast mismatch for nid={nid}, r={r}"
            );
        }
    }
}

#[test]
fn test_gms04_remap_all_pitches_remaps_non_canonical_gm_drums_and_counts_oob_pitched() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.fold_octave = false;
    proj.legacy_drums = false;
    proj.events = vec![
        // Non-canonical GM drums:
        // 35 (Acoustic Bass Drum) -> 36 (Kick, idx 0)
        GMSUEvent::new(0, 120, 0, 7, 0, 100, 35, 127, Some("drum"), None),
        // 40 (Electric Snare) -> 38 (Snare, idx 1)
        GMSUEvent::new(120, 120, 0, 7, 0, 100, 40, 127, Some("drum"), None),
        // 44 (Pedal Hi-Hat) -> 42 (CHat, idx 2)
        GMSUEvent::new(240, 120, 0, 7, 0, 100, 44, 127, Some("drum"), None),
        // 51 (Ride Cymbal 1) -> 46 (OHat, idx 3)
        GMSUEvent::new(360, 120, 0, 7, 0, 100, 51, 127, Some("drum"), None),
        // In-range pitched piano note (default base 50, MIDI 63 -> rel 13, valid)
        GMSUEvent::new(480, 120, 0, 1, 6, 100, 63, 127, Some("piano"), None),
        // Out-of-range pitched piano notes (default base 50, fold_octave=false)
        GMSUEvent::new(600, 120, 0, 1, 0, 100, 20, 127, Some("piano"), None),
        GMSUEvent::new(720, 120, 0, 1, 0, 100, 110, 127, Some("piano"), None),
    ];

    let dropped = proj.remap_all_pitches("keep");
    assert_eq!(
        dropped, 2,
        "only the two out-of-range pitched notes should be dropped"
    );
    assert_eq!(proj.events.len(), 5);
    assert_eq!(proj.events[0].note_id, 7);
    assert_eq!(proj.events[0].row_y as usize, DRUM_ROWS_FIXED[0]);
    assert_eq!(proj.events[1].row_y as usize, DRUM_ROWS_FIXED[1]);
    assert_eq!(proj.events[2].row_y as usize, DRUM_ROWS_FIXED[2]);
    assert_eq!(proj.events[3].row_y as usize, DRUM_ROWS_FIXED[3]);
    assert_eq!(proj.events[4].key, "piano");
    assert_eq!(proj.events[4].raw_midi, 63);

    // Toggling legacy_drums must remap those same non-canonical GM drums to legacy rows without dropping.
    proj.legacy_drums = true;
    let dropped_legacy = proj.remap_all_pitches("keep");
    assert_eq!(dropped_legacy, 0);
    assert_eq!(proj.events.len(), 5);
    assert_eq!(proj.events[0].row_y as usize, DRUM_ROWS_LEGACY_BUGGY[0]);
    assert_eq!(proj.events[1].row_y as usize, DRUM_ROWS_LEGACY_BUGGY[1]);
    assert_eq!(proj.events[2].row_y as usize, DRUM_ROWS_LEGACY_BUGGY[2]);
    assert_eq!(proj.events[3].row_y as usize, DRUM_ROWS_LEGACY_BUGGY[3]);
}
