//! Web Audio API engine (`wasm32`) and native audio stub (`#[cfg(not(target_arch = "wasm32"))]`).
//!
//! Features:
//! - Instant `0ms` procedural `SampleBank` fallback on startup
//! - Async `fetch("assets/notes.zip")` + `IndexedDB` cache keyed by `(zip_sha256, sample_rate)`
//! - `AudioContext` lazy resume on first user gesture
//! - Hardware-timed `AudioBufferSourceNode` playback & looping with `audio_ctx.current_time()` clock
//! - Inline Blob-registered `AudioWorkletProcessor` (`gms-click-processor`) with pooled fallback
//!   for zero-latency `audition_single_cell` click auditioning

mod bank_loader;
#[cfg(not(target_arch = "wasm32"))]
mod native_backend;
#[cfg(target_arch = "wasm32")]
mod wasm_backend;

use std::cell::RefCell;
use std::rc::Rc;

use gms_audio::bank::{format_bank_cache_key, sha256_hex, SampleBank};
use gms_audio::render::{
    audition_single_cell, try_render_gmsu_slice_pcm, AudioSliceBuffer, SliceRenderOptions,
};
use gms_core_public::models::gmsu::GMSUProject;

pub use bank_loader::{load_custom_notes_zip, spawn_load_default_sample_bank};

#[cfg(not(target_arch = "wasm32"))]
use native_backend::NativeAudioBackend as AudioBackend;
#[cfg(target_arch = "wasm32")]
use wasm_backend::WasmAudioBackend as AudioBackend;

/// Status of the asynchronous `SampleBank` loader.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SampleBankStatus {
    ProceduralFallback,
    Loading(String),
    Loaded {
        count: usize,
        source: String,
        cache_key: String,
    },
    Error(String),
}

impl SampleBankStatus {
    pub fn badge_text(&self) -> String {
        match self {
            Self::ProceduralFallback => "Built-in Synth".to_string(),
            Self::Loading(msg) => format!("Loading: {msg}"),
            Self::Loaded { count, .. } => format!("Samples: {count} WAVs"),
            Self::Error(_) => "Synth Fallback (Err)".to_string(),
        }
    }
}

/// Active playback clock metadata used to drive the 120 Hz sequencer playhead.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackClock {
    pub start_ctx_time: f64,
    pub origin_song_sec: f64,
    pub total_duration_sec: f64,
    pub loop_enabled: bool,
    pub loop_span_sec: f64,
    pub is_range_loop: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum PlaybackSyncState {
    #[default]
    None,
    Pending,
    Started(f64),
    Failed,
}

/// Shared audio engine state held by `GmsWebStudioApp` (`Rc<RefCell<...>>` for async callbacks).
pub struct WebAudioEngine {
    pub bank: SampleBank,
    pub status: SampleBankStatus,
    pub sample_rate: u32,
    pub playback: Option<PlaybackClock>,
    pub loaded_zip_sha256: Option<String>,
    pub(super) bank_generation: u64,
    backend: AudioBackend,
}

impl WebAudioEngine {
    pub fn new(sample_rate: u32) -> Rc<RefCell<Self>> {
        let sr = sample_rate.clamp(8000, 192000);
        let engine = Rc::new(RefCell::new(Self {
            bank: SampleBank::new(sr),
            status: SampleBankStatus::ProceduralFallback,
            sample_rate: sr,
            playback: None,
            loaded_zip_sha256: None,
            bank_generation: 0,
            backend: AudioBackend::new(),
        }));
        engine.borrow().backend.register_gesture_unlock(&engine);
        engine
    }

    pub(super) fn bump_bank_generation(&mut self) -> u64 {
        self.bank_generation = self.bank_generation.wrapping_add(1);
        self.bank_generation
    }

    #[cfg(test)]
    pub fn zip_sha256(&self) -> Option<&str> {
        self.bank.zip_sha256().or(self.loaded_zip_sha256.as_deref())
    }

    pub fn is_playing(&self) -> bool {
        self.playback.is_some()
    }

