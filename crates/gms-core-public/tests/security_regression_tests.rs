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
        0x00, 0x90, 60, 100, 0x00, 0xF0, 0x01, 0xF7, // SysEx clears running_status
        0x00, 62, 100, 0x00, 0xFF, 0x2F, 0x00,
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
    assert!(parsed_gmsu.ppqn >= 1);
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

#[test]
fn f_99dd656e6c_gmsf_to_midi_bytes_enforces_max_export_note_spans() {
    use gms_core_public::codecs::smf::gmsf_to_midi_bytes;
    use gms_core_public::models::cells::AudioGearCell;
    use gms_core_public::registry::{ID_AUDIO_GEAR, ID_REPEAT_END};

    // 14 rows x 400 cols -> max_s = 400 * 50 = 20_000 steps;
    // 14 rows * 5 AudioGear sub-notes = 70 note spans/step -> 1.4M > MAX_EXPORT_NOTE_SPANS (1M).
    let cols = 400usize;
    let mut grid = vec![vec![Cell::Note(0); cols]; STAFF_ROWS];
    let gear = Cell::AudioGear(AudioGearCell {
        gear_id: ID_AUDIO_GEAR,
        volume: 100,
        gear_data: [1, 0, 1, 1, 1, 2, 1, 3, 1, 4],
    });
    for row in &mut grid {
        for cell in row.iter_mut().take(380) {
            *cell = gear;
        }
    }
    for (r, row) in grid.iter_mut().enumerate().take(STAFF_ROWS) {
        row[380 + r] = Cell::Note(ID_REPEAT_END);
    }
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: cols,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };
    assert!(matches!(
        gmsf_to_midi_bytes(&gmsf, 480, false, false),
        Err(CodecError::InvalidData(_))
    ));
}

