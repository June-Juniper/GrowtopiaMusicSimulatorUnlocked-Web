use crate::error::AudioError;

/// Minimum supported WAV sample rate in Hz.
pub const MIN_WAV_SAMPLE_RATE: u32 = 1_000;
/// Maximum supported WAV sample rate in Hz.
pub const MAX_WAV_SAMPLE_RATE: u32 = 384_000;
/// Maximum decoded/resampled mono sample frames per WAV sample (`48_000 * 60` = 60s at 48 kHz).
pub const MAX_SAMPLE_FRAMES: usize = 48_000 * 60;

/// Mapping from GMSU instrument key to `notes.zip` sample filename prefix.
/// Mirrors `gms_studio.audio.riff.SAMPLE_PREFIX_BY_KEY`.
pub const SAMPLE_PREFIX_BY_KEY: &[(&str, &str)] = &[
    ("piano", "piano"),
    ("bass", "bass"),
    ("drum", "drum"),
    ("sax", "sax"),
    ("flute", "flute"),
    ("guitar", "spanish_guitar"),
    ("violin", "violin"),
    ("lyre", "lyre"),
    ("eguitar", "electric_guitar"),
    ("trumpet", "mexican_trumpet"),
    ("spooky", "spooky"),
    ("festive", "festive"),
    ("other", "piano"),
];

/// Converts a `notes.zip` filename prefix (e.g. `"spanish_guitar"`) to an instrument key
/// (e.g. `"guitar"`). Mirrors `gms_studio.audio.riff.PREFIX_TO_INST_KEY`.
pub fn prefix_to_inst_key(prefix: &str) -> Option<&'static str> {
    match prefix {
        "piano" => Some("piano"),
        "bass" => Some("bass"),
        "drum" => Some("drum"),
        "sax" => Some("sax"),
        "flute" => Some("flute"),
        "spanish_guitar" => Some("guitar"),
        "violin" => Some("violin"),
        "lyre" => Some("lyre"),
        "electric_guitar" => Some("eguitar"),
        "mexican_trumpet" => Some("trumpet"),
        "spooky" => Some("spooky"),
        "festive" => Some("festive"),
        _ => None,
    }
}

/// Converts an instrument key (e.g. `"guitar"`, `"other"`) to its `notes.zip` filename prefix.
pub fn inst_key_to_prefix(inst_key: &str) -> &'static str {
    for &(k, p) in SAMPLE_PREFIX_BY_KEY {
        if k == inst_key {
            return p;
        }
    }
    "piano"
}

/// Exact `np.interp(np.arange(new_len) * step, np.arange(len(samples)), samples)`
/// linear interpolation resampler returning `f32`.
pub fn linear_resample_interp(samples: &[f32], new_len: usize, step: f64) -> Vec<f32> {
    if samples.is_empty() || new_len == 0 {
        return Vec::new();
    }
    let last_idx = samples.len() - 1;
    let max_x = last_idx as f64;
    let mut out = Vec::with_capacity(new_len);

    for i in 0..new_len {
        let x = (i as f64) * step;
        if x <= 0.0 {
            out.push(samples[0]);
        } else if x >= max_x {
            out.push(samples[last_idx]);
        } else {
            let idx = x.floor() as usize;
            let frac = x - (idx as f64);
            let y0 = samples[idx] as f64;
            let y1 = samples[idx + 1] as f64;
            out.push((y0 + frac * (y1 - y0)) as f32);
        }
    }
    out
}

