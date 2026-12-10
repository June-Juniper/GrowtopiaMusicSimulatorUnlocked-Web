use std::collections::BTreeMap;

use serde_json::json;

use gms_core_public::codecs::gmsf_io::{parse_gmsf_bytes, GMSFProject};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes, MAX_EXT1_BYTES};
use gms_core_public::codecs::smf::{parse_smf_bytes, read_gmsf_sideband_from_smf};
use gms_core_public::codecs::unroll::{
    gmsf_to_gmsu, resolve_project_step_ticks, try_unroll_gmsu_events, unroll_gmsu_events,
    unroll_repeat_grid_columns, MAX_UNROLL_GRID_COLS,
};
use gms_core_public::error::CodecError;
use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{ID_REPEAT_START, STAFF_ROWS};

/// Builds a minimal valid GMSU v1 byte stream up through `USMG` with zero events,
/// so crafted `EXT1` or event bytes can be tested directly.
fn minimal_gmsu_prefix(ev_bytes: &[u8], ev_count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GMSU");
    out.push(1); // version 1
    out.push(15); // audio_gear_id
    out.extend_from_slice(&480u16.to_le_bytes()); // ppqn
    out.extend_from_slice(&120u16.to_le_bytes()); // bpm
    out.push(14); // rows
    out.push(0); // flags
    out.push(5); // vel_tolerance
    out.extend_from_slice(&480u32.to_le_bytes()); // duration_ticks
    out.extend_from_slice(&0u16.to_le_bytes()); // tempo_map count
    out.push(0); // base_midi count
    out.push(0); // force_gear_keys count
    out.extend_from_slice(&ev_count.to_le_bytes());
    out.extend_from_slice(ev_bytes);
    out.extend_from_slice(b"META");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(b"USMG");
    out
}

#[test]
fn c1_gmsu_rejects_ext1_wrap_oversize_and_corrupt_chunks() {
    let base = minimal_gmsu_prefix(&[], 0);
    let p_after_len = base.len() + 8;

    // 1. Classic 32-bit wrap payload: p + ext_len == 2^32 + 1
    let wrap_len = ((1u64 << 32) - (p_after_len as u64) + 1) as u32;
    let mut wrap_bytes = base.clone();
    wrap_bytes.extend_from_slice(b"EXT1");
    wrap_bytes.extend_from_slice(&wrap_len.to_le_bytes());
    wrap_bytes.extend_from_slice(b"{}");
    assert!(parse_gmsu_bytes(&wrap_bytes).is_err());

    // 2. Oversized EXT1 > MAX_EXT1_BYTES (16 MiB)
    let mut big_bytes = base.clone();
    big_bytes.extend_from_slice(b"EXT1");
    big_bytes.extend_from_slice(&((MAX_EXT1_BYTES as u32) + 1).to_le_bytes());
    assert!(matches!(
        parse_gmsu_bytes(&big_bytes),
        Err(CodecError::InvalidData(_))
    ));

    // 3. Truncated EXT1 payload
    let mut trunc_ext = base.clone();
    trunc_ext.extend_from_slice(b"EXT1");
    trunc_ext.extend_from_slice(&100u32.to_le_bytes());
    trunc_ext.extend_from_slice(b"{}");
    assert!(matches!(
        parse_gmsu_bytes(&trunc_ext),
        Err(CodecError::Truncated(_))
    ));

    // 4. Invalid UTF-8 / invalid JSON in EXT1
    let mut bad_json = base.clone();
    bad_json.extend_from_slice(b"EXT1");
    bad_json.extend_from_slice(&5u32.to_le_bytes());
    bad_json.extend_from_slice(b"{bad!");
    assert!(matches!(
        parse_gmsu_bytes(&bad_json),
        Err(CodecError::JsonError(_))
    ));

    // 5. Unknown cell_type >= 3 rejected instead of coerced to Repeat Marker
    let mut bad_ctype_ev = vec![0u8; 15];
    bad_ctype_ev[8] = 3; // c_type = 3 (invalid)
    let bad_ctype = minimal_gmsu_prefix(&bad_ctype_ev, 1);
    assert!(matches!(
        parse_gmsu_bytes(&bad_ctype),
        Err(CodecError::InvalidData(_))
    ));

    // 6. Zero us_per_qn in tempo_map rejected
    let mut zero_tempo = Vec::new();
    zero_tempo.extend_from_slice(b"GMSU");
    zero_tempo.push(1);
    zero_tempo.push(15);
    zero_tempo.extend_from_slice(&480u16.to_le_bytes());
    zero_tempo.extend_from_slice(&120u16.to_le_bytes());
    zero_tempo.push(14);
    zero_tempo.push(0);
    zero_tempo.push(5);
    zero_tempo.extend_from_slice(&480u32.to_le_bytes());
    zero_tempo.extend_from_slice(&1u16.to_le_bytes()); // 1 tempo entry
    zero_tempo.extend_from_slice(&0u32.to_le_bytes()); // tick 0
    zero_tempo.extend_from_slice(&0u32.to_le_bytes()); // us_qn = 0 (invalid)
    zero_tempo.push(0);
    zero_tempo.push(0);
    zero_tempo.extend_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        parse_gmsu_bytes(&zero_tempo),
        Err(CodecError::InvalidData(_))
    ));
}

