use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::config::Encoder as FlacConfig;
use flacenc::error::Verify;
use flacenc::source::MemSource;

use crate::error::AudioError;
use crate::render::MAX_RENDER_SAMPLES;
use crate::riff::{quantize_f32_to_i16, try_f32_to_wav_bytes};

/// Maximum FLAC specification sample rate in Hz (`655_350` Hz).
pub const MAX_FLAC_SAMPLE_RATE: u32 = 655_350;

/// Encodes interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`) into a 16-bit PCM RIFF WAVE buffer.
pub fn encode_wav_stereo_f32(
    stereo_interleaved: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidInput(
            "sample_rate must be > 0".to_string(),
        ));
    }
    if stereo_interleaved.is_empty() {
        return Err(AudioError::InvalidInput(
            "Cannot export empty audio buffer".to_string(),
        ));
    }
    if !stereo_interleaved.len().is_multiple_of(2) {
        return Err(AudioError::InvalidInput(
            "stereo_interleaved length must be even".to_string(),
        ));
    }
    try_f32_to_wav_bytes(stereo_interleaved, sample_rate, 2)
}

/// Encodes interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`) into a pure-Rust 16-bit FLAC bitstream.
pub fn encode_flac_stereo_f32(
    stereo_interleaved: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    if sample_rate == 0 || sample_rate > MAX_FLAC_SAMPLE_RATE {
        return Err(AudioError::InvalidInput(format!(
            "sample_rate {sample_rate} must be in 1..={MAX_FLAC_SAMPLE_RATE}"
        )));
    }
    if stereo_interleaved.is_empty() {
        return Err(AudioError::InvalidInput(
            "Cannot export empty audio buffer".to_string(),
        ));
    }
    if !stereo_interleaved.len().is_multiple_of(2) {
        return Err(AudioError::InvalidInput(
            "stereo_interleaved length must be even".to_string(),
        ));
    }
    let frames = stereo_interleaved.len() / 2;
    if frames > MAX_RENDER_SAMPLES {
        return Err(AudioError::RenderLimitExceeded(format!(
            "FLAC export frame count {frames} exceeds maximum {MAX_RENDER_SAMPLES}"
        )));
    }

    let mut pcm_i32 = Vec::new();
    pcm_i32
        .try_reserve_exact(stereo_interleaved.len())
        .map_err(|e| {
            AudioError::RenderLimitExceeded(format!(
                "Failed to allocate {} FLAC PCM samples: {e}",
                stereo_interleaved.len()
            ))
        })?;
    for &s in stereo_interleaved {
        pcm_i32.push(quantize_f32_to_i16(s) as i32);
    }

    let mut cfg = FlacConfig::default();
    cfg.multithread = false;
    let verified_cfg = cfg
        .into_verified()
        .map_err(|(_, e)| AudioError::EncodeError(format!("FLAC config error: {e}")))?;

    let stream = {
        let source = MemSource::from_samples(&pcm_i32, 2, 16, sample_rate as usize);
        flacenc::encode_with_fixed_block_size(&verified_cfg, source, verified_cfg.block_size)
            .map_err(|e| AudioError::EncodeError(format!("FLAC encode failed: {e}")))?
    };
    // Free intermediate i32 PCM buffer before allocating the output FLAC bitstream.
    drop(pcm_i32);

    let mut sink = ByteSink::with_capacity(stereo_interleaved.len());
    stream
        .write(&mut sink)
        .map_err(|e| AudioError::EncodeError(format!("FLAC bitstream write failed: {e}")))?;
    Ok(sink.into_inner())
}
