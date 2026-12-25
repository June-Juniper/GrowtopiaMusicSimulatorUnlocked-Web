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

#[test]
fn valid_zip_containing_raw_eocd_signature_bytes_in_payload_loads_cleanly() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let sr = 44100_u32;
    let wav = gms_audio::f32_to_wav_bytes(&[0.0, 0.25, -0.25, 0.5, -0.5, 0.0, 0.1, -0.1], sr, 1);

    let mut zip_buf = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut zip_buf);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("piano_12.wav", opts).unwrap();
        zw.write_all(&wav).unwrap();
        // Stored entry containing raw PK\x05\x06 bytes inside the trailing 65,557-byte window.
        zw.start_file("extra_meta.bin", opts).unwrap();
        zw.write_all(b"header PK\x05\x06 middle PK\x05\x06 footer")
            .unwrap();
        zw.finish().unwrap();
    }

    let bank = SampleBank::from_zip_bytes(&zip_buf, sr)
        .expect("valid ZIP with raw PK\\x05\\x06 bytes in stored payload should load");
    assert_eq!(bank.sample_count(), 1);
    assert!(bank.get_exact("piano", 12).is_some());
}

#[test]
fn get_waveform_for_key_semi_handles_extreme_semitone_values_without_overflow() {
    let sr = 44100_u32;
    let mut bank = SampleBank::new(sr);
    bank.insert_sample("piano", 12, vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);

    for extreme_semi in [i32::MIN, i32::MAX, -100_000, 100_000] {
        let wav = bank.get_waveform_for_key_semi("piano", extreme_semi);
        assert!(!wav.is_empty());
        assert!(wav.iter().all(|s| s.is_finite()));
    }
}

#[test]
fn synthesize_fallback_and_empty_bank_handle_extreme_semitone_values() {
    let sr = 44100_u32;
    let empty_bank = SampleBank::new(sr);

    for inst_key in ["piano", "bass", "flute", "drum"] {
        for extreme_semi in [i32::MIN, i32::MAX, -100_000, 100_000] {
            let synth_wav = synthesize_fallback(inst_key, extreme_semi, sr);
            assert!(
                !synth_wav.is_empty(),
                "synthesize_fallback({inst_key}, {extreme_semi}) should be non-empty"
            );
            assert!(
                synth_wav.iter().all(|s| s.is_finite()),
                "synthesize_fallback({inst_key}, {extreme_semi}) produced non-finite samples"
            );

            let bank_wav = empty_bank.get_waveform_for_key_semi(inst_key, extreme_semi);
            assert!(
                !bank_wav.is_empty(),
                "empty_bank.get_waveform_for_key_semi({inst_key}, {extreme_semi}) should be non-empty"
            );
            assert!(
                bank_wav.iter().all(|s| s.is_finite()),
                "empty_bank.get_waveform_for_key_semi({inst_key}, {extreme_semi}) produced non-finite samples"
            );
        }
    }
}

#[test]
fn validate_zip_eocd_rejects_trailing_malicious_eocd_even_with_valid_decoy_eocd() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let sr = 44100_u32;
    let wav = gms_audio::f32_to_wav_bytes(&[0.0, 0.25, -0.25, 0.5, -0.5, 0.0, 0.1, -0.1], sr, 1);

    let mut base_zip = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut base_zip);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("piano_12.wav", opts).unwrap();
        zw.write_all(&wav).unwrap();
        zw.finish().unwrap();
    }

    // Sanity check: the unmodified archive loads cleanly.
    assert!(SampleBank::from_zip_bytes(&base_zip, sr).is_ok());

    // Patch the valid decoy EOCD's comment_len to 22 so that appending a 22-byte
    // trailing malicious EOCD keeps `comment_len == remaining` for BOTH EOCD records.
    let eocd_comment_len_offset = base_zip.len() - 2;
    base_zip[eocd_comment_len_offset..].copy_from_slice(&22u16.to_le_bytes());

    // Case 1: Trailing ZIP64 sentinel EOCD (total_entries = 0xFFFF, cd_size/cd_offset = 0xFFFF_FFFF)
    let mut zip64_trailing = base_zip.clone();
    let mut malicious_zip64_eocd = [0u8; 22];
    malicious_zip64_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    malicious_zip64_eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    malicious_zip64_eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
    malicious_zip64_eocd[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    malicious_zip64_eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    malicious_zip64_eocd[20..22].copy_from_slice(&0u16.to_le_bytes());
    zip64_trailing.extend_from_slice(&malicious_zip64_eocd);

    let err = SampleBank::from_zip_bytes(&zip64_trailing, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("ZIP64")),
        "Expected ZIP64 rejection on trailing malicious EOCD, got: {err}"
    );

    // Case 2: Trailing EOCD with total_entries > MAX_ZIP_ENTRIES
    let mut too_many_trailing = base_zip;
    let mut malicious_entries_eocd = [0u8; 22];
    let over = (gms_audio::bank::MAX_ZIP_ENTRIES as u16) + 1;
    malicious_entries_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    malicious_entries_eocd[8..10].copy_from_slice(&over.to_le_bytes());
    malicious_entries_eocd[10..12].copy_from_slice(&over.to_le_bytes());
    malicious_entries_eocd[20..22].copy_from_slice(&0u16.to_le_bytes());
    too_many_trailing.extend_from_slice(&malicious_entries_eocd);

    let err = SampleBank::from_zip_bytes(&too_many_trailing, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("exceeding maximum")),
        "Expected MAX_ZIP_ENTRIES rejection on trailing malicious EOCD, got: {err}"
    );
}