/// Decodes a RIFF WAVE byte buffer into a mono `Vec<f32>` resampled to `target_sr`.
///
/// Supports PCM 8/16/24/32-bit, IEEE Float 32-bit, and `0xFFFE` WAVEFORMATEXTENSIBLE,
/// safely skips non-audio chunks (`fact`, `LIST`, `smpl`, `acid`, etc.) with RIFF even-byte
/// padding, averages multi-channel audio to mono, and resamples using `np.interp`-exact
/// linear interpolation.
pub fn decode_riff_wav_bytes(raw_bytes: &[u8], target_sr: u32) -> Result<Vec<f32>, AudioError> {
    if raw_bytes.len() < 44 || &raw_bytes[0..4] != b"RIFF" || &raw_bytes[8..12] != b"WAVE" {
        return Err(AudioError::InvalidRiff("Not a valid RIFF WAVE buffer.".into()));
    }

    let n_len = raw_bytes.len();
    let mut offset: usize = 12;
    let mut audio_fmt: u16 = 1;
    let mut channels: u16 = 1;
    let mut sample_rate: u32 = target_sr;
    let mut bits_per_sample: u16 = 16;
    let mut data_payload: Option<&[u8]> = None;
    let mut fmt_found = false;

    while offset + 8 <= n_len {
        let chunk_id = &raw_bytes[offset..offset + 4];
        let chunk_sz = u32::from_le_bytes([
            raw_bytes[offset + 4],
            raw_bytes[offset + 5],
            raw_bytes[offset + 6],
            raw_bytes[offset + 7],
        ]) as usize;
        let body_start = offset + 8;
        let body_end = n_len.min(body_start.saturating_add(chunk_sz));

        if chunk_id == b"fmt " {
            if body_start + 16 > n_len || chunk_sz < 16 {
                return Err(AudioError::TruncatedChunk("Truncated WAV fmt chunk".into()));
            }
            audio_fmt = u16::from_le_bytes([raw_bytes[body_start], raw_bytes[body_start + 1]]);
            channels = u16::from_le_bytes([raw_bytes[body_start + 2], raw_bytes[body_start + 3]]);
            sample_rate = u32::from_le_bytes([
                raw_bytes[body_start + 4],
                raw_bytes[body_start + 5],
                raw_bytes[body_start + 6],
                raw_bytes[body_start + 7],
            ]);
            bits_per_sample =
                u16::from_le_bytes([raw_bytes[body_start + 14], raw_bytes[body_start + 15]]);

            if audio_fmt == 0xFFFE {
                if chunk_sz < 40 || body_start + 40 > n_len {
                    return Err(AudioError::TruncatedChunk(
                        "Truncated extensible WAV fmt chunk".into(),
                    ));
                }
                audio_fmt =
                    u16::from_le_bytes([raw_bytes[body_start + 24], raw_bytes[body_start + 25]]);
            }
            fmt_found = true;
        } else if chunk_id == b"data" {
            data_payload = Some(&raw_bytes[body_start..body_end]);
        }

        if fmt_found && data_payload.is_some() {
            break;
        }

        offset = match body_start
            .checked_add(chunk_sz)
            .and_then(|end| end.checked_add(chunk_sz & 1))
        {
            Some(next) => next,
            None => break,
        };
    }

    if !fmt_found {
        return Err(AudioError::InvalidRiff("Missing WAV fmt chunk".into()));
    }
    if channels < 1 {
        return Err(AudioError::InvalidRiff(format!(
            "Invalid WAV channel count: {channels}"
        )));
    }
    if !(MIN_WAV_SAMPLE_RATE..=MAX_WAV_SAMPLE_RATE).contains(&sample_rate) {
        return Err(AudioError::InvalidRiff(format!(
            "Unsupported WAV sample rate: {sample_rate} Hz (expected {MIN_WAV_SAMPLE_RATE}..={MAX_WAV_SAMPLE_RATE})"
        )));
    }
    if !(MIN_WAV_SAMPLE_RATE..=MAX_WAV_SAMPLE_RATE).contains(&target_sr) {
        return Err(AudioError::InvalidInput(format!(
            "Unsupported target sample rate: {target_sr} Hz (expected {MIN_WAV_SAMPLE_RATE}..={MAX_WAV_SAMPLE_RATE})"
        )));
    }
    if audio_fmt != 1 && audio_fmt != 3 {
        return Err(AudioError::UnsupportedFormat(format!(
            "Unsupported WAV format tag: {audio_fmt}"
        )));
    }
    if audio_fmt == 3 && bits_per_sample != 32 {
        return Err(AudioError::UnsupportedFormat(
            "Unsupported IEEE float bit depth".into(),
        ));
    }
    if audio_fmt == 1 && !matches!(bits_per_sample, 8 | 16 | 24 | 32) {
        return Err(AudioError::UnsupportedFormat(format!(
            "Unsupported PCM bit depth: {bits_per_sample}"
        )));
    }

    let Some(data) = data_payload else {
        return Ok(vec![0.0]);
    };
    if data.is_empty() {
        return Ok(vec![0.0]);
    }

    let bytes_per_sample: usize = match (audio_fmt, bits_per_sample) {
        (3, 32) | (1, 32) => 4,
        (1, 24) => 3,
        (1, 16) => 2,
        (1, 8) => 1,
        _ => 0,
    };
    if bytes_per_sample > 0 {
        let frame_bytes = bytes_per_sample.saturating_mul(channels as usize);
        if frame_bytes > 0 && (data.len() / frame_bytes) > MAX_SAMPLE_FRAMES {
            return Err(AudioError::InvalidRiff(format!(
                "WAV sample exceeds maximum frame count ({MAX_SAMPLE_FRAMES})"
            )));
        }
    }

    let mut samples: Vec<f32> = if audio_fmt == 3 && bits_per_sample == 32 {
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|&b| {
                let v = f32::from_le_bytes(b);
                if v.is_nan() {
                    0.0
                } else if v.is_infinite() {
                    if v.is_sign_positive() {
                        1.0
                    } else {
                        -1.0
                    }
                } else {
                    v
                }
            })
            .collect()
    } else if bits_per_sample == 8 {
        data.iter().map(|&b| ((b as f32) - 128.0) / 128.0).collect()
    } else if bits_per_sample == 16 {
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|&b| (i16::from_le_bytes(b) as f32) / 32768.0)
            .collect()
    } else if bits_per_sample == 24 {
        data.as_chunks::<3>()
            .0
            .iter()
            .map(|&b| {
                let raw = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
                let signed = if (raw & 0x0080_0000) != 0 {
                    raw - 0x0100_0000
                } else {
                    raw
                };
                (signed as f32) / 8_388_608.0
            })
            .collect()
    } else if audio_fmt == 1 && bits_per_sample == 32 {
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|&b| (i32::from_le_bytes(b) as f32) / 2_147_483_648.0)
            .collect()
    } else {
        return Err(AudioError::UnsupportedFormat(format!(
            "Unsupported WAV format/bit depth: fmt={audio_fmt}, bits={bits_per_sample}"
        )));
    };

    if channels > 1 {
        let ch = channels as usize;
        let frames = samples.len() / ch;
        if frames == 0 {
            return Ok(vec![0.0]);
        }
        let ch_f = ch as f32;
        samples = samples[..frames * ch]
            .chunks_exact(ch)
            .map(|frame| frame.iter().copied().sum::<f32>() / ch_f)
            .collect();
    }

    if sample_rate != target_sr && target_sr > 0 && samples.len() > 1 {
        let est_len = ((samples.len() as f64) * (target_sr as f64 / sample_rate as f64))
            .round_ties_even()
            .max(1.0);
        if !est_len.is_finite() || est_len > (MAX_SAMPLE_FRAMES as f64) {
            return Err(AudioError::InvalidRiff(format!(
                "Resampled WAV frame count exceeds maximum {MAX_SAMPLE_FRAMES}"
            )));
        }
        let new_len = est_len as usize;
        if new_len > MAX_SAMPLE_FRAMES {
            return Err(AudioError::InvalidRiff(format!(
                "Resampled WAV frame count {new_len} exceeds maximum {MAX_SAMPLE_FRAMES}"
            )));
        }
        let step = (sample_rate as f64) / (target_sr as f64);
        samples = linear_resample_interp(&samples, new_len, step);
    }

    Ok(samples)
}

