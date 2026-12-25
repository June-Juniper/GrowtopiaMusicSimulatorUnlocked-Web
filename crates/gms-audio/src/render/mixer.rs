use std::borrow::Cow;
use std::collections::HashMap;

use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::models::gmsu::GMSUEvent;
use gms_core_public::registry::{
    note_id_to_instrument_key, ID_AUDIO_GEAR, MAX_GEAR_SLOTS, STAFF_ROWS,
};

use crate::bank::SampleBank;
use crate::dsp::{apply_power_fadeout, mix_add_waveform, shape_waveform_for_duration_cow};
use crate::error::AudioError;

use super::timing::TickTiming;
use super::{MAX_RENDER_SAMPLES, MAX_RENDER_SECONDS};

pub(super) const MAX_NOTE_ID_SLOTS: usize = 35;
pub(super) const WAVEFORM_SLOTS: usize = MAX_NOTE_ID_SLOTS * STAFF_ROWS;
/// Maximum cumulative owned `f32` frames stored in `prefetch_waveforms` (~128 MiB).
pub(super) const MAX_PREFETCH_OWNED_FRAMES: usize = 32_000_000;
/// Maximum cumulative `f32` samples stored in `shaped_cache` (~32 MiB).
pub(super) const MAX_SHAPED_CACHE_SAMPLES: usize = 8_000_000;

#[inline]
pub(super) fn waveform_slot(note_id: u8, row_y: u8) -> Option<usize> {
    let nid = note_id as usize;
    if nid < MAX_NOTE_ID_SLOTS {
        let ry = (row_y as usize).min(STAFF_ROWS - 1);
        Some(nid * STAFF_ROWS + ry)
    } else {
        None
    }
}

pub(super) fn checked_render_frames(span_sec: f64, sr: u32) -> Result<usize, AudioError> {
    if !span_sec.is_finite() || span_sec < 0.0 || span_sec > MAX_RENDER_SECONDS {
        return Err(AudioError::RenderLimitExceeded(format!(
            "Render duration {span_sec:.2}s exceeds maximum {MAX_RENDER_SECONDS:.0}s"
        )));
    }
    let frames_f = (span_sec * (sr as f64)).ceil();
    if !frames_f.is_finite() || frames_f < 0.0 || frames_f > (MAX_RENDER_SAMPLES as f64) {
        return Err(AudioError::RenderLimitExceeded(format!(
            "Render frame count exceeds maximum {MAX_RENDER_SAMPLES}"
        )));
    }
    let total_frames = frames_f as usize;
    if total_frames > MAX_RENDER_SAMPLES {
        return Err(AudioError::RenderLimitExceeded(format!(
            "Render frame count {total_frames} exceeds maximum {MAX_RENDER_SAMPLES}"
        )));
    }
    Ok(total_frames)
}

pub(super) fn alloc_zeroed_f32(len: usize) -> Result<Vec<f32>, AudioError> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!("Failed to allocate {len} audio samples: {e}"))
    })?;
    buf.resize(len, 0.0_f32);
    Ok(buf)
}

pub(super) fn try_mono_to_stereo_interleaved(mono: &[f32]) -> Result<Vec<f32>, AudioError> {
    let stereo_len = mono.len().checked_mul(2).ok_or_else(|| {
        AudioError::RenderLimitExceeded("Stereo sample count overflow".to_string())
    })?;
    let mut stereo = Vec::new();
    stereo.try_reserve_exact(stereo_len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!(
            "Failed to allocate {stereo_len} stereo samples: {e}"
        ))
    })?;
    for &s in mono {
        stereo.push(s);
        stereo.push(s);
    }
    Ok(stereo)
}

pub(super) fn apply_render_boundary_fade_mono(mono: &mut [f32], sr_f: f64, is_hard_slice: bool) {
    let total_frames = mono.len();
    if total_frames < 8 {
        return;
    }
    let target = if is_hard_slice {
        32
    } else {
        ((0.015 * sr_f) as usize).max(32)
    };
    let fade_len = target.min(total_frames / 4).max(2);
    let start = total_frames - fade_len;
    apply_power_fadeout(&mut mono[start..], 1.5);
}

pub(super) fn collect_event_pairs<'a>(
    events: impl IntoIterator<Item = &'a GMSUEvent>,
) -> [bool; WAVEFORM_SLOTS] {
    let mut pairs = [false; WAVEFORM_SLOTS];
    for ev in events {
        let is_gear =
            (ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR) && ev.gear_data != [0u8; 10];
        if is_gear {
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1];
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    if let Some(slot) = waveform_slot(sub_id, sub_y) {
                        pairs[slot] = true;
                    }
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            if let Some(slot) = waveform_slot(ev.note_id, ev.row_y) {
                pairs[slot] = true;
            }
        }
    }
    pairs
}

