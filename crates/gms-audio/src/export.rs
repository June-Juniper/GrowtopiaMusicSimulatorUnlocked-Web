use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::config::Encoder as FlacConfig;
use flacenc::error::Verify;
use flacenc::source::MemSource;

use crate::error::AudioError;
use crate::riff::f32_to_wav_bytes;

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
    if !stereo_interleaved.len().is_multiple_of(2) {
        return Err(AudioError::InvalidInput(
            "stereo_interleaved length must be even".to_string(),
        ));
    }
    Ok(f32_to_wav_bytes(stereo_interleaved, sample_rate, 2))
}

/// Encodes interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`) into a pure-Rust 16-bit FLAC bitstream.
pub fn encode_flac_stereo_f32(
    stereo_interleaved: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidInput(
            "sample_rate must be > 0".to_string(),
        ));
    }
    if !stereo_interleaved.len().is_multiple_of(2) {
        return Err(AudioError::InvalidInput(
            "stereo_interleaved length must be even".to_string(),
        ));
    }

    let pcm_i32: Vec<i32> = stereo_interleaved
        .iter()
        .map(|&s| {
            if s.is_nan() {
                0_i32
            } else {
                (s * 32767.0_f32).clamp(-32768.0, 32767.0) as i32
            }
        })
        .collect();

    let mut cfg = FlacConfig::default();
    cfg.multithread = false;
    let verified_cfg = cfg
        .into_verified()
        .map_err(|(_, e)| AudioError::EncodeError(format!("FLAC config error: {e}")))?;

    let source = MemSource::from_samples(&pcm_i32, 2, 16, sample_rate as usize);
    let stream =
        flacenc::encode_with_fixed_block_size(&verified_cfg, source, verified_cfg.block_size)
            .map_err(|e| AudioError::EncodeError(format!("FLAC encode failed: {e}")))?;

    let mut sink = ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| AudioError::EncodeError(format!("FLAC bitstream write failed: {e}")))?;
    Ok(sink.into_inner())
}
