use std::path::PathBuf;

use gms_audio::{
    audition_single_cell, decode_riff_wav_bytes, encode_flac_mono_as_stereo_f32,
    encode_flac_stereo_f32, encode_wav_stereo_f32, render_gmsf_grid, render_gmsu_events,
    render_gmsu_slice_pcm, render_gmsu_slice_wav, synthesize_fallback,
    try_mono_f32_to_stereo_wav_bytes, try_render_gmsf_grid, try_render_gmsf_grid_mono,
    try_render_gmsu_events, try_render_gmsu_events_mono, try_render_gmsu_events_mono_with_timeline,
    try_render_gmsu_events_with_timeline, try_render_gmsu_slice_pcm, AudioError, SampleBank,
    SliceRenderOptions,
};
use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::models::cells::{AudioGearCell, Cell};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS};

fn create_sample_project(bpm: f64, ppqn: u16) -> GMSUProject {
    let mut project = GMSUProject::new(ppqn, bpm);
    let p = ppqn as i64;
    project.events.push(GMSUEvent::new(
        0,
        p,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    project.events.push(GMSUEvent::new(
        p,
        p,
        0,
        4,
        3,
        90,
        48,
        90,
        Some("bass"),
        None,
    ));
    project.events.push(GMSUEvent::new(
        p * 2,
        p,
        0,
        7,
        8,
        95,
        36,
        95,
        Some("drum"),
        None,
    ));
    project.events.push(GMSUEvent::new(
        p * 3,
        p,
        0,
        9,
        8,
        85,
        65,
        85,
        Some("sax"),
        None,
    ));
    project.events.push(GMSUEvent::new(
        10000,
        p,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    project
}

#[test]
fn render_gmsu_events_gmsf_grid_and_audition_cell() {
    let zip_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../notes.zip");
    let zip_bytes = std::fs::read(&zip_path).expect("read notes.zip");
    let bank = SampleBank::from_zip_bytes(&zip_bytes, 44100).expect("load notes.zip");

    let proj = create_sample_project(120.0, 480);
    let rendered = render_gmsu_events(&proj, &bank, 0, None, None);
    assert_eq!(rendered.sample_rate, 44100);
    assert!(rendered.stereo_interleaved.len().is_multiple_of(2));
    assert!(rendered.duration_seconds > 5.0);
    let peak = rendered
        .stereo_interleaved
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(peak > 0.05 && peak <= 1.0);

    // Export rendered stereo audio to WAV & FLAC
    let wav = encode_wav_stereo_f32(&rendered.stereo_interleaved, rendered.sample_rate).unwrap();
    assert_eq!(&wav[..4], b"RIFF");
    let flac = encode_flac_stereo_f32(&rendered.stereo_interleaved, rendered.sample_rate).unwrap();
    assert_eq!(&flac[..4], b"fLaC");

    // Empty project returns 0.25s silence
    let empty_proj = GMSUProject::new(480, 120.0);
    let empty_rendered = render_gmsu_events(&empty_proj, &bank, 0, None, None);
    assert_eq!(
        empty_rendered.stereo_interleaved.len(),
        (44100.0 * 0.25) as usize * 2
    );

    // GMSF grid with repeat markers and AudioGear
    let mut grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
    grid[6][0] = Cell::Note(1);
    grid[13][1] = Cell::Note(ID_REPEAT_START);
    grid[7][1] = Cell::AudioGear(AudioGearCell::new(
        ID_AUDIO_GEAR,
        &[1, 6, 4, 5, 0, 0, 0, 0, 0, 0],
        85,
    ));
    grid[13][2] = Cell::Note(ID_REPEAT_END);
    grid[8][3] = Cell::Note(7);
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 4,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };
    let gmsf_audio = render_gmsf_grid(&gmsf, &bank, 0);
    assert!(gmsf_audio.col_timeline.len() > 4);
    assert!(gmsf_audio.duration_seconds > 0.5);
    let gmsf_peak = gmsf_audio
        .stereo_interleaved
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(gmsf_peak > 0.05);

    // Audition single cell (musical vs repeat marker)
    let single = audition_single_cell(&bank, 1, 6, 80, None, Some(240), Some(120), Some(0.001));
    assert!(single.is_some());
    assert!(audition_single_cell(&bank, ID_REPEAT_START, 0, 100, None, None, None, None).is_none());
}

#[test]
fn render_gmsu_slice_pcm_and_wav_parity() {
    let bank = SampleBank::new(44100);
    let proj = create_sample_project(120.0, 480);

    // Default 4-bar audition slice (16 * 480 = 7680 ticks = 8.0s at 120 BPM)
    let slice_4bar = render_gmsu_slice_pcm(&proj, &bank, SliceRenderOptions::default());
    assert_eq!(slice_4bar.duration_ticks, 16 * 480);
    assert!((slice_4bar.duration_seconds - 8.0).abs() < 1e-2);
    assert_eq!(slice_4bar.num_frames(), (8.0 * 44100.0) as usize);
    assert_eq!(slice_4bar.events_count, 4);

    // 1-bar slice as WAV + decode roundtrip
    let wav_buf = render_gmsu_slice_wav(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 0,
            duration_ticks: Some(1920),
            ..Default::default()
        },
    );
    assert_eq!(&wav_buf.payload()[..4], b"RIFF");
    let decoded = decode_riff_wav_bytes(wav_buf.payload(), 44100).unwrap();
    let peak = decoded.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(peak > 0.05);

    // Tail and zero-duration edge cases
    let with_tail = render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 0,
            duration_ticks: Some(960),
            include_tail: true,
            ..Default::default()
        },
    );
    assert!((with_tail.duration_seconds - 2.0).abs() < 1e-2);

    let zero_buf = render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 0,
            duration_ticks: Some(0),
            ..Default::default()
        },
    );
    assert_eq!(zero_buf.raw_pcm.len(), 0);
    assert_eq!(zero_buf.wav_bytes.len(), 44);
}

