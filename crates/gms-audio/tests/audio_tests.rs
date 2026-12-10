use std::path::PathBuf;

use gms_audio::{
    audition_single_cell, decode_riff_wav_bytes, encode_flac_stereo_f32, encode_wav_stereo_f32,
    f32_ieee_to_wav_bytes, f32_to_wav_bytes, pcm16_to_wav_bytes, render_gmsf_grid,
    render_gmsu_events, render_gmsu_slice_pcm, render_gmsu_slice_wav, sha256_hex,
    shape_waveform_for_duration, synthesize_fallback, tanh_stereo_interleaved, try_render_gmsf_grid,
    try_render_gmsu_events, try_render_gmsu_slice_pcm, zip_cache_key, AudioError, SampleBank,
    SliceRenderOptions, MAX_SAMPLE_FRAMES,
};
use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::models::cells::{AudioGearCell, Cell};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS};

fn build_wav(
    audio_fmt: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    data_bytes: &[u8],
    extra_fmt: &[u8],
    pre_chunk: &[u8],
) -> Vec<u8> {
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * (block_align as u32);

    let mut fmt_body = Vec::new();
    fmt_body.extend_from_slice(&audio_fmt.to_le_bytes());
    fmt_body.extend_from_slice(&channels.to_le_bytes());
    fmt_body.extend_from_slice(&sample_rate.to_le_bytes());
    fmt_body.extend_from_slice(&byte_rate.to_le_bytes());
    fmt_body.extend_from_slice(&block_align.to_le_bytes());
    fmt_body.extend_from_slice(&bits_per_sample.to_le_bytes());
    fmt_body.extend_from_slice(extra_fmt);

    let mut fmt_chunk = Vec::new();
    fmt_chunk.extend_from_slice(b"fmt ");
    fmt_chunk.extend_from_slice(&(fmt_body.len() as u32).to_le_bytes());
    fmt_chunk.extend_from_slice(&fmt_body);
    if fmt_body.len() & 1 == 1 {
        fmt_chunk.push(0);
    }

    let mut data_chunk = Vec::new();
    data_chunk.extend_from_slice(b"data");
    data_chunk.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
    data_chunk.extend_from_slice(data_bytes);
    if data_bytes.len() & 1 == 1 {
        data_chunk.push(0);
    }

    let mut payload = Vec::new();
    payload.extend_from_slice(b"WAVE");
    payload.extend_from_slice(pre_chunk);
    payload.extend_from_slice(&fmt_chunk);
    payload.extend_from_slice(&data_chunk);

    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    wav.extend_from_slice(&payload);
    wav
}

#[test]
fn riff_decodes_pcm_8_16_24_32_and_float32() {
    // 8-bit unsigned PCM
    let w8 = build_wav(1, 1, 44100, 8, &[128, 255, 0, 128, 192, 64], &[], &[]);
    let a8 = decode_riff_wav_bytes(&w8, 44100).unwrap();
    assert_eq!(a8.len(), 6);
    assert!((a8[0] - 0.0).abs() < 1e-4);
    assert!((a8[2] - (-1.0)).abs() < 1e-4);

    // 16-bit signed PCM
    let mut pcm16 = Vec::new();
    for s in [0_i16, 16384, -16384, 32767] {
        pcm16.extend_from_slice(&s.to_le_bytes());
    }
    let w16 = build_wav(1, 1, 44100, 16, &pcm16, &[], &[]);
    let a16 = decode_riff_wav_bytes(&w16, 44100).unwrap();
    assert!((a16[1] - 0.5).abs() < 1e-3);
    assert!((a16[2] - (-0.5)).abs() < 1e-3);

    // 24-bit signed PCM
    let mut pcm24 = Vec::new();
    pcm24.extend_from_slice(&[0x00, 0x00, 0x40]); // +0.5
    pcm24.extend_from_slice(&[0x00, 0x00, 0xC0]); // -0.5
    let w24 = build_wav(1, 1, 44100, 24, &pcm24, &[], &[]);
    let a24 = decode_riff_wav_bytes(&w24, 44100).unwrap();
    assert!((a24[0] - 0.5).abs() < 1e-3);
    assert!((a24[1] - (-0.5)).abs() < 1e-3);

    // 32-bit signed PCM
    let mut pcm32 = Vec::new();
    pcm32.extend_from_slice(&(1_i32 << 30).to_le_bytes());
    pcm32.extend_from_slice(&(-(1_i32 << 30)).to_le_bytes());
    let w32 = build_wav(1, 1, 44100, 32, &pcm32, &[], &[]);
    let a32 = decode_riff_wav_bytes(&w32, 44100).unwrap();
    assert!((a32[0] - 0.5).abs() < 1e-3);
    assert!((a32[1] - (-0.5)).abs() < 1e-3);

    // 32-bit IEEE Float
    let mut f32_bytes = Vec::new();
    for v in [0.25_f32, -0.75, 0.5] {
        f32_bytes.extend_from_slice(&v.to_le_bytes());
    }
    let wf32 = build_wav(3, 1, 44100, 32, &f32_bytes, &[], &[]);
    let af32 = decode_riff_wav_bytes(&wf32, 44100).unwrap();
    assert!((af32[0] - 0.25).abs() < 1e-5);
    assert!((af32[1] - (-0.75)).abs() < 1e-5);
}

