use gms_core_public::codecs::unroll::{resolve_project_step_ticks, try_unroll_gmsu_events};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{ID_REPEAT_END, ID_REPEAT_START};

use crate::bank::SampleBank;
use crate::error::AudioError;
use crate::riff::{pcm16_to_wav_bytes, try_mono_f32_to_stereo_wav_bytes, write_wav_header};

use super::mixer::{
    alloc_zeroed_f32, apply_render_boundary_fade_mono, checked_render_frames, collect_event_pairs,
    mix_gmsu_events_into, prefetch_waveforms,
};
use super::timing::unrolled_tick_timing;
use super::{AudioSliceBuffer, SliceRenderOptions};

fn render_gmsu_slice_internal(
    project: &GMSUProject,
    bank: &SampleBank,
    opts: SliceRenderOptions,
    as_wav: bool,
) -> Result<AudioSliceBuffer, AudioError> {
    let sr = bank.sample_rate().max(1);
    let sr_f = sr as f64;
    let step_ticks = resolve_project_step_ticks(project, opts.step_ticks);

    let has_repeats = project
        .events
        .iter()
        .any(|e| e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END);
    let unrolled_owned;
    let col_timeline_owned;
    let (cand_evs, col_timeline): (&[GMSUEvent], &[usize]) = if has_repeats {
        let (evs, tl, _) = try_unroll_gmsu_events(project, 0, None, Some(step_ticks))
            .map_err(|e| AudioError::RenderLimitExceeded(e.to_string()))?;
        unrolled_owned = evs;
        col_timeline_owned = tl;
        (&unrolled_owned, &col_timeline_owned)
    } else {
        (&project.events, &[])
    };

    let timing = unrolled_tick_timing(project, col_timeline, step_ticks);

    let start_tick = opts.start_tick;
    let duration_ticks = opts
        .duration_ticks
        .unwrap_or_else(|| 16 * (project.ppqn.max(1) as u32));
    let end_tick = start_tick.saturating_add(duration_ticks);

    let slice_start_sec = timing.tick_to_sec(start_tick);
    let slice_sec = (timing.tick_to_sec(end_tick) - slice_start_sec).max(0.0);

    let mut tail_sec = if opts.tail_sec.is_finite() {
        opts.tail_sec.max(0.0)
    } else {
        0.0
    };
    if opts.include_tail && tail_sec <= 0.0 {
        tail_sec = 1.0;
    }
    let total_sec = slice_sec + tail_sec;
    let total_frames = checked_render_frames(total_sec, sr)?;

    if total_frames == 0 {
        let empty_pcm = Vec::new();
        let empty_wav = pcm16_to_wav_bytes(&empty_pcm, sr, 2);
        return Ok(AudioSliceBuffer {
            raw_pcm: empty_pcm,
            wav_bytes: empty_wav,
            mono_f32: Vec::new(),
            sample_rate: sr,
            channels: 2,
            bit_depth: 16,
            start_seconds: slice_start_sec,
            duration_seconds: 0.0,
            start_tick,
            duration_ticks,
            events_count: 0,
            as_wav,
        });
    }

    let mut active_evs: Vec<&GMSUEvent> = Vec::new();
    for ev in cand_evs {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            continue;
        }
        let ev_dur = ev.duration_ticks.max(1);
        let in_window = if opts.inclusive_end {
            ev.tick >= start_tick && ev.tick <= end_tick
        } else {
            ev.tick >= start_tick && ev.tick < end_tick
        };
        if in_window
            || (opts.include_overlapping
                && ev.tick < start_tick
                && ev.tick.saturating_add(ev_dur) > start_tick)
        {
            active_evs.push(ev);
        }
    }

    if active_evs.is_empty() {
        let pcm_bytes_len = total_frames.checked_mul(4).ok_or_else(|| {
            AudioError::RenderLimitExceeded("PCM buffer size overflow".to_string())
        })?;
        let data_len = u32::try_from(pcm_bytes_len).map_err(|_| {
            AudioError::RenderLimitExceeded("WAV payload exceeds 4 GiB RIFF limit".to_string())
        })?;
        let total_wav_len = 44usize.checked_add(pcm_bytes_len).ok_or_else(|| {
            AudioError::RenderLimitExceeded("WAV output size overflow".to_string())
        })?;
        let mut wav_bytes = Vec::new();
        wav_bytes.try_reserve_exact(total_wav_len).map_err(|e| {
            AudioError::RenderLimitExceeded(format!("Failed to allocate WAV slice: {e}"))
        })?;
        write_wav_header(&mut wav_bytes, 1, 2, sr, 16, data_len);
        wav_bytes.resize(total_wav_len, 0u8);
        return Ok(AudioSliceBuffer {
            raw_pcm: Vec::new(),
            wav_bytes,
            mono_f32: Vec::new(),
            sample_rate: sr,
            channels: 2,
            bit_depth: 16,
            start_seconds: slice_start_sec,
            duration_seconds: (total_frames as f64) / sr_f,
            start_tick,
            duration_ticks,
            events_count: 0,
            as_wav,
        });
    }

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let pairs = collect_event_pairs(active_evs.iter().copied());
    let wav_cache = prefetch_waveforms(bank, &pairs);
    mix_gmsu_events_into(
        &mut mix_buffer,
        active_evs.iter().copied(),
        &timing,
        slice_start_sec,
        step_ticks,
        sr,
        bank,
        &wav_cache,
    );

    drop(wav_cache);
    for s in &mut mix_buffer {
        *s = s.tanh();
    }
    apply_render_boundary_fade_mono(&mut mix_buffer, sr_f, tail_sec <= 0.0);

    let wav_bytes = try_mono_f32_to_stereo_wav_bytes(&mix_buffer, sr)?;

    Ok(AudioSliceBuffer {
        raw_pcm: Vec::new(),
        wav_bytes,
        mono_f32: mix_buffer,
        sample_rate: sr,
        channels: 2,
        bit_depth: 16,
        start_seconds: slice_start_sec,
        duration_seconds: (total_frames as f64) / sr_f,
        start_tick,
        duration_ticks,
        events_count: active_evs.len(),
        as_wav,
    })
}

