use std::path::PathBuf;

use gms_audio::{
    encode_flac_stereo_f32, encode_wav_stereo_f32, fallback_base_midi_by_key, sha256_hex,
    shape_waveform_for_duration, synthesize_fallback, tanh_stereo_interleaved,
    try_render_gmsu_events, zip_cache_key, AudioError, SampleBank,
};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::ID_REPEAT_START;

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

#[test]
fn h14_fallback_synth_c_tuning_unison_across_instruments() {
    let expected = [
        ("piano", 60),
        ("bass", 24),
        ("flute", 72),
        ("sax", 48),
        ("violin", 60),
        ("guitar", 48),
        ("eguitar", 48),
        ("lyre", 60),
        ("trumpet", 60),
        ("spooky", 60),
        ("festive", 60),
    ];

    let sr = 44100_u32;
    for &(ikey, expected_midi) in &expected {
        assert_eq!(
            fallback_base_midi_by_key(ikey) + 1,
            expected_midi,
            "base midi for {ikey}"
        );
        assert_eq!(expected_midi % 12, 0, "{ikey} semi=1 must be C");

        let wav = synthesize_fallback(ikey, 1, sr);
        // Check fundamental DFT magnitude at expected C vs +-1 semitone
        let dft_mag = |midi: i32| -> f64 {
            let freq = 440.0 * 2.0_f64.powf((midi - 69) as f64 / 12.0);
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for (i, &s) in wav.iter().enumerate() {
                let ang = 2.0 * std::f64::consts::PI * freq * (i as f64) / (sr as f64);
                re += (s as f64) * ang.cos();
                im += (s as f64) * ang.sin();
            }
            re.hypot(im)
        };
        let mag_c = dft_mag(expected_midi);
        let mag_flat = dft_mag(expected_midi - 1);
        let mag_sharp = dft_mag(expected_midi + 1);
        assert!(
            mag_c > mag_flat * 1.8 && mag_c > mag_sharp * 1.8,
            "{ikey} fallback semi=1 peaked off-C: c={mag_c}, flat={mag_flat}, sharp={mag_sharp}"
        );
    }
}

#[test]
fn x_e4c37e625b_rejects_fake_and_multiple_eocd_payloads() {
    // 1. Backtracking DoS payload: thousands of fake PK\x05\x06 signatures in tail
    let mut fake_eocd_flood = Vec::with_capacity(65_557);
    for _ in 0..2_000 {
        fake_eocd_flood.extend_from_slice(b"PK\x05\x06");
        fake_eocd_flood.extend_from_slice(&[0u8; 18]);
    }
    assert!(matches!(
        SampleBank::from_zip_bytes(&fake_eocd_flood, 44100),
        Err(AudioError::ZipError(_))
    ));

    // 2. Single EOCD with mismatched comment length
    let mut bad_comment = vec![0u8; 30];
    bad_comment[0..4].copy_from_slice(b"PK\x05\x06");
    bad_comment[20..22].copy_from_slice(&0u16.to_le_bytes()); // 8 trailing bytes left over
    assert!(matches!(
        SampleBank::from_zip_bytes(&bad_comment, 44100),
        Err(AudioError::ZipError(_))
    ));

    // 3. Single EOCD declaring entries > MAX_ZIP_ENTRIES
    let mut too_many = vec![0u8; 22];
    too_many[0..4].copy_from_slice(b"PK\x05\x06");
    let over = (gms_audio::bank::MAX_ZIP_ENTRIES as u16) + 1;
    too_many[8..10].copy_from_slice(&over.to_le_bytes());
    too_many[10..12].copy_from_slice(&over.to_le_bytes());
    assert!(matches!(
        SampleBank::from_zip_bytes(&too_many, 44100),
        Err(AudioError::ZipError(_))
    ));

    // 4. Single EOCD with central directory pointing past EOCD
    let mut bad_cd = vec![0u8; 22];
    bad_cd[0..4].copy_from_slice(b"PK\x05\x06");
    bad_cd[8..10].copy_from_slice(&1u16.to_le_bytes());
    bad_cd[10..12].copy_from_slice(&1u16.to_le_bytes());
    bad_cd[12..16].copy_from_slice(&100u32.to_le_bytes()); // cd_size
    bad_cd[16..20].copy_from_slice(&0u32.to_le_bytes()); // cd_offset
    assert!(matches!(
        SampleBank::from_zip_bytes(&bad_cd, 44100),
        Err(AudioError::ZipError(_))
    ));
}

#[test]
fn x_037a4f0b38_parse_sample_filename_rejects_out_of_range_semitones() {
    use gms_audio::parse_sample_filename;

    assert_eq!(parse_sample_filename("piano_0.wav"), Some(("piano", 0)));
    assert_eq!(parse_sample_filename("piano_25.wav"), Some(("piano", 25)));
    assert_eq!(
        parse_sample_filename("notes/spanish_guitar_12.wav"),
        Some(("guitar", 12))
    );
    assert_eq!(parse_sample_filename("piano_26.wav"), None);
    assert_eq!(parse_sample_filename("piano_99.wav"), None);
    assert_eq!(parse_sample_filename("notes/spanish_guitar_99.wav"), None);
}

#[test]
fn f_97a0083fef_x_86eb1fa693_zip_corrupt_read_and_decoded_frame_caps() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    // 1. Corrupt-CRC entries still count toward MAX_ZIP_TOTAL_BYTES even when read_to_end fails
    let mut zip_corrupt_buf = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut zip_corrupt_buf);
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
    // Corrupt CRC32 field of local file headers (offset +14 from PK\x03\x04) so read_to_end errors
    for pos in 0..zip_corrupt_buf.len().saturating_sub(18) {
        if &zip_corrupt_buf[pos..pos + 4] == b"PK\x03\x04" {
            zip_corrupt_buf[pos + 14] ^= 0xFF;
        }
    }
    let err = SampleBank::from_zip_bytes(&zip_corrupt_buf, 44100).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("decompressed size") || msg.contains("limit"),
        "Expected cumulative size limit error even on corrupt CRC reads, got: {msg}"
    );

    // 2. Decoded f32 frame cap (MAX_BANK_DECODED_FRAMES = 32_000_000)
    // Build a tiny 8-bit 1000 Hz mono WAV (58_000 samples = 58s) -> resampled to 48_000 Hz = 2_784_000 frames.
    // 12 entries = 33_408_000 frames > 32_000_000, while raw ZIP is only ~20 KiB.
    let mut small_wav = Vec::new();
    let pcm8 = vec![128u8; 58_000];
    gms_audio::write_wav_header(&mut small_wav, 1, 1, 1_000, 8, pcm8.len() as u32);
    small_wav.extend_from_slice(&pcm8);

    let mut zip_frames_buf = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut zip_frames_buf);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..12 {
            zw.start_file(format!("piano_{i}.wav"), opts).unwrap();
            zw.write_all(&small_wav).unwrap();
        }
        zw.finish().unwrap();
    }
    let err = SampleBank::from_zip_bytes(&zip_frames_buf, 48_000).unwrap_err();
    assert!(
        err.to_string().contains("decoded audio exceeds"),
        "Expected MAX_BANK_DECODED_FRAMES error, got: {err}"
    );

    // 3. FLAC export rejects sample rate above FLAC spec max
    assert!(matches!(
        encode_flac_stereo_f32(
            &[0.0, 0.0, 0.1, 0.1],
            gms_audio::export::MAX_FLAC_SAMPLE_RATE + 1
        ),
        Err(AudioError::InvalidInput(_))
    ));
}
