use gms_core_public::codecs::unroll::try_unroll_gmsu_events;
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{DRUM_PITCHES, ID_REPEAT_END, ID_REPEAT_START};

use super::audition::{resolve_pitch_matrix_audition, resolve_slice_audition_start_tick};
use super::{MidiImportState, TrackImportRow};
use crate::api::{ApiClient, TrackAnalysisDto, TrackImportConfigDto};

#[test]
fn sideband_sends_empty_track_configs_until_user_edits_track() {
    let mut st = MidiImportState::open_for_file(
        "test.mid".to_string(),
        Vec::new(),
        &ApiClient::default(),
        &egui::Context::default(),
    );
    st.routing.prefer_sideband = true;
    let a = TrackAnalysisDto {
        track_idx: 0,
        track_name: "Piano".to_string(),
        channel: 0,
        gm_program: 0,
        note_count: 10,
        min_pitch: 60,
        max_pitch: 72,
        avg_pitch: 66.0,
        polyphony_max: 2,
        is_drum: false,
        suggested_gt_instrument: "piano".to_string(),
        suggested_base_midi: 50,
        suggested_role: "Lead".to_string(),
    };
    st.tracks.push(TrackImportRow {
        analysis: a,
        config: TrackImportConfigDto {
            track_idx: 0,
            enabled: true,
            gt_instrument: "piano".to_string(),
            ..Default::default()
        },
        solo: false,
        muted: false,
        use_auto_base_midi: true,
        fixed_base_midi: 50,
    });

    assert!(st.build_stage_request().track_configs.is_empty());

    // H-06: !prefer_sideband alone must NOT force-emit track_configs when no track has overrides.
    st.routing.prefer_sideband = false;
    assert!(st.build_stage_request().track_configs.is_empty());

    // When a track override is active, unmodified gt_instrument is sent as "" so backend
    // keeps per-channel / Ch 9 drum routing & Smart Synths.
    st.tracks[0].config.octave_shift = 1;
    let req = st.build_stage_request();
    assert_eq!(req.track_configs.len(), 1);
    assert_eq!(req.track_configs[0].gt_instrument, "");

    // Explicit instrument override sends the chosen instrument key.
    st.tracks[0].config.gt_instrument = "guitar".to_string();
    let req2 = st.build_stage_request();
    assert_eq!(req2.track_configs[0].gt_instrument, "guitar");

    st.tracks[0].config.octave_shift = 0;
    st.tracks[0].config.gt_instrument = "piano".to_string();
    assert!(st.build_stage_request().track_configs.is_empty());
}