#[test]
fn validate_zip_eocd_rejects_trailing_byte_and_fake_eof_eocd_bypasses() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let sr = 44100_u32;
    let wav = gms_audio::f32_to_wav_bytes(&[0.0, 0.25, -0.25, 0.5, -0.5, 0.0, 0.1, -0.1], sr, 1);

    // 1. Trailing-byte bypass: valid decoy EOCD whose comment covers a malicious trailing EOCD
    //    plus 1 trailing byte (0x00), so the inner EOCD has comment_len (0) != remaining (1)
    //    while the outer decoy EOCD has comment_len (23) == remaining (23).
    let mut decoy_zip = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut decoy_zip);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("piano_12.wav", opts).unwrap();
        zw.write_all(&wav).unwrap();
        zw.finish().unwrap();
    }
    let eocd_comment_len_offset = decoy_zip.len() - 2;
    decoy_zip[eocd_comment_len_offset..].copy_from_slice(&23u16.to_le_bytes());

    let mut trailing_malicious_eocd = [0u8; 22];
    trailing_malicious_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    trailing_malicious_eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    trailing_malicious_eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
    trailing_malicious_eocd[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    trailing_malicious_eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    decoy_zip.extend_from_slice(&trailing_malicious_eocd);
    decoy_zip.push(0x00);

    let mut bank = SampleBank::new(sr);
    let err = bank.load_zip_bytes(&decoy_zip).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("embedded EOCD signature")),
        "Expected embedded EOCD signature rejection on trailing-byte bypass, got: {err}"
    );

    // 2. Fake EOF EOCD backtracking bypass: 4-byte PK\x01\x02 stub at offset 0 followed by
    //    a 22-byte EOF EOCD claiming total_entries = 1, cd_offset = 0, cd_size = 4.
    let mut fake_eof_payload = Vec::with_capacity(26);
    fake_eof_payload.extend_from_slice(b"PK\x01\x02");
    let mut fake_eof_eocd = [0u8; 22];
    fake_eof_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    fake_eof_eocd[8..10].copy_from_slice(&1u16.to_le_bytes()); // disk_entries
    fake_eof_eocd[10..12].copy_from_slice(&1u16.to_le_bytes()); // total_entries
    fake_eof_eocd[12..16].copy_from_slice(&4u32.to_le_bytes()); // cd_size
    fake_eof_eocd[16..20].copy_from_slice(&0u32.to_le_bytes()); // cd_offset
    fake_eof_payload.extend_from_slice(&fake_eof_eocd);

    let err = bank.load_zip_bytes(&fake_eof_payload).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("truncated")),
        "Expected truncated CDFH rejection on fake EOF EOCD bypass, got: {err}"
    );

    // 3. ZIP64 EOCD locator (PK\x06\x07) immediately preceding an otherwise-valid EOCD.
    let mut zip64_locator_payload = Vec::with_capacity(42);
    let mut locator = [0u8; 20];
    locator[0..4].copy_from_slice(b"PK\x06\x07");
    zip64_locator_payload.extend_from_slice(&locator);
    let mut empty_eocd = [0u8; 22];
    empty_eocd[0..4].copy_from_slice(b"PK\x05\x06");
    zip64_locator_payload.extend_from_slice(&empty_eocd);

    let err = bank.load_zip_bytes(&zip64_locator_payload).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("ZIP64")),
        "Expected ZIP64 rejection when ZIP64 EOCD locator precedes EOCD, got: {err}"
    );
}

