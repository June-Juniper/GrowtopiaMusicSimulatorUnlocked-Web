//! Unit tests for `GmsWebStudioApp` dual-projection, transforms, undo/redo, and API DTOs.

use egui::{Modifiers, Pos2};
use gms_core_public::codecs::unroll::{
    build_unrolled_tempo_project, compute_unrolled_gmsu_span_sec, try_unroll_gmsu_events,
};
use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{
    DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, ID_AUDIO_GEAR, ID_REPEAT_START, STAFF_ROWS,
};
use gms_renderer::sequencer::{SequencerViewMode, SequencerViewportState};

use crate::api::{AutoSweepRequest, CompactRequest};

use super::playback::resolve_gmsu_playhead_tick;
use super::projection::{build_gmsf_grid_from_project, build_gmsf_grid_from_project_with_opts};
use super::transforms::{
    apply_song_settings_to_project, format_cursor_drum_label, format_gear_row_label,
    format_gear_slot_label, reassign_project_instrument, shift_gear_data_rows,
    transpose_project_events,
};
use super::{GmsWebStudioApp, StudioTool, UndoEntry};

#[test]
fn gmsf_cache_rejects_oversized_column_count_without_oom() {
    let mut proj = GMSUProject::new(4, 120.0);
    proj.duration_ticks = u32::MAX;
    let err = build_gmsf_grid_from_project(&proj, 1, u32::MAX).unwrap_err();
    assert!(err.contains("exceeding maximum"));

    let ok = build_gmsf_grid_from_project(&proj, 1, 16).unwrap();
    assert_eq!(ok.columns, 16);
    assert_eq!(ok.grid.len(), STAFF_ROWS);
}

#[test]
fn gmsu_repeat_playback_span_and_playhead_jump() {
    let mut proj = GMSUProject::new(480, 120.0);
    let st = 120u32;
    proj.events.push(GMSUEvent::new(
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
    ));
    proj.events.push(GMSUEvent::new(
        240,
        120,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        360,
        120,
        2,
        gms_core_public::registry::ID_REPEAT_END as i32,
        0,
        100,
        60,
        127,
        Some("other"),
        None,
    ));
    proj.duration_ticks = 480; // 4 cols -> 0, 1, 2, 3, 1, 2, 3 = 7 unrolled cols

    let (_, col_timeline, _) = try_unroll_gmsu_events(&proj, 0, None, Some(st)).unwrap();
    assert_eq!(col_timeline, vec![0, 1, 2, 3, 1, 2, 3]);
    let u_proj = build_unrolled_tempo_project(&proj, &col_timeline, st);
    // 7 steps * 0.125s = 0.875s (vs un-unrolled 4 * 0.125 = 0.5s)
    let (origin_sec, span_sec) =
        compute_unrolled_gmsu_span_sec(&u_proj, &col_timeline, st, 0, 3.0, false);
    assert!((origin_sec - 0.0).abs() < 1e-6);
    assert!((span_sec - 0.875).abs() < 1e-6);

    // At step 4 (0.5s), playhead should jump back to col 1 (tick 120), not tick 480!
    let tick_at_pass2 = resolve_gmsu_playhead_tick(&proj, Some(&u_proj), &col_timeline, st, 0.50);
    assert!((tick_at_pass2 - 120.0).abs() < 1.0);
}

#[test]
fn ppqn_change_rescales_ticks_and_bpm_updates_tempo_map() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events.push(GMSUEvent::new(
        480,
        240,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    let mut r0 = 480u32;
    let mut r1 = 960u32;
    let mut pinned = vec![(120u32, 360u32), (960u32, 1440u32)];
    let mut q_st = 120u32;
    let mut vp = SequencerViewportState::default();
    apply_song_settings_to_project(
        &mut proj,
        240,
        960,
        5,
        false,
        false,
        &mut r0,
        &mut r1,
        &mut pinned,
        &mut q_st,
        &mut vp,
    );

    assert_eq!(proj.ppqn, 960);
    assert_eq!(proj.bpm, 240);
    assert_eq!(proj.events[0].tick, 960);
    assert_eq!(proj.events[0].duration_ticks, 480);
    assert_eq!(r0, 960);
    assert_eq!(r1, 1920);
    assert_eq!(pinned, vec![(240u32, 720u32), (1920u32, 2880u32)]);
    assert_eq!(q_st, 240);
    // 960 ticks @ 960 PPQN & 240 BPM = 0.25s (half of 120 BPM's 0.5s)
    assert!((proj.tick_to_seconds(960.0) - 0.25).abs() < 1e-6);
}

#[test]
fn build_gmsf_grid_respects_floor_sustain_empty_repeats_and_repeat_protection() {
    let mut proj = GMSUProject::new(480, 120.0);
    let st = 120u32;
    // Note at tick 119: floor => col 0, round => col 1
    // Plus long note at col 0 dur=360 (3 steps), and repeat marker at (row 6, col 0)
    proj.events.push(GMSUEvent::new(
        0,
        120,
        2,
        ID_REPEAT_START as i32,
        6,
        100,
        60,
        127,
        Some("other"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        119,
        360,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        1080,
        120,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));

    let gmsf_floor = build_gmsf_grid_from_project_with_opts(
        &proj,
        st,
        10,
        "floor",
        "Hold 1 (Flat Sustain)",
        true,
    )
    .unwrap();
    // Repeat marker at (row 6, col 0) must stay Cell::Note(12), NOT packed into AudioGear!
    assert_eq!(gmsf_floor.grid[6][0], Cell::Note(ID_REPEAT_START));
    // Colliding musical note at (6, 0) was safely relocated to an AudioGear on another row in col 0 with slot=(1, 6)
    assert!(
        matches!(gmsf_floor.grid[0][0], Cell::AudioGear(g) if g.gear_data[0] == 1 && g.gear_data[1] == 6)
    );
    // Hold 1 sustain expanded to col 1 & col 2
    assert_eq!(gmsf_floor.grid[6][1], Cell::Note(1));
    assert_eq!(gmsf_floor.grid[6][2], Cell::Note(1));
    // Empty columns 3..9 (6 cols) compressed into 2 repeat columns, so total cols = 6 < 10
    assert!(gmsf_floor.columns < 10);
}

#[test]
fn replace_transpose_and_gear_nudge_keep_raw_midi_and_slots_consistent() {
    let mut proj = GMSUProject::new(480, 120.0);
    // Piano C4 (note_id=1, row=6 => MIDI 50+13=63)
    let piano_midi = proj.compute_raw_midi_for_cell(1, 6);
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        piano_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    // AudioGear with slot 0 = (1, 6)
    let mut gd = [0u8; 10];
    gd[0] = 1;
    gd[1] = 6;
    proj.events.push(GMSUEvent::new(
        120,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        100,
        63,
        127,
        Some("other"),
        Some(&gd),
    ));

    // Replace piano (1) -> bass (4): raw_midi must update to bass's MIDI (28 + 13 = 41)
    let (swapped, skipped) =
        reassign_project_instrument(&mut proj, "piano", "bass", false, false, false, 0, 0);
    assert_eq!(swapped, 1);
    assert_eq!(skipped, 0);
    assert_eq!(proj.events[0].note_id, 4);
    assert_eq!(
        proj.events[0].raw_midi,
        proj.compute_raw_midi_for_cell(4, 6)
    );

    // Out-of-range transpose (+48 semitones) must NOT corrupt raw_midi!
    let before_midi = proj.events[0].raw_midi;
    let moved_oob = transpose_project_events(&mut proj, 48, "ALL", false, 0, 0);
    assert_eq!(moved_oob, 0);
    assert_eq!(proj.events[0].raw_midi, before_midi);

    // In-range transpose (+2 semitones) updates both plain note and AudioGear slot
    let moved_ok = transpose_project_events(&mut proj, 2, "ALL", false, 0, 0);
    assert_eq!(moved_ok, 2);
    assert_eq!(proj.events[0].raw_midi, before_midi + 2);
    assert_eq!(proj.events[1].gear_data[1], 5); // row 6 -> row 5 (+2 semitones)

    // Vertical gear slot shift
    let shifted = shift_gear_data_rows(&proj.events[1].gear_data, -1);
    assert_eq!(shifted[1], 4);
}

#[test]
fn set_range_from_selected_notes_aligns_bounding_span_to_step_ticks() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.timing_panel.q_step_ticks = 0; // active_step_ticks == 120
    app.doc.project.events.push(GMSUEvent::new(
        150,
        60,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        300,
        200,
        0,
        1,
        7,
        100,
        62,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        960,
        120,
        0,
        1,
        8,
        100,
        64,
        127,
        Some("piano"),
        None,
    ));

    // No explicit selection: keeps existing range intact
    app.sel.range_start_tick = 120;
    app.sel.range_end_tick = 240;
    app.set_range_from_selected_notes();
    assert_eq!(
        (app.sel.range_start_tick, app.sel.range_end_tick),
        (120, 240)
    );

    // Single note selection: tick 150..210 -> step-aligned 120..240
    app.sel.selected_idx = Some(0);
    app.set_range_from_selected_notes();
    assert_eq!(
        (app.sel.range_start_tick, app.sel.range_end_tick),
        (120, 240)
    );

    // Multi-note selection: 150..(300+200=500) -> step-aligned 120..600
    app.sel.multi_indices = vec![0, 1];
    app.set_range_from_selected_notes();
    assert_eq!(
        (app.sel.range_start_tick, app.sel.range_end_tick),
        (120, 600)
    );
}

#[test]
fn active_compact_tick_ranges_resolves_full_single_and_pinned_modes() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.sel.range_start_tick = 240;
    app.sel.range_end_tick = 720;

    // 1. Disabled -> full song
    app.compact5.c5_selected_range_only = false;
    assert_eq!(app.active_compact_tick_ranges(), (None, None));

    // 2. Enabled with no pins and valid range -> single range
    app.compact5.c5_selected_range_only = true;
    assert_eq!(app.active_compact_tick_ranges(), (Some((240, 720)), None));

    // 3. Enabled with pinned ranges -> multi-range takes precedence
    app.compact5.c5_pinned_ranges = vec![(0, 240), (960, 1440)];
    assert_eq!(
        app.active_compact_tick_ranges(),
        (None, Some(vec![(0, 240), (960, 1440)]))
    );

    // 4. Undo/redo restores pinned ranges
    app.push_undo();
    app.compact5.c5_pinned_ranges.clear();
    assert_eq!(app.active_compact_tick_ranges(), (Some((240, 720)), None));
    app.undo();
    assert_eq!(app.compact5.c5_pinned_ranges, vec![(0, 240), (960, 1440)]);
    app.redo();
    assert!(app.compact5.c5_pinned_ranges.is_empty());

    // 5. Inverted/empty single range without pins -> full song fallback
    app.sel.range_end_tick = app.sel.range_start_tick;
    assert_eq!(app.active_compact_tick_ranges(), (None, None));
}

#[test]
fn compact_and_auto_sweep_requests_serialize_with_and_without_tick_ranges() {
    let base_compact = CompactRequest {
        gmsu_base64: "AAAA".to_string(),
        target: 100,
        max_passes: 5,
        max_loops: Some(4),
        max_subpasses: 2,
        balance_bias: 0.5,
        balance_mode: "dynamic".to_string(),
        tempo_mode: "uniform".to_string(),
        gap_mode: "rhythm_safe".to_string(),
        recalibrate_bpm: false,
        fallback_compaction: false,
        step_ticks: Some(120),
        output_format: "gmsu".to_string(),
        groove_strength: 0.0,
        swing: 0.5,
        humanize_ticks: 0,
        tick_range: None,
        tick_ranges: None,
    };
    let json_full = serde_json::to_value(&base_compact).unwrap();
    assert!(json_full.get("tick_range").is_none());
    assert!(json_full.get("tick_ranges").is_none());
    let roundtrip_full: CompactRequest = serde_json::from_value(json_full).unwrap();
    assert_eq!(roundtrip_full, base_compact);

    let mut single_compact = base_compact.clone();
    single_compact.tick_range = Some((240, 960));
    let json_single = serde_json::to_value(&single_compact).unwrap();
    assert_eq!(json_single["tick_range"], serde_json::json!([240, 960]));
    assert!(json_single.get("tick_ranges").is_none());
    let roundtrip_single: CompactRequest = serde_json::from_value(json_single).unwrap();
    assert_eq!(roundtrip_single, single_compact);

    let mut multi_compact = base_compact;
    multi_compact.tick_ranges = Some(vec![(0, 240), (720, 1200)]);
    let json_multi = serde_json::to_value(&multi_compact).unwrap();
    assert!(json_multi.get("tick_range").is_none());
    assert_eq!(
        json_multi["tick_ranges"],
        serde_json::json!([[0, 240], [720, 1200]])
    );
    let roundtrip_multi: CompactRequest = serde_json::from_value(json_multi).unwrap();
    assert_eq!(roundtrip_multi, multi_compact);

    let base_sweep = AutoSweepRequest {
        gmsu_base64: "AAAA".to_string(),
        target: 100,
        max_passes: 5,
        max_loops: 4,
        max_subpasses: 2,
        balance_bias: 0.5,
        balance_mode: None,
        step_ticks: Some(120),
        output_format: "gmsf".to_string(),
        groove_strength: 0.0,
        swing: 0.5,
        humanize_ticks: 0,
        strict_payoff_only: false,
        combo_configs: None,
        tick_range: None,
        tick_ranges: None,
    };
    let sweep_full = serde_json::to_value(&base_sweep).unwrap();
    assert!(sweep_full.get("balance_mode").is_none());
    assert!(sweep_full.get("tick_range").is_none());
    assert!(sweep_full.get("tick_ranges").is_none());
    let rt_sweep_full: AutoSweepRequest = serde_json::from_value(sweep_full).unwrap();
    assert_eq!(rt_sweep_full, base_sweep);

    let mut partial_sweep = base_sweep;
    partial_sweep.balance_mode = Some("manual".to_string());
    partial_sweep.tick_range = Some((480, 960));
    partial_sweep.tick_ranges = Some(vec![(480, 960), (1440, 1920)]);
    let sweep_partial = serde_json::to_value(&partial_sweep).unwrap();
    assert_eq!(sweep_partial["balance_mode"], serde_json::json!("manual"));
    assert_eq!(sweep_partial["tick_range"], serde_json::json!([480, 960]));
    assert_eq!(
        sweep_partial["tick_ranges"],
        serde_json::json!([[480, 960], [1440, 1920]])
    );
    let rt_sweep_partial: AutoSweepRequest = serde_json::from_value(sweep_partial).unwrap();
    assert_eq!(rt_sweep_partial, partial_sweep);
}