    /// Ensures `AudioContext` is resumed if already created (safe to call from `rAF`).
    pub fn resume_on_gesture(&mut self) {
        self.backend.unlock_on_gesture(self.sample_rate, false);
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn resume_on_dom_gesture(&mut self) {
        self.backend.unlock_on_gesture(self.sample_rate, true);
    }

    /// Stops any active song or slice playback immediately.
    pub fn stop(&mut self) {
        self.playback = None;
        self.backend.stop_active_source();
    }

    /// Updates sample rate if changed in Preferences; resets to procedural fallback until reloaded.
    pub fn set_sample_rate(&mut self, new_sr: u32) {
        let clamped = new_sr.clamp(8000, 192000);
        if clamped == self.sample_rate {
            return;
        }
        self.stop();
        self.sample_rate = clamped;
        self.bank = SampleBank::new(clamped);
        self.loaded_zip_sha256 = None;
        self.status = SampleBankStatus::ProceduralFallback;
        self.bump_bank_generation();
        self.backend.reset_context();
    }

    /// Plays interleaved stereo `f32` PCM (`[L0, R0, ...]`) via Web Audio `AudioBufferSourceNode`.
    pub fn play_stereo_f32(
        &mut self,
        stereo_interleaved: &[f32],
        sample_rate: u32,
        origin_song_sec: f64,
        loop_enabled: bool,
        loop_span_sec: f64,
        is_range_loop: bool,
    ) -> Result<(), String> {
        self.stop();
        if stereo_interleaved.len() < 2 {
            return Err("Empty audio buffer".to_string());
        }
        let total_duration_sec = (stereo_interleaved.len() / 2) as f64 / sample_rate.max(1) as f64;
        let eff_loop_span = compute_eff_loop_span(loop_span_sec, total_duration_sec);

        let ctx_time = self.backend.play_stereo_buffer(
            self.sample_rate,
            stereo_interleaved,
            sample_rate,
            loop_enabled,
            eff_loop_span,
        )?;
        self.playback = Some(PlaybackClock {
            start_ctx_time: ctx_time,
            origin_song_sec,
            total_duration_sec,
            loop_enabled,
            loop_span_sec: eff_loop_span,
            is_range_loop,
        });
        Ok(())
    }

    /// Plays a mono `f32` PCM buffer duplicated to L/R directly into `AudioBuffer` without
    /// allocating an interleaved stereo buffer.
    pub fn play_mono_f32(
        &mut self,
        mono: &[f32],
        sample_rate: u32,
        origin_song_sec: f64,
        loop_enabled: bool,
        loop_span_sec: f64,
        is_range_loop: bool,
    ) -> Result<(), String> {
        self.stop();
        if mono.is_empty() {
            return Err("Empty audio buffer".to_string());
        }
        let total_duration_sec = mono.len() as f64 / sample_rate.max(1) as f64;
        let eff_loop_span = compute_eff_loop_span(loop_span_sec, total_duration_sec);

        let ctx_time = self.backend.play_mono_buffer(
            self.sample_rate,
            mono,
            sample_rate,
            loop_enabled,
            eff_loop_span,
        )?;
        self.playback = Some(PlaybackClock {
            start_ctx_time: ctx_time,
            origin_song_sec,
            total_duration_sec,
            loop_enabled,
            loop_span_sec: eff_loop_span,
            is_range_loop,
        });
        Ok(())
    }

    /// Plays an `AudioSliceBuffer` produced by `render_gmsu_slice_pcm` using its retained
    /// `mono_f32()` / `stereo_f32()` samples directly (zero `i16` quantization round-trip).
    pub fn play_slice_buffer(
        &mut self,
        slice: &AudioSliceBuffer,
        origin_song_sec: f64,
        loop_enabled: bool,
    ) -> Result<(), String> {
        let span = slice.duration_seconds;
        let mono = slice.mono_f32();
        if !mono.is_empty() {
            return self.play_mono_f32(
                mono,
                slice.sample_rate,
                origin_song_sec,
                loop_enabled,
                span,
                true,
            );
        }
        let stereo_f32 = slice.stereo_f32();
        self.play_stereo_f32(
            &stereo_f32,
            slice.sample_rate,
            origin_song_sec,
            loop_enabled,
            span,
            true,
        )
    }

    /// Auditions a 4-bar (or custom tick window) slice of a `GMSUProject` for MIDI Import Studio.
    pub fn audition_gmsu_slice(
        &mut self,
        project: &GMSUProject,
        opts: SliceRenderOptions,
        loop_enabled: bool,
    ) -> Result<AudioSliceBuffer, String> {
        let slice = try_render_gmsu_slice_pcm(project, &self.bank, opts)
            .map_err(|e| format!("Audio slice render error: {e}"))?;
        let origin_sec = slice.start_seconds;
        self.play_slice_buffer(&slice, origin_sec, loop_enabled)?;
        Ok(slice)
    }

    /// Low-latency click auditioning for a single note or 5-slot AudioGear cell.
    #[allow(clippy::too_many_arguments)]
    pub fn audition_cell(
        &mut self,
        note_id: u8,
        row_y: u8,
        vol_pct: u8,
        gear_data: Option<&[u8]>,
        dur_ticks: Option<u32>,
        step_ticks: Option<u32>,
        sec_per_tick: Option<f64>,
    ) {
        let Some(samples) = audition_single_cell(
            &self.bank,
            note_id,
            row_y,
            vol_pct,
            gear_data,
            dur_ticks,
            step_ticks,
            sec_per_tick,
        ) else {
            return;
        };
        if samples.len() >= 2 {
            self.backend
                .play_click_samples(self.sample_rate, &samples, self.bank.sample_rate());
        }
    }

    /// Returns the current playback song time in seconds using hardware `AudioContext.currentTime()`,
    /// or `None` if stopped (automatically clearing `self.playback` once non-looping playback ends).
    pub fn poll_song_seconds(&mut self) -> Option<f64> {
        let mut clk = self.playback.as_ref()?.clone();
        let (sync_state, now) = self.backend.poll_clock()?;
        match sync_state {
            PlaybackSyncState::Pending => return Some(clk.origin_song_sec),
            PlaybackSyncState::Failed => {
                self.stop();
                return None;
            }
            PlaybackSyncState::Started(actual_start) => {
                if (clk.start_ctx_time - actual_start).abs() > f64::EPSILON {
                    clk.start_ctx_time = actual_start;
                    if let Some(ref mut p) = self.playback {
                        p.start_ctx_time = actual_start;
                    }
                }
            }
            PlaybackSyncState::None => {}
        }
        let elapsed = (now - clk.start_ctx_time).max(0.0);
        if clk.loop_enabled {
            let span = clk.loop_span_sec.max(f64::EPSILON);
            let pos = elapsed % span;
            Some(clk.origin_song_sec + pos)
        } else if elapsed >= clk.total_duration_sec {
            self.stop();
            None
        } else {
            Some(clk.origin_song_sec + elapsed)
        }
    }

    /// Loads `notes.zip` bytes synchronously into `SampleBank`, returning `(count, cache_key)`.
    pub fn load_zip_bytes_sync(
        &mut self,
        zip_bytes: &[u8],
        source_label: &str,
    ) -> Result<(usize, String), String> {
        let mut bank = SampleBank::new(self.sample_rate);
        let count = bank
            .load_zip_bytes(zip_bytes)
            .map_err(|e| format!("notes.zip decode error: {e}"))?;
        if count == 0 {
            return Err("notes.zip contained 0 valid WAV samples".to_string());
        }
        let sha = bank
            .zip_sha256()
            .map(str::to_string)
            .unwrap_or_else(|| sha256_hex(zip_bytes));
        let cache_key = format_bank_cache_key(&sha, self.sample_rate);
        self.bank = bank;
        self.loaded_zip_sha256 = Some(sha);
        self.status = SampleBankStatus::Loaded {
            count,
            source: source_label.to_string(),
            cache_key: cache_key.clone(),
        };
        self.bump_bank_generation();
        Ok((count, cache_key))
    }
}

fn compute_eff_loop_span(loop_span_sec: f64, total_duration_sec: f64) -> f64 {
    let max_span = total_duration_sec.max(f64::EPSILON);
    let min_span = 0.05_f64.min(max_span);
    if loop_span_sec > 0.0 {
        loop_span_sec.clamp(min_span, max_span)
    } else {
        max_span
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn compute_loop_frames(
    total_frames: usize,
    sample_rate: u32,
    loop_end_sec: f64,
) -> usize {
    if total_frames <= 1 {
        return total_frames;
    }
    let sr_f = sample_rate.max(1) as f64;
    let buf_dur = total_frames as f64 / sr_f;
    let eff_end = if loop_end_sec.is_finite() && loop_end_sec > 0.0 {
        loop_end_sec.clamp(0.05_f64.min(buf_dur), buf_dur)
    } else {
        buf_dur
    };
    ((eff_end * sr_f).round() as usize).clamp(1, total_frames)
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn apply_cosine_fade_in(slice: &mut [f32]) {
    let n = slice.len();
    if n <= 1 {
        return;
    }
    let denom = (n - 1) as f32;
    for (i, s) in slice.iter_mut().enumerate() {
        let t = (i as f32) / denom;
        let gain = 0.5_f32 * (1.0_f32 - (std::f32::consts::PI * t).cos());
        *s *= gain;
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn apply_cosine_fade_out(slice: &mut [f32]) {
    let n = slice.len();
    if n <= 1 {
        return;
    }
    let denom = (n - 1) as f32;
    for (i, s) in slice.iter_mut().enumerate() {
        let t = (i as f32) / denom;
        let gain = 0.5_f32 * (1.0_f32 + (std::f32::consts::PI * t).cos());
        *s *= gain;
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[inline]
fn soft_limit_loop_sample(s: f32) -> f32 {
    let a = s.abs();
    if a > 0.85 {
        s.signum() * (0.85 + 0.15 * ((a - 0.85) / 0.15).tanh())
    } else {
        s
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn fold_tail_into_loop(head: &mut [f32], tail: &[f32], sample_rate: u32) {
    let n = head.len();
    if n == 0 {
        return;
    }
    if tail.is_empty() {
        if n >= 8 {
            let fade = 32usize.min(n / 4);
            if head[0].abs() > 1e-4 {
                apply_cosine_fade_in(&mut head[..fade]);
            }
            if head[n - 1].abs() > 1e-4 {
                apply_cosine_fade_out(&mut head[n - fade..]);
            }
        }
        return;
    }

    if n >= 8 && head[0].abs() > 1e-4 {
        let fade = 32usize.min(n / 4);
        apply_cosine_fade_in(&mut head[..fade]);
    }

    let copy_len = tail.len().min(n);
    let truncated = tail.len() > n;
    let tail_end_nonzero = tail[copy_len - 1].abs() > 1e-4;
    let tail_fade = if (truncated || tail_end_nonzero) && copy_len >= 3 {
        let target = if truncated {
            ((0.015 * sample_rate.max(1) as f64) as usize).max(32)
        } else {
            32
        };
        target.clamp(2, (copy_len / 2).max(2))
    } else {
        0
    };
    let fade_start = copy_len - tail_fade;
    let fade_denom = if tail_fade > 1 {
        (tail_fade - 1) as f32
    } else {
        1.0
    };

    for (i, (h, &t_raw)) in head[..copy_len]
        .iter_mut()
        .zip(&tail[..copy_len])
        .enumerate()
    {
        let t_sample = if tail_fade > 0 && i >= fade_start {
            let t = ((i - fade_start) as f32) / fade_denom;
            let gain = 0.5_f32 * (1.0_f32 + (std::f32::consts::PI * t).cos());
            t_raw * gain
        } else {
            t_raw
        };
        *h = soft_limit_loop_sample(*h + t_sample);
    }
    for s in &mut head[copy_len..] {
        *s = soft_limit_loop_sample(*s);
    }
}

/// Prepares a mono channel slice for seamless looping over `loop_frames` samples by
/// overlap-adding any post-`loop_frames` decay tail (capped at `loop_frames`) into `[0..]`
/// with smooth boundary fades and C1 soft-limiting.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn prepare_looped_channel(
    samples: &[f32],
    loop_frames: usize,
    sample_rate: u32,
) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let n = loop_frames.clamp(1, samples.len());
    let mut head = samples[..n].to_vec();
    fold_tail_into_loop(&mut head, &samples[n..], sample_rate);
    head
}

/// In-place variant of [`prepare_looped_channel`] that folds `buf[loop_frames..]` into
/// `buf[..loop_frames]` and truncates to `loop_frames` without allocating a second buffer.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn prepare_looped_channel_in_place(
    buf: &mut Vec<f32>,
    loop_frames: usize,
    sample_rate: u32,
) {
    if buf.is_empty() {
        return;
    }
    let n = loop_frames.clamp(1, buf.len());
    let (head, tail) = buf.split_at_mut(n);
    fold_tail_into_loop(head, tail, sample_rate);
    buf.truncate(n);
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) fn resample_stereo_channels(
    left: &[f32],
    right: &[f32],
    src_sr: u32,
    dst_sr: u32,
) -> (Vec<f32>, Vec<f32>) {
    if src_sr == 0 || dst_sr == 0 || src_sr == dst_sr || left.is_empty() {
        return (left.to_vec(), right.to_vec());
    }
    let step = src_sr as f64 / dst_sr as f64;
    let new_len = (((left.len() as f64) / step).round_ties_even().max(1.0) as usize)
        .min(gms_audio::riff::MAX_SAMPLE_FRAMES);
    let resampled_l = gms_audio::riff::linear_resample_interp(left, new_len, step);
    let resampled_r = gms_audio::riff::linear_resample_interp(right, new_len, step);
    (resampled_l, resampled_r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eff_loop_span_aligns_with_min_clamp() {
        assert!((compute_eff_loop_span(0.02, 2.0) - 0.05).abs() < 1e-9);
        assert!((compute_eff_loop_span(1.5, 2.0) - 1.5).abs() < 1e-9);
        assert!((compute_eff_loop_span(5.0, 2.0) - 2.0).abs() < 1e-9);
        assert!((compute_eff_loop_span(0.0, 2.0) - 2.0).abs() < 1e-9);
        // Short buffers (< 50 ms) must not inflate loop_span above total_duration_sec.
        assert!((compute_eff_loop_span(0.02, 0.02) - 0.02).abs() < 1e-9);
        assert!((compute_eff_loop_span(0.0, 0.02) - 0.02).abs() < 1e-9);
        assert!((compute_eff_loop_span(0.1, 0.02) - 0.02).abs() < 1e-9);
    }

    #[test]
    fn click_resample_44100_to_48000_preserves_duration() {
        let src_l = vec![0.5f32; 441];
        let src_r = vec![-0.25f32; 441];
        let (dst_l, dst_r) = resample_stereo_channels(&src_l, &src_r, 44_100, 48_000);
        assert_eq!(dst_l.len(), 480);
        assert_eq!(dst_r.len(), 480);
        assert!((dst_l[240] - 0.5).abs() < 1e-6);
        assert!((dst_r[240] + 0.25).abs() < 1e-6);
    }

    #[test]
    fn engine_defers_procedural_fallback_until_first_use() {
        let eng = WebAudioEngine::new(44_100);
        // Startup creates an empty SampleBank with 0 pre-synthesized waveforms;
        // procedural fallback synthesizes lazily on first play/audition.
        assert_eq!(eng.borrow().bank.sample_count(), 0);
        assert_eq!(eng.borrow().status, SampleBankStatus::ProceduralFallback);
        let guard = eng.borrow();
        let wav = guard.bank.get_note_waveform(1, 6);
        assert!(wav.len() > 16);
    }

    #[test]
    fn engine_reports_cached_zip_sha256() {
        let eng = WebAudioEngine::new(44_100);
        assert_eq!(eng.borrow().zip_sha256(), None);
        eng.borrow_mut().loaded_zip_sha256 = Some("abc123".to_string());
        assert_eq!(eng.borrow().zip_sha256(), Some("abc123"));
    }

    #[test]
    fn engine_bumps_bank_generation_on_sample_rate_change() {
        let eng = WebAudioEngine::new(44_100);
        let gen0 = eng.borrow().bank_generation;
        eng.borrow_mut().set_sample_rate(44_100);
        assert_eq!(eng.borrow().bank_generation, gen0);
        eng.borrow_mut().set_sample_rate(48_000);
        assert!(eng.borrow().bank_generation > gen0);
    }

    #[test]
    fn h07_prepare_looped_channel_eliminates_loop_wrap_discontinuity() {
        let sr = 44_100u32;
        let loop_frames = 44_100usize; // 1.0s loop
        let tail_frames = 22_050usize; // 0.5s tail (< loop_frames)
        let total_frames = loop_frames + tail_frames;
        let mut samples = vec![0.0_f32; total_frames];
        // Continuous decaying sine wave ringing at peak amplitude across the loop boundary.
        for (i, s) in samples.iter_mut().enumerate().skip(loop_frames / 2) {
            let t = (i - loop_frames / 2) as f32 / sr as f32;
            let env = (1.0
                - (i - loop_frames / 2) as f32 / (total_frames - loop_frames / 2) as f32)
                .max(0.0);
            *s = (2.0 * std::f32::consts::PI * 220.5 * t).sin() * 0.6 * env;
        }
        // Raw seam without loop prep has a large jump from samples[loop_frames - 1] to samples[0] == 0.
        assert!(samples[loop_frames - 1].abs() > 0.25 && samples[loop_frames].abs() > 0.25);

        let prepared = prepare_looped_channel(&samples, loop_frames, sr);
        assert_eq!(prepared.len(), loop_frames);
        let seam_jump = (prepared[0] - prepared[loop_frames - 1]).abs();
        let natural_step = (samples[loop_frames] - samples[loop_frames - 1]).abs();
        assert!(
            seam_jump <= natural_step + 1e-4,
            "loop seam jump {seam_jump} exceeded natural 1-sample step {natural_step}"
        );
        assert!(prepared.iter().all(|&s| s.is_finite() && s.abs() < 1.0));

        let mut in_place = samples.clone();
        prepare_looped_channel_in_place(&mut in_place, loop_frames, sr);
        assert_eq!(in_place, prepared);

        // Short loop where tail_frames > loop_frames (e.g. 0.25s loop with 2.2s tail):
        let short_loop = 11_025usize;
        let long_total = short_loop + 97_020;
        let mut short_samples = vec![0.0_f32; long_total];
        for (i, s) in short_samples.iter_mut().enumerate().skip(short_loop / 2) {
            let t = i as f32 / sr as f32;
            *s = (2.0 * std::f32::consts::PI * 111.0 * t).sin() * 0.7;
        }
        assert!(short_samples[short_loop - 1].abs() > 0.6 && short_samples[short_loop].abs() > 0.6);
        let short_prep = prepare_looped_channel(&short_samples, short_loop, sr);
        assert_eq!(short_prep.len(), short_loop);
        let short_seam = (short_prep[0] - short_prep[short_loop - 1]).abs();
        let short_natural = (short_samples[short_loop] - short_samples[short_loop - 1]).abs();
        assert!(
            short_seam <= short_natural + 1e-4,
            "short-loop seam jump {short_seam} exceeded natural step {short_natural}"
        );
        assert!(short_prep.iter().all(|&s| s.is_finite() && s.abs() < 1.0));

        // No-tail loop (loop_frames == total_frames) with non-zero endpoints fades cleanly to 0.
        let flat = vec![0.5_f32; 256];
        let no_tail_prep = prepare_looped_channel(&flat, 256, sr);
        assert_eq!(no_tail_prep[0], 0.0);
        assert_eq!(no_tail_prep[255], 0.0);
    }
}