#[test]
fn validate_zip_eocd_scoped_zip64_locator_and_cdfh_checks() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let sr = 44100_u32;
    let wav = gms_audio::f32_to_wav_bytes(&[0.0, 0.25, -0.25, 0.5, -0.5, 0.0, 0.1, -0.1], sr, 1);

    // Helper: build a valid single-entry ZIP with optional custom CDFH extra field and entry comment.
    let build_single_entry_zip = |extra_field: &[u8],
                                  entry_comment: &[u8]|
     -> (Vec<u8>, usize, usize) {
        let mut base = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut base);
            let mut zw = zip::ZipWriter::new(cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zw.start_file("piano_12.wav", opts).unwrap();
            zw.write_all(&wav).unwrap();
            zw.finish().unwrap();
        }
        let eocd_pos = base.len() - 22;
        assert_eq!(&base[eocd_pos..eocd_pos + 4], b"PK\x05\x06");
        let cd_offset = u32::from_le_bytes([
            base[eocd_pos + 16],
            base[eocd_pos + 17],
            base[eocd_pos + 18],
            base[eocd_pos + 19],
        ]) as usize;
        assert_eq!(&base[cd_offset..cd_offset + 4], b"PK\x01\x02");
        let fname_len = u16::from_le_bytes([base[cd_offset + 28], base[cd_offset + 29]]) as usize;
        let orig_extra_len =
            u16::from_le_bytes([base[cd_offset + 30], base[cd_offset + 31]]) as usize;
        let orig_comment_len =
            u16::from_le_bytes([base[cd_offset + 32], base[cd_offset + 33]]) as usize;
        let orig_cd_end = cd_offset + 46 + fname_len + orig_extra_len + orig_comment_len;
        assert_eq!(orig_cd_end, eocd_pos);

        let mut out = Vec::new();
        // Local file header + data + fixed CDFH + filename
        out.extend_from_slice(&base[..cd_offset + 46 + fname_len]);
        // Patch extra_len and entry_comment_len in CDFH
        out[cd_offset + 30..cd_offset + 32]
            .copy_from_slice(&(extra_field.len() as u16).to_le_bytes());
        out[cd_offset + 32..cd_offset + 34]
            .copy_from_slice(&(entry_comment.len() as u16).to_le_bytes());
        out.extend_from_slice(extra_field);
        out.extend_from_slice(entry_comment);

        let new_eocd_pos = out.len();
        let new_cd_size = (new_eocd_pos - cd_offset) as u32;
        let mut eocd = base[eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&new_cd_size.to_le_bytes());
        out.extend_from_slice(&eocd);

        (out, cd_offset, new_eocd_pos)
    };

    // 1. Valid ZIP32 with raw `PK\x06\x07` at `eocd_pos - 20` inside the last CDFH comment loads cleanly.
    let comment_with_zip64_sig = b"PK\x06\x070123456789abcdef";
    assert_eq!(comment_with_zip64_sig.len(), 20);
    let (zip_with_sig_in_cdfh, _, eocd_pos) = build_single_entry_zip(&[], comment_with_zip64_sig);
    assert_eq!(
        &zip_with_sig_in_cdfh[eocd_pos - 20..eocd_pos - 16],
        b"PK\x06\x07"
    );
    let bank = SampleBank::from_zip_bytes(&zip_with_sig_in_cdfh, sr)
        .expect("valid ZIP32 with PK\\x06\\x07 inside CDFH should load");
    assert_eq!(bank.sample_count(), 1);
    assert!(bank.get_exact("piano", 12).is_some());

    // 2. `local_header_offset >= cd_start` is rejected.
    let (mut bad_lho_eq, cd_offset, _) = build_single_entry_zip(&[], &[]);
    bad_lho_eq[cd_offset + 42..cd_offset + 46].copy_from_slice(&(cd_offset as u32).to_le_bytes());
    let err = SampleBank::from_zip_bytes(&bad_lho_eq, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("precede central directory")),
        "Expected local_header_offset == cd_start rejection, got: {err}"
    );

    let (mut bad_lho_gt, cd_offset, _) = build_single_entry_zip(&[], &[]);
    bad_lho_gt[cd_offset + 42..cd_offset + 46]
        .copy_from_slice(&((cd_offset as u32) + 1).to_le_bytes());
    let err = SampleBank::from_zip_bytes(&bad_lho_gt, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("precede central directory")),
        "Expected local_header_offset > cd_start rejection, got: {err}"
    );

    // 3. `compression_method == 99` (AES) is rejected.
    let (mut aes_method_zip, cd_offset, _) = build_single_entry_zip(&[], &[]);
    aes_method_zip[cd_offset + 10..cd_offset + 12].copy_from_slice(&99u16.to_le_bytes());
    let err = SampleBank::from_zip_bytes(&aes_method_zip, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("AES")),
        "Expected AES compression method rejection, got: {err}"
    );

    // 4a. ZIP64 extra field (`0x0001`) rejected.
    let zip64_extra = [0x01, 0x00, 0x08, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
    let (zip_with_zip64_extra, _, _) = build_single_entry_zip(&zip64_extra, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_zip64_extra, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("ZIP64")),
        "Expected 0x0001 extra field rejection, got: {err}"
    );

    // 4b. AES extra field (`0x9901`) rejected.
    let aes_extra = [
        0x01, 0x99, 0x07, 0x00, 0x01, 0x00, b'A', b'E', 0x03, 0x00, 0x00,
    ];
    let (zip_with_aes_extra, _, _) = build_single_entry_zip(&aes_extra, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_aes_extra, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("AES")),
        "Expected 0x9901 extra field rejection, got: {err}"
    );

    // 4c. Malformed NTFS extra field (`0x000a`) rejected.
    let bad_ntfs_extra = [0x0a, 0x00, 0x08, 0x00, 0, 0, 0, 0, 0x01, 0x00, 24, 0];
    let (zip_with_bad_ntfs, _, _) = build_single_entry_zip(&bad_ntfs_extra, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_bad_ntfs, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("NTFS")),
        "Expected malformed 0x000a NTFS rejection, got: {err}"
    );

    // 4d. Malformed Extended Timestamp (`0x5455`) rejected; valid `0x5455` accepted.
    let bad_ext_ts = [0x55, 0x54, 0x02, 0x00, 0x01, 0x00]; // len=2 != 5 and != 1+4*1
    let (zip_with_bad_ts, _, _) = build_single_entry_zip(&bad_ext_ts, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_bad_ts, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("Extended Timestamp")),
        "Expected malformed 0x5455 rejection, got: {err}"
    );

    let bad_ext_ts_flags = [0x55, 0x54, 0x05, 0x00, 0x80, 0, 0, 0, 0]; // reserved flag bit set
    let (zip_with_bad_ts_flags, _, _) = build_single_entry_zip(&bad_ext_ts_flags, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_bad_ts_flags, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("Extended Timestamp")),
        "Expected malformed 0x5455 flags rejection, got: {err}"
    );

    let valid_ext_ts = [0x55, 0x54, 0x05, 0x00, 0x01, 0x10, 0x20, 0x30, 0x40];
    let (zip_with_valid_ts, _, _) = build_single_entry_zip(&valid_ext_ts, &[]);
    assert!(
        SampleBank::from_zip_bytes(&zip_with_valid_ts, sr).is_ok(),
        "Valid 0x5455 Extended Timestamp extra field should load"
    );

    // 4e. Malformed Unicode Path (`0x7075`) with wrong CRC32 rejected.
    let mut bad_unicode_path = vec![0x75, 0x70];
    let payload = b"\x01\xde\xad\xbe\xefpiano_12.wav";
    bad_unicode_path.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    bad_unicode_path.extend_from_slice(payload);
    let (zip_with_bad_upath, _, _) = build_single_entry_zip(&bad_unicode_path, &[]);
    let err = SampleBank::from_zip_bytes(&zip_with_bad_upath, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("Unicode Path")),
        "Expected malformed 0x7075 Unicode Path rejection, got: {err}"
    );

    // 4f. Trailing `< 4` bytes in `extra_field` accepted (matching `zip` 2.6.1 `Io` handling).
    let (zip_with_trailing_pad, _, _) = build_single_entry_zip(&[0x00, 0x00], &[]);
    assert!(
        SampleBank::from_zip_bytes(&zip_with_trailing_pad, sr).is_ok(),
        "ZIP with < 4 trailing extra_field padding bytes should load"
    );
}