#[test]
fn reassign_instrument_preserves_triads_and_recomputes_raw_midi_without_pitch_remap() {
    let mut proj = GMSUProject::new(480, 120.0);
    // Natural (1), Sharp (2), Flat (3) piano + repeat marker
    let m_nat = proj.compute_raw_midi_for_cell(1, 6);
    let m_shp = proj.compute_raw_midi_for_cell(2, 7);
    let m_flt = proj.compute_raw_midi_for_cell(3, 5);
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        m_nat as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        120,
        120,
        0,
        2,
        7,
        100,
        m_shp as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        240,
        120,
        0,
        3,
        5,
        100,
        m_flt as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        360,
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

    let (reassigned, skipped) =
        reassign_project_instrument(&mut proj, "piano", "bass", false, true, false, 0, 0);
    assert_eq!((reassigned, skipped), (3, 0));
    assert_eq!(proj.events[0].note_id, 4);
    assert_eq!(proj.events[0].row_y, 6);
    assert_eq!(proj.events[0].key, "bass");
    assert_eq!(
        proj.events[0].raw_midi,
        proj.compute_raw_midi_for_cell(4, 6)
    );

    assert_eq!(proj.events[1].note_id, 5);
    assert_eq!(proj.events[1].row_y, 7);
    assert_eq!(proj.events[1].key, "bass");
    assert_eq!(
        proj.events[1].raw_midi,
        proj.compute_raw_midi_for_cell(5, 7)
    );

    assert_eq!(proj.events[2].note_id, 6);
    assert_eq!(proj.events[2].row_y, 5);
    assert_eq!(proj.events[2].key, "bass");
    assert_eq!(
        proj.events[2].raw_midi,
        proj.compute_raw_midi_for_cell(6, 5)
    );

    // Repeat marker untouched
    assert_eq!(proj.events[3].note_id, ID_REPEAT_START);
    assert_eq!(proj.events[3].cell_type, 2);
}

#[test]
fn reassign_instrument_with_pitch_remap_handles_oob_and_fold_octave() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.fold_octave = false;
    // Piano row 7 => semi=12 => raw_midi=62 (D4, white key).
    // Bass base=28 => range 28..=53, so MIDI 62 (rel=34) is OOB when !fold_octave.
    let m_oob = proj.compute_raw_midi_for_cell(1, 7); // 62
    assert_eq!(m_oob, 62);
    // Piano row 13 => semi=1 => raw_midi=51 (rel=23 in bass => Sharp Bass row 1).
    let m_in = proj.compute_raw_midi_for_cell(1, 13); // 51
    assert_eq!(m_in, 51);

    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        7,
        100,
        m_oob as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        120,
        120,
        0,
        1,
        13,
        100,
        m_in as i32,
        127,
        Some("piano"),
        None,
    ));

    let (reassigned, skipped) =
        reassign_project_instrument(&mut proj, "piano", "bass", true, true, false, 0, 0);
    assert_eq!((reassigned, skipped), (1, 1));
    // OOB event left completely untouched
    assert_eq!(proj.events[0].note_id, 1);
    assert_eq!(proj.events[0].row_y, 7);
    assert_eq!(proj.events[0].key, "piano");
    assert_eq!(proj.events[0].raw_midi, 62);
    // In-range event remapped to bass (rel=23 -> Sharp Bass id=5, row=1)
    assert_eq!(proj.events[1].note_id, 5);
    assert_eq!(proj.events[1].row_y, 1);
    assert_eq!(proj.events[1].key, "bass");

    // Now enable fold_octave: the remaining piano note (MIDI 62) folds into bass range (rel=34 -> 22 -> Natural Bass id=4, row=1).
    proj.fold_octave = true;
    let (reassigned2, skipped2) =
        reassign_project_instrument(&mut proj, "piano", "bass", true, true, false, 0, 0);
    assert_eq!((reassigned2, skipped2), (1, 0));
    assert_eq!(proj.events[0].note_id, 4);
    assert_eq!(proj.events[0].row_y, 1);
    assert_eq!(proj.events[0].key, "bass");
    assert_eq!(proj.events[0].raw_midi, 62);
}

#[test]
fn reassign_instrument_respects_selected_range_and_audio_gear_flag() {
    let mut proj = GMSUProject::new(480, 120.0);
    let p_midi = proj.compute_raw_midi_for_cell(1, 7); // 62
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        7,
        100,
        p_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        240,
        120,
        0,
        1,
        7,
        100,
        p_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    // AudioGear at tick 240 with slot 0 = piano (1, 7), slot 1 = bass (4, 8)
    let mut gd = [0u8; 10];
    gd[0] = 1;
    gd[1] = 7;
    gd[2] = 4;
    gd[3] = 8;
    proj.events.push(GMSUEvent::new(
        240,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        7,
        100,
        p_midi as i32,
        127,
        Some("audio_gear"),
        Some(&gd),
    ));

    // 1. Range [240..480) with include_gear = false: only plain note at tick 240 changes
    let (reassigned1, skipped1) =
        reassign_project_instrument(&mut proj, "piano", "guitar", false, false, true, 240, 480);
    assert_eq!((reassigned1, skipped1), (1, 0));
    assert_eq!(proj.events[0].key, "piano");
    assert_eq!(proj.events[1].key, "guitar");
    assert_eq!(proj.events[1].note_id, 20);
    assert_eq!(proj.events[2].gear_data[0], 1); // Gear slot untouched

    // 2. Include gear = true for "ALL" -> "violin" inside [240..480): updates plain guitar + both gear slots
    let (reassigned2, skipped2) =
        reassign_project_instrument(&mut proj, "ALL", "violin", false, true, true, 240, 480);
    assert_eq!((reassigned2, skipped2), (3, 0));
    assert_eq!(proj.events[0].key, "piano"); // outside range
    assert_eq!(proj.events[1].note_id, 23);
    assert_eq!(proj.events[1].key, "violin");
    assert_eq!(proj.events[2].gear_data[0], 23); // slot 0 -> Natural Violin
    assert_eq!(proj.events[2].gear_data[1], 7);
    assert_eq!(proj.events[2].gear_data[2], 23); // slot 1 -> Natural Violin
    assert_eq!(proj.events[2].gear_data[3], 8);
    assert_eq!(
        proj.events[2].raw_midi,
        proj.compute_raw_midi_for_cell(23, 7)
    );
}

#[test]
fn reassign_instrument_supports_single_id_targets_spooky_festive_and_drum() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.legacy_drums = false;
    let nat_midi = proj.compute_raw_midi_for_cell(1, 7); // 62 (rel=12 -> Natural row 7)
    let sharp_midi = proj.compute_raw_midi_for_cell(2, 13); // 52 (rel=2 -> Sharp only, not in spooky/festive)
    let kick_midi = 36i32; // DRUM_MIDI_NOTES[0] -> row 7 when !legacy_drums

    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        7,
        100,
        nat_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        120,
        120,
        0,
        2,
        13,
        100,
        sharp_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        240,
        120,
        0,
        4,
        3,
        100,
        kick_midi,
        127,
        Some("bass"),
        None,
    ));

    // 1. Reassign piano -> spooky with remap_pitch = true: natural note succeeds, sharp-only pitch is skipped_oob
    let (r_spooky, s_spooky) =
        reassign_project_instrument(&mut proj, "piano", "spooky", true, true, false, 0, 0);
    assert_eq!((r_spooky, s_spooky), (1, 1));
    assert_eq!(proj.events[0].note_id, 14);
    assert_eq!(proj.events[0].key, "spooky");
    assert_eq!(proj.events[1].note_id, 2); // skipped OOB, untouched

    // 2. Reassign piano -> festive with remap_pitch = false: maps sharp piano (2) -> festive (19) preserving row_y
    let (r_fest, s_fest) =
        reassign_project_instrument(&mut proj, "piano", "festive", false, true, false, 0, 0);
    assert_eq!((r_fest, s_fest), (1, 0));
    assert_eq!(proj.events[1].note_id, 19);
    assert_eq!(proj.events[1].row_y, 13);
    assert_eq!(proj.events[1].key, "festive");
    assert_eq!(
        proj.events[1].raw_midi,
        proj.compute_raw_midi_for_cell(19, 13)
    );

    // 3. Reassign bass (MIDI 36) -> drum with remap_pitch = true (DRUM_MIDI_NOTES[0] -> DRUM_ROWS_FIXED[0] = 7)
    let (r_drum, s_drum) =
        reassign_project_instrument(&mut proj, "bass", "drum", true, true, false, 0, 0);
    assert_eq!((r_drum, s_drum), (1, 0));
    assert_eq!(proj.events[2].note_id, 7);
    assert_eq!(proj.events[2].row_y, DRUM_ROWS_FIXED[0] as u8);
    assert_eq!(proj.events[2].key, "drum");

    // 4. Reassign ALL -> drum with remap_pitch = true & legacy_drums = true (non-drum MIDI falls back to row_y % 7)
    proj.legacy_drums = true;
    let (r_drum2, s_drum2) =
        reassign_project_instrument(&mut proj, "spooky", "drum", true, true, false, 0, 0);
    assert_eq!((r_drum2, s_drum2), (1, 0));
    assert_eq!(proj.events[0].note_id, 7);
    assert_eq!(proj.events[0].row_y, DRUM_ROWS_LEGACY_BUGGY[7 % 7] as u8);
    assert_eq!(proj.events[0].key, "drum");
}

#[test]
fn action_reassign_instrument_pushes_undo_only_when_mutating() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    let p_midi = app.doc.project.compute_raw_midi_for_cell(1, 7);
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        7,
        100,
        p_midi as i32,
        127,
        Some("piano"),
        None,
    ));
    assert_eq!(app.sel.undo_stack.len(), 0);

    // No matching "sax" notes -> no undo pushed
    app.transpose_panel.rep_from_key = "sax".to_string();
    app.transpose_panel.rep_to_key = "guitar".to_string();
    app.action_reassign_instrument();
    assert_eq!(app.sel.undo_stack.len(), 0);
    assert!(app.ui.status_text.contains("No matching"));

    // Matching "piano" -> "guitar" -> pushes undo and updates status
    app.transpose_panel.rep_from_key = "piano".to_string();
    app.transpose_panel.rep_to_key = "guitar".to_string();
    app.action_reassign_instrument();
    assert_eq!(app.sel.undo_stack.len(), 1);
    assert_eq!(app.doc.project.events[0].note_id, 20);
    assert_eq!(app.doc.project.events[0].key, "guitar");
    assert!(app.ui.status_text.contains("Reassigned 1 note(s)"));
}