#[test]
fn riff_extensible_stereo_odd_chunk_and_resample() {
    let mut list_chunk = Vec::new();
    list_chunk.extend_from_slice(b"LIST");
    list_chunk.extend_from_slice(&3_u32.to_le_bytes());
    list_chunk.extend_from_slice(b"abc\x00");

    let mut extra = Vec::new();
    extra.extend_from_slice(&22_u16.to_le_bytes());
    extra.extend_from_slice(&16_u16.to_le_bytes());
    extra.extend_from_slice(&3_u32.to_le_bytes());
    extra.extend_from_slice(&1_u16.to_le_bytes()); // PCM subformat
    extra.extend_from_slice(&[0_u8; 14]);

    let mut stereo_samples = Vec::new();
    for s in [16384_i16, 0, -16384, 0] {
        stereo_samples.extend_from_slice(&s.to_le_bytes());
    }
    let wav = build_wav(0xFFFE, 2, 22050, 16, &stereo_samples, &extra, &list_chunk);
    let arr = decode_riff_wav_bytes(&wav, 44100).unwrap();
    assert_eq!(arr.len(), 4);
    assert!((arr[0] - 0.25).abs() < 1e-3);
    assert!((arr[3] - (-0.25)).abs() < 1e-3);
}

#[test]
fn riff_rejects_invalid_and_roundtrips_writers() {
    assert!(decode_riff_wav_bytes(b"NOT_A_WAV_012345678901234567890123456789012345", 44100).is_err());
    assert!(decode_riff_wav_bytes(&build_wav(2, 1, 44100, 16, &[0, 0], &[], &[]), 44100).is_err());
    assert!(decode_riff_wav_bytes(b"RIFF\x18\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00", 44100).is_err());

    let wav_f32 = f32_to_wav_bytes(&[0.5, -0.5, 0.25, -0.25], 44100, 1);
    let dec = decode_riff_wav_bytes(&wav_f32, 44100).unwrap();
    assert_eq!(dec.len(), 4);
    assert!((dec[0] - 0.5).abs() < 1e-3);

    let wav_ieee = f32_ieee_to_wav_bytes(&[0.5, -0.5, 0.25, -0.25], 44100, 1);
    let dec_ieee = decode_riff_wav_bytes(&wav_ieee, 44100).unwrap();
    assert!((dec_ieee[1] - (-0.5)).abs() < 1e-6);

    let wav_pcm = pcm16_to_wav_bytes(&[0, 0, 0xFF, 0x3F], 44100, 1);
    assert_eq!(&wav_pcm[..4], b"RIFF");
}