#[test]
fn c2_unroll_rejects_huge_repeat_grid_without_oom() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events.push(GMSUEvent::new(
        4_000_000_000,
        120,
        2,
        ID_REPEAT_START as i32,
        0,
        100,
        60,
        127,
        Some("other"),
        None,
    ));

    // Fallible unroll must reject before allocating 33M * 14 cells
    assert!(matches!(
        try_unroll_gmsu_events(&proj, 0, None, Some(120)),
        Err(CodecError::InvalidData(_))
    ));

    // Non-fallible wrapper returns empty cleanly without panic/OOM
    let (evs, tl, dur) = unroll_gmsu_events(&proj, 0, None, Some(120));
    assert!(evs.is_empty());
    assert!(tl.is_empty());
    assert_eq!(dur, 0);

    // Direct grid unroll caps oversized width cleanly
    let tiny_grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
    let capped_tl = unroll_repeat_grid_columns(
        &tiny_grid,
        MAX_UNROLL_GRID_COLS.saturating_mul(10),
        STAFF_ROWS,
        0,
        None,
        Some(16),
    );
    assert_eq!(capped_tl.len(), 16);
}

#[test]
fn c3_step_ticks_rejects_u32_truncation_and_out_of_range_values() {
    let mut proj = GMSUProject::new(480, 120.0);
    let mut imp = BTreeMap::new();

    // 1u64 << 32 previously truncated `st as u32` to 0 -> div-by-zero in unroll
    imp.insert("step_ticks".to_string(), json!(4_294_967_296u64));
    proj.import_quantize_params = Some(imp);
    assert_eq!(resolve_project_step_ticks(&proj, None), 120);

    // String form and >19_200 also rejected
    let mut imp2 = BTreeMap::new();
    imp2.insert("step_ticks".to_string(), json!("4294967296"));
    proj.import_quantize_params = Some(imp2);
    assert_eq!(resolve_project_step_ticks(&proj, None), 120);

    let mut imp3 = BTreeMap::new();
    imp3.insert("step_ticks".to_string(), json!(19_201));
    proj.import_quantize_params = Some(imp3);
    assert_eq!(resolve_project_step_ticks(&proj, None), 120);

    // Metadata tag >19_200 rejected, valid <=19_200 accepted
    proj.import_quantize_params = None;
    proj.metadata = "stepTicks: 4294967296".to_string();
    assert_eq!(resolve_project_step_ticks(&proj, None), 120);

    proj.metadata = "stepTicks: 240".to_string();
    assert_eq!(resolve_project_step_ticks(&proj, None), 240);

    let mut imp_ok = BTreeMap::new();
    imp_ok.insert("step_ticks".to_string(), json!(19_200));
    proj.import_quantize_params = Some(imp_ok);
    assert_eq!(resolve_project_step_ticks(&proj, None), 19_200);
}