#[test]
fn f_b42aefb057_f_b4de3bb372_unroll_caps_events_and_tempo_map() {
    use gms_core_public::codecs::unroll::{unroll_tempo_map, MAX_UNROLLED_TEMPO_EVENTS};
    use gms_core_public::registry::ID_REPEAT_END;

    // 1. try_unroll_gmsu_events enforces MAX_UNROLLED_EVENTS (1_000_000)
    let mut proj = GMSUProject::new(480, 120.0);
    // 12 nested repeat ends -> 4000-step timeline; 1_200 events on frame 0 exceeds 1_000_000.
    for i in 0..1_200u32 {
        proj.events.push(GMSUEvent::new(
            0,
            120,
            0,
            1,
            (i % 14) as i32,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
    }
    for r in 0..12u32 {
        proj.events.push(GMSUEvent::new(
            ((r + 1) * 120) as i64,
            120,
            2,
            ID_REPEAT_END as i32,
            r as i32,
            100,
            60,
            127,
            Some("other"),
            None,
        ));
    }
    assert!(matches!(
        try_unroll_gmsu_events(&proj, 0, None, Some(120)),
        Err(CodecError::InvalidData(_))
    ));

    // 2. unroll_tempo_map caps output at MAX_UNROLLED_TEMPO_EVENTS (200_000)
    let tempo_map = vec![(0u32, 500_000u32), (10u32, 400_000u32)];
    let col_timeline = vec![0usize; MAX_UNROLLED_TEMPO_EVENTS + 5_000];
    let unrolled = unroll_tempo_map(&tempo_map, &col_timeline, 120, 500_000);
    assert_eq!(unrolled.len(), MAX_UNROLLED_TEMPO_EVENTS);
}

#[test]
fn x_d3d4269664_x_163616119d_settings_json_size_and_field_length_caps() {
    use gms_core_public::settings::{
        validate_value_for_key, AppSettings, GpuSettings, MAX_COMPACT5_ARRAY_LEN,
        MAX_SETTINGS_JSON_BYTES,
    };

    // 1. Oversized JSON rejected by from_json_str and falls back to defaults in lenient mode
    let oversized = format!(
        "{{\"gpu\":{{\"preferred_gpu\":\"{}\"}}}}",
        "a".repeat(MAX_SETTINGS_JSON_BYTES + 16)
    );
    assert!(AppSettings::from_json_str(&oversized).is_err());
    assert_eq!(
        AppSettings::from_json_str_lenient(&oversized),
        AppSettings::default()
    );

    // 2. gpu.preferred_gpu capped at 128 chars in both validate_value_for_key and AppSettings::validate
    let long_gpu = "G".repeat(300);
    let validated_gpu =
        validate_value_for_key("gpu.preferred_gpu", &json!("auto"), &json!(long_gpu));
    assert_eq!(
        validated_gpu.as_str().unwrap().chars().count(),
        GpuSettings::MAX_PREFERRED_GPU_CHARS
    );

    let mut s = AppSettings::default();
    s.gpu.preferred_gpu = "X".repeat(250);
    s.compact5.h_spans = vec![4; MAX_COMPACT5_ARRAY_LEN + 1];
    s.compact5.micro_chunk_sizes = vec![8; MAX_COMPACT5_ARRAY_LEN + 5];
    s.validate();
    assert_eq!(
        s.gpu.preferred_gpu.chars().count(),
        GpuSettings::MAX_PREFERRED_GPU_CHARS
    );
    assert_eq!(s.compact5.h_spans, AppSettings::default().compact5.h_spans);
    assert_eq!(
        s.compact5.micro_chunk_sizes,
        AppSettings::default().compact5.micro_chunk_sizes
    );

    // 3. validate_value_for_key rejects compact5 arrays > 32 entries
    let over_arr = json!(vec![4u32; MAX_COMPACT5_ARRAY_LEN + 1]);
    let def_arr = json!([4, 3, 2]);
    assert_eq!(
        validate_value_for_key("compact5.h_spans", &def_arr, &over_arr),
        def_arr
    );
    assert_eq!(
        validate_value_for_key("compact5.micro_chunk_sizes", &def_arr, &over_arr),
        def_arr
    );
}

#[test]
fn core_audit_fixes_unroll_smf_settings_and_sanitize() {
    use gms_core_public::codecs::smf::{gmsf_to_midi_bytes, gmsu_to_midi_bytes, SmfEventKind};
    use gms_core_public::codecs::unroll::{
        build_unrolled_tempo_project, compute_unrolled_gmsu_span_sec,
    };
    use gms_core_public::registry::{ID_AUDIO_GEAR, MAX_GEAR_SLOTS};
    use gms_core_public::settings::AppSettings;

    // 1. compute_unrolled_gmsu_span_sec guards empty col_timeline
    let mut empty_tl_proj = GMSUProject::new(480, 120.0);
    empty_tl_proj.duration_ticks = 960; // 1.0s at 120 BPM
    let (o_sec, s_sec) = compute_unrolled_gmsu_span_sec(&empty_tl_proj, &[], 120, 0, 2.0, false);
    assert!((o_sec - 0.0).abs() < 1e-9);
    assert!((s_sec - 1.0).abs() < 1e-9);

    let tempo_only = build_unrolled_tempo_project(&empty_tl_proj, &[], 120);
    let (o_sec2, s_sec2) = compute_unrolled_gmsu_span_sec(&tempo_only, &[], 120, 480, 1.5, true);
    assert!((o_sec2 - 0.5).abs() < 1e-9);
    assert!((s_sec2 - 1.5).abs() < 1e-9);

    // 2. gmsf_to_midi_bytes clamps us_per_qn to 24-bit max (0x00FF_FFFF) at BPM = 1
    let slow_gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 1,
        columns: 1,
        rows: STAFF_ROWS,
        grid: vec![vec![Cell::Note(0)]; STAFF_ROWS],
        metadata: String::new(),
    };
    let slow_midi = gmsf_to_midi_bytes(&slow_gmsf, 480, false, false).unwrap();
    let parsed_slow = parse_smf_bytes(&slow_midi).unwrap();
    let slow_tempos: Vec<u32> = parsed_slow.tracks[0]
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            SmfEventKind::Tempo { us_per_qn } => Some(us_per_qn),
            _ => None,
        })
        .collect();
    assert_eq!(slow_tempos, vec![0x00FF_FFFF]);

    // 3. try_unroll_gmsu_events rounds end_c with round_half_up_clamped and includes origin_tick in unrolled_dur
    let mut boundary_proj = GMSUProject::new(480, 120.0);
    boundary_proj.duration_ticks = 960;
    boundary_proj.events.push(GMSUEvent::new(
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
    ));
    boundary_proj.events.push(GMSUEvent::new(
        180,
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
    let (evs_b, _tl_b, _dur_b) =
        try_unroll_gmsu_events(&boundary_proj, 0, Some(180), Some(120)).unwrap();
    assert_eq!(evs_b.len(), 1);
    assert_eq!(evs_b[0].tick, 180);

    let (_evs_off, tl_off, dur_off) =
        try_unroll_gmsu_events(&boundary_proj, 480, Some(720), Some(120)).unwrap();
    assert!(!tl_off.is_empty());
    assert!(dur_off >= 480 + (tl_off.len() as u32) * 120);

    // 4. AppSettings invalid JSON version clamps to 1 without wiping other user settings
    for bad_ver_json in [
        r#"{"version": -5, "ui": {"theme": "light"}}"#,
        r#"{"version": 999999999999, "ui": {"theme": "light"}}"#,
        r#"{"version": 0, "ui": {"theme": "light"}}"#,
    ] {
        let parsed = AppSettings::from_json_str(bad_ver_json).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.ui.theme, "light");
    }
    let mut ver_s = AppSettings {
        version: 99,
        ..Default::default()
    };
    ver_s.validate();
    assert_eq!(ver_s.version, 1);

    // 5. GMSFProject::sanitize truncates trailing rows beyond self.rows
    let mut trailing_gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 2,
        rows: 4,
        grid: vec![vec![Cell::Note(0); 2]; 8],
        metadata: String::new(),
    };
    trailing_gmsf.sanitize();
    assert_eq!(trailing_gmsf.rows, 4);
    assert_eq!(trailing_gmsf.grid.len(), 4);

    // 6. GMSUEvent::sanitize clamps AudioGear slot row_y to STAFF_ROWS - 1
    let mut gear_ev = GMSUEvent::new(
        0,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        0,
        100,
        60,
        127,
        Some("other"),
        Some(&[1, 20, 2, 255, 0, 14, 3, 13, 4, 0]),
    );
    gear_ev.sanitize();
    let expected_rows = [13u8, 13, 13, 13, 0];
    let expected_ids = [1u8, 2, 0, 3, 4];
    for s in 0..MAX_GEAR_SLOTS {
        assert_eq!(gear_ev.gear_data[s * 2], expected_ids[s]);
        assert_eq!(gear_ev.gear_data[s * 2 + 1], expected_rows[s]);
    }

    // 7. gmsu_to_midi_bytes (unroll_loops = false) sorts tempo_map and prepends tick-0 default
    let mut tmap_proj = GMSUProject::new(480, 150.0); // 400_000 us/qn
    tmap_proj.tempo_map = vec![(960, 300_000), (480, 500_000)];
    let tmap_midi = gmsu_to_midi_bytes(&tmap_proj, None, false, None).unwrap();
    let parsed_tmap = parse_smf_bytes(&tmap_midi).unwrap();
    let exported_tempos: Vec<(u32, u32)> = parsed_tmap.tracks[0]
        .events
        .iter()
        .filter_map(|ev| match ev.kind {
            SmfEventKind::Tempo { us_per_qn } => Some((ev.tick, us_per_qn)),
            _ => None,
        })
        .collect();
    assert_eq!(
        exported_tempos,
        vec![(0, 400_000), (480, 500_000), (960, 300_000)]
    );

    // 8. Reconciled PPQN floor = 1 across GMSUProject::new, sanitize(), and parse_gmsu_bytes
    assert_eq!(GMSUProject::new(0, 120.0).ppqn, 1);
    let mut low_ppqn = GMSUProject::new(4, 120.0);
    assert_eq!(low_ppqn.ppqn, 4);
    low_ppqn.sanitize();
    assert_eq!(low_ppqn.ppqn, 4);
    let rt_low = parse_gmsu_bytes(&serialize_gmsu_bytes(&low_ppqn)).unwrap();
    assert_eq!(rt_low.ppqn, 4);
    let mut zero_ppqn = GMSUProject::new(4, 120.0);
    zero_ppqn.ppqn = 0;
    zero_ppqn.sanitize();
    assert_eq!(zero_ppqn.ppqn, 1);
}