#[test]
fn w1_total_project_cols_cache_tracks_mutations_and_q_step_ticks() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.duration_ticks = 960;
    app.timing_panel.q_step_ticks = 0; // active_step_ticks == 120 -> 8 cols
    app.sync_ui_from_project();

    assert_eq!(app.total_project_cols(), 8);
    assert!(app.doc.cols_cache_valid);
    assert_eq!(app.doc.cached_total_cols, 8);
    assert_eq!(app.doc.cached_step_ticks, 120);

    // Mutate events behind the cache's back: cached result stays 8 until invalidated
    app.doc.project.events.push(GMSUEvent::new(
        1440,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    assert_eq!(app.total_project_cols(), 8);

    // mark_project_mutated() invalidates and recomputes (1560 / 120 = 13 cols)
    app.mark_project_mutated();
    assert_eq!(app.total_project_cols(), 13);
    assert_eq!(app.note_panel.ui_total_cols, 13);
    assert_eq!(app.doc.cached_total_cols, 13);

    // Changing q_step_ticks invalidates via step_ticks mismatch (1560 / 60 = 26 cols)
    app.timing_panel.q_step_ticks = 60;
    assert_eq!(app.total_project_cols(), 26);
    assert_eq!(app.doc.cached_total_cols, 26);
    assert_eq!(app.doc.cached_step_ticks, 60);
}

#[test]
fn w6_lazy_drag_undo_and_delta_undo_redo_parity() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.duration_ticks = 960;
    app.tools.audition_on_click = false;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.step_ticks = 120;
    app.tools.vp.snap_step_ticks = 120;
    app.tools.tool = StudioTool::Select;

    let m0 = app.doc.project.compute_raw_midi_for_cell(1, 6);
    app.doc.project.events.push(GMSUEvent::new(
        240,
        240,
        0,
        1,
        6,
        100,
        m0 as i32,
        127,
        Some("piano"),
        None,
    ));
    app.sync_ui_from_project();
    app.ui.autosave_pending = false;

    let click_x = app.tools.vp.tick_to_x(260.0);
    let click_y = app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5;
    let local = Pos2::new(click_x, click_y);

    // 1. Select press + release without moving -> ZERO undo snapshot captured, autosave stays false
    app.handle_primary_press(local, local, 240, 6, Modifiers::NONE, 2.0);
    assert!(app.sel.pending_drag_undo.is_none());
    assert!(app.sel.undo_stack.is_empty());
    app.handle_primary_drag(local, local, 500.0, 2.0);
    assert!(app.sel.pending_drag_undo.is_none());
    app.finish_drag_op();
    assert!(app.sel.undo_stack.is_empty());
    assert!(!app.ui.autosave_pending);

    // 2. Select press + drag to +1 step, -2 rows -> lazily captures MoveEvents delta
    app.handle_primary_press(local, local, 240, 6, Modifiers::NONE, 2.0);
    assert!(app.sel.pending_drag_undo.is_none());
    let drag_x = app.tools.vp.tick_to_x(380.0);
    let drag_y = app.tools.vp.row_to_y(4) + app.tools.vp.row_height * 0.5;
    app.handle_primary_drag(
        Pos2::new(drag_x, drag_y),
        Pos2::new(drag_x, drag_y),
        500.0,
        2.0,
    );
    assert!(matches!(
        app.sel.pending_drag_undo,
        Some(UndoEntry::MoveEvents { .. })
    ));
    assert!(!app.ui.autosave_pending);
    app.finish_drag_op();
    assert!(app.ui.autosave_pending);
    assert_eq!(app.sel.undo_stack.len(), 1);
    assert_eq!(app.doc.project.events[0].tick, 360);
    assert_eq!(app.doc.project.events[0].row_y, 4);

    // Undo / Redo parity for MoveEvents
    app.undo();
    assert_eq!(app.doc.project.events[0].tick, 240);
    assert_eq!(app.doc.project.events[0].row_y, 6);
    assert_eq!(app.doc.project.events[0].raw_midi, m0);
    app.redo();
    assert_eq!(app.doc.project.events[0].tick, 360);
    assert_eq!(app.doc.project.events[0].row_y, 4);

    // 3. DrawNote -> TailEvents delta undo/redo restores duration_ticks & selection
    app.tools.tool = StudioTool::Draw;
    let draw_x = app.tools.vp.tick_to_x(1200.0);
    let draw_y = app.tools.vp.row_to_y(5) + app.tools.vp.row_height * 0.5;
    app.handle_primary_press(
        Pos2::new(draw_x, draw_y),
        Pos2::new(draw_x, draw_y),
        1200,
        5,
        Modifiers::NONE,
        2.0,
    );
    app.finish_drag_op();
    assert_eq!(app.doc.project.events.len(), 2);
    assert_eq!(app.doc.project.duration_ticks, 1320);
    app.undo();
    assert_eq!(app.doc.project.events.len(), 1);
    assert_eq!(app.doc.project.duration_ticks, 960);
    app.redo();
    assert_eq!(app.doc.project.events.len(), 2);
    assert_eq!(app.doc.project.duration_ticks, 1320);

    // 4. Resize & horizontal/vertical nudge delta parity
    app.sel.selected_idx = Some(0);
    app.sel.multi_indices = vec![0];
    app.action_adjust_duration(1, false);
    assert_eq!(app.doc.project.events[0].duration_ticks, 360);
    app.undo();
    assert_eq!(app.doc.project.events[0].duration_ticks, 240);
    app.redo();
    assert_eq!(app.doc.project.events[0].duration_ticks, 360);

    app.action_nudge_horizontal(2, false);
    assert_eq!(app.doc.project.events[0].tick, 600);
    app.undo();
    assert_eq!(app.doc.project.events[0].tick, 360);

    // 5. BatchErase (> 8 items) via action_smart_delete O(N) restore parity
    for i in 0..12u32 {
        app.doc.project.events.push(GMSUEvent::new(
            (i * 120) as i64,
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
    let total_before = app.doc.project.events.len();
    app.sel.multi_indices = (1..11).collect();
    app.sel.selected_idx = Some(1);
    let snapshot_before_del = app.doc.project.events.clone();
    app.action_smart_delete();
    assert_eq!(app.doc.project.events.len(), total_before - 10);
    app.undo();
    assert_eq!(app.doc.project.events, snapshot_before_del);
    assert_eq!(app.sel.multi_indices, (1..11).collect::<Vec<_>>());
    app.redo();
    assert_eq!(app.doc.project.events.len(), total_before - 10);
}

#[test]
fn w7_spatial_index_hit_test_and_marquee_parity_on_unsorted_overlapping_events() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.step_ticks = 120;
    app.tools.vp.pixels_per_col = 28.0;
    app.tools.vp.pixels_per_tick = 28.0 / 120.0;
    app.tools.vp.row_height = 28.0;

    // Populate > 256 events in deliberately unsorted tick order with overlapping durations
    for i in 0..300usize {
        let tick = ((299 - i) * 60) as u32;
        let row = (i % STAFF_ROWS) as u8;
        let dur = if i == 5 { 4800 } else { 120 };
        app.doc.project.events.push(GMSUEvent::new(
            tick as i64,
            dur,
            0,
            1,
            row as i32,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
    }
    // Insert duplicate overlapping notes on row 4 at tick 600: earlier idx 10 and topmost idx 301
    app.doc.project.events[10].tick = 600;
    app.doc.project.events[10].row_y = 4;
    app.doc.project.events[10].duration_ticks = 360;
    app.doc.project.events.push(GMSUEvent::new(
        600,
        240,
        0,
        1,
        4,
        100,
        62,
        127,
        Some("piano"),
        None,
    )); // idx 300
    app.doc.project.events.push(GMSUEvent::new(
        600,
        240,
        0,
        1,
        4,
        100,
        64,
        127,
        Some("piano"),
        None,
    )); // idx 301 (topmost)

    // Ensure event 5 (long note starting at tick (299-5)*60 = 17640? Put it at tick 0 on row 6!)
    app.doc.project.events[5].tick = 0;
    app.doc.project.events[5].row_y = 6;
    app.doc.project.events[5].duration_ticks = 4800;

    app.mark_project_mutated();
    app.sync_ui_from_project();

    // Brute-force reference matching existing reverse-scan semantics
    let brute_hit = |app_ref: &GmsWebStudioApp, pos: Pos2| -> Option<(usize, bool)> {
        let vp = &app_ref.tools.vp;
        let row = vp.y_to_row(pos.y);
        let st = vp.step_ticks.max(1);
        let x_pad = 4.0_f32;
        for (idx, ev) in app_ref.doc.project.events.iter().enumerate().rev() {
            if ev.row_y != row {
                continue;
            }
            let (x0, x1) = match vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let x0 = vp.tick_to_x(ev.tick as f32);
                    let x1 = vp
                        .tick_to_x(ev.tick.saturating_add(ev.duration_ticks.max(1)) as f32)
                        .max(x0 + 6.0);
                    (x0, x1)
                }
                SequencerViewMode::Gmsf => {
                    let c = (ev.tick as f64 / st as f64).round() as f32;
                    let x0 = vp.col_to_x(c);
                    (x0, x0 + vp.pixels_per_col)
                }
            };
            if pos.x >= x0 - x_pad && pos.x <= x1 + x_pad + 2.0 {
                let near_right = (x1 - pos.x).abs() <= 7.0 && (x1 - x0) >= 14.0;
                return Some((idx, near_right));
            }
        }
        None
    };

    // Check topmost overlapping note at (tick 600, row 4) returns idx 301
    let overlap_pos = Pos2::new(
        app.tools.vp.tick_to_x(640.0),
        app.tools.vp.row_to_y(4) + 14.0,
    );
    assert_eq!(app.hit_test_event(overlap_pos, 2.0).map(|x| x.0), Some(301));
    assert_eq!(
        app.hit_test_event(overlap_pos, 2.0),
        brute_hit(&app, overlap_pos)
    );

    // Check long-duration overlapping note at row 6 (tick 2400 inside 0..4800)
    let long_pos = Pos2::new(
        app.tools.vp.tick_to_x(2400.0),
        app.tools.vp.row_to_y(6) + 14.0,
    );
    assert_eq!(app.hit_test_event(long_pos, 2.0), brute_hit(&app, long_pos));

    // Check GMSF mode parity across grid samples
    app.tools.vp.view_mode = SequencerViewMode::Gmsf;
    for r in [0u8, 4, 6, 13] {
        for c in [0u32, 5, 10, 15] {
            let p = Pos2::new(
                app.tools.vp.col_to_x(c as f32) + 14.0,
                app.tools.vp.row_to_y(r) + 14.0,
            );
            assert_eq!(app.hit_test_event(p, 2.0), brute_hit(&app, p));
        }
    }

    // Check Marquee selection returns sorted, deduped multi_indices matching brute force
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    let m0 = Pos2::new(
        app.tools.vp.tick_to_x(400.0),
        app.tools.vp.row_to_y(2) + 4.0,
    );
    let m1 = Pos2::new(
        app.tools.vp.tick_to_x(1600.0),
        app.tools.vp.row_to_y(7) + 20.0,
    );
    app.sel.drag_op = super::DragOperation::Marquee {
        origin_local: m0,
        current_local: m0,
        base_indices: Vec::new(),
    };
    app.handle_primary_drag(m1, m1, 600.0, 2.0);
    let expected_marquee: Vec<usize> = app
        .doc
        .project
        .events
        .iter()
        .enumerate()
        .filter_map(|(idx, ev)| {
            let ey0 = app.tools.vp.row_to_y(ev.row_y);
            let ey1 = ey0 + app.tools.vp.row_height;
            let ex0 = app.tools.vp.tick_to_x(ev.tick as f32);
            let ex1 = app
                .tools
                .vp
                .tick_to_x(ev.tick.saturating_add(ev.duration_ticks) as f32);
            (ex1 >= m0.x && ex0 <= m1.x && ey1 >= m0.y && ey0 <= m1.y).then_some(idx)
        })
        .collect();
    assert_eq!(app.sel.multi_indices, expected_marquee);
    assert!(app.sel.multi_indices.windows(2).all(|w| w[0] < w[1]));

    // Check place_gmsf_cell_if_absent via spatial index (row 4, col 5 == tick 600 already has note_id=1)
    app.tools.active_note_id = 1;
    assert!(!app.place_gmsf_cell_if_absent(600, 4, false));
    assert!(app.place_gmsf_cell_if_absent(600, 1, false));
}

#[test]
fn handle_opened_bytes_rejects_oversized_gmsf_gmsu_and_json_without_mutation() {
    use gms_core_public::codecs::gmsf_io::{serialize_gmsf_project, GMSFProject};
    use gms_core_public::codecs::gmsu_io::serialize_gmsu_bytes;
    use gms_core_public::models::cells::AudioGearCell;

    let ctx = egui::Context::default();
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.current_path = "existing.gmsu".to_string();
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    let orig_epoch = app.doc.project_epoch;
    let orig_events = app.doc.project.events.clone();
    app.ui.autosave_pending = false;

    // 1a. .gmsf exceeding MAX_GMSF_CACHE_COLS (20_000) is rejected before gmsf_to_gmsu
    let cols_over = super::MAX_GMSF_CACHE_COLS + 1;
    let big_cols_gmsf = GMSFProject {
        ver: 1,
        magic: 0x0500,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: cols_over,
        rows: STAFF_ROWS,
        grid: vec![vec![Cell::Note(0); cols_over]; STAFF_ROWS],
        metadata: String::new(),
    };
    let gmsf_bytes = serialize_gmsf_project(&big_cols_gmsf).unwrap();
    app.handle_opened_bytes("too_wide.gmsf".to_string(), gmsf_bytes, &ctx);
    assert!(app.ui.status_text.contains("exceeds maximum"));
    assert_eq!(app.doc.current_path, "existing.gmsu");
    assert_eq!(app.doc.project_epoch, orig_epoch);
    assert_eq!(app.doc.project.events, orig_events);
    assert!(!app.ui.autosave_pending);

    // 1b. .gmsf within MAX_GMSF_CACHE_COLS whose lifted events exceed MAX_CLIENT_EVENTS (50_000)
    let packed_cols = 2_000usize;
    let gear = AudioGearCell::new(ID_AUDIO_GEAR, &[1, 0, 1, 1, 1, 2, 1, 3, 1, 4], 100);
    let mut dense_grid = vec![vec![Cell::Note(0); packed_cols]; STAFF_ROWS];
    for row in dense_grid.iter_mut().take(6) {
        for cell in row.iter_mut() {
            *cell = Cell::AudioGear(gear);
        }
    }
    // 2_000 * 6 * 5 = 60_000 > 50_000
    let dense_gmsf = GMSFProject {
        ver: 1,
        magic: 0x0500,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: packed_cols,
        rows: STAFF_ROWS,
        grid: dense_grid,
        metadata: String::new(),
    };
    let dense_bytes = serialize_gmsf_project(&dense_gmsf).unwrap();
    app.handle_opened_bytes("dense.gmsf".to_string(), dense_bytes, &ctx);
    assert!(app.ui.status_text.contains("exceeds maximum"));
    assert_eq!(app.doc.current_path, "existing.gmsu");
    assert_eq!(app.doc.project_epoch, orig_epoch);
    assert_eq!(app.doc.project.events, orig_events);
    assert!(!app.ui.autosave_pending);

    // 2. .gmsu exceeding MAX_CLIENT_EVENTS (50_000) is rejected without mutating doc
    let mut big_gmsu = GMSUProject::new(480, 120.0);
    big_gmsu
        .events
        .resize_with(super::MAX_CLIENT_EVENTS + 1, || {
            GMSUEvent::new(0, 120, 0, 1, 6, 100, 60, 127, Some("piano"), None)
        });
    let gmsu_bytes = serialize_gmsu_bytes(&big_gmsu);
    app.handle_opened_bytes("too_many.gmsu".to_string(), gmsu_bytes, &ctx);
    assert!(app.ui.status_text.contains("exceeds maximum"));
    assert_eq!(app.doc.current_path, "existing.gmsu");
    assert_eq!(app.doc.project_epoch, orig_epoch);
    assert_eq!(app.doc.project.events, orig_events);
    assert!(!app.ui.autosave_pending);

    // 3. Oversized .json settings file is rejected before UTF-8/JSON parsing
    let oversized_json = vec![0xFFu8; crate::storage::MAX_SETTINGS_JSON_BYTES + 1];
    app.handle_opened_bytes("bad_settings.json".to_string(), oversized_json, &ctx);
    assert!(app.ui.status_text.contains("exceeds maximum allowed size"));
    assert_eq!(app.doc.project_epoch, orig_epoch);
    assert!(!app.ui.autosave_pending);
}

#[test]
fn sustain_roll_dedup_merge_and_iteration_cap_prevent_dos() {
    // 1. Duplicate (onset_col, note_id, row_y) keeps the maximum sustain span
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 120 * 10;
    // Shorter duplicate first (span 2 steps), longer duplicate second (span 6 steps)
    proj.events.push(GMSUEvent::new(
        0,
        240,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        0,
        720,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    let gmsf =
        build_gmsf_grid_from_project_with_opts(&proj, 120, 10, "round", "hold_1", false).unwrap();
    assert_ne!(gmsf.grid[6][0].id(), 0, "expected onset at col 0");
    for (col, cell) in gmsf.grid[6].iter().enumerate().take(6).skip(1) {
        assert_eq!(cell.id(), 1, "expected sustained note at col {col}");
    }
    assert_eq!(gmsf.grid[6][6].id(), 0);

    // 2. Staggered overlapping spans on the same (note_id, row_y) with decay_1
    let mut staggered = GMSUProject::new(480, 120.0);
    staggered.duration_ticks = 120 * 12;
    staggered.events.push(GMSUEvent::new(
        0,
        480,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    )); // onset col 0, covers 1..4
    staggered.events.push(GMSUEvent::new(
        240,
        720,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    )); // onset col 2, covers 3..8
    let dec =
        build_gmsf_grid_from_project_with_opts(&staggered, 120, 12, "round", "decay_1", false)
            .unwrap();
    for (col, cell) in dec.grid[6].iter().enumerate().take(8) {
        assert_ne!(cell.id(), 0, "col {col} should be populated");
    }
    assert_eq!(dec.grid[6][8].id(), 0);

    // 3. Adversarial 50,000 events with max duration across MAX_GMSF_CACHE_COLS finishes quickly
    let mut evil = GMSUProject::new(480, 120.0);
    evil.duration_ticks = super::MAX_GMSF_CACHE_COLS as u32;
    evil.events.reserve(super::MAX_CLIENT_EVENTS);
    for i in 0..super::MAX_CLIENT_EVENTS {
        let tick = (i % super::MAX_GMSF_CACHE_COLS) as i64;
        let row = (i % STAFF_ROWS) as i32;
        evil.events.push(GMSUEvent::new(
            tick,
            u32::MAX as i64,
            0,
            1,
            row,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
    }
    let out = build_gmsf_grid_from_project_with_opts(
        &evil,
        1,
        super::MAX_GMSF_CACHE_COLS as u32,
        "round",
        "hold_1",
        false,
    )
    .unwrap();
    assert_eq!(out.columns, super::MAX_GMSF_CACHE_COLS);
}

#[test]
fn viewport_hit_test_and_marquee_survive_extreme_scroll_without_panic() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    for i in 0..300usize {
        app.doc.project.events.push(GMSUEvent::new(
            (i * 120) as i64,
            120,
            0,
            1,
            (i % STAFF_ROWS) as i32,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
    }
    app.mark_project_mutated();

    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.tools.vp.pixels_per_tick = 0.01;
    // Scroll far beyond u32::MAX so vp.x_to_tick(...) exceeds u32::MAX as i64
    app.tools.vp.scroll_x_units = (u32::MAX as f32) * 4.0;

    let pos = Pos2::new(100.0, app.tools.vp.row_to_y(0) + 10.0);
    assert!(app.hit_test_event(pos, 2.0).is_none());

    let m0 = Pos2::new(100.0, app.tools.vp.row_to_y(0) + 4.0);
    let m1 = Pos2::new(300.0, app.tools.vp.row_to_y(5) + 12.0);
    app.sel.drag_op = super::DragOperation::Marquee {
        origin_local: m0,
        current_local: m0,
        base_indices: Vec::new(),
    };
    app.handle_primary_drag(m1, m1, 600.0, 2.0);
    assert!(app.sel.multi_indices.is_empty());
}

#[test]
fn toggle_view_mode_persists_default_view_mode_and_initial_state_respects_setting() {
    let mut app = GmsWebStudioApp::new_for_test();
    assert_eq!(app.settings.ui.default_view_mode, "gmsu");
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsu);

    app.toggle_view_mode();
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsf);
    assert_eq!(app.settings.ui.default_view_mode, "gmsf");
    assert_eq!(
        app.ui.status_text,
        "Switched to 14-Row Quantized Sheet (.GMSF)"
    );

    app.toggle_view_mode();
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsu);
    assert_eq!(app.settings.ui.default_view_mode, "gmsu");
    assert_eq!(
        app.ui.status_text,
        "Switched to Unquantized Piano Roll (.GMSU)"
    );

    let mut gmsf_settings = gms_core_public::settings::AppSettings::default();
    gmsf_settings.ui.default_view_mode = "gmsf".to_string();
    gmsf_settings.validate();
    let app_gmsf = GmsWebStudioApp::build_initial_state(
        gmsf_settings.clone(),
        crate::api::ApiClient::default(),
        crate::web_audio::WebAudioEngine::new(gmsf_settings.audio.sample_rate),
        std::sync::Arc::from("Test"),
        egui::Context::default(),
    );
    assert_eq!(app_gmsf.tools.vp.view_mode, SequencerViewMode::Gmsf);
    assert_eq!(app_gmsf.settings.ui.default_view_mode, "gmsf");
}

#[test]
fn format_gear_slot_and_row_labels_render_cleanly() {
    assert_eq!(format_gear_slot_label(0), "Empty");
    assert_eq!(format_gear_slot_label(8), "Empty");
    assert_eq!(format_gear_slot_label(ID_AUDIO_GEAR), "Empty");
    assert_eq!(format_gear_slot_label(ID_REPEAT_START), "Empty");
    assert_eq!(format_gear_slot_label(1), "Piano");
    assert_eq!(format_gear_slot_label(2), "Sharp Piano");
    assert_eq!(format_gear_slot_label(3), "Flat Piano");
    assert_eq!(format_gear_slot_label(7), "Drum");

    assert_eq!(format_gear_row_label(0, 6, false), "—");
    assert_eq!(format_gear_row_label(ID_AUDIO_GEAR, 6, false), "—");
    assert_eq!(format_gear_row_label(1, 0, false), "0: B");
    assert_eq!(format_gear_row_label(1, 6, false), "6: C");
    assert_eq!(format_gear_row_label(2, 6, false), "6: C#");
    assert_eq!(format_gear_row_label(3, 6, false), "6: Cb");
    assert_eq!(format_gear_row_label(1, 99, false), "13: c");
    assert_eq!(format_gear_row_label(7, 0, false), "0: Kick");
    assert_eq!(format_gear_row_label(7, 6, false), "6: Crash");
    assert_eq!(format_gear_row_label(7, 7, false), "7: Kick");
    assert_eq!(format_gear_row_label(7, 13, false), "13: Crash");
    assert_eq!(format_gear_row_label(7, 7, true), "7: Crash");
    assert_eq!(format_gear_row_label(7, 13, true), "13: Kick");

    assert_eq!(format_cursor_drum_label(6, false), "-");
    assert_eq!(format_cursor_drum_label(7, false), "Kick");
    assert_eq!(format_cursor_drum_label(13, false), "Crash");
    assert_eq!(format_cursor_drum_label(7, true), "Crash");
    assert_eq!(format_cursor_drum_label(13, true), "Kick");
}

#[test]
fn action_save_gear_slots_saves_musical_slots_strips_invalid_updates_raw_midi_and_pushes_undo() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.sel.selected_idx = Some(0);
    app.note_panel.gear_slots = [
        (1, 6),             // valid Piano row 6
        (ID_AUDIO_GEAR, 3), // non-musical -> stripped to (0, 0)
        (8, 2),             // Blank -> stripped to (0, 0)
        (21, 99),           // Sharp Guitar, row clamped to 13
        (0, 5),             // Empty -> (0, 0)
    ];
    app.note_panel.gear_vol = 88;

    assert!(app.sel.undo_stack.is_empty());
    app.action_save_gear_slots();

    assert_eq!(app.sel.undo_stack.len(), 1);
    let ev = &app.doc.project.events[0];
    assert_eq!(ev.cell_type, 1);
    assert_eq!(ev.note_id, ID_AUDIO_GEAR);
    assert_eq!(ev.key.as_ref(), "audio_gear");
    assert_eq!(ev.vol_pct, 88);
    assert_eq!(ev.gear_data, [1, 6, 0, 0, 0, 0, 21, 13, 0, 0]);
    assert_eq!(ev.raw_midi, app.doc.project.compute_raw_midi_for_cell(1, 6));
    assert_eq!(app.note_panel.gear_slots[1], (0, 0));
    assert_eq!(app.note_panel.gear_slots[2], (0, 0));
    assert_eq!(app.note_panel.gear_slots[3], (21, 13));
    assert_eq!(app.note_panel.gear_slots[4], (0, 0));
    assert_eq!(app.ui.status_text, "Saved 5-slot AudioGear rack.");
}

#[test]
fn gmsf_compressed_empty_repeats_maps_hit_test_draw_marquee_and_erase_coordinates() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    let st = 120u32;
    app.timing_panel.q_step_ticks = st;
    app.timing_panel.q_empty_repeats = true;
    // Notes at source col 0 (tick 0) and source col 10 (tick 1200) on row 6.
    // Source cols 1..10 are 9 empty columns -> 8 collapsed into 2 synthetic repeat cols (1, 2),
    // 1 leftover empty col (rendered col 3 -> source col 9), then note 2 at rendered col 4 -> source col 10.
    app.doc.project.events.push(GMSUEvent::new(
        0,
        st as i64,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        (10 * st) as i64,
        st as i64,
        0,
        1,
        6,
        100,
        62,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.duration_ticks = 11 * st;
    app.mark_project_mutated();
    app.sync_ui_from_project();

    app.tools.vp.view_mode = SequencerViewMode::Gmsf;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.tools.vp.pixels_per_col = 28.0;
    app.tools.vp.scroll_x_units = 0.0;
    app.tools.vp.scroll_y_px = 0.0;

    let render_data = app.build_render_data();
    let piano_cells: Vec<u32> = render_data
        .gmsf_cells
        .iter()
        .filter(|c| {
            c.row_y == 6
                && matches!(
                    c.kind,
                    gms_renderer::sequencer::RenderEventKind::Note { note_id: 1, .. }
                )
        })
        .map(|c| c.col)
        .collect();
    assert_eq!(
        piano_cells,
        vec![0, 4],
        "col 10 should render at compressed col 4"
    );

    let col_map = app
        .doc
        .gmsf_col_map
        .as_ref()
        .expect("compressed column map should be populated");
    assert_eq!(
        col_map.compressed_to_source_col,
        vec![Some(0), None, None, Some(9), Some(10)]
    );
    assert_eq!(col_map.source_to_compressed(0), 0);
    assert_eq!(col_map.source_to_compressed(10), 4);
    assert_eq!(col_map.compressed_to_source(5), Some(11));
    assert_eq!(col_map.compressed_range_to_source_bounds(4, 4), (10, 10));

    let vp_snap = app.tools.vp.clone();
    let y_row6 = vp_snap.row_to_y(6) + vp_snap.row_height * 0.5;
    let x_for_col = |c: u32| vp_snap.col_to_x(c as f32) + vp_snap.pixels_per_col * 0.5;

    // 1. Hit-testing at rendered col 0 and rendered col 4 lands on exact events 0 and 1.
    assert_eq!(
        app.hit_test_event(Pos2::new(x_for_col(0), y_row6), 2.0),
        Some((0, false))
    );
    assert_eq!(
        app.hit_test_event(Pos2::new(x_for_col(4), y_row6), 2.0),
        Some((1, false))
    );
    // Uncompressed col 10 and synthetic repeat cols 1..=2 do not hit any event.
    assert_eq!(
        app.hit_test_event(Pos2::new(x_for_col(10), y_row6), 2.0),
        None
    );
    assert_eq!(
        app.hit_test_event(Pos2::new(x_for_col(1), y_row6), 2.0),
        None
    );
    assert_eq!(
        app.hit_test_event(Pos2::new(x_for_col(2), y_row6), 2.0),
        None
    );

    // 2. Marquee over rendered col 4 selects event 1.
    let m0 = Pos2::new(
        app.tools.vp.col_to_x(4.0) + 2.0,
        app.tools.vp.row_to_y(6) + 2.0,
    );
    let m1 = Pos2::new(
        app.tools.vp.col_to_x(4.0) + app.tools.vp.pixels_per_col - 2.0,
        app.tools.vp.row_to_y(6) + app.tools.vp.row_height - 2.0,
    );
    app.sel.drag_op = super::DragOperation::Marquee {
        origin_local: m0,
        current_local: m0,
        base_indices: Vec::new(),
    };
    app.handle_primary_drag(m1, m1, 600.0, 2.0);
    assert_eq!(app.sel.multi_indices, vec![1]);
    app.finish_drag_op();

    // 3. Drawing on synthetic repeat cols 1 and 2 is safely ignored.
    app.tools.tool = StudioTool::Draw;
    app.tools.active_note_id = 1;
    let before_count = app.doc.project.events.len();
    for synth_col in [1u32, 2u32] {
        let p = Pos2::new(x_for_col(synth_col), y_row6);
        app.handle_primary_press(p, p, 0, 6, Modifiers::NONE, 2.0);
        app.finish_drag_op();
    }
    assert_eq!(
        app.doc.project.events.len(),
        before_count,
        "synthetic repeat columns must ignore draw clicks"
    );

    // 4. Drawing on real compressed col 3 (maps to source col 9) places a note at tick 9 * st.
    let p_col3 = Pos2::new(x_for_col(3), y_row6);
    app.handle_primary_press(p_col3, p_col3, 0, 6, Modifiers::NONE, 2.0);
    app.finish_drag_op();
    assert_eq!(app.doc.project.events.len(), before_count + 1);
    assert_eq!(app.doc.project.events.last().unwrap().tick, 9 * st);

    // 5. Erasing at rendered col 4 (source col 10) removes the tick 1200 event.
    // (Note: placing at source col 9 still leaves cols 1..9 = 8 empty cols -> 2 synthetic cols,
    // so source col 9 is rendered at col 3 and source col 10 is still rendered at col 4.)
    let erased = app.erase_event_at(Pos2::new(x_for_col(4), y_row6), 2.0, false);
    assert!(erased.is_some());
    assert_eq!(erased.unwrap().1.tick, 10 * st);
}

#[test]
fn gmsf_compressed_empty_repeats_spatial_index_hits_events_after_rest() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    let st = 120u32;
    app.timing_panel.q_step_ticks = st;
    app.timing_panel.q_empty_repeats = true;

    // Populate > SPATIAL_INDEX_THRESHOLD (256) events in cols 0..30, leave cols 30..40 empty,
    // then place a target event at source col 40 on row 6.
    for i in 0..270usize {
        app.doc.project.events.push(GMSUEvent::new(
            ((i % 30) as u32 * st) as i64,
            st as i64,
            0,
            1,
            (i % STAFF_ROWS) as i32,
            100,
            60,
            127,
            Some("piano"),
            None,
        ));
    }
    let target_idx = app.doc.project.events.len();
    app.doc.project.events.push(GMSUEvent::new(
        (40 * st) as i64,
        st as i64,
        0,
        1,
        6,
        100,
        64,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.duration_ticks = 41 * st;
    app.mark_project_mutated();
    app.sync_ui_from_project();

    app.tools.vp.view_mode = SequencerViewMode::Gmsf;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.tools.vp.pixels_per_col = 28.0;
    app.tools.vp.scroll_x_units = 0.0;
    app.tools.vp.scroll_y_px = 0.0;

    let _ = app.build_render_data();
    let rendered_col = app
        .doc
        .gmsf_col_map
        .as_ref()
        .unwrap()
        .source_to_compressed(40) as u32;
    assert!(
        rendered_col < 40,
        "10 empty cols should compress col 40 to < 40 (got {rendered_col})"
    );

    let y_row6 = app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5;
    let x_target = app.tools.vp.col_to_x(rendered_col as f32) + app.tools.vp.pixels_per_col * 0.5;
    assert_eq!(
        app.hit_test_event(Pos2::new(x_target, y_row6), 2.0),
        Some((target_idx, false))
    );
}

#[test]
fn shift_click_deselect_updates_selected_idx_and_skips_drag() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        240,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.tools.tool = StudioTool::Select;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.tools.vp.scroll_x_units = 0.0;
    app.tools.vp.scroll_y_px = 0.0;

    app.sel.multi_indices = vec![0, 1];
    app.sel.selected_idx = Some(1);

    let y = app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5;
    let x1 = app.tools.vp.tick_to_x(260.0);
    let p1 = Pos2::new(x1, y);
    app.handle_primary_press(p1, p1, 240, 6, Modifiers::SHIFT, 2.0);

    assert_eq!(app.sel.multi_indices, vec![0]);
    assert_eq!(app.sel.selected_idx, Some(0));
    assert!(matches!(app.sel.drag_op, super::DragOperation::None));
}

#[test]
fn cancel_accidental_touch_drag_rolls_back_gmsf_paint_and_erase() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.duration_ticks = 480;
    let ev0 = GMSUEvent::new(0, 120, 0, 1, 6, 100, 63, 127, Some("piano"), None);
    let ev1 = GMSUEvent::new(120, 120, 0, 1, 5, 100, 64, 127, Some("piano"), None);
    app.doc.project.events = vec![ev0.clone(), ev1.clone()];
    app.sel.selected_idx = Some(0);
    app.sel.multi_indices = vec![0];

    // Simulate DrawGmsfPaint adding an event and extending duration
    app.sel.drag_op = super::DragOperation::DrawGmsfPaint {
        last_cell: Some((4, 5)),
        start_idx: 2,
        prev_duration_ticks: 480,
        prev_selected_idx: Some(0),
        prev_multi_indices: vec![0],
    };
    app.doc.project.events.push(GMSUEvent::new(
        600,
        120,
        0,
        1,
        4,
        100,
        65,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.duration_ticks = 720;
    app.sel.selected_idx = Some(2);
    app.sel.multi_indices = vec![2];

    app.cancel_accidental_touch_drag(1.0);
    assert_eq!(app.doc.project.events.len(), 2);
    assert_eq!(app.doc.project.duration_ticks, 480);
    assert_eq!(app.sel.selected_idx, Some(0));
    assert_eq!(app.sel.multi_indices, vec![0]);

    // Simulate EraseNotes removing ev1 then ev0
    let removed1 = (1, app.doc.project.events.remove(1));
    let removed0 = (0, app.doc.project.events.remove(0));
    app.sel.selected_idx = None;
    app.sel.multi_indices.clear();
    app.sel.drag_op = super::DragOperation::EraseNotes {
        erased_any: true,
        steps: vec![removed1, removed0],
        prev_selected_idx: Some(0),
        prev_multi_indices: vec![0],
    };

    app.cancel_accidental_touch_drag(2.0);
    assert_eq!(app.doc.project.events.len(), 2);
    assert_eq!(app.doc.project.events[0].tick, ev0.tick);
    assert_eq!(app.doc.project.events[1].tick, ev1.tick);
    assert_eq!(app.sel.selected_idx, Some(0));
    assert_eq!(app.sel.multi_indices, vec![0]);
}

#[test]
fn place_note_into_grid_column_preserves_max_volume_and_ignores_full_gear() {
    use super::projection::place_note_into_grid_column;
    use gms_core_public::models::cells::AudioGearCell;

    let mut grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
    grid[3][0] = Cell::Note(1); // implicit volume 100
    place_note_into_grid_column(&mut grid, ID_AUDIO_GEAR, 0, 3, 4, 60, false);
    match grid[3][0] {
        Cell::AudioGear(g) => {
            assert_eq!(g.volume, 100);
            assert_eq!(g.gear_data[0], 1);
            assert_eq!(g.gear_data[2], 4);
        }
        other => panic!("expected AudioGear, got {other:?}"),
    }

    // Fill all 5 slots with volume 85, then attempt to add a 6th note with volume 40.
    let full_gd = [1, 3, 4, 3, 5, 3, 6, 3, 8, 3];
    let full_gear = AudioGearCell::new(ID_AUDIO_GEAR, &full_gd, 85);
    grid[4][1] = Cell::AudioGear(full_gear);
    place_note_into_grid_column(&mut grid, ID_AUDIO_GEAR, 1, 4, 9, 40, false);
    assert_eq!(grid[4][1], Cell::AudioGear(full_gear));
}

#[test]
fn apply_settings_invalidates_gmsf_cache_and_refreshes_ui_total_cols() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.duration_ticks = 960;
    app.timing_panel.q_step_ticks = 120;
    app.mark_project_mutated();
    let _ = app.ensure_gmsf_cache().unwrap();
    assert!(!app.doc.gmsf_dirty);
    assert_eq!(app.note_panel.ui_total_cols, 8);

    let mut new_settings = app.settings.clone();
    new_settings.quantizer.step_ticks = 240;
    app.apply_settings(new_settings, &egui::Context::default());

    assert!(app.doc.gmsf_dirty);
    assert!(app.doc.gmsf_col_map.is_none());
    assert_eq!(app.doc.cached_step_ticks, 240);
    assert_eq!(app.doc.cached_total_cols, 4);
    assert_eq!(app.note_panel.ui_total_cols, 4);
}

#[test]
fn toggle_view_mode_clears_playhead_and_midi_import_resets_ui_state() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.tools.vp.playhead_unit = Some(120.0);
    app.toggle_view_mode();
    assert!(app.tools.vp.playhead_unit.is_none());

    app.timing_panel.q_step_ticks = 240;
    app.sel.selected_gmsf_cell = Some((2, 5));
    app.sel.multi_gmsf_cells = vec![(2, 5)];
    app.tools.vp.current_page = 3;
    app.tools.vp.scroll_x_units = 42.0;

    let mut imported = GMSUProject::new(480, 140.0);
    imported.duration_ticks = 960;
    app.apply_imported_midi_project("demo.mid".to_string(), imported);

    assert_eq!(app.timing_panel.q_step_ticks, 0);
    assert_eq!(app.sel.selected_gmsf_cell, None);
    assert!(app.sel.multi_gmsf_cells.is_empty());
    assert!(app.compact5.c5_leaderboard.is_empty());
    assert_eq!(app.tools.vp.current_page, 0);
    assert_eq!(app.tools.vp.scroll_x_units, 0.0);
    assert_eq!(app.sel.range_start_tick, 0);
    assert_eq!(app.sel.range_end_tick, 960);
}

#[test]
fn apply_compacted_gmsf_stops_playhead_and_resets_step_pins_and_selection() {
    use gms_core_public::codecs::gmsf_io::GMSFProject;

    let mut app = GmsWebStudioApp::new_for_test();
    app.tools.vp.playhead_unit = Some(60.0);
    app.timing_panel.q_step_ticks = 240;
    app.compact5.c5_pinned_ranges = vec![(0, 480)];
    app.sel.selected_gmsf_cell = Some((3, 2));
    app.sel.multi_gmsf_cells = vec![(3, 2), (4, 3)];

    let mut gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 4,
        rows: STAFF_ROWS,
        grid: vec![vec![Cell::Note(0); 4]; STAFF_ROWS],
        metadata: String::new(),
    };
    gmsf.grid[6][0] = Cell::Note(1);
    app.apply_compacted_gmsf(gmsf);

    assert!(app.tools.vp.playhead_unit.is_none());
    assert_eq!(app.timing_panel.q_step_ticks, 0);
    assert!(app.compact5.c5_pinned_ranges.is_empty());
    assert_eq!(app.sel.selected_gmsf_cell, None);
    assert!(app.sel.multi_gmsf_cells.is_empty());
    assert!(!app.doc.gmsf_dirty);
    assert!(app.doc.gmsf_cache.is_some());
}

#[test]
fn vol_pct_to_midi_vel_survives_remap_all_pitches_roundtrip() {
    use gms_core_public::vol_pct_to_midi_vel;

    let mut proj = GMSUProject::new(480, 120.0);
    proj.vel_tolerance = 0;
    for v in 1u8..=100u8 {
        let mut ev = GMSUEvent::new(
            (v as i64) * 120,
            120,
            0,
            1,
            6,
            v as i32,
            60,
            127,
            Some("piano"),
            None,
        );
        ev.raw_eff_vel = vol_pct_to_midi_vel(ev.vol_pct);
        proj.events.push(ev);
    }

    let dropped = proj.remap_all_pitches("keep");
    assert_eq!(dropped, 0);
    for (idx, ev) in proj.events.iter().enumerate() {
        let expected = (idx + 1) as u8;
        assert_eq!(
            ev.vol_pct, expected,
            "volume {expected}% should not revert on remap_all_pitches"
        );
    }
}

#[test]
fn shift_marquee_preserves_and_merges_base_indices() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        240,
        120,
        0,
        1,
        4,
        100,
        64,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        480,
        120,
        0,
        1,
        2,
        100,
        67,
        127,
        Some("piano"),
        None,
    ));
    app.tools.tool = StudioTool::Select;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.tools.vp.scroll_x_units = 0.0;
    app.tools.vp.scroll_y_px = 0.0;

    // Pre-select event 0 and start Shift+Marquee in empty space around tick 450, row 1..3.
    app.sel.multi_indices = vec![0];
    app.sel.selected_idx = Some(0);
    let m0 = Pos2::new(
        app.tools.vp.tick_to_x(450.0),
        app.tools.vp.row_to_y(1) + 4.0,
    );
    app.handle_primary_press(m0, m0, 450, 1, Modifiers::SHIFT, 2.0);
    assert!(matches!(
        app.sel.drag_op,
        super::DragOperation::Marquee { ref base_indices, .. } if base_indices == &vec![0]
    ));

    // Drag marquee across event 2 (tick 480..600, row 2) -> selection merges [0, 2].
    let m1 = Pos2::new(
        app.tools.vp.tick_to_x(620.0),
        app.tools.vp.row_to_y(2) + 20.0,
    );
    app.handle_primary_drag(m1, m1, 600.0, 2.0);
    assert_eq!(app.sel.multi_indices, vec![0, 2]);
    assert_eq!(app.sel.selected_idx, Some(0));
    app.finish_drag_op();

    // Non-shift marquee on empty space clears prior selection.
    let m2 = Pos2::new(
        app.tools.vp.tick_to_x(900.0),
        app.tools.vp.row_to_y(0) + 4.0,
    );
    app.handle_primary_press(m2, m2, 900, 0, Modifiers::NONE, 2.0);
    assert!(app.sel.multi_indices.is_empty());
    assert_eq!(app.sel.selected_idx, None);
}