#[test]
fn slice_audition_maps_compressed_column_to_unrolled_tick() {
    let mut proj = GMSUProject::new(480, 120.0);
    let st = 120u32;
    // Col 0: note; Col 1-2: repeat stack (compresses 6 empty steps); Col 3: target note.
    proj.events.push(GMSUEvent::new(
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
    for r in 11..=13 {
        proj.events.push(GMSUEvent::new(
            st as i64,
            120,
            2,
            ID_REPEAT_START as i32,
            r,
            100,
            60,
            127,
            Some("other"),
            None,
        ));
        proj.events.push(GMSUEvent::new(
            (st * 2) as i64,
            120,
            2,
            ID_REPEAT_END as i32,
            r,
            100,
            60,
            127,
            Some("other"),
            None,
        ));
    }
    proj.events.push(GMSUEvent::new(
        (st * 3) as i64,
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
    proj.duration_ticks = st * 4;

    let (_, tl, _) = try_unroll_gmsu_events(&proj, 0, None, Some(st)).unwrap();
    let expected_step = tl.iter().position(|&c| c == 3).unwrap() as u32;
    assert!(expected_step > 3);
    assert_eq!(
        resolve_slice_audition_start_tick(&proj, 3, st),
        expected_step * st
    );
}

#[test]
fn pitch_matrix_drum_audition_maps_kick_to_kick_row() {
    let (nid, row_y) = resolve_pitch_matrix_audition(None, &[], "drum", 0);
    assert_eq!(nid, 7);
    assert_eq!(DRUM_PITCHES[row_y as usize], 0); // 0 = Kick, not 6 = Crash
}

#[test]
fn default_import_preset_is_single_world_fit() {
    let st = MidiImportState::open_for_file(
        "test.mid".to_string(),
        Vec::new(),
        &ApiClient::default(),
        &egui::Context::default(),
    );
    assert_eq!(st.presets.preset_name, "Single World Fit (0.5x Half-Time)");
    assert!((st.routing.quantize.time_scale - 0.5).abs() < 1e-6);
    assert!(st.routing.quantize.normalize_lead_velocity);
    assert!(st.routing.quantize.compress_empty_repeats);
    assert!(st.routing.fold_octave);
    assert!(!st.is_preset_modified());
}

#[test]
fn bump_stage_generation_aborts_active_cancel_token() {
    let st = MidiImportState::open_for_file(
        "test.mid".to_string(),
        Vec::new(),
        &ApiClient::default(),
        &egui::Context::default(),
    );
    let token = crate::api::CancelToken::new();
    *st.runtime.active_stage_cancel.borrow_mut() = Some(token.clone());
    assert!(!token.is_aborted());

    let gen1 = st.bump_stage_generation();
    assert_eq!(gen1, 1);
    assert!(token.is_aborted());
    assert!(st.runtime.active_stage_cancel.borrow().is_none());
}

#[test]
fn can_import_into_studio_gates_on_is_staging_and_is_analyzing() {
    let mut st = MidiImportState::open_for_file(
        "test.mid".to_string(),
        Vec::new(),
        &ApiClient::default(),
        &egui::Context::default(),
    );
    st.runtime.is_analyzing = false;
    st.runtime.is_staging = false;
    st.runtime.error_text = None;
    assert!(!st.can_import_into_studio());

    st.preview.staged_project = Some(GMSUProject::new(480, 120.0));
    assert!(st.can_import_into_studio());

    st.runtime.is_staging = true;
    assert!(!st.can_import_into_studio());

    st.runtime.is_staging = false;
    st.runtime.is_analyzing = true;
    assert!(!st.can_import_into_studio());

    // Issue 2: A failed re-stage sets error_text while leaving stale staged_project present.
    st.runtime.is_analyzing = false;
    st.runtime.error_text = Some("Staging failed: timeout".to_string());
    assert!(!st.can_import_into_studio());

    st.runtime.error_text = None;
    assert!(st.can_import_into_studio());
}

#[test]
fn track_effective_visibility_respects_any_solo_and_mute() {
    let make_row = |enabled: bool, solo: bool, muted: bool| TrackImportRow {
        analysis: TrackAnalysisDto {
            track_idx: 0,
            track_name: "Piano".to_string(),
            channel: 0,
            gm_program: 0,
            note_count: 10,
            min_pitch: 60,
            max_pitch: 72,
            avg_pitch: 66.0,
            polyphony_max: 2,
            is_drum: false,
            suggested_gt_instrument: "piano".to_string(),
            suggested_base_midi: 50,
            suggested_role: "Lead".to_string(),
        },
        config: TrackImportConfigDto {
            enabled,
            ..Default::default()
        },
        solo,
        muted,
        use_auto_base_midi: true,
        fixed_base_midi: 50,
    };
    let t_solo = make_row(true, true, false);
    let t_other = make_row(true, false, false);
    let t_solo_muted = make_row(true, true, true);

    assert!(t_solo.is_effectively_enabled(true));
    assert!(!t_other.is_effectively_enabled(true));
    assert!(!t_solo_muted.is_effectively_enabled(true));
    assert!(t_other.is_effectively_enabled(false));
    assert!(!t_solo_muted.is_effectively_enabled(false));
}