/// Fallible version of [`pcm16_to_wav_bytes`] using `try_reserve_exact`.
pub fn try_pcm16_to_wav_bytes(
    pcm_bytes: &[u8],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, AudioError> {
    let data_len = u32::try_from(pcm_bytes.len()).map_err(|_| {
        AudioError::RenderLimitExceeded("WAV payload exceeds 4 GiB RIFF limit".to_string())
    })?;
    let total_len = 44usize.checked_add(pcm_bytes.len()).ok_or_else(|| {
        AudioError::RenderLimitExceeded("WAV output size overflow".to_string())
    })?;
    let ch_u32 = channels as u32;
    let byte_rate = sample_rate.saturating_mul(ch_u32).saturating_mul(2);
    let block_align = channels.saturating_mul(2);
    let riff_size = 36_u32.saturating_add(data_len);

    let mut out = Vec::new();
    out.try_reserve_exact(total_len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!("Failed to allocate {total_len} WAV bytes: {e}"))
    })?;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm_bytes);
    Ok(out)
}

/// Wraps raw interleaved 16-bit little-endian PCM bytes into a standard 44-byte RIFF WAVE container.
pub fn pcm16_to_wav_bytes(pcm_bytes: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = pcm_bytes.len() as u32;
    let ch_u32 = channels as u32;
    let byte_rate = sample_rate.saturating_mul(ch_u32).saturating_mul(2);
    let block_align = channels.saturating_mul(2);
    let riff_size = 36_u32.saturating_add(data_len);

    let mut out = Vec::with_capacity(44 + pcm_bytes.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm_bytes);
    out
}