#[test]
fn place_gmsf_cell_if_absent_enforces_max_client_events() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc
        .project
        .events
        .resize_with(super::MAX_CLIENT_EVENTS, || {
            GMSUEvent::new(0, 120, 0, 1, 6, 100, 60, 127, Some("piano"), None)
        });
    app.tools.active_note_id = 1;

    assert!(!app.place_gmsf_cell_if_absent(1200, 2, true));
    assert_eq!(app.doc.project.events.len(), super::MAX_CLIENT_EVENTS);
    assert!(app.ui.status_text.contains("note limit reached"));
}

#[test]
fn keyboard_shortcuts_ignored_while_drag_operation_active() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        60,
        127,
        Some("piano"),
        None,
    ));
    app.sel.selected_idx = Some(0);
    app.sel.multi_indices = vec![0];
    app.sel.drag_op = super::DragOperation::MoveNotes {
        orig_positions: vec![(0, 0, 6, [0u8; 10])],
        start_tick: 0,
        start_row: 6,
        last_applied_dt: 0,
        last_applied_dr: 0,
        moved: false,
    };

    let ctx = egui::Context::default();
    let del_input = || egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };

    let _ = ctx.run(del_input(), |ctx| {
        app.handle_keyboard_shortcuts(ctx);
    });
    assert_eq!(
        app.doc.project.events.len(),
        1,
        "Delete must not mutate events mid-drag"
    );

    app.sel.drag_op = super::DragOperation::None;
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            app.handle_keyboard_shortcuts(ctx);
        },
    );
    let _ = ctx.run(del_input(), |ctx| {
        app.handle_keyboard_shortcuts(ctx);
    });
    assert!(
        app.doc.project.events.is_empty(),
        "Delete should remove selected event once drag finishes"
    );
}

