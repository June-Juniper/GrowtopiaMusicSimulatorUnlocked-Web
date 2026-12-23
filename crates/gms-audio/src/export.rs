use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::config::Encoder as FlacConfig;
use flacenc::error::{SourceError, Verify};
use flacenc::source::{Fill, Source};

use crate::error::AudioError;
use crate::render::MAX_RENDER_SAMPLES;
use crate::riff::{quantize_f32_to_i16, try_f32_to_wav_bytes};

/// Maximum FLAC specification sample rate in Hz (`655_350` Hz).
pub const MAX_FLAC_SAMPLE_RATE: u32 = 655_350;

/// Streaming `flacenc::source::Source` that quantizes `f32 -> i16 -> i32` one FLAC block at a time
/// into a reusable scratch buffer (`block_size * 2` samples) instead of materializing a full-song
/// `Vec<i32>` (and avoids `MemSource`'s extra `.to_owned()` clone).
struct StreamingF32StereoSource<'a> {
    samples: &'a [f32],
    mono_as_stereo: bool,
    sample_rate: usize,
    read_frame: usize,
    total_frames: usize,
    block_buf: Vec<i32>,
}

impl<'a> StreamingF32StereoSource<'a> {
    fn new(samples: &'a [f32], mono_as_stereo: bool, sample_rate: u32, block_size: usize) -> Self {
        let total_frames = if mono_as_stereo {
            samples.len()
        } else {
            samples.len() / 2
        };
        Self {
            samples,
            mono_as_stereo,
            sample_rate: sample_rate as usize,
            read_frame: 0,
            total_frames,
            block_buf: Vec::with_capacity(block_size.saturating_mul(2)),
        }
    }
}

impl Source for StreamingF32StereoSource<'_> {
    fn channels(&self) -> usize {
        2
    }

    fn bits_per_sample(&self) -> usize {
        16
    }

    fn sample_rate(&self) -> usize {
        self.sample_rate
    }

    fn read_samples<F: Fill>(
        &mut self,
        block_size: usize,
        dest: &mut F,
    ) -> Result<usize, SourceError> {
        let remaining = self.total_frames.saturating_sub(self.read_frame);
        let n = block_size.min(remaining);
        self.block_buf.clear();
        let needed = n.saturating_mul(2);
        if self.block_buf.capacity() < needed {
            self.block_buf.reserve(needed);
        }
        if self.mono_as_stereo {
            for &s in &self.samples[self.read_frame..self.read_frame + n] {
                let q = quantize_f32_to_i16(s) as i32;
                self.block_buf.push(q);
                self.block_buf.push(q);
            }
        } else {
            let start = self.read_frame * 2;
            let end = start + n * 2;
            for &s in &self.samples[start..end] {
                self.block_buf.push(quantize_f32_to_i16(s) as i32);
            }
        }
        dest.fill_interleaved(&self.block_buf)?;
        self.read_frame += n;
        Ok(n)
    }

    fn len_hint(&self) -> Option<usize> {
        Some(self.total_frames)
    }
}

fn encode_flac_streaming(
    samples: &[f32],
    mono_as_stereo: bool,
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    if sample_rate == 0 || sample_rate > MAX_FLAC_SAMPLE_RATE {
        return Err(AudioError::InvalidInput(format!(
            "sample_rate {sample_rate} must be in 1..={MAX_FLAC_SAMPLE_RATE}"
        )));
    }
    if samples.is_empty() {
        return Err(AudioError::InvalidInput(
            "Cannot export empty audio buffer".to_string(),
        ));
    }
    if !mono_as_stereo && !samples.len().is_multiple_of(2) {
        return Err(AudioError::InvalidInput(
            "stereo_interleaved length must be even".to_string(),
        ));
    }
    let frames = if mono_as_stereo {
        samples.len()
    } else {
        samples.len() / 2
    };
    if frames > MAX_RENDER_SAMPLES {
        return Err(AudioError::RenderLimitExceeded(format!(
            "FLAC export frame count {frames} exceeds maximum {MAX_RENDER_SAMPLES}"
        )));
    }

    let mut cfg = FlacConfig::default();
    cfg.multithread = false;
    let verified_cfg = cfg
        .into_verified()
        .map_err(|(_, e)| AudioError::EncodeError(format!("FLAC config error: {e}")))?;

    let source = StreamingF32StereoSource::new(
        samples,
        mono_as_stereo,
        sample_rate,
        verified_cfg.block_size,
    );
    let stream =
        flacenc::encode_with_fixed_block_size(&verified_cfg, source, verified_cfg.block_size)
            .map_err(|e| AudioError::EncodeError(format!("FLAC encode failed: {e}")))?;

    let mut sink = ByteSink::with_capacity(stream.count_bits().div_ceil(8));
    stream
        .write(&mut sink)
        .map_err(|e| AudioError::EncodeError(format!("FLAC bitstream write failed: {e}")))?;
    Ok(sink.into_inner())
}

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

/// Encodes interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`) into a pure-Rust 16-bit FLAC bitstream
/// using a streaming block-level `Source` (avoiding full-song `Vec<i32>` materialization).
pub fn encode_flac_stereo_f32(
    stereo_interleaved: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    encode_flac_streaming(stereo_interleaved, false, sample_rate)
}

/// Encodes mono `f32` samples duplicated to stereo (`L == R`) into a pure-Rust 16-bit FLAC bitstream
/// using a streaming block-level `Source` (avoiding both stereo `Vec<f32>` doubling and full-song `Vec<i32>`).
pub fn encode_flac_mono_as_stereo_f32(
    mono: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, AudioError> {
    encode_flac_streaming(mono, true, sample_rate)
}
