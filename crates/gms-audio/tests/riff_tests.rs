use gms_audio::{
    decode_riff_wav_bytes, f32_ieee_to_wav_bytes, f32_to_pcm16_bytes, f32_to_wav_bytes,
    pcm16_to_wav_bytes, AudioError, MAX_SAMPLE_FRAMES,
};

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
    assert!(
        decode_riff_wav_bytes(b"NOT_A_WAV_012345678901234567890123456789012345", 44100).is_err()
    );
    assert!(decode_riff_wav_bytes(&build_wav(2, 1, 44100, 16, &[0, 0], &[], &[]), 44100).is_err());
    assert!(decode_riff_wav_bytes(
        b"RIFF\x18\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00",
        44100
    )
    .is_err());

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
    const { assert!(MAX_SAMPLE_FRAMES < 65_000 * 48) };
    assert!(matches!(
        decode_riff_wav_bytes(&wav_amp, 48_000),
        Err(AudioError::InvalidRiff(_))
    ));
}

#[test]
fn l2_and_l3_riff_rejects_bad_bit_depth_and_target_sr_and_rounds_pcm16() {
    // Unsupported PCM bit depths (12, 20, 64)
    for bits in [12_u16, 20, 64] {
        let wav = build_wav(1, 1, 44100, bits, &[0; 16], &[], &[]);
        assert!(
            matches!(
                decode_riff_wav_bytes(&wav, 44100),
                Err(AudioError::UnsupportedFormat(_))
            ),
            "bit depth {bits} should be rejected"
        );
    }

    // Invalid target_sr (0 and < MIN_WAV_SAMPLE_RATE)
    let valid_wav = build_wav(1, 1, 44100, 16, &[0, 0, 0, 0], &[], &[]);
    for bad_sr in [0_u32, 999] {
        assert!(
            matches!(
                decode_riff_wav_bytes(&valid_wav, bad_sr),
                Err(AudioError::InvalidInput(_))
            ),
            "target_sr={bad_sr} should be rejected"
        );
    }

    // L3: round-to-nearest eliminates 2-LSB zero dead-zone around +-0.6 LSB
    let small = [0.6_f32 / 32767.0, -0.6_f32 / 32767.0];
    let pcm = f32_to_pcm16_bytes(&small);
    let q0 = i16::from_le_bytes([pcm[0], pcm[1]]);
    let q1 = i16::from_le_bytes([pcm[2], pcm[3]]);
    assert_eq!((q0, q1), (1, -1));
}

#[test]
fn linear_resample_interp_guards_invalid_step_and_single_sample() {
    use gms_audio::linear_resample_interp;

    for bad_step in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.5] {
        let out = linear_resample_interp(&[0.25, 0.75], 4, bad_step);
        assert_eq!(out, vec![0.25, 0.25, 0.25, 0.25]);
    }
    assert_eq!(
        linear_resample_interp(&[0.42], 3, 0.5),
        vec![0.42, 0.42, 0.42]
    );
}

#[test]
fn downmix_multichannel_ieee_float_clamps_extreme_values_without_overflow() {
    // Extreme finite/non-finite IEEE float values must be clamped to [-1.0, 1.0] / 0.0
    // so downstream mixing cannot overflow to Inf/NaN.
    let mut data = Vec::new();
    for v in [f32::MAX * 0.5, f32::MAX, f32::INFINITY, 2.5_f32] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    for v in [-f32::MAX, f32::NEG_INFINITY, f32::NAN, -3.0_f32] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let wav = build_wav(3, 4, 44100, 32, &data, &[], &[]);
    let mono = decode_riff_wav_bytes(&wav, 44100).unwrap();
    assert_eq!(mono.len(), 2);
    assert!(mono
        .iter()
        .all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));
    assert!((mono[0] - 1.0).abs() < 1e-6);
    assert!((mono[1] - (-0.75)).abs() < 1e-6);
}