#[test]
fn render_rejects_extreme_timelines_without_oom() {
    let bank = SampleBank::new(44100);

    // Extreme GMSU tempo_map + high tick (would request hundreds of TB if uncapped)
    let mut bad_gmsu = GMSUProject::new(1, 120.0);
    bad_gmsu.tempo_map = vec![(0, u32::MAX)];
    bad_gmsu.events.push(GMSUEvent::new(
        1_000_000,
        1,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    assert!(matches!(
        try_render_gmsu_events(&bad_gmsu, &bank, 0, None, None),
        Err(AudioError::RenderLimitExceeded(_))
    ));
    let safe_gmsu = render_gmsu_events(&bad_gmsu, &bank, 0, None, None);
    assert!(safe_gmsu.stereo_interleaved.is_empty());

    // Extreme slice duration
    assert!(matches!(
        try_render_gmsu_slice_pcm(
            &bad_gmsu,
            &bank,
            SliceRenderOptions {
                start_tick: 0,
                duration_ticks: Some(1_000),
                ..Default::default()
            }
        ),
        Err(AudioError::RenderLimitExceeded(_))
    ));

    // Extreme GMSF duration (bpm=1, 1000 cols => 15,000s > 1800s)
    let bad_gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 1,
        columns: 1000,
        rows: STAFF_ROWS,
        grid: vec![vec![Cell::Note(0); 1000]; STAFF_ROWS],
        metadata: String::new(),
    };
    assert!(matches!(
        try_render_gmsf_grid(&bad_gmsf, &bank, 0),
        Err(AudioError::RenderLimitExceeded(_))
    ));
    let safe_gmsf = render_gmsf_grid(&bad_gmsf, &bank, 0);
    assert!(safe_gmsf.stereo_interleaved.is_empty());
}

#[test]
fn c3_render_unrolls_tempo_map_on_repeats() {
    let sr = 44100_u32;
    let mut bank = SampleBank::new(sr);
    // 10ms click waveform at ("piano", 12) (note_id=1, row_y=5 => semi 12)
    let click: Vec<f32> = (0..(sr as usize / 100))
        .map(|i| (2.0 * std::f32::consts::PI * 880.0 * (i as f32) / (sr as f32)).sin() * 0.8)
        .collect();
    bank.insert_sample("piano", 12, click);

    let mut proj = GMSUProject::new(480, 120.0);
    // 120 BPM at tick 0, switches to 240 BPM at tick 960 inside a 16-step (0..1920) loop.
    proj.tempo_map = vec![(0, 500_000), (960, 250_000)];
    proj.duration_ticks = 1920;
    proj.events.push(GMSUEvent::new(
        0,
        120,
        2,
        ID_REPEAT_START as i32,
        0,
        100,
        60,
        100,
        Some("other"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        960,
        120,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        1800,
        120,
        2,
        ID_REPEAT_END as i32,
        0,
        100,
        60,
        100,
        Some("other"),
        None,
    ));

    // Pass 1: 0..960 @ 120 BPM (1.0s), 960..1920 @ 240 BPM (0.5s) -> pass 2 starts at 1.5s.
    // Pass 2: 1920..2880 @ 120 BPM (1.0s) -> 4th note onset at 2.5s (NOT 2.0s).
    let rendered = try_render_gmsu_events(&proj, &bank, 0, None, Some(120)).unwrap();
    let window_peak = |sec: f64| -> f32 {
        let center = (sec * (sr as f64)).round() as usize;
        let lo = center.saturating_sub(200);
        let hi = (center + 600).min(rendered.stereo_interleaved.len() / 2);
        (lo..hi)
            .map(|f| rendered.stereo_interleaved[f * 2].abs())
            .fold(0.0_f32, f32::max)
    };
    assert!(window_peak(0.0) > 0.1, "pass 1 note 1 at 0.0s");
    assert!(window_peak(1.0) > 0.1, "pass 1 note 2 at 1.0s");
    assert!(window_peak(1.5) > 0.1, "pass 2 note 1 at 1.5s");
    assert!(
        window_peak(2.0) < 1e-4,
        "2.0s should be silent (pass 2 must reset to 120 BPM)"
    );
    assert!(window_peak(2.5) > 0.1, "pass 2 note 2 at 2.5s");

    // Slice covering pass 2 first half (1920..2880) must measure 1.0s (120 BPM), not 0.5s (240 BPM).
    let slice = try_render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 1920,
            duration_ticks: Some(960),
            step_ticks: Some(120),
            inclusive_end: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!((slice.duration_seconds - 1.0).abs() < 1e-3);
    assert!((slice.start_seconds - 1.5).abs() < 1e-3);
    assert_eq!(slice.events_count, 1);

    // Slice starting at tick 2880 (pass 2 second half): unrolled start is 2.5s (NOT raw 2.0s).
    let slice2 = try_render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 2880,
            duration_ticks: Some(480),
            step_ticks: Some(120),
            inclusive_end: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!((slice2.start_seconds - 2.5).abs() < 1e-3);
}

#[test]
fn h13_render_gmsu_accepts_cell_type_zero_audio_gear_and_clamps_volume() {
    let sr = 44100_u32;
    let mut bank = SampleBank::new(sr);
    let tone: Vec<f32> = (0..(sr as usize / 10))
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (sr as f32)).sin() * 0.5)
        .collect();
    bank.insert_sample("piano", 12, tone);

    let mut gd = [0u8; 10];
    gd[0] = 1; // piano
    gd[1] = 5; // row_y 5 -> semi 12

    let make_proj = |vol_pct: i32| {
        let mut p = GMSUProject::new(480, 120.0);
        // cell_type = 0 with note_id = ID_AUDIO_GEAR and populated gear_data
        p.events.push(GMSUEvent::new(
            0,
            120,
            0,
            ID_AUDIO_GEAR as i32,
            0,
            vol_pct,
            60,
            vol_pct,
            Some("piano"),
            Some(&gd),
        ));
        p
    };

    let r_zero = try_render_gmsu_events(&make_proj(0), &bank, 0, None, Some(120)).unwrap();
    let peak_zero = r_zero
        .stereo_interleaved
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(
        peak_zero > 1e-4,
        "cell_type=0 AudioGear with vol_pct=0 should clamp to 1 and be audible"
    );

    let r_100 = try_render_gmsu_events(&make_proj(100), &bank, 0, None, Some(120)).unwrap();
    let r_200 = try_render_gmsu_events(&make_proj(200), &bank, 0, None, Some(120)).unwrap();
    assert_eq!(r_100.stereo_interleaved, r_200.stereo_interleaved);
}