#[test]
fn pass2_audiogear_merges_occupied_cell_instead_of_clobbering() {
    let mut proj = GMSUProject::new(480, 120.0);
    let st = 120u32;
    // Plain note at col 0, row 6 (piano)
    proj.events.push(GMSUEvent::new(
        0,
        st as i64,
        0,
        1,
        6,
        90,
        60,
        114,
        Some("piano"),
        None,
    ));
    // AudioGear event also quantized to col 0, row 6 containing (note_id=4, row=6) and (note_id=5, row=3)
    proj.events.push(GMSUEvent::new(
        0,
        st as i64,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        80,
        60,
        102,
        Some("audio_gear"),
        Some(&[4, 6, 5, 3, 0, 0, 0, 0, 0, 0]),
    ));
    proj.duration_ticks = st;

    let gmsf = build_gmsf_grid_from_project(&proj, st, 2).unwrap();
    match gmsf.grid[6][0] {
        Cell::AudioGear(g) => {
            assert_eq!(g.volume, 90);
            assert_eq!(g.gear_data[0], 1);
            assert_eq!(g.gear_data[1], 6);
            assert_eq!(g.gear_data[2], 4);
            assert_eq!(g.gear_data[3], 6);
        }
        other => panic!("expected merged AudioGear at (6, 0), got {other:?}"),
    }
    match gmsf.grid[3][0] {
        Cell::AudioGear(g) => {
            assert_eq!(g.volume, 80);
            assert_eq!(g.gear_data[0], 5);
            assert_eq!(g.gear_data[1], 3);
        }
        other => panic!("expected AudioGear sub-slot at (3, 0), got {other:?}"),
    }
}

