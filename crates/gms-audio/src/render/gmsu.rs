use gms_core_public::codecs::unroll::{resolve_project_step_ticks, try_unroll_gmsu_events};
use gms_core_public::models::gmsu::GMSUProject;

use crate::bank::SampleBank;
use crate::error::AudioError;

use super::mixer::{
    alloc_zeroed_f32, apply_render_boundary_fade_mono, checked_render_frames, collect_event_pairs,
    mix_gmsu_events_into, prefetch_waveforms, try_mono_to_stereo_interleaved,
};
use super::timing::unrolled_tick_timing;
use super::{RenderedAudio, RenderedMonoAudio, MAX_RENDER_SAMPLES, MAX_RENDER_SECONDS};

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to mono `f32`
/// (in-place `tanh` soft-clipping + boundary fade, avoiding stereo buffer doubling),
/// also returning the unrolled step-column timeline (`col_timeline`) so callers avoid a second unroll pass.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsu_events_mono_with_timeline(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<(RenderedMonoAudio, Vec<usize>), AudioError> {
    let sr = bank.sample_rate().max(1);
    let sr_f = sr as f64;
    let st = resolve_project_step_ticks(project, step_ticks);

    let (active_evs, col_timeline, _) =
        try_unroll_gmsu_events(project, start_tick, end_tick, Some(st))
            .map_err(|e| AudioError::RenderLimitExceeded(e.to_string()))?;
    let timing = unrolled_tick_timing(project, &col_timeline, st);
    let start_sec = timing.tick_to_sec(start_tick);

    let unrolled_timeline_end = if !col_timeline.is_empty() {
        let origin_tick = (col_timeline[0] as u64)
            .saturating_mul(st as u64)
            .min(u32::MAX as u64) as u32;
        Some(
            (origin_tick as u64)
                .saturating_add((col_timeline.len() as u64).saturating_mul(st as u64))
                .min(u32::MAX as u64) as u32,
        )
    } else {
        None
    };

    let requested_end_tick = match end_tick {
        Some(end_t) if end_t > start_tick => {
            Some(unrolled_timeline_end.map_or(end_t, |tl_end| tl_end.max(end_t)))
        }
        Some(_) => None,
        None => match unrolled_timeline_end {
            Some(tl_end) if tl_end > start_tick => Some(tl_end),
            Some(_) => None,
            None if project.duration_ticks > start_tick => Some(project.duration_ticks),
            None => None,
        },
    };
    let requested_span_sec = requested_end_tick
        .map(|et| {
            let delta = timing.tick_to_sec(et) - start_sec;
            if delta.is_finite() {
                delta.max(0.0)
            } else {
                MAX_RENDER_SECONDS
            }
        })
        .unwrap_or(0.0);
    let max_sec_for_sr = MAX_RENDER_SECONDS
        .min((MAX_RENDER_SAMPLES.saturating_sub(1) as f64) / sr_f)
        .max(0.0);

    if active_evs.is_empty() {
        let silent_sec = if requested_span_sec > 0.0 {
            requested_span_sec.min(max_sec_for_sr)
        } else {
            0.25
        };
        let frames = checked_render_frames(silent_sec, sr)?.max(1);
        return Ok((
            RenderedMonoAudio {
                mono: alloc_zeroed_f32(frames)?,
                duration_seconds: (frames as f64) / sr_f,
                sample_rate: sr,
            },
            col_timeline,
        ));
    }

    const MAX_NOTE_SUSTAIN_SEC: f64 = 12.0;
    let max_tail_sec = (max_sec_for_sr - 2.2).max(0.0);
    let target_end_sec = start_sec + requested_span_sec.min(max_tail_sec);
    let max_end_sec = active_evs
        .iter()
        .map(|e| {
            let onset = timing.tick_to_sec(e.tick);
            let raw_end = timing.tick_to_sec(e.tick.saturating_add(e.duration_ticks));
            onset + (raw_end - onset).clamp(0.0, MAX_NOTE_SUSTAIN_SEC)
        })
        .fold(target_end_sec.max(start_sec), f64::max);
    let span_sec = ((max_end_sec - start_sec) + 2.2).max(0.25);
    let total_frames = checked_render_frames(span_sec, sr)?;

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let pairs = collect_event_pairs(&active_evs);
    let wav_cache = prefetch_waveforms(bank, &pairs);
    mix_gmsu_events_into(
        &mut mix_buffer,
        &active_evs,
        &timing,
        start_sec,
        st,
        sr,
        bank,
        &wav_cache,
    );

    drop(wav_cache);
    for s in &mut mix_buffer {
        *s = s.tanh();
    }
    apply_render_boundary_fade_mono(&mut mix_buffer, sr_f, false);

    Ok((
        RenderedMonoAudio {
            mono: mix_buffer,
            duration_seconds: (total_frames as f64) / sr_f,
            sample_rate: sr,
        },
        col_timeline,
    ))
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to mono `f32`.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsu_events_mono(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<RenderedMonoAudio, AudioError> {
    try_render_gmsu_events_mono_with_timeline(project, bank, start_tick, end_tick, step_ticks)
        .map(|(audio, _)| audio)
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to stereo `f32`,
/// also returning the unrolled step-column timeline (`col_timeline`) so callers avoid a second unroll pass.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsu_events_with_timeline(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<(RenderedAudio, Vec<usize>), AudioError> {
    let (mono_audio, col_timeline) =
        try_render_gmsu_events_mono_with_timeline(project, bank, start_tick, end_tick, step_ticks)?;
    let stereo_interleaved = try_mono_to_stereo_interleaved(&mono_audio.mono)?;
    Ok((
        RenderedAudio {
            stereo_interleaved,
            duration_seconds: mono_audio.duration_seconds,
            sample_rate: mono_audio.sample_rate,
        },
        col_timeline,
    ))
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to stereo `f32`.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsu_events(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<RenderedAudio, AudioError> {
    try_render_gmsu_events_with_timeline(project, bank, start_tick, end_tick, step_ticks)
        .map(|(audio, _)| audio)
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to stereo `f32`.
/// Mirrors `GrowtopiaAudioEngine.render_gmsu_events()`.
/// Returns an empty `RenderedAudio` if the timeline exceeds render limits.
pub fn render_gmsu_events(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> RenderedAudio {
    try_render_gmsu_events(project, bank, start_tick, end_tick, step_ticks).unwrap_or_else(|_| {
        RenderedAudio {
            stereo_interleaved: Vec::new(),
            duration_seconds: 0.0,
            sample_rate: bank.sample_rate().max(1),
        }
    })
}