#[test]
fn m01_m40_audiogear_repeat_isolation_and_gmsf_max_cols_parse() {
    use gms_core_public::codecs::gmsf_io::{parse_gmsf_bytes_with_max_cols, serialize_gmsf_bytes};
    use gms_core_public::models::cells::AudioGearCell;
    use gms_core_public::models::lineage::LineageColumn;
    use gms_core_public::registry::{ID_AUDIO_GEAR, ID_REPEAT_END};

    // M-01: AudioGear cells whose gear_id happens to be 0, 12, or 13 are never empty or repeat markers.
    let zero_gear = Cell::AudioGear(AudioGearCell::new(0, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0], 100));
    let start_gear = Cell::AudioGear(AudioGearCell::new(
        ID_REPEAT_START,
        &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        100,
    ));
    let end_gear = Cell::AudioGear(AudioGearCell::new(
        ID_REPEAT_END,
        &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        100,
    ));
    assert!(!zero_gear.is_empty());
    assert!(!start_gear.is_repeat());
    assert!(!end_gear.is_repeat());
    assert!(Cell::Note(0).is_empty());
    assert!(Cell::Note(ID_REPEAT_START).is_repeat());
    assert!(Cell::Note(ID_REPEAT_END).is_repeat());

    // unroll_repeat_grid_columns must not jump on an AudioGear with gear_id == ID_REPEAT_END.
    let mut grid = vec![vec![Cell::Note(0); 3]; STAFF_ROWS];
    grid[0][0] = start_gear;
    grid[0][2] = end_gear;
    assert_eq!(
        unroll_repeat_grid_columns(&grid, 3, STAFF_ROWS, 0, None, None),
        vec![0, 1, 2]
    );

    // LineageColumn::sync_sub_events_with_cells must not emit repeat markers for AudioGear(12/13).
    let mut col_cells = vec![Cell::Note(0); STAFF_ROWS];
    col_cells[0] = end_gear;
    let mut lcol = LineageColumn::new(col_cells, vec![0], false, None, Some(Vec::new()));
    lcol.sync_sub_events_with_cells(STAFF_ROWS, 120);
    let subs = lcol.sub_events.unwrap();
    assert!(subs.iter().all(|(_, e)| !e.is_repeat()));

    // GMSUEvent with cell_type == 1 and note_id == ID_REPEAT_END is NOT a repeat marker.
    let gear_ev = GMSUEvent::new(
        240,
        120,
        1,
        ID_REPEAT_END as i32,
        0,
        100,
        60,
        127,
        Some("piano"),
        Some(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
    );
    assert!(!gear_ev.is_repeat());
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 360;
    proj.events.push(GMSUEvent::new(
        0,
        120,
        2,
        ID_REPEAT_START as i32,
        1,
        100,
        60,
        127,
        Some("other"),
        None,
    ));
    proj.events.push(gear_ev);
    let (evs, tl, _) = try_unroll_gmsu_events(&proj, 0, None, Some(120)).unwrap();
    assert_eq!(tl, vec![0, 1, 2]);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].cell_type, 1);

    // M-40: parse_gmsf_bytes_with_max_cols rejects oversized header before grid allocation.
    let mut header_only = Vec::new();
    header_only.extend_from_slice(b"GMSF");
    header_only.push(1);
    header_only.push(ID_AUDIO_GEAR);
    header_only.extend_from_slice(&120u16.to_le_bytes());
    header_only.extend_from_slice(&20_000u16.to_le_bytes()); // columns = 20_000
    header_only.extend_from_slice(&(STAFF_ROWS as u16).to_le_bytes());
    assert!(matches!(
        parse_gmsf_bytes_with_max_cols(&header_only, 10_000),
        Err(CodecError::InvalidData(msg)) if msg.contains("exceeds maximum allowed")
    ));

    let valid_grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
    let valid_bytes = serialize_gmsf_bytes(120, 4, &valid_grid, ID_AUDIO_GEAR, "").unwrap();
    assert!(parse_gmsf_bytes_with_max_cols(&valid_bytes, 4).is_ok());
    assert!(matches!(
        parse_gmsf_bytes_with_max_cols(&valid_bytes, 3),
        Err(CodecError::InvalidData(_))
    ));
}
