use super::health_check::compute_health_check_cache;
use super::NewSongDialogState;
use crate::ui_widgets::truncate_window_title;
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::settings::AppSettings;

#[test]
fn new_song_dialog_initializes_from_settings() {
    let mut s = AppSettings::default();
    s.project_defaults.new_cols = 256;
    s.project_defaults.bpm = 148;
    s.project_defaults.ppqn = 960;
    let st = NewSongDialogState::from_settings(&s);
    assert_eq!(st.cols, 256);
    assert_eq!(st.bpm, 148);
    assert_eq!(st.ppqn, 960);
}

#[test]
fn truncate_window_title_preserves_short_titles() {
    assert_eq!(
        truncate_window_title("Studio Preferences", 380.0),
        "Studio Preferences"
    );
    assert_eq!(truncate_window_title("Short", 260.0), "Short");
}

#[test]
fn truncate_window_title_clamps_long_midi_filenames_for_mobile() {
    let long = "MIDI Import — Faith_is_for_the_Transient_People_-_ZUN_Full_Arrange.mid";
    let out = truncate_window_title(long, 344.0);
    assert!(out.ends_with('…'));
    assert!(
        out.chars().count() <= 30,
        "got {} chars: {out}",
        out.chars().count()
    );
}

#[test]
fn truncate_window_title_handles_unicode_safely() {
    let title = "MIDI Import — 東方風神録_信仰は儚き人間の為に_Full.mid";
    let out = truncate_window_title(title, 300.0);
    assert!(out.ends_with('…'));
    assert!(out.chars().count() < title.chars().count());
}

#[test]
fn compute_health_check_cache_counts_events_and_world_fit() {
    let mut proj = GMSUProject::new(480, 120.0);
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        6,
        80,
        60,
        100,
        Some("piano"),
        None,
    ));
    proj.duration_ticks = 120 * 100;
    let cache = compute_health_check_cache(&proj, 7, "song.gmsu", 300, 0);
    assert_eq!(cache.epoch, 7);
    assert_eq!(cache.q_step_ticks, 0);
    assert_eq!(cache.plain_count, 1);
    assert_eq!(cache.sub100, 1);
    assert_eq!(cache.est_cols, 100);
    assert!(cache.fits_world);
    assert!(cache.report.contains("Song: song.gmsu"));

    // Custom q_step_ticks override (240 instead of 120) halves column count to 50.
    let cache_custom = compute_health_check_cache(&proj, 7, "song.gmsu", 300, 240);
    assert_eq!(cache_custom.q_step_ticks, 240);
    assert_eq!(cache_custom.est_cols, 50);
    assert!(cache_custom.fits_world);
}

#[test]
fn parse_settings_json_bytes_enforces_256kib_cap_before_utf8() {
    use super::parse_settings_json_bytes;
    use crate::storage::MAX_SETTINGS_JSON_BYTES;

    let valid = AppSettings::default().to_json_string_pretty().unwrap();
    assert!(parse_settings_json_bytes(valid.as_bytes()).is_ok());

    // Invalid UTF-8 exceeding MAX_SETTINGS_JSON_BYTES must fail on size cap, not UTF-8 decoding.
    let oversized = vec![0xFFu8; MAX_SETTINGS_JSON_BYTES + 1];
    let err = parse_settings_json_bytes(&oversized).unwrap_err();
    assert!(
        err.contains("exceeds maximum allowed size"),
        "unexpected error: {err}"
    );
}

#[test]
fn preferences_sync_draft_and_validate_preserves_base_midi_edits() {
    use super::preferences::PreferencesDialogState;
    use gms_core_public::settings::BaseMidiSetting;

    let mut st = PreferencesDialogState {
        base_midi_auto: false,
        base_midi_num: 64,
        ..Default::default()
    };
    st.draft.gpu.preferred_gpu = "webgl:high_performance".to_string();
    st.sync_draft_and_validate();

    assert_eq!(
        st.draft.project_defaults.base_midi,
        BaseMidiSetting::Fixed(64)
    );
    assert_eq!(st.draft.gpu.preferred_gpu, "webgl:high_performance");

    st.base_midi_auto = true;
    st.sync_draft_and_validate();
    assert_eq!(
        st.draft.project_defaults.base_midi,
        BaseMidiSetting::Mode("auto".to_string())
    );
}