#[inline]
pub(crate) fn quantize_f32_to_i16(sample: f32) -> i16 {
    if sample.is_nan() {
        0
    } else {
        (sample * 32767.0_f32)
            .round_ties_even()
            .clamp(-32768.0, 32767.0) as i16
    }
}

/// Fallible version of [`f32_to_pcm16_bytes`] using `try_reserve_exact`.
pub fn try_f32_to_pcm16_bytes(samples: &[f32]) -> Result<Vec<u8>, AudioError> {
    let byte_len = samples.len().checked_mul(2).ok_or_else(|| {
        AudioError::RenderLimitExceeded("PCM16 byte length overflow".to_string())
    })?;
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(byte_len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!("Failed to allocate {byte_len} PCM16 bytes: {e}"))
    })?;
    for &s in samples {
        let q = quantize_f32_to_i16(s);
        pcm.extend_from_slice(&q.to_le_bytes());
    }
    Ok(pcm)
}

/// Quantizes `f32` samples (in `[-1.0, 1.0]`) to interleaved 16-bit little-endian PCM bytes
/// using round-to-nearest-even without a 2-LSB zero dead-zone.
pub fn f32_to_pcm16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let q = quantize_f32_to_i16(s);
        pcm.extend_from_slice(&q.to_le_bytes());
    }
    pcm
}

/// Fallible single-pass WAV encoder from interleaved `f32` samples (avoids intermediate PCM buffer).
pub fn try_f32_to_wav_bytes(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, AudioError> {
    let data_bytes = samples.len().checked_mul(2).ok_or_else(|| {
        AudioError::RenderLimitExceeded("WAV sample byte length overflow".to_string())
    })?;
    let data_len = u32::try_from(data_bytes).map_err(|_| {
        AudioError::RenderLimitExceeded("WAV payload exceeds 4 GiB RIFF limit".to_string())
    })?;
    let total_len = 44usize.checked_add(data_bytes).ok_or_else(|| {
        AudioError::RenderLimitExceeded("WAV output size overflow".to_string())
    })?;
    let ch_u32 = channels as u32;
    let byte_rate = sample_rate.saturating_mul(ch_u32).saturating_mul(2);
    let block_align = channels.saturating_mul(2);
    let riff_size = 36_u32.saturating_add(data_len);

    let mut out = Vec::new();
    out.try_reserve_exact(total_len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!("Failed to allocate {total_len} WAV bytes: {e}"))
    })?;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let q = quantize_f32_to_i16(s);
        out.extend_from_slice(&q.to_le_bytes());
    }
    Ok(out)
}

/// Converts interleaved `f32` audio samples to a standard 16-bit PCM RIFF WAVE byte buffer.
pub fn f32_to_wav_bytes(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let pcm = f32_to_pcm16_bytes(samples);
    pcm16_to_wav_bytes(&pcm, sample_rate, channels)
}

/// Converts interleaved `f32` audio samples to a 32-bit IEEE Float RIFF WAVE byte buffer.
pub fn f32_ieee_to_wav_bytes(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = (samples.len() * 4) as u32;
    let ch_u32 = channels as u32;
    let byte_rate = sample_rate.saturating_mul(ch_u32).saturating_mul(4);
    let block_align = channels.saturating_mul(4);
    let riff_size = 36_u32.saturating_add(data_len);

    let mut out = Vec::with_capacity(44 + samples.len() * 4);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&3_u16.to_le_bytes()); // IEEE float
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&32_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let clean = if s.is_nan() { 0.0_f32 } else { s };
        out.extend_from_slice(&clean.to_le_bytes());
    }
    out
}