#[test]
fn action_save_gear_slots_updates_raw_eff_vel() {
    use gms_core_public::vol_pct_to_midi_vel;

    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.vel_tolerance = 0;
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.sel.selected_idx = Some(0);
    app.note_panel.gear_slots[0] = (1, 6);
    app.note_panel.gear_vol = 37;

    app.action_save_gear_slots();

    let ev = &app.doc.project.events[0];
    assert_eq!(ev.cell_type, 1);
    assert_eq!(ev.note_id, ID_AUDIO_GEAR);
    assert_eq!(ev.vol_pct, 37);
    assert_eq!(ev.raw_eff_vel, vol_pct_to_midi_vel(37));

    // Confirm remap_all_pitches preserves the saved volume when raw_eff_vel matches
    let dropped = app.doc.project.remap_all_pitches("keep");
    assert_eq!(dropped, 0);
    assert_eq!(app.doc.project.events[0].vol_pct, 37);
}

#[test]
fn finish_drag_op_syncs_inspector_for_draw_note_and_marquee() {
    // 1. DrawNote stretch syncs inspector duration on finish_drag_op
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.tools.audition_on_click = false;
    app.tools.tool = StudioTool::Draw;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.step_ticks = 120;
    app.tools.vp.snap_step_ticks = 120;
    app.tools.vp.draw_duration_ticks = 120;

    let draw_start = Pos2::new(
        app.tools.vp.tick_to_x(240.0),
        app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5,
    );
    app.handle_primary_press(draw_start, draw_start, 240, 6, Modifiers::NONE, 2.0);
    assert_eq!(app.note_panel.ev_dur, 120);

    let draw_end = Pos2::new(
        app.tools.vp.tick_to_x(480.0),
        app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5,
    );
    app.handle_primary_drag(draw_end, draw_end, 500.0, 2.0);
    let stretched_dur = app.doc.project.events[0].duration_ticks;
    assert!(stretched_dur > 120);
    app.finish_drag_op();
    assert_eq!(app.note_panel.ev_dur, stretched_dur);

    // 2. Marquee selection syncs inspector fields for newly selected event on finish_drag_op
    let mut app2 = GmsWebStudioApp::new_for_test();
    app2.doc.project = GMSUProject::new(480, 120.0);
    app2.tools.audition_on_click = false;
    app2.tools.tool = StudioTool::Select;
    app2.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app2.tools.vp.sidebar_width = 50.0;
    app2.tools.vp.header_height = 24.0;
    app2.tools.vp.row_height = 28.0;
    app2.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app2.doc.project.events.push(GMSUEvent::new(
        480,
        240,
        0,
        4,
        2,
        75,
        48,
        95,
        Some("bass"),
        None,
    ));
    app2.sel.selected_idx = Some(0);
    app2.sync_selected_inspector();
    assert_eq!(app2.note_panel.ev_tick, 0);
    assert_eq!(app2.note_panel.ev_dur, 120);
    assert_eq!(app2.note_panel.ev_nid, 1);

    let m0 = Pos2::new(
        app2.tools.vp.tick_to_x(450.0),
        app2.tools.vp.row_to_y(1) + 4.0,
    );
    app2.handle_primary_press(m0, m0, 450, 1, Modifiers::NONE, 2.0);
    let m1 = Pos2::new(
        app2.tools.vp.tick_to_x(740.0),
        app2.tools.vp.row_to_y(2) + 20.0,
    );
    app2.handle_primary_drag(m1, m1, 600.0, 2.0);
    assert_eq!(app2.sel.selected_idx, Some(1));
    app2.finish_drag_op();
    assert_eq!(app2.note_panel.ev_tick, 480);
    assert_eq!(app2.note_panel.ev_dur, 240);
    assert_eq!(app2.note_panel.ev_nid, 4);
    assert_eq!(app2.note_panel.ev_row, 2);
    assert_eq!(app2.note_panel.ev_vol, 75);
}

