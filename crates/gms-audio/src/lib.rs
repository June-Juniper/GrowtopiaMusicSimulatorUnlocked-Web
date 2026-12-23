#![forbid(unsafe_code)]
//! Pure-Rust audio synthesis, RIFF WAV / `notes.zip` decoding, OLA sustain shaping,
//! 4-bar slice rendering, and WAV/FLAC export (native + `wasm32-unknown-unknown`).

pub mod bank;
pub mod dsp;
pub mod error;
pub mod export;
pub mod render;
pub mod riff;
pub mod synth;

pub use bank::{
    default_base_midi_by_key, format_bank_cache_key, parse_sample_filename, sha256_hex,
    zip_cache_key, SampleBank,
};
pub use dsp::{
    apply_power_fadeout, apply_stereo_boundary_fadeout, mix_add_waveform,
    shape_waveform_for_duration, shape_waveform_for_duration_cow, tanh_stereo_interleaved,
    try_tanh_stereo_interleaved,
};
pub use error::AudioError;
pub use export::{encode_flac_mono_as_stereo_f32, encode_flac_stereo_f32, encode_wav_stereo_f32};
pub use render::{
    audition_single_cell, render_gmsf_grid, render_gmsu_events, render_gmsu_slice_pcm,
    render_gmsu_slice_wav, try_render_gmsf_grid, try_render_gmsf_grid_mono, try_render_gmsu_events,
    try_render_gmsu_events_mono, try_render_gmsu_events_mono_with_timeline,
    try_render_gmsu_events_with_timeline, try_render_gmsu_slice_pcm, try_render_gmsu_slice_wav,
    AudioSliceBuffer, RenderedAudio, RenderedGmsfAudio, RenderedMonoAudio, RenderedMonoGmsfAudio,
    SliceRenderOptions, MAX_RENDER_SAMPLES, MAX_RENDER_SECONDS,
};
pub use riff::{
    decode_riff_wav_bytes, f32_ieee_to_wav_bytes, f32_to_pcm16_bytes, f32_to_wav_bytes,
    inst_key_to_prefix, linear_resample_interp, pcm16_to_wav_bytes, prefix_to_inst_key,
    try_f32_to_pcm16_bytes, try_f32_to_wav_bytes, try_mono_f32_to_stereo_wav_bytes,
    try_pcm16_to_wav_bytes, write_wav_header, MAX_SAMPLE_FRAMES, MAX_WAV_SAMPLE_RATE,
    MIN_WAV_SAMPLE_RATE, SAMPLE_PREFIX_BY_KEY,
};
pub use synth::{fallback_base_midi_by_key, synthesize_fallback};
