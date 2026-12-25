mod audition;
mod gmsf;
mod gmsu;
mod mixer;
mod slice;
mod timing;

pub use audition::audition_single_cell;
pub use gmsf::{render_gmsf_grid, try_render_gmsf_grid, try_render_gmsf_grid_mono};
pub use gmsu::{
    render_gmsu_events, try_render_gmsu_events, try_render_gmsu_events_mono,
    try_render_gmsu_events_mono_with_timeline, try_render_gmsu_events_with_timeline,
};
pub use slice::{
    render_gmsu_slice_pcm, render_gmsu_slice_wav, try_render_gmsu_slice_pcm,
    try_render_gmsu_slice_wav,
};

/// Maximum rendered timeline duration in seconds on WASM (10 minutes).
#[cfg(target_arch = "wasm32")]
pub const MAX_RENDER_SECONDS: f64 = 600.0;
/// Maximum mono mix-buffer frame count on WASM (`48_000 * 600` = 28.8M frames).
#[cfg(target_arch = "wasm32")]
pub const MAX_RENDER_SAMPLES: usize = 48_000 * 600;

/// Maximum rendered timeline duration in seconds (30 minutes).
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_RENDER_SECONDS: f64 = 1800.0;
/// Maximum mono mix-buffer frame count (`48_000 * 1800` = 86.4M frames).
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_RENDER_SAMPLES: usize = 48_000 * 1800;

/// Rendered stereo audio buffer (`[L0, R0, L1, R1, ...]`) produced by `render_gmsu_events`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedAudio {
    pub stereo_interleaved: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
}

/// Rendered mono audio buffer produced by `try_render_gmsu_events_mono` /
/// `try_render_gmsu_events_mono_with_timeline`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedMonoAudio {
    pub mono: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
}

/// Rendered stereo audio buffer + unrolled step-column timeline produced by `render_gmsf_grid`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedGmsfAudio {
    pub stereo_interleaved: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub col_timeline: Vec<usize>,
}

/// Rendered mono audio buffer + unrolled step-column timeline produced by `try_render_gmsf_grid_mono`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedMonoGmsfAudio {
    pub mono: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub col_timeline: Vec<usize>,
}

/// Configuration for `render_gmsu_slice_pcm` / `render_gmsu_slice_wav`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliceRenderOptions {
    pub start_tick: u32,
    /// Slice length in ticks; `None` defaults to a 4-bar window (`16 * project.ppqn`).
    pub duration_ticks: Option<u32>,
    pub step_ticks: Option<u32>,
    pub tail_sec: f64,
    pub include_tail: bool,
    pub include_overlapping: bool,
    pub inclusive_end: bool,
}

impl Default for SliceRenderOptions {
    fn default() -> Self {
        Self {
            start_tick: 0,
            duration_ticks: None,
            step_ticks: None,
            tail_sec: 0.0,
            include_tail: false,
            include_overlapping: false,
            inclusive_end: true,
        }
    }
}

/// 16-bit PCM / WAV buffer representing a rendered audition slice, matching `AudioSliceBuffer`.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSliceBuffer {
    pub raw_pcm: Vec<u8>,
    pub wav_bytes: Vec<u8>,
    pub(crate) mono_f32: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: u16,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub start_tick: u32,
    pub duration_ticks: u32,
    pub events_count: usize,
    pub as_wav: bool,
}

impl AudioSliceBuffer {
    /// Returns either `wav_bytes` (when `as_wav == true`) or raw 16-bit PCM bytes.
    pub fn payload(&self) -> &[u8] {
        if self.as_wav {
            self.to_wav()
        } else {
            self.to_pcm()
        }
    }

    /// Returns the complete RIFF WAVE container bytes.
    pub fn to_wav(&self) -> &[u8] {
        &self.wav_bytes
    }

    /// Returns the raw interleaved 16-bit signed PCM bytes (sliced directly from `wav_bytes`
    /// when `raw_pcm` is empty to avoid duplicate buffer copies).
    pub fn to_pcm(&self) -> &[u8] {
        if !self.raw_pcm.is_empty() {
            &self.raw_pcm
        } else if self.wav_bytes.len() >= 44 {
            &self.wav_bytes[44..]
        } else {
            &[]
        }
    }

    /// Returns the rendered mono `f32` samples (post-`tanh` and boundary fade) if retained.
    /// Empty for zero-frame or silent slices.
    pub fn mono_f32(&self) -> &[f32] {
        &self.mono_f32
    }

    /// Expands the rendered slice to interleaved stereo `f32` (`[L0, R0, ...]`) without
    /// `i16` quantization round-trips when `mono_f32` is available.
    pub fn stereo_f32(&self) -> Vec<f32> {
        if !self.mono_f32.is_empty() {
            let mut stereo = Vec::with_capacity(self.mono_f32.len() * 2);
            for &s in &self.mono_f32 {
                stereo.push(s);
                stereo.push(s);
            }
            return stereo;
        }
        let pcm = self.to_pcm();
        let mut stereo = Vec::with_capacity(pcm.len() / 2);
        for &[b0, b1] in pcm.as_chunks::<2>().0 {
            stereo.push(i16::from_le_bytes([b0, b1]) as f32 / 32768.0);
        }
        stereo
    }

    /// Number of audio frames (`to_pcm().len() / (channels * bit_depth / 8)`).
    pub fn num_frames(&self) -> usize {
        let bpf = (self.channels as usize) * ((self.bit_depth as usize) / 8);
        self.to_pcm().len().checked_div(bpf).unwrap_or(0)
    }
}