#[test]
fn h18_m14_smf_checked_hdr_len_running_status_truncation_and_limits() {
    // 1. MThd hdr_len = 0xFFFF_FFF8 (would wrap 8 + hdr_len on 32-bit usize)
    let mut wrap_mthd = Vec::new();
    wrap_mthd.extend_from_slice(b"MThd");
    wrap_mthd.extend_from_slice(&0xFFFF_FFF8u32.to_be_bytes());
    wrap_mthd.extend_from_slice(&[0, 1, 0, 1, 1, 0xE0]);
    assert!(matches!(
        parse_smf_bytes(&wrap_mthd),
        Err(CodecError::InvalidFormat(_))
    ));

    // 2. Meta (0xFF) clears running_status; subsequent bare data bytes must error
    let trk_meta_rs = [
        0x00, 0x90, 60, 100, // NoteOn ch0, sets running_status = 0x90
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // Meta Tempo clears running_status
        0x00, 62, 100, // Bare data bytes without status -> must NOT use 0x90
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let mut midi_meta_rs = Vec::new();
    midi_meta_rs.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    midi_meta_rs.extend_from_slice(b"MTrk");
    midi_meta_rs.extend_from_slice(&(trk_meta_rs.len() as u32).to_be_bytes());
    midi_meta_rs.extend_from_slice(&trk_meta_rs);
    assert!(matches!(
        parse_smf_bytes(&midi_meta_rs),
        Err(CodecError::InvalidFormat(_))
    ));

    // 3. SysEx (0xF0) clears running_status
    let trk_sysex_rs = [
        0x00, 0x90, 60, 100,
        0x00, 0xF0, 0x01, 0xF7, // SysEx clears running_status
        0x00, 62, 100,
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let mut midi_sysex_rs = Vec::new();
    midi_sysex_rs.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    midi_sysex_rs.extend_from_slice(b"MTrk");
    midi_sysex_rs.extend_from_slice(&(trk_sysex_rs.len() as u32).to_be_bytes());
    midi_sysex_rs.extend_from_slice(&trk_sysex_rs);
    assert!(matches!(
        parse_smf_bytes(&midi_sysex_rs),
        Err(CodecError::InvalidFormat(_))
    ));

    // 4. Truncated VLQ and truncated NoteOn return Err(Truncated)
    let mut trunc_vlq = Vec::new();
    trunc_vlq.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    trunc_vlq.extend_from_slice(b"MTrk\x00\x00\x00\x01\x80");
    assert!(matches!(
        parse_smf_bytes(&trunc_vlq),
        Err(CodecError::Truncated(_))
    ));

    let mut trunc_ev = Vec::new();
    trunc_ev.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0");
    trunc_ev.extend_from_slice(b"MTrk\x00\x00\x00\x03\x00\x90\x3C");
    assert!(matches!(
        parse_smf_bytes(&trunc_ev),
        Err(CodecError::Truncated(_))
    ));

    // 5. read_gmsf_sideband_from_smf enforces limits (>256 tracks rejected)
    let mut too_many_tracks = Vec::new();
    too_many_tracks.extend_from_slice(b"MThd\x00\x00\x00\x06\x00\x01");
    too_many_tracks.extend_from_slice(&257u16.to_be_bytes());
    too_many_tracks.extend_from_slice(&480u16.to_be_bytes());
    assert!(matches!(
        read_gmsf_sideband_from_smf(&too_many_tracks),
        Err(CodecError::InvalidData(_))
    ));
}

#[test]
fn h19_sanitize_bounds_jagged_gmsf_and_json_deserialize() {
    // 1. Jagged GMSFProject via manual construction does not panic in gmsf_to_gmsu
    let jagged = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: 15,
        bpm: 120,
        columns: 4,
        rows: 14,
        grid: vec![vec![Cell::Note(1)]], // only 1 row of length 1 for 14x4 declared grid
        metadata: String::new(),
    };
    let lifted = gmsf_to_gmsu(&jagged, 480, false);
    assert_eq!(lifted.events.len(), 1);

    // 2. JSON deserialize of GMSFProject sanitizes bpm=0, rows=99, jagged rows, columns=0
    let gmsf_json = json!({
        "ver": 1,
        "magic": 0,
        "audio_gear_id": 0,
        "bpm": 0,
        "columns": 0,
        "rows": 99,
        "grid": [[{ "Note": 1 }, { "Note": 0 }]],
        "metadata": ""
    });
    let parsed_gmsf: GMSFProject = serde_json::from_value(gmsf_json).unwrap();
    assert_eq!(parsed_gmsf.bpm, 1);
    assert_eq!(parsed_gmsf.rows, STAFF_ROWS);
    assert_eq!(parsed_gmsf.columns, 2);
    assert_eq!(parsed_gmsf.grid.len(), STAFF_ROWS);
    assert!(parsed_gmsf.grid.iter().all(|r| r.len() >= 2));

    // 3. parse_gmsf_bytes rejects columns == 0
    let mut zero_cols_gmsf = Vec::new();
    zero_cols_gmsf.extend_from_slice(b"GMSF");
    zero_cols_gmsf.push(1);
    zero_cols_gmsf.push(15);
    zero_cols_gmsf.extend_from_slice(&120u16.to_le_bytes());
    zero_cols_gmsf.extend_from_slice(&0u16.to_le_bytes());
    zero_cols_gmsf.extend_from_slice(&14u16.to_le_bytes());
    assert!(matches!(
        parse_gmsf_bytes(&zero_cols_gmsf),
        Err(CodecError::InvalidData(_))
    ));

    // 4. JSON deserialize of GMSUProject sanitizes all out-of-range fields
    let gmsu_json = json!({
        "ver": 9,
        "ppqn": 0,
        "bpm": 0,
        "audio_gear_id": 0,
        "rows": 99,
        "fold_octave": false,
        "legacy_drums": false,
        "vel_tolerance": 255,
        "duration_ticks": 0,
        "tempo_map": [[0, 0]],
        "base_midi_by_key": {},
        "force_gear_keys": [],
        "events": [{
            "tick": 0,
            "duration_ticks": 0,
            "cell_type": 9,
            "note_id": 1,
            "row_y": 99,
            "vol_pct": 0,
            "raw_midi": 250,
            "raw_eff_vel": 0,
            "key": "piano",
            "gear_data": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        }],
        "metadata": "",
        "mapping_stats": {}
    });
    let parsed_gmsu: GMSUProject = serde_json::from_value(gmsu_json).unwrap();
    assert_eq!(parsed_gmsu.bpm, 1);
    assert!(parsed_gmsu.ppqn >= 24);
    assert!((1..=14).contains(&parsed_gmsu.rows));
    assert!(parsed_gmsu.vel_tolerance <= 100);
    assert!(parsed_gmsu.tempo_map[0].1 > 0);
    assert!(parsed_gmsu.events[0].duration_ticks >= 1);
    assert!(parsed_gmsu.events[0].row_y < 14);
    assert!(parsed_gmsu.events[0].cell_type <= 2);
    assert!(parsed_gmsu.events[0].vol_pct >= 1);
    assert!(parsed_gmsu.events[0].raw_midi <= 127);
    assert!(parsed_gmsu.events[0].raw_eff_vel >= 1);

    // 5. GMSUProject::new guards NaN / Inf BPM
    let nan_proj = GMSUProject::new(480, f64::NAN);
    assert!((1..=1000).contains(&nan_proj.bpm));
    let inf_proj = GMSUProject::new(480, f64::INFINITY);
    assert!((1..=1000).contains(&inf_proj.bpm));

    // Ensure roundtrip of sanitized project works cleanly
    let rt_bytes = serialize_gmsu_bytes(&parsed_gmsu);
    assert!(parse_gmsu_bytes(&rt_bytes).is_ok());
}