#[test]
fn load_real_notes_zip_and_export_wav_flac() {
    // Workspace cargo tests run with cwd = crates/gms-audio (or workspace root).
    // Locate ../../../notes.zip relative to CARGO_MANIFEST_DIR.
    let zip_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../notes.zip");
    assert!(
        zip_path.exists(),
        "Expected notes.zip at {}",
        zip_path.display()
    );
    let zip_bytes = std::fs::read(&zip_path).expect("read notes.zip");

    let key1 = zip_cache_key(&zip_bytes, 44100);
    let key2 = format!("{}:44100", sha256_hex(&zip_bytes));
    assert_eq!(key1, key2);

    let bank = SampleBank::from_zip_bytes(&zip_bytes, 44100).expect("load notes.zip");
    assert_eq!(bank.sample_count(), 269);
    assert_eq!(bank.cache_key().as_deref(), Some(key1.as_str()));

    // Exact hit on piano semitone 12
    let piano12 = bank.get_waveform_for_key_semi("piano", 12);
    assert!(piano12.len() > 1000);

    // Pitch-shift on spooky semitone 25 (notes.zip only has natural pitches 1..24 for spooky)
    assert!(bank.get_exact("spooky", 25).is_none());
    let spooky25 = bank.get_waveform_for_key_semi("spooky", 25);
    let spooky24 = bank.get_exact("spooky", 24).unwrap();
    let expected_ratio = 2.0_f64.powf(1.0 / 12.0);
    let expected_len = ((spooky24.len() as f64) / expected_ratio).round_ties_even() as usize;
    assert_eq!(spooky25.len(), expected_len);

    // Shape sustained note (2.0s) via OLA loop
    let shaped_long = shape_waveform_for_duration(&piano12, "piano", 1920, 120, 0.5 / 480.0, 44100);
    assert!(shaped_long.len() > piano12.len());
    // Shape staccato note (0.04s)
    let shaped_short = shape_waveform_for_duration(&piano12, "piano", 38, 120, 0.5 / 480.0, 44100);
    assert!(shaped_short.len() < piano12.len());

    // Stereo tanh mix -> WAV & FLAC export
    let stereo = tanh_stereo_interleaved(&shaped_short);
    let wav = encode_wav_stereo_f32(&stereo, 44100).expect("WAV export");
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");

    let flac = encode_flac_stereo_f32(&stereo, 44100).expect("FLAC export");
    assert_eq!(&flac[..4], b"fLaC");
    assert!(flac.len() > 42);
}

#[test]
fn fallback_synth_drums_and_melodic_are_deterministic_and_audible() {
    for semi in 0..=6 {
        let a = synthesize_fallback("drum", semi, 44100);
        let b = synthesize_fallback("drum", semi, 44100);
        assert_eq!(a, b);
        let peak = a.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(peak > 0.05, "drum {semi} should be audible, peak={peak}");
    }
    let piano = synthesize_fallback("piano", 12, 44100);
    assert_eq!(piano.len(), (44100.0 * 0.65) as usize);
    let peak = piano.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(peak > 0.1 && peak < 0.6);
}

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
    assert_eq!(empty_rendered.stereo_interleaved.len(), (44100.0 * 0.25) as usize * 2);

    // GMSF grid with repeat markers and AudioGear
    let mut grid = vec![vec![Cell::Note(0); 4]; STAFF_ROWS];
    grid[6][0] = Cell::Note(1);
    grid[13][1] = Cell::Note(ID_REPEAT_START);
    grid[7][1] = Cell::AudioGear(AudioGearCell::new(ID_AUDIO_GEAR, &[1, 6, 4, 5, 0, 0, 0, 0, 0, 0], 85));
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
fn riff_rejects_extreme_sample_rates_and_oversized_resampling() {
    // sample_rate = 1 Hz (below MIN_WAV_SAMPLE_RATE = 1000)
    let sr1 = build_wav(1, 1, 1, 16, &[0, 0, 0, 0], &[], &[]);
    assert!(matches!(
        decode_riff_wav_bytes(&sr1, 44100),
        Err(AudioError::InvalidRiff(_))
    ));

    // sample_rate = 999 Hz (below MIN_WAV_SAMPLE_RATE = 1000)
    let sr999 = build_wav(1, 1, 999, 16, &[0, 0, 0, 0], &[], &[]);
    assert!(matches!(
        decode_riff_wav_bytes(&sr999, 44100),
        Err(AudioError::InvalidRiff(_))
    ));

    // sample_rate = 384_001 Hz (above MAX_WAV_SAMPLE_RATE = 384_000)
    let sr_hi = build_wav(1, 1, 384_001, 16, &[0, 0, 0, 0], &[], &[]);
    assert!(matches!(
        decode_riff_wav_bytes(&sr_hi, 44100),
        Err(AudioError::InvalidRiff(_))
    ));

    // Resampling amplification exceeding MAX_SAMPLE_FRAMES (65_000 * 48 = 3_120_000 > 2_880_000)
    let pcm8 = vec![128_u8; 65_000];
    let wav_amp = build_wav(1, 1, 1_000, 8, &pcm8, &[], &[]);
    assert!(MAX_SAMPLE_FRAMES < 65_000 * 48);
    assert!(matches!(
        decode_riff_wav_bytes(&wav_amp, 48_000),
        Err(AudioError::InvalidRiff(_))
    ));
}