#[test]
fn m8_fallback_and_renders_fade_cleanly_to_zero() {
    let sr = 44100_u32;
    for (ikey, semi) in [("piano", 1), ("flute", 1), ("drum", 3), ("drum", 6)] {
        let wav = synthesize_fallback(ikey, semi, sr);
        assert_eq!(
            *wav.last().unwrap(),
            0.0,
            "{ikey} semi={semi} must end at 0.0"
        );
    }

    // Long 4.0s sample ringing past +2.2s render tail & past slice tail_sec > 0.0
    let mut bank = SampleBank::new(sr);
    let long_wav = vec![0.4_f32; (sr as usize) * 4];
    bank.insert_sample("piano", 12, long_wav);

    let mut proj = GMSUProject::new(480, 120.0);
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));

    let full = try_render_gmsu_events(&proj, &bank, 0, None, Some(120)).unwrap();
    let n = full.stereo_interleaved.len();
    assert_eq!(full.stereo_interleaved[n - 2], 0.0);
    assert_eq!(full.stereo_interleaved[n - 1], 0.0);

    let slice_tail = try_render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 0,
            duration_ticks: Some(480),
            tail_sec: 0.5,
            ..Default::default()
        },
    )
    .unwrap();
    let tail_pcm = slice_tail.to_pcm();
    let last_l = i16::from_le_bytes([tail_pcm[tail_pcm.len() - 4], tail_pcm[tail_pcm.len() - 3]]);
    let last_r = i16::from_le_bytes([tail_pcm[tail_pcm.len() - 2], tail_pcm[tail_pcm.len() - 1]]);
    assert_eq!((last_l, last_r), (0, 0));

    let mut grid = vec![vec![Cell::Note(0); 2]; STAFF_ROWS];
    grid[5][0] = Cell::Note(1);
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 2,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };
    let gmsf_res = try_render_gmsf_grid(&gmsf, &bank, 0).unwrap();
    let gn = gmsf_res.stereo_interleaved.len();
    assert_eq!(gmsf_res.stereo_interleaved[gn - 2], 0.0);
    assert_eq!(gmsf_res.stereo_interleaved[gn - 1], 0.0);
}