#[test]
fn handle_viewport_input_ignores_competing_buttons_mid_drag() {
    use super::{DragOperation, EventPosDelta};

    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.tools.audition_on_click = false;
    app.tools.tool = StudioTool::Draw;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.sidebar_width = 50.0;
    app.tools.vp.header_height = 24.0;
    app.tools.vp.row_height = 28.0;
    app.doc.project.events.push(GMSUEvent::new(
        240,
        240,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));

    let ctx = egui::Context::default();
    let run_viewport_frame = |app: &mut GmsWebStudioApp, events: Vec<egui::Event>| -> egui::Rect {
        let mut captured = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(800.0, 500.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(800.0, 450.0), egui::Sense::click_and_drag());
                captured = rect;
                app.handle_viewport_input(rect, &response, ui);
            });
        });
        captured
    };

    // Prime layout rect
    let vp_rect = run_viewport_frame(&mut app, vec![]);
    let note_pos = Pos2::new(
        vp_rect.min.x + app.tools.vp.tick_to_x(300.0),
        vp_rect.min.y + app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5,
    );

    // 1. Active MoveNotes drag: middle-drag start & secondary click must not clobber drag_op,
    //    clear pending_drag_undo, or delete the event.
    app.sel.drag_op = DragOperation::MoveNotes {
        orig_positions: vec![(0, 240, 6, [0u8; 10])],
        start_tick: 240,
        start_row: 6,
        last_applied_dt: 120,
        last_applied_dr: 0,
        moved: true,
    };
    app.sel.pending_drag_undo = Some(UndoEntry::MoveEvents {
        deltas: vec![EventPosDelta {
            idx: 0,
            tick: 240,
            row_y: 6,
            gear_data: [0u8; 10],
            raw_midi: 63,
        }],
        selected_idx: Some(0),
        multi_indices: vec![0],
    });

    // Right-click (secondary press + release) over the note mid-drag
    run_viewport_frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(note_pos),
            egui::Event::PointerButton {
                pos: note_pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    run_viewport_frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos: note_pos,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(app.doc.project.events.len(), 1);
    assert!(matches!(app.sel.drag_op, DragOperation::MoveNotes { .. }));
    assert!(app.sel.pending_drag_undo.is_some());

    // Middle-button drag start mid-MoveNotes
    let mid_drag_pos = note_pos + egui::vec2(24.0, 0.0);
    run_viewport_frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(note_pos),
            egui::Event::PointerButton {
                pos: note_pos,
                button: egui::PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    run_viewport_frame(&mut app, vec![egui::Event::PointerMoved(mid_drag_pos)]);
    assert!(matches!(app.sel.drag_op, DragOperation::MoveNotes { .. }));
    assert!(app.sel.pending_drag_undo.is_some());

    // Clean up middle button state
    run_viewport_frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos: mid_drag_pos,
            button: egui::PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );

    // 2. Active Pan drag: primary drag start must not overwrite Pan or draw a new note.
    app.sel.pending_drag_undo = None;
    app.sel.drag_op = DragOperation::Pan {
        start_x: note_pos.x,
        start_y: note_pos.y,
        orig_scroll_x: 0.0,
        orig_scroll_y: 0.0,
    };
    let grid_empty = Pos2::new(
        vp_rect.min.x + app.tools.vp.tick_to_x(720.0),
        vp_rect.min.y + app.tools.vp.row_to_y(3) + 10.0,
    );
    let grid_empty_drag = grid_empty + egui::vec2(24.0, 0.0);
    run_viewport_frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(grid_empty),
            egui::Event::PointerButton {
                pos: grid_empty,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    run_viewport_frame(&mut app, vec![egui::Event::PointerMoved(grid_empty_drag)]);
    assert!(matches!(app.sel.drag_op, DragOperation::Pan { .. }));
    assert_eq!(app.doc.project.events.len(), 1);
}

#[test]
fn apply_selected_note_panel_edits_preserves_audio_gear_clears_when_changed_and_rejects_blank() {
    let mut app = GmsWebStudioApp::new_for_test();
    let mut gd = [0u8; 10];
    gd[0] = 4; // Bass
    gd[1] = 8; // row 8 => MIDI 28 + 10 = 38
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        90,
        38,
        114,
        Some("audio_gear"),
        Some(&gd),
    ));
    app.sel.selected_idx = Some(0);
    app.sync_selected_inspector();

    // 1. Editing tick/row/vol on an AudioGear keeps key="audio_gear" and derives raw_midi from gear_data
    app.note_panel.ev_tick = 240;
    app.note_panel.ev_row = 2;
    app.note_panel.ev_vol = 80;
    app.apply_selected_note_panel_edits();
    assert_eq!(app.doc.project.events[0].cell_type, 1);
    assert_eq!(app.doc.project.events[0].key, "audio_gear");
    assert_eq!(app.doc.project.events[0].gear_data, gd);
    assert_eq!(
        app.doc.project.events[0].raw_midi,
        app.doc.project.compute_raw_midi_for_cell(4, 8)
    );
    assert_eq!(app.note_panel.ev_midi, app.doc.project.events[0].raw_midi);

    // 2. Switching to ID_BLANK (8) is disallowed; switching to plain Piano (1) clears gear_data
    app.note_panel.ev_nid = gms_core_public::registry::ID_BLANK;
    app.apply_selected_note_panel_edits();
    assert_ne!(
        app.doc.project.events[0].note_id,
        gms_core_public::registry::ID_BLANK
    );
    assert_eq!(app.doc.project.events[0].cell_type, 0);
    assert_eq!(app.doc.project.events[0].gear_data, [0u8; 10]);
    assert_eq!(app.note_panel.gear_slots, [(0, 0); 5]);
}

#[test]
fn draw_audio_gear_uses_audio_gear_key_not_other() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.tools.tool = StudioTool::Draw;
    app.tools.active_note_id = ID_AUDIO_GEAR;
    app.handle_primary_press(Pos2::ZERO, Pos2::ZERO, 0, 6, Modifiers::NONE, 2.0);
    app.finish_drag_op();
    assert_eq!(app.doc.project.events.len(), 1);
    assert_eq!(app.doc.project.events[0].cell_type, 1);
    assert_eq!(app.doc.project.events[0].key, "audio_gear");

    app.tools.vp.view_mode = SequencerViewMode::Gmsf;
    assert!(app.place_gmsf_cell_if_absent(120, 5, false));
    assert_eq!(app.doc.project.events.len(), 2);
    assert_eq!(app.doc.project.events[1].cell_type, 1);
    assert_eq!(app.doc.project.events[1].key, "audio_gear");
}

#[test]
fn timeline_edits_shift_tempo_map_and_c5_pinned_ranges() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.doc.project.duration_ticks = 1440;
    // Tempo changes: 0 -> 120 BPM (500k), 480 -> 150 BPM (400k), 960 -> 100 BPM (600k)
    app.doc.project.tempo_map = vec![(0, 500_000), (480, 400_000), (960, 600_000)];
    app.compact5.c5_pinned_ranges = vec![(120, 360), (480, 720), (1080, 1320)];

    // 1. Insert silence of 240 ticks at tick 480
    app.sel.range_start_tick = 480;
    app.sel.range_end_tick = 720;
    app.action_insert_silence_range();
    assert_eq!(
        app.doc.project.tempo_map,
        vec![(0, 500_000), (720, 400_000), (1200, 600_000)]
    );
    assert_eq!(
        app.compact5.c5_pinned_ranges,
        vec![(120, 360), (720, 960), (1320, 1560)]
    );

    // 2. Ripple delete [240..720) -> preserves 150 BPM (400k) at tick 240 and shifts 1200 -> 720
    app.sel.range_start_tick = 240;
    app.sel.range_end_tick = 720;
    app.action_ripple_delete_range();
    assert_eq!(
        app.doc.project.tempo_map,
        vec![(0, 500_000), (240, 400_000), (720, 600_000)]
    );
    assert_eq!(
        app.compact5.c5_pinned_ranges,
        vec![(120, 240), (240, 480), (840, 1080)]
    );

    // 3. Trim Outside keeping [360..840): effective tempo at 360 is 400k -> placed at tick 0;
    //    720 shifts to 360; pinned ranges clamp & shift to [0..480)
    app.sel.range_start_tick = 360;
    app.sel.range_end_tick = 840;
    app.action_trim_to_selected_range();
    assert_eq!(
        app.doc.project.tempo_map,
        vec![(0, 400_000), (360, 600_000)]
    );
    assert_eq!(app.compact5.c5_pinned_ranges, vec![(0, 120)]);
}

#[test]
fn apply_compact_result_gmsu_resets_q_step_ticks_and_pinned_ranges() {
    use crate::api::{encode_gmsu_b64, CompactTrackResultDto};

    let mut app = GmsWebStudioApp::new_for_test();
    app.timing_panel.q_step_ticks = 240;
    app.compact5.c5_pinned_ranges = vec![(0, 480)];

    let compacted = GMSUProject::new(480, 140.0);
    let dto = CompactTrackResultDto {
        tempo_mode: "uniform".to_string(),
        gap_mode: "rhythm_safe".to_string(),
        orig_cols: 400,
        final_cols: 280,
        orig_bpm: 120,
        final_bpm: 140,
        passes_executed: 1,
        macro_loops: 1,
        macro_saved: 100,
        micro_loops: 1,
        micro_saved: 20,
        hcomp_saved: 0,
        collisions: 0,
        fits_target: true,
        payoff_score: 99.0,
        output_format: "gmsu".to_string(),
        output_base64: encode_gmsu_b64(&compacted),
        gmsu_base64: None,
    };

    app.apply_compact_result(&dto, false);
    assert_eq!(app.timing_panel.q_step_ticks, 0);
    assert!(app.compact5.c5_pinned_ranges.is_empty());
    assert_eq!(app.doc.project.bpm, 140);
}

#[test]
fn draw_note_preserves_duration_on_slight_jitter_and_stretches_on_real_drag() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.tools.audition_on_click = false;
    app.tools.tool = StudioTool::Draw;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.step_ticks = 120;
    app.tools.vp.snap_step_ticks = 120;
    app.tools.vp.draw_duration_ticks = 480;

    let start = Pos2::new(
        app.tools.vp.tick_to_x(240.0),
        app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5,
    );
    app.handle_primary_press(start, start, 240, 6, Modifiers::NONE, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, 480);

    // Slight jitter within drag threshold / same step must preserve draw_duration_ticks (480).
    let jitter = Pos2::new(start.x + 2.0, start.y);
    app.handle_primary_drag(jitter, jitter, 500.0, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, 480);

    // Real horizontal drag into a later step stretches the note.
    let stretched_pos = Pos2::new(app.tools.vp.tick_to_x(620.0), start.y);
    app.handle_primary_drag(stretched_pos, stretched_pos, 500.0, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, 480);
    let stretched_further = Pos2::new(app.tools.vp.tick_to_x(740.0), start.y);
    app.handle_primary_drag(stretched_further, stretched_further, 500.0, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, 600);
    app.finish_drag_op();
}

#[test]
fn resize_notes_snaps_filters_non_plain_and_clamps_u32_max() {
    use super::DragOperation;

    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project = GMSUProject::new(480, 120.0);
    app.tools.audition_on_click = false;
    app.tools.tool = StudioTool::Select;
    app.tools.snap_to_grid = true;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.tools.vp.step_ticks = 120;
    app.tools.vp.snap_step_ticks = 120;
    app.tools.vp.pixels_per_tick = 0.5;

    // 0: plain note, 1: AudioGear, 2: Repeat start
    app.doc.project.events.push(GMSUEvent::new(
        0,
        240,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        5,
        100,
        60,
        127,
        Some("audio_gear"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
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
    app.sel.multi_indices = vec![0, 1, 2];
    app.sel.selected_idx = Some(0);

    // Press near right edge of plain note (tick 240)
    let right_edge = Pos2::new(
        app.tools.vp.tick_to_x(240.0) - 2.0,
        app.tools.vp.row_to_y(6) + app.tools.vp.row_height * 0.5,
    );
    app.handle_primary_press(right_edge, right_edge, 0, 6, Modifiers::NONE, 2.0);
    match &app.sel.drag_op {
        DragOperation::ResizeNotes { orig_durs, .. } => {
            assert_eq!(orig_durs, &vec![(0, 240)]);
        }
        other => panic!("expected ResizeNotes, got {other:?}"),
    }

    // Drag +90 ticks -> snaps to +120 ticks -> plain note becomes 360, AudioGear & Repeat untouched
    let drag_pos = Pos2::new(right_edge.x + 90.0 * 0.5, right_edge.y);
    app.handle_primary_drag(drag_pos, drag_pos, 500.0, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, 360);
    assert_eq!(app.doc.project.events[1].duration_ticks, 120);
    assert_eq!(app.doc.project.events[2].duration_ticks, 120);
    app.finish_drag_op();

    // Upper-bound clamp to u32::MAX prevents wraparound
    app.sel.drag_op = DragOperation::ResizeNotes {
        orig_durs: vec![(0, u32::MAX - 10)],
        start_tick: 240,
        last_applied_dt: 0,
        resized: false,
    };
    let overflow_drag = Pos2::new(app.tools.vp.tick_to_x(480.0), right_edge.y);
    app.handle_primary_drag(overflow_drag, overflow_drag, 500.0, 2.0);
    assert_eq!(app.doc.project.events[0].duration_ticks, u32::MAX);
}

#[test]
fn shortcuts_ignore_repeat_on_toggles_and_alt_on_single_keys() {
    let mut app = GmsWebStudioApp::new_for_test();
    app.tools.tool = StudioTool::Select;
    app.tools.vp.view_mode = SequencerViewMode::Gmsu;
    app.doc.project.events.push(GMSUEvent::new(
        120,
        120,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    app.sel.selected_idx = Some(0);
    app.sel.multi_indices = vec![0];

    let ctx = egui::Context::default();
    let run_key = |app: &mut GmsWebStudioApp,
                   key: egui::Key,
                   modifiers: Modifiers,
                   pressed: bool,
                   repeat: bool| {
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.handle_keyboard_shortcuts(ctx);
        });
    };

    // Repeat on Tab / L / G / Num2 must be ignored (prime keys_down with initial press,
    // then send held repeat press; egui recomputes repeat=true from keys_down).
    let orig_snap = app.tools.snap_to_grid;
    let orig_loop = app.playback.loop_playback;

    run_key(&mut app, egui::Key::Tab, Modifiers::NONE, true, false);
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsf);
    run_key(&mut app, egui::Key::Tab, Modifiers::NONE, true, true);
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsf);
    run_key(&mut app, egui::Key::Tab, Modifiers::NONE, false, false);
    // Toggle back to Gmsu for subsequent checks
    run_key(&mut app, egui::Key::Tab, Modifiers::NONE, true, false);
    run_key(&mut app, egui::Key::Tab, Modifiers::NONE, false, false);
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsu);

    run_key(&mut app, egui::Key::L, Modifiers::NONE, true, false);
    assert_eq!(app.playback.loop_playback, !orig_loop);
    run_key(&mut app, egui::Key::L, Modifiers::NONE, true, true);
    assert_eq!(app.playback.loop_playback, !orig_loop);
    run_key(&mut app, egui::Key::L, Modifiers::NONE, false, false);

    run_key(&mut app, egui::Key::G, Modifiers::NONE, true, false);
    assert_eq!(app.tools.snap_to_grid, !orig_snap);
    run_key(&mut app, egui::Key::G, Modifiers::NONE, true, true);
    assert_eq!(app.tools.snap_to_grid, !orig_snap);
    run_key(&mut app, egui::Key::G, Modifiers::NONE, false, false);
    app.tools.snap_to_grid = orig_snap;
    app.sync_snap_division();

    // Hold Num2 (Draw) repeat while already on Draw, then check Alt+Num2 doesn't switch back
    run_key(&mut app, egui::Key::Num2, Modifiers::NONE, true, false);
    assert_eq!(app.tools.tool, StudioTool::Draw);
    run_key(&mut app, egui::Key::Num2, Modifiers::NONE, true, true);
    assert_eq!(app.tools.tool, StudioTool::Draw);
    run_key(&mut app, egui::Key::Num2, Modifiers::NONE, false, false);
    app.tools.tool = StudioTool::Select;

    // Alt + Tab / Alt + Num2 must be ignored
    run_key(&mut app, egui::Key::Tab, Modifiers::ALT, true, false);
    run_key(&mut app, egui::Key::Tab, Modifiers::ALT, false, false);
    assert_eq!(app.tools.vp.view_mode, SequencerViewMode::Gmsu);
    run_key(&mut app, egui::Key::Num2, Modifiers::ALT, true, false);
    run_key(&mut app, egui::Key::Num2, Modifiers::ALT, false, false);
    assert_eq!(app.tools.tool, StudioTool::Select);

    // Repeat on ArrowRight nudge IS allowed
    run_key(
        &mut app,
        egui::Key::ArrowRight,
        Modifiers::NONE,
        true,
        false,
    );
    assert_eq!(app.doc.project.events[0].tick, 240);
    run_key(&mut app, egui::Key::ArrowRight, Modifiers::NONE, true, true);
    assert_eq!(app.doc.project.events[0].tick, 360);
    run_key(
        &mut app,
        egui::Key::ArrowRight,
        Modifiers::NONE,
        false,
        false,
    );
}