#[test]
fn validate_zip_rejects_non_ascii_unicode_comment_and_straddling_eocd() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let crc32_ieee = |bytes: &[u8]| -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    };

    let sr = 44100_u32;
    let wav = gms_audio::f32_to_wav_bytes(&[0.0, 0.25, -0.25, 0.5, -0.5, 0.0, 0.1, -0.1], sr, 1);

    // 1. 0x6375 (Unicode Comment) with non-ASCII raw_comment = [0x80] and matching raw CRC-32 -> rejected.
    let mut base = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut base);
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("piano_12.wav", opts).unwrap();
        zw.write_all(&wav).unwrap();
        zw.finish().unwrap();
    }
    let eocd_pos = base.len() - 22;
    let cd_offset = u32::from_le_bytes([
        base[eocd_pos + 16],
        base[eocd_pos + 17],
        base[eocd_pos + 18],
        base[eocd_pos + 19],
    ]) as usize;
    let fname_len = u16::from_le_bytes([base[cd_offset + 28], base[cd_offset + 29]]) as usize;

    let raw_comment = [0x80u8];
    let raw_crc = crc32_ieee(&raw_comment);
    let mut ucomment_extra = vec![0x75, 0x63]; // tag 0x6375 LE
    let payload_len = 1 + 4 + b"ok".len();
    ucomment_extra.extend_from_slice(&(payload_len as u16).to_le_bytes());
    ucomment_extra.push(1); // version
    ucomment_extra.extend_from_slice(&raw_crc.to_le_bytes());
    ucomment_extra.extend_from_slice(b"ok");

    let mut ucomment_zip = Vec::new();
    ucomment_zip.extend_from_slice(&base[..cd_offset + 46 + fname_len]);
    ucomment_zip[cd_offset + 30..cd_offset + 32]
        .copy_from_slice(&(ucomment_extra.len() as u16).to_le_bytes());
    ucomment_zip[cd_offset + 32..cd_offset + 34]
        .copy_from_slice(&(raw_comment.len() as u16).to_le_bytes());
    ucomment_zip.extend_from_slice(&ucomment_extra);
    ucomment_zip.extend_from_slice(&raw_comment);

    let new_eocd_pos = ucomment_zip.len();
    let new_cd_size = (new_eocd_pos - cd_offset) as u32;
    let mut eocd = base[eocd_pos..].to_vec();
    eocd[12..16].copy_from_slice(&new_cd_size.to_le_bytes());
    ucomment_zip.extend_from_slice(&eocd);

    let err = SampleBank::from_zip_bytes(&ucomment_zip, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("Non-ASCII comment")),
        "Expected non-ASCII 0x6375 Unicode Comment rejection, got: {err}"
    );

    // 2. Straddling PK\x05\x06 at pos + 20..pos + 24 (comment_len = 0x4B50, comment starts with [0x05, 0x06]) -> rejected.
    let mut straddling_zip = base[..eocd_pos].to_vec();
    let comment_len: u16 = 0x4B50; // b"PK" in little-endian
    let mut straddling_eocd = base[eocd_pos..].to_vec();
    straddling_eocd[20..22].copy_from_slice(&comment_len.to_le_bytes());
    straddling_zip.extend_from_slice(&straddling_eocd);
    let mut comment = vec![0u8; comment_len as usize];
    comment[0] = 0x05;
    comment[1] = 0x06;
    straddling_zip.extend_from_slice(&comment);
    assert_eq!(&straddling_zip[eocd_pos + 20..eocd_pos + 24], b"PK\x05\x06");

    let err = SampleBank::from_zip_bytes(&straddling_zip, sr).unwrap_err();
    assert!(
        matches!(err, AudioError::ZipError(ref msg) if msg.contains("embedded EOCD signature")),
        "Expected straddling EOCD signature rejection, got: {err}"
    );
}