#[test]
fn m9_shaped_cache_distinguishes_staccato_and_sustain_across_tempo_change() {
    let sr = 44100_u32;
    let mut bank = SampleBank::new(sr);
    // 0.10s sine wave at ("piano", 12)
    let short_base: Vec<f32> = (0..(sr as usize / 10))
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (sr as f32)).sin() * 0.6)
        .collect();
    bank.insert_sample("piano", 12, short_base);

    let mut proj = GMSUProject::new(480, 60.0);
    // 60 BPM (1_000_000 us/qn) -> 240 BPM (250_000 us/qn) at tick 960
    proj.tempo_map = vec![(0, 1_000_000), (960, 250_000)];
    // Note 1 at tick 0: staccato (dt=60 < st=120), 60 BPM => 0.125s = 5512 frames
    proj.events.push(GMSUEvent::new(
        0,
        60,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    // Note 2 at tick 960 (t = 2.0s): sustain (dt=240 > st=120), 240 BPM => 0.125s = 5512 frames
    // Must OLA-loop past 0.10s (up to 0.125s + 0.065s = 0.190s) instead of reusing Note 1's 0.10s clip!
    proj.events.push(GMSUEvent::new(
        960,
        240,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));

    let rendered = try_render_gmsu_events(&proj, &bank, 0, None, Some(120)).unwrap();
    // At t = 2.0s + 0.13s = 2.13s, Note 2 is sustaining via OLA loop (> 0.10s base_wav length)
    let probe_start = (2.13 * (sr as f64)) as usize;
    let probe_end = (2.15 * (sr as f64)) as usize;
    let sustain_peak = (probe_start..probe_end)
        .map(|f| rendered.stereo_interleaved[f * 2].abs())
        .fold(0.0_f32, f32::max);
    assert!(
        sustain_peak > 0.02,
        "sustained note across tempo change should not reuse staccato cache, peak={sustain_peak}"
    );
}

#[test]
fn a3_slice_mono_stereo_f32_and_gmsu_with_timeline_parity() {
    let bank = SampleBank::new(44100);
    let proj = create_sample_project(120.0, 480);

    let slice = try_render_gmsu_slice_pcm(
        &proj,
        &bank,
        SliceRenderOptions {
            start_tick: 0,
            duration_ticks: Some(1920),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(slice.mono_f32().len(), slice.num_frames());
    let stereo = slice.stereo_f32();
    assert_eq!(stereo.len(), slice.num_frames() * 2);
    // Verify PCM bytes match mono_f32 quantized to i16 stereo
    let pcm = slice.to_pcm();
    assert_eq!(pcm.len(), slice.num_frames() * 4);
    for (i, &m) in slice.mono_f32().iter().enumerate() {
        assert_eq!(stereo[i * 2], m);
        assert_eq!(stereo[i * 2 + 1], m);
        let q_l = i16::from_le_bytes([pcm[i * 4], pcm[i * 4 + 1]]);
        let q_r = i16::from_le_bytes([pcm[i * 4 + 2], pcm[i * 4 + 3]]);
        assert_eq!(q_l, q_r);
    }

    let (with_tl, timeline) =
        try_render_gmsu_events_with_timeline(&proj, &bank, 0, None, Some(120)).unwrap();
    let plain = try_render_gmsu_events(&proj, &bank, 0, None, Some(120)).unwrap();
    assert_eq!(with_tl, plain);
    assert!(timeline.is_empty()); // no repeats in create_sample_project
}

#[test]
fn gms11_mono_render_parity_and_streaming_flac_validity() {
    let sr = 44100_u32;
    let bank = SampleBank::new(sr);
    let proj = create_sample_project(120.0, 480);

    // 1. GMSU mono render matches stereo render L/R sample-for-sample
    let (mono_res, mono_tl) =
        try_render_gmsu_events_mono_with_timeline(&proj, &bank, 0, None, Some(120)).unwrap();
    let (stereo_res, stereo_tl) =
        try_render_gmsu_events_with_timeline(&proj, &bank, 0, None, Some(120)).unwrap();
    assert_eq!(mono_tl, stereo_tl);
    assert_eq!(mono_res.sample_rate, stereo_res.sample_rate);
    assert_eq!(mono_res.duration_seconds, stereo_res.duration_seconds);
    assert_eq!(mono_res.mono.len() * 2, stereo_res.stereo_interleaved.len());
    for (i, &m) in mono_res.mono.iter().enumerate() {
        assert_eq!(stereo_res.stereo_interleaved[i * 2], m);
        assert_eq!(stereo_res.stereo_interleaved[i * 2 + 1], m);
    }
    let mono_plain = try_render_gmsu_events_mono(&proj, &bank, 0, None, Some(120)).unwrap();
    assert_eq!(mono_plain, mono_res);

    // Empty project mono render parity
    let empty_proj = GMSUProject::new(480, 120.0);
    let empty_mono = try_render_gmsu_events_mono(&empty_proj, &bank, 0, None, None).unwrap();
    let empty_stereo = try_render_gmsu_events(&empty_proj, &bank, 0, None, None).unwrap();
    assert_eq!(
        empty_mono.mono.len() * 2,
        empty_stereo.stereo_interleaved.len()
    );
    assert!(empty_mono.mono.iter().all(|&s| s == 0.0));

    // 2. GMSF mono render matches stereo render L/R sample-for-sample
    let mut grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
    grid[6][0] = Cell::Note(1);
    grid[13][1] = Cell::Note(ID_REPEAT_START);
    grid[7][1] = Cell::AudioGear(AudioGearCell::new(
        ID_AUDIO_GEAR,
        &[1, 6, 4, 5, 0, 0, 0, 0, 0, 0],
        85,
    ));
    grid[13][2] = Cell::Note(ID_REPEAT_END);
    grid[8][3] = Cell::Note(7);
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: 4,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };
    let gmsf_mono = try_render_gmsf_grid_mono(&gmsf, &bank, 0).unwrap();
    let gmsf_stereo = try_render_gmsf_grid(&gmsf, &bank, 0).unwrap();
    assert_eq!(gmsf_mono.col_timeline, gmsf_stereo.col_timeline);
    assert_eq!(gmsf_mono.sample_rate, gmsf_stereo.sample_rate);
    assert_eq!(gmsf_mono.duration_seconds, gmsf_stereo.duration_seconds);
    assert_eq!(
        gmsf_mono.mono.len() * 2,
        gmsf_stereo.stereo_interleaved.len()
    );
    for (i, &m) in gmsf_mono.mono.iter().enumerate() {
        assert_eq!(gmsf_stereo.stereo_interleaved[i * 2], m);
        assert_eq!(gmsf_stereo.stereo_interleaved[i * 2 + 1], m);
    }

    // 3. Mono WAV export matches stereo WAV export byte-for-byte
    let wav_mono = try_mono_f32_to_stereo_wav_bytes(&gmsf_mono.mono, sr).unwrap();
    let wav_stereo = encode_wav_stereo_f32(&gmsf_stereo.stereo_interleaved, sr).unwrap();
    assert_eq!(wav_mono, wav_stereo);

    // 4. Streaming FLAC encoder: mono-as-stereo matches stereo byte-for-byte and writes valid STREAMINFO
    // Use > 4096 frames (multi-block + partial final block)
    let multi_block_len = 10_000usize;
    let mono_signal: Vec<f32> = (0..multi_block_len)
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (sr as f32)).sin() * 0.7)
        .collect();
    let mut stereo_signal = Vec::with_capacity(multi_block_len * 2);
    for &m in &mono_signal {
        stereo_signal.push(m);
        stereo_signal.push(m);
    }
    let flac_from_mono = encode_flac_mono_as_stereo_f32(&mono_signal, sr).unwrap();
    let flac_from_stereo = encode_flac_stereo_f32(&stereo_signal, sr).unwrap();
    assert_eq!(flac_from_mono, flac_from_stereo);

    // Verify FLAC magic + STREAMINFO header (4 bytes "fLaC" + 4-byte metadata header + 34-byte STREAMINFO)
    assert!(flac_from_mono.len() > 42);
    assert_eq!(&flac_from_mono[0..4], b"fLaC");
    let block_type = flac_from_mono[4] & 0x7F;
    assert_eq!(block_type, 0, "first metadata block must be STREAMINFO");
    let block_len =
        u32::from_be_bytes([0, flac_from_mono[5], flac_from_mono[6], flac_from_mono[7]]);
    assert_eq!(block_len, 34);
    // STREAMINFO bytes 10..18 (offset 18..26 in file):
    // 20-bit sample_rate | 3-bit (channels - 1) | 5-bit (bits_per_sample - 1) | 36-bit total_samples
    let packed = u64::from_be_bytes(flac_from_mono[18..26].try_into().unwrap());
    let flac_sr = ((packed >> 44) & 0xF_FFFF) as u32;
    let flac_ch = (((packed >> 41) & 0x7) + 1) as u32;
    let flac_bps = (((packed >> 36) & 0x1F) + 1) as u32;
    let flac_total_samples = (packed & 0xF_FFFF_FFFF) as usize;
    assert_eq!(flac_sr, sr);
    assert_eq!(flac_ch, 2);
    assert_eq!(flac_bps, 16);
    assert_eq!(flac_total_samples, multi_block_len);

    // Error handling checks
    assert!(matches!(
        encode_flac_mono_as_stereo_f32(&[], sr),
        Err(AudioError::InvalidInput(_))
    ));
    assert!(matches!(
        encode_flac_mono_as_stereo_f32(&[0.0], 0),
        Err(AudioError::InvalidInput(_))
    ));
    assert!(matches!(
        encode_flac_stereo_f32(&[0.0, 0.0, 0.0], sr),
        Err(AudioError::InvalidInput(_))
    ));
}