#[test]
fn sample_bank_load_zip_enforces_entry_and_total_byte_caps() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    // 1. Single entry exceeding MAX_ZIP_ENTRY_BYTES (16 MiB)
    let mut zip_buf = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut zip_buf);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("piano_0.wav", opts).unwrap();
        let chunk = vec![0_u8; 1024 * 1024];
        for _ in 0..17 {
            zw.write_all(&chunk).unwrap();
        }
        zw.finish().unwrap();
    }
    assert!(matches!(
        SampleBank::from_zip_bytes(&zip_buf, 44100),
        Err(AudioError::ZipError(_))
    ));

    // 2. Multiple entries under per-entry cap whose sum exceeds MAX_ZIP_TOTAL_BYTES (128 MiB)
    let mut zip_total_buf = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut zip_total_buf);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let chunk = vec![0_u8; 1024 * 1024];
        for i in 0..9 {
            zw.start_file(format!("piano_{i}.wav"), opts).unwrap();
            for _ in 0..15 {
                zw.write_all(&chunk).unwrap();
            }
        }
        zw.finish().unwrap();
    }
    assert!(matches!(
        SampleBank::from_zip_bytes(&zip_total_buf, 44100),
        Err(AudioError::ZipError(_))
    ));
}

#[test]
fn sample_bank_rejects_zero_valid_wav_zip_and_export_rejects_empty() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    // 1. ZIP containing no valid WAVs returns Err (H15)
    let mut empty_wav_zip = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut empty_wav_zip);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default();
        zw.start_file("readme.txt", opts).unwrap();
        zw.write_all(b"not a wav").unwrap();
        zw.start_file("piano_0.wav", opts).unwrap();
        zw.write_all(b"CORRUPT").unwrap();
        zw.finish().unwrap();
    }
    assert!(matches!(
        SampleBank::from_zip_bytes(&empty_wav_zip, 44100),
        Err(AudioError::ZipError(_))
    ));

    // 2. Empty stereo buffer rejected on WAV / FLAC export
    assert!(matches!(
        encode_wav_stereo_f32(&[], 44100),
        Err(AudioError::InvalidInput(_))
    ));
    assert!(matches!(
        encode_flac_stereo_f32(&[], 44100),
        Err(AudioError::InvalidInput(_))
    ));

    // 3. Repeat marker at tick 4B returns RenderLimitExceeded cleanly without OOM
    let bank = SampleBank::new(44100);
    let mut repeat_oom_proj = GMSUProject::new(480, 120.0);
    repeat_oom_proj.events.push(GMSUEvent::new(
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
    assert!(matches!(
        try_render_gmsu_events(&repeat_oom_proj, &bank, 0, None, Some(120)),
        Err(AudioError::RenderLimitExceeded(_))
    ));
}