#[test]
fn build_bundle_request_uses_explicit_selection_and_omits_default_range() {
    use crate::api::BundleAction;

    let mut app = GmsWebStudioApp::new_for_test();
    app.doc.project.events.push(GMSUEvent::new(
        0,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        100,
        63,
        127,
        Some("audio_gear"),
        None,
    ));
    app.doc.project.events.push(GMSUEvent::new(
        4800,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        100,
        63,
        127,
        Some("audio_gear"),
        None,
    ));
    // Default 1-bar range is populated on every project
    assert!(app.sel.range_end_tick > app.sel.range_start_tick);

    let req_all = app.build_bundle_request(BundleAction::Unbundle);
    assert_eq!(req_all.selected_indices, None);
    assert_eq!(req_all.tick_range, None);

    app.sel.multi_indices = vec![0];
    app.sel.selected_idx = Some(1);
    let req_sel = app.build_bundle_request(BundleAction::Unbundle);
    assert_eq!(req_sel.selected_indices, Some(vec![0, 1]));
    assert_eq!(req_sel.tick_range, None);
}

#[test]
fn build_gmsf_grid_scales_bpm_guards_gear_id_spills_full_gear_and_honors_force_gear() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.audio_gear_id = 0; // should be guarded to ID_AUDIO_GEAR

    // Pre-bundled AudioGear at col 0 (tick 0) with 5 slots on row 6
    let gd = [1, 6, 4, 6, 5, 6, 6, 6, 9, 6];
    proj.events.push(GMSUEvent::new(
        0,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        6,
        100,
        63,
        127,
        Some("audio_gear"),
        Some(&gd),
    ));
    // 6th note colliding at col 0, row 6 with ev.force_gear = true
    let mut sixth = GMSUEvent::new(0, 120, 0, 10, 6, 100, 63, 127, Some("flute"), None);
    sixth.force_gear = true;
    proj.events.push(sixth);

    // Long note starting at col 0? Wait: test a separate force_gear plain note at col 2
    let mut fg_ev = GMSUEvent::new(120, 120, 0, 1, 4, 100, 67, 127, Some("piano"), None);
    fg_ev.force_gear = true;
    proj.events.push(fg_ev);

    // step_ticks = 60 (1/32 vs std 120 = 1/16) -> eff_bpm should scale to 240
    let gmsf = build_gmsf_grid_from_project(&proj, 60, 4).unwrap();
    assert_eq!(gmsf.bpm, 240);
    assert_eq!(gmsf.audio_gear_id, ID_AUDIO_GEAR);
    // Row 6 col 0 stays full 5-slot AudioGear, 6th note spilled into row 0 col 0
    assert!(matches!(gmsf.grid[6][0], Cell::AudioGear(g) if g.gear_data == gd));
    assert!(
        matches!(gmsf.grid[0][0], Cell::AudioGear(g) if g.gear_data[0] == 10 && g.gear_data[1] == 6)
    );
    // Col 2 row 4 has ev.force_gear = true -> packed as AudioGear despite vol=100 & empty force_gear_keys
    assert!(
        matches!(gmsf.grid[4][2], Cell::AudioGear(g) if g.gear_data[0] == 1 && g.gear_data[1] == 4)
    );
}

#[test]
fn build_gmsf_sustain_roll_skips_prebundled_audiogear_onsets() {
    let mut proj = GMSUProject::new(480, 120.0);
    let st = 120u32;
    // Held piano note at col 0, row 6 spanning 3 steps (col 0..3)
    proj.events.push(GMSUEvent::new(
        0,
        360,
        0,
        1,
        6,
        100,
        63,
        127,
        Some("piano"),
        None,
    ));
    // Pre-bundled AudioGear at col 1, row 0 containing sub-slot (note_id=1, row=6)
    let gd = [1, 6, 0, 0, 0, 0, 0, 0, 0, 0];
    proj.events.push(GMSUEvent::new(
        120,
        120,
        1,
        ID_AUDIO_GEAR as i32,
        0,
        100,
        63,
        127,
        Some("audio_gear"),
        Some(&gd),
    ));

    let gmsf = build_gmsf_grid_from_project_with_opts(
        &proj,
        st,
        4,
        "round",
        "Hold 1 (Flat Sustain)",
        false,
    )
    .unwrap();
    // Col 1 row 6 must remain empty because (col=1, note_id=1, row=6) is already in AudioGear at (0, 1)
    assert_eq!(gmsf.grid[6][1], Cell::Note(0));
    // Col 2 row 6 still receives the sustain roll
    assert_eq!(gmsf.grid[6][2], Cell::Note(1));
}

#[test]
fn cancel_active_drag_clears_drag_on_project_replacement_and_playhead_skips_midi_import() {
    use super::DragOperation;
    use crate::midi_import::MidiImportState;

    let mut app = GmsWebStudioApp::new_for_test();
    app.sel.drag_op = DragOperation::RangeSelect { anchor_tick: 120 };
    app.tools.vp.marquee_rect = Some([0.0, 0.0, 10.0, 10.0]);
    app.apply_imported_midi_project("song.mid".to_string(), GMSUProject::new(480, 130.0));
    assert!(matches!(app.sel.drag_op, DragOperation::None));
    assert!(app.tools.vp.marquee_rect.is_none());

    // M-15: update_playhead clears playhead_unit when midi_import is open
    app.tools.vp.playhead_unit = Some(240.0);
    app.midi_import = Some(MidiImportState::open_for_file(
        "test.mid".to_string(),
        Vec::new(),
        &app.api,
        &egui::Context::default(),
    ));
    app.update_playhead(&egui::Context::default());
    assert_eq!(app.tools.vp.playhead_unit, None);
}

#[test]
fn compact_and_inbox_edge_cases_surface_errors_clamp_viewport_and_enforce_cap() {
    use crate::api::{encode_gmsu_b64, BundleAction, BundleResponse, CompactTrackResultDto};
    use crate::storage::AutosaveRecord;
    use gms_core_public::codecs::gmsu_io::serialize_gmsu_bytes;

    let mut app = GmsWebStudioApp::new_for_test();
    // 1. Invalid GMSF download result surfaces error in status_text instead of reporting success
    let bad_dto = CompactTrackResultDto {
        tempo_mode: "uniform".to_string(),
        gap_mode: "rhythm_safe".to_string(),
        orig_cols: 100,
        final_cols: 50,
        orig_bpm: 120,
        final_bpm: 120,
        passes_executed: 1,
        macro_loops: 0,
        macro_saved: 0,
        micro_loops: 0,
        micro_saved: 0,
        hcomp_saved: 0,
        collisions: 0,
        fits_target: true,
        payoff_score: 50.0,
        output_format: "gmsf".to_string(),
        output_base64: "bm90X2FfdmFsaWRfZ21zZg==".to_string(),
        gmsu_base64: None,
    };
    app.apply_compact_result(&bad_dto, true);
    assert!(app.ui.status_text.contains("parse error"));

    // 2. Shrinking project clamps range, current_page, and scroll_x_units
    app.sel.range_start_tick = 24000;
    app.sel.range_end_tick = 36000;
    app.tools.vp.current_page = 4;
    app.tools.vp.scroll_x_units = 24000.0;
    let mut small = GMSUProject::new(480, 120.0);
    small.duration_ticks = 480; // 4 cols
    let ok_dto = CompactTrackResultDto {
        output_format: "gmsu".to_string(),
        output_base64: encode_gmsu_b64(&small),
        ..bad_dto
    };
    app.apply_compact_result(&ok_dto, false);
    assert_eq!(app.tools.vp.current_page, 0);
    assert_eq!(app.tools.vp.scroll_x_units, 0.0);
    assert_eq!(app.sel.range_start_tick, 0);
    assert_eq!(app.sel.range_end_tick, 480);

    // 3. BundleOk(CompressEmptyRepeats) clears GMSF cell selection & c5_pinned_ranges
    app.sel.selected_gmsf_cell = Some((1, 2));
    app.sel.multi_gmsf_cells = vec![(1, 2)];
    app.compact5.c5_pinned_ranges = vec![(0, 240)];
    let epoch = app.doc.project_epoch;
    app.inbox.borrow_mut().push(super::AppAsyncMsg::BundleOk {
        epoch,
        action: BundleAction::CompressEmptyRepeats,
        resp: BundleResponse {
            gmsu_base64: encode_gmsu_b64(&small),
            gears_created: 0,
            racks_unpacked: 0,
            notes_extracted: 0,
            saved_cols: 2,
            message: "Compressed 2 empty columns".to_string(),
        },
        push_undo: false,
    });
    app.process_inbox(&egui::Context::default());
    assert_eq!(app.sel.selected_gmsf_cell, None);
    assert!(app.sel.multi_gmsf_cells.is_empty());
    assert!(app.compact5.c5_pinned_ranges.is_empty());

    // 4. AutosaveRestored enforces MAX_CLIENT_EVENTS and resets range
    let mut app_auto = GmsWebStudioApp::new_for_test();
    let mut huge = GMSUProject::new(480, 120.0);
    for _ in 0..=super::MAX_CLIENT_EVENTS {
        huge.events.push(GMSUEvent::new(
            0,
            120,
            0,
            1,
            6,
            100,
            63,
            127,
            Some("piano"),
            None,
        ));
    }
    app_auto
        .inbox
        .borrow_mut()
        .push(super::AppAsyncMsg::AutosaveRestored(Some(AutosaveRecord {
            filename: "huge.gmsu".to_string(),
            gmsu_bytes: serialize_gmsu_bytes(&huge),
        })));
    app_auto.process_inbox(&egui::Context::default());
    assert!(app_auto.doc.project.events.is_empty());
    assert!(app_auto.ui.status_text.contains("exceeds maximum"));
}