#[test]
fn render_gmsf_huge_columns_on_empty_grid_does_not_oom() {
    let bank = SampleBank::new(44100);
    let empty_huge_cols = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: ID_AUDIO_GEAR,
        bpm: 120,
        columns: usize::MAX,
        rows: STAFF_ROWS,
        grid: Vec::new(),
        metadata: String::new(),
    };
    let rendered = try_render_gmsf_grid_mono(&empty_huge_cols, &bank, 0)
        .expect("empty grid with huge columns should not OOM");
    assert!(rendered.col_timeline.is_empty());
    assert!(!rendered.mono.is_empty());
}

#[test]
fn render_gmsu_caps_huge_note_duration_to_12s_sustain_limit() {
    let bank = SampleBank::new(8_000);
    let mut proj = GMSUProject::new(480, 120.0);
    // Single note with u32::MAX duration_ticks (would be millions of seconds uncapped).
    proj.events.push(GMSUEvent::new(
        0,
        u32::MAX as i64,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    let rendered = try_render_gmsu_events_mono(&proj, &bank, 0, None, Some(120))
        .expect("huge single-note duration_ticks should be capped to 12s sustain + 2.2s tail");
    assert!(
        (rendered.duration_seconds - 14.2).abs() < 0.05,
        "expected ~14.2s, got {:.3}s",
        rendered.duration_seconds
    );
    assert!(rendered.mono.iter().any(|&s| s.abs() > 1e-4));
}

#[test]
fn h08_render_gmsu_preserves_trailing_silence_for_range_and_project_duration() {
    let sr = 8_000_u32;
    let bank = SampleBank::new(sr);

    // 1 short note at tick 0 (0.5s at 120 BPM) inside an 8.0s (7680-tick) project.
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 7680;
    proj.events.push(GMSUEvent::new(
        0,
        480,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));

    // Full-song render preserves project.duration_ticks (8.0s) + 2.2s tail = 10.2s.
    let (full, _) = try_render_gmsu_events_mono_with_timeline(&proj, &bank, 0, None, Some(120))
        .expect("full song render");
    assert!(
        (full.duration_seconds - 10.2).abs() < 0.02,
        "expected ~10.2s full duration, got {:.3}s",
        full.duration_seconds
    );

    // Range render [0..3840] (4.0s) respects end_tick (4.0s + 2.2s = 6.2s), not truncated to 2.7s
    // and not expanded to project.duration_ticks (10.2s).
    let (range, _) =
        try_render_gmsu_events_mono_with_timeline(&proj, &bank, 0, Some(3840), Some(120))
            .expect("range render");
    assert!(
        (range.duration_seconds - 6.2).abs() < 0.02,
        "expected ~6.2s range duration, got {:.3}s",
        range.duration_seconds
    );

    // Empty range [3840..7680] (4.0s with no events) returns 4.0s of silence, not 0.25s.
    let (empty_range, _) =
        try_render_gmsu_events_mono_with_timeline(&proj, &bank, 3840, Some(7680), Some(120))
            .expect("empty range render");
    assert!(
        (empty_range.duration_seconds - 4.0).abs() < 0.02,
        "expected ~4.0s empty range silence, got {:.3}s",
        empty_range.duration_seconds
    );
    assert!(empty_range.mono.iter().all(|&s| s == 0.0));

    // Empty project with explicit duration_ticks (1920 = 2.0s) returns 2.0s of silence.
    let mut silent_proj = GMSUProject::new(480, 120.0);
    silent_proj.duration_ticks = 1920;
    let (silent_full, _) =
        try_render_gmsu_events_mono_with_timeline(&silent_proj, &bank, 0, None, Some(120))
            .expect("silent project render");
    assert!(
        (silent_full.duration_seconds - 2.0).abs() < 0.02,
        "expected ~2.0s silent project duration, got {:.3}s",
        silent_full.duration_seconds
    );
    assert!(silent_full.mono.iter().all(|&s| s == 0.0));

    // Empty project with duration_ticks == 0 still returns 0.25s fallback.
    let zero_proj = GMSUProject::new(480, 120.0);
    let (zero_full, _) =
        try_render_gmsu_events_mono_with_timeline(&zero_proj, &bank, 0, None, Some(120))
            .expect("zero-duration fallback render");
    assert!((zero_full.duration_seconds - 0.25).abs() < 1e-3);
}

#[test]
fn m06_sustained_note_crossing_tempo_change_uses_exact_timeline_span() {
    let sr = 16_000_u32;
    let mut bank = SampleBank::new(sr);
    // 0.12s sine base sample so sustained notes require OLA shaping to reach their target duration.
    let base: Vec<f32> = (0..(sr as usize * 12 / 100))
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (sr as f32)).sin() * 0.6)
        .collect();
    bank.insert_sample("piano", 12, base);

    let window_peak = |mono: &[f32], lo_sec: f64, hi_sec: f64| -> f32 {
        let lo = (lo_sec * (sr as f64)) as usize;
        let hi = ((hi_sec * (sr as f64)) as usize).min(mono.len());
        mono[lo..hi].iter().map(|s| s.abs()).fold(0.0_f32, f32::max)
    };

    // Case 1 (slowdown): 240 BPM (0..480 = 0.25s) -> 60 BPM (480..960 = 1.00s).
    // Note at tick 0 with duration_ticks = 960 spans 1.25s (NOT 0.50s from onset tempo).
    let mut slow_proj = GMSUProject::new(480, 240.0);
    slow_proj.tempo_map = vec![(0, 250_000), (480, 1_000_000)];
    slow_proj.events.push(GMSUEvent::new(
        0,
        960,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    let slow_audio = try_render_gmsu_events_mono(&slow_proj, &bank, 0, None, Some(120)).unwrap();
    let slow_mid_peak = window_peak(&slow_audio.mono, 0.95, 1.05);
    assert!(
        slow_mid_peak > 0.02,
        "note crossing slowdown must still sustain at 1.0s (expected ~1.25s total), peak={slow_mid_peak}"
    );
    let slow_after_peak = window_peak(&slow_audio.mono, 1.45, 1.55);
    assert!(
        slow_after_peak < 1e-4,
        "note crossing slowdown should be silent after 1.25s + 0.065s release, peak={slow_after_peak}"
    );

    // Case 2 (speedup): 60 BPM (0..480 = 1.00s) -> 240 BPM (480..960 = 0.25s).
    // Note at tick 0 with duration_ticks = 960 spans 1.25s (NOT 2.00s from onset tempo).
    let mut fast_proj = GMSUProject::new(480, 60.0);
    fast_proj.tempo_map = vec![(0, 1_000_000), (480, 250_000)];
    fast_proj.events.push(GMSUEvent::new(
        0,
        960,
        0,
        1,
        5,
        100,
        60,
        100,
        Some("piano"),
        None,
    ));
    let fast_audio = try_render_gmsu_events_mono(&fast_proj, &bank, 0, None, Some(120)).unwrap();
    let fast_mid_peak = window_peak(&fast_audio.mono, 1.05, 1.15);
    assert!(
        fast_mid_peak > 0.02,
        "note crossing speedup should still sustain at 1.1s (expected ~1.25s total), peak={fast_mid_peak}"
    );
    let fast_after_peak = window_peak(&fast_audio.mono, 1.45, 1.55);
    assert!(
        fast_after_peak < 1e-4,
        "note crossing speedup must end after 1.25s + 0.065s release (not stretch to 2.0s), peak={fast_after_peak}"
    );
}