fn empty_slice_fallback(
    bank: &SampleBank,
    opts: SliceRenderOptions,
    as_wav: bool,
) -> AudioSliceBuffer {
    let sr = bank.sample_rate().max(1);
    let duration_ticks = opts.duration_ticks.unwrap_or(0);
    let empty_pcm = Vec::new();
    let empty_wav = pcm16_to_wav_bytes(&empty_pcm, sr, 2);
    AudioSliceBuffer {
        raw_pcm: empty_pcm,
        wav_bytes: empty_wav,
        mono_f32: Vec::new(),
        sample_rate: sr,
        channels: 2,
        bit_depth: 16,
        start_seconds: 0.0,
        duration_seconds: 0.0,
        start_tick: opts.start_tick,
        duration_ticks,
        events_count: 0,
        as_wav,
    }
}

/// Fallible version of `render_gmsu_slice_pcm`.
pub fn try_render_gmsu_slice_pcm(
    project: &GMSUProject,
    bank: &SampleBank,
    opts: SliceRenderOptions,
) -> Result<AudioSliceBuffer, AudioError> {
    render_gmsu_slice_internal(project, bank, opts, false)
}

/// Fallible version of `render_gmsu_slice_wav`.
pub fn try_render_gmsu_slice_wav(
    project: &GMSUProject,
    bank: &SampleBank,
    opts: SliceRenderOptions,
) -> Result<AudioSliceBuffer, AudioError> {
    render_gmsu_slice_internal(project, bank, opts, true)
}

/// Renders an audition slice (4-bar default `16 * ppqn`, 32-sample `^1.5` boundary fade)
/// as 16-bit stereo PCM (`as_wav = false`). Mirrors `gms_studio.audio.slice.render_gmsu_slice_pcm`.
pub fn render_gmsu_slice_pcm(
    project: &GMSUProject,
    bank: &SampleBank,
    opts: SliceRenderOptions,
) -> AudioSliceBuffer {
    try_render_gmsu_slice_pcm(project, bank, opts)
        .unwrap_or_else(|_| empty_slice_fallback(bank, opts, false))
}

/// Renders an audition slice directly as a RIFF WAVE byte buffer (`as_wav = true`).
/// Mirrors `gms_studio.audio.slice.render_gmsu_slice_wav`.
pub fn render_gmsu_slice_wav(
    project: &GMSUProject,
    bank: &SampleBank,
    opts: SliceRenderOptions,
) -> AudioSliceBuffer {
    try_render_gmsu_slice_wav(project, bank, opts)
        .unwrap_or_else(|_| empty_slice_fallback(bank, opts, true))
}