pub(super) fn prefetch_waveforms<'a>(
    bank: &'a SampleBank,
    pairs: &[bool; WAVEFORM_SLOTS],
) -> Box<[Option<Cow<'a, [f32]>>]> {
    let mut cache: Vec<Option<Cow<'a, [f32]>>> = vec![None; WAVEFORM_SLOTS];
    let mut owned_frames: usize = 0;
    for (slot, &present) in pairs.iter().enumerate() {
        if present {
            let nid = (slot / STAFF_ROWS) as u8;
            let ry = (slot % STAFF_ROWS) as u8;
            let wav = bank.get_note_waveform(nid, ry);
            match &wav {
                Cow::Borrowed(_) => {
                    cache[slot] = Some(wav);
                }
                Cow::Owned(buf) => {
                    let next = owned_frames.saturating_add(buf.len());
                    if next <= MAX_PREFETCH_OWNED_FRAMES {
                        owned_frames = next;
                        cache[slot] = Some(wav);
                    }
                }
            }
        }
    }
    cache.into_boxed_slice()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mix_shaped_note(
    mix_buffer: &mut [f32],
    bank: &SampleBank,
    wav_cache: &[Option<Cow<'_, [f32]>>],
    shaped_cache: &mut HashMap<(u8, u8, isize, bool), Vec<f32>>,
    shaped_cache_samples: &mut usize,
    note_id: u8,
    row_y: u8,
    onset_frame: isize,
    gain: f32,
    ev_dur: u32,
    step_ticks: u32,
    sec_per_tick: f64,
    sample_rate: u32,
) {
    let cached_wav = waveform_slot(note_id, row_y)
        .and_then(|s| wav_cache.get(s))
        .and_then(|o| o.as_deref());
    let fallback_wav;
    let base_wav: &[f32] = if let Some(w) = cached_wav {
        w
    } else {
        fallback_wav = bank.get_note_waveform(note_id, row_y);
        &fallback_wav
    };
    let st = step_ticks.max(1) as i64;
    let dt = ev_dur.max(1) as i64;
    if (dt - st).abs() > (st / 12).max(2) {
        let max_dur_key = (sample_rate.max(1) as usize)
            .saturating_mul(12)
            .min(isize::MAX as usize) as isize;
        let raw_dur_key = ((ev_dur as f64) * sec_per_tick * (sample_rate as f64)).round_ties_even();
        let dur_key = if raw_dur_key.is_finite() {
            raw_dur_key.clamp(0.0, max_dur_key as f64) as isize
        } else {
            max_dur_key
        };
        let is_staccato = dt < st;
        let s_key = (note_id, row_y, dur_key, is_staccato);
        if let Some(cached) = shaped_cache.get(&s_key) {
            mix_add_waveform(mix_buffer, cached, onset_frame, gain);
        } else {
            let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
            let shaped = shape_waveform_for_duration_cow(
                base_wav,
                ikey,
                ev_dur,
                step_ticks,
                sec_per_tick,
                sample_rate,
            );
            mix_add_waveform(mix_buffer, &shaped, onset_frame, gain);
            if let Cow::Owned(owned) = shaped {
                let next = shaped_cache_samples.saturating_add(owned.len());
                if next <= MAX_SHAPED_CACHE_SAMPLES {
                    *shaped_cache_samples = next;
                    shaped_cache.insert(s_key, owned);
                }
            }
        }
    } else {
        mix_add_waveform(mix_buffer, base_wav, onset_frame, gain);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mix_gmsu_events_into<'a>(
    mix_buffer: &mut [f32],
    events: impl IntoIterator<Item = &'a GMSUEvent>,
    timing: &TickTiming,
    origin_sec: f64,
    step_ticks: u32,
    sample_rate: u32,
    bank: &SampleBank,
    wav_cache: &[Option<Cow<'_, [f32]>>],
) {
    let sr_f = sample_rate as f64;
    let total_frames = mix_buffer.len() as isize;
    let mut shaped_cache: HashMap<(u8, u8, isize, bool), Vec<f32>> = HashMap::new();
    let mut shaped_cache_samples: usize = 0;

    for ev in events {
        let abs_onset_sec = timing.tick_to_sec(ev.tick);
        let onset_sec = abs_onset_sec - origin_sec;
        let onset_frame = (onset_sec * sr_f).round_ties_even() as isize;
        if onset_frame >= total_frames {
            continue;
        }
        let ev_dur = ev.duration_ticks.max(1);
        let span_sec = timing.tick_to_sec(ev.tick.saturating_add(ev_dur)) - abs_onset_sec;
        let ev_spt = if ev_dur > 0 && span_sec.is_finite() && span_sec > 0.0 {
            span_sec / (ev_dur as f64)
        } else {
            timing.local_sec_per_tick(ev.tick)
        };
        let gain = (ev.vol_pct.clamp(1, 100) as f32 / 100.0) * 0.35;

        let is_gear =
            (ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR) && ev.gear_data != [0u8; 10];
        if is_gear {
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1];
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    mix_shaped_note(
                        mix_buffer,
                        bank,
                        wav_cache,
                        &mut shaped_cache,
                        &mut shaped_cache_samples,
                        sub_id,
                        sub_y.min((STAFF_ROWS - 1) as u8),
                        onset_frame,
                        gain,
                        ev_dur,
                        step_ticks,
                        ev_spt,
                        sample_rate,
                    );
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            mix_shaped_note(
                mix_buffer,
                bank,
                wav_cache,
                &mut shaped_cache,
                &mut shaped_cache_samples,
                ev.note_id,
                ev.row_y.min((STAFF_ROWS - 1) as u8),
                onset_frame,
                gain,
                ev_dur,
                step_ticks,
                ev_spt,
                sample_rate,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f_b277ed4ec2_dur_key_clamped_to_12s_and_shaped_cache_budget_enforced() {
        let sr = 8_000u32;
        let bank = SampleBank::new(sr);
        let mut pairs = [false; WAVEFORM_SLOTS];
        let slot = waveform_slot(1, 7).unwrap();
        pairs[slot] = true;
        let wav_cache = prefetch_waveforms(&bank, &pairs);

        let mut mix_buffer = vec![0.0_f32; (sr as usize) * 2];
        let mut shaped_cache = HashMap::new();
        let mut shaped_cache_samples = 0usize;
        let sec_per_tick = 1.0 / 480.0; // 125 BPM-ish

        // 15s and 30s durations both exceed 12s DSP cap -> must share 1 clamped dur_key (sr * 12)
        mix_shaped_note(
            &mut mix_buffer,
            &bank,
            &wav_cache,
            &mut shaped_cache,
            &mut shaped_cache_samples,
            1,
            7,
            0,
            0.35,
            480 * 15,
            120,
            sec_per_tick,
            sr,
        );
        mix_shaped_note(
            &mut mix_buffer,
            &bank,
            &wav_cache,
            &mut shaped_cache,
            &mut shaped_cache_samples,
            1,
            7,
            0,
            0.35,
            480 * 30,
            120,
            sec_per_tick,
            sr,
        );
        assert_eq!(shaped_cache.len(), 1);
        let key = *shaped_cache.keys().next().unwrap();
        assert_eq!(key.2, (sr as isize) * 12);
        assert!(shaped_cache_samples > 0);

        // When shaped_cache_samples is already at budget, new durations still mix without inserting
        shaped_cache_samples = MAX_SHAPED_CACHE_SAMPLES;
        let mut mix_budget_full = vec![0.0_f32; sr as usize];
        mix_shaped_note(
            &mut mix_budget_full,
            &bank,
            &wav_cache,
            &mut shaped_cache,
            &mut shaped_cache_samples,
            1,
            7,
            0,
            0.35,
            480 * 2,
            120,
            sec_per_tick,
            sr,
        );
        assert_eq!(shaped_cache.len(), 1);
        assert!(mix_budget_full.iter().any(|&s| s.abs() > 0.0));
    }

    #[test]
    fn mix_shaped_note_falls_back_to_bank_on_wav_cache_miss() {
        let sr = 8_000u32;
        let bank = SampleBank::new(sr);
        let empty_cache: Box<[Option<Cow<'_, [f32]>>]> =
            vec![None; WAVEFORM_SLOTS].into_boxed_slice();
        let mut mix_buffer = vec![0.0_f32; sr as usize];
        let mut shaped_cache = HashMap::new();
        let mut shaped_cache_samples = 0usize;

        mix_shaped_note(
            &mut mix_buffer,
            &bank,
            &empty_cache,
            &mut shaped_cache,
            &mut shaped_cache_samples,
            1,
            7,
            0,
            0.35,
            120,
            120,
            1.0 / 480.0,
            sr,
        );
        assert!(
            mix_buffer.iter().any(|&s| s.abs() > 1e-4),
            "cache miss must fall back to bank.get_note_waveform instead of dropping note"
        );
    }
}
