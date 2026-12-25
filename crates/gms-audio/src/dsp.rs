use std::borrow::Cow;
use std::f32::consts::PI;

use crate::error::AudioError;

/// Finds the nearest positive-going zero crossing (`seg[i] <= 0.0 && seg[i+1] > 0.0`)
/// within `base_wav[start_idx..hi_idx]`, returning the sample index `start_idx + i + 1`
/// closest to `target_idx` (or `target_idx` if none exists).
fn nearest_pos_zero_crossing(
    base_wav: &[f32],
    start_idx: usize,
    hi_idx: usize,
    target_idx: usize,
) -> usize {
    if hi_idx <= start_idx + 1 || hi_idx > base_wav.len() {
        return target_idx;
    }
    let seg = &base_wav[start_idx..hi_idx];
    let mut best_cand = None;
    let mut best_dist = usize::MAX;

    for i in 0..(seg.len() - 1) {
        if seg[i] <= 0.0 && seg[i + 1] > 0.0 {
            let cand = start_idx + i + 1;
            let dist = cand.abs_diff(target_idx);
            if dist < best_dist {
                best_dist = dist;
                best_cand = Some(cand);
            }
        }
    }
    best_cand.unwrap_or(target_idx)
}

/// Applies `np.linspace(1.0, 0.0, slice.len(), dtype=np.float32) ** power` in-place.
pub fn apply_power_fadeout(slice: &mut [f32], power: f32) {
    let n = slice.len();
    if n <= 1 {
        // np.linspace(1.0, 0.0, 1) == [1.0]
        return;
    }
    let denom = (n - 1) as f32;
    if (power - 1.5_f32).abs() == 0.0 {
        for (i, sample) in slice.iter_mut().enumerate() {
            let lin = (1.0_f32 - (i as f32) / denom).max(0.0_f32);
            *sample *= lin * lin.sqrt();
        }
    } else {
        for (i, sample) in slice.iter_mut().enumerate() {
            let lin = (1.0_f32 - (i as f32) / denom).max(0.0_f32);
            *sample *= lin.powf(power);
        }
    }
}

/// Zero-copy pass-through variant of [`shape_waveform_for_duration`].
/// Returns `Cow::Borrowed(base_wav)` when no shaping is required.
pub fn shape_waveform_for_duration_cow<'a>(
    base_wav: &'a [f32],
    inst_key: &str,
    dur_ticks: u32,
    step_ticks: u32,
    sec_per_tick: f64,
    sample_rate: u32,
) -> Cow<'a, [f32]> {
    if base_wav.len() <= 4 || inst_key == "drum" || !sec_per_tick.is_finite() {
        return Cow::Borrowed(base_wav);
    }

    let st = step_ticks.max(1) as i64;
    let dt = dur_ticks.max(1) as i64;
    if (dt - st).abs() <= (st / 12).max(2) {
        return Cow::Borrowed(base_wav);
    }

    let sr_f = sample_rate.max(1) as f64;
    let dur_sec = ((dt as f64) * sec_per_tick).clamp(0.010, 12.0);
    let min_f = (0.010 * sr_f) as usize;
    let target_f = ((dur_sec * sr_f).round_ties_even() as usize).max(min_f);

    if dt < st {
        let min_rel = (0.016 * sr_f) as usize;
        let max_rel = (0.045 * sr_f) as usize;
        let rel_f = target_f.min(max_rel).max(min_rel);
        let end_f = base_wav.len().min(target_f.saturating_add(rel_f));
        let mut out = base_wav[..end_f].to_vec();
        let fade_start = end_f.saturating_sub(rel_f);
        apply_power_fadeout(&mut out[fade_start..end_f], 1.6);
        return Cow::Owned(out);
    }

    // Long / sustained note (dt > st)
    let rel_f = (0.065 * sr_f) as usize;
    let max_out_f = (sr_f * 12.0) as usize;
    let total_out_f = target_f.saturating_add(rel_f).min(max_out_f);

    if total_out_f < base_wav.len() {
        let mut out = base_wav[..total_out_f].to_vec();
        let actual_rel = rel_f.min(total_out_f);
        let start = total_out_f - actual_rel;
        apply_power_fadeout(&mut out[start..total_out_f], 1.5);
        return Cow::Owned(out);
    }
    if total_out_f == base_wav.len() {
        return Cow::Borrowed(base_wav);
    }

    let len = base_wav.len();
    let s0_raw = ((len as f64 * 0.15) as usize).max(16).min(len - 2);
    let s1_raw = ((len as f64 * 0.50) as usize).max(s0_raw + 32).min(len - 1);

    let s0 = nearest_pos_zero_crossing(
        base_wav,
        s0_raw.saturating_sub(256).max(8),
        (s0_raw + 256).min(len.saturating_sub(34)),
        s0_raw,
    );
    let s1 = nearest_pos_zero_crossing(
        base_wav,
        s1_raw.saturating_sub(256).max(s0 + 32),
        (s1_raw + 256).min(len - 1),
        s1_raw,
    );

    if s1 <= s0 || (s1 - s0) < 32 {
        return Cow::Borrowed(base_wav);
    }
    let loop_seg = &base_wav[s0..s1];
    let loop_len = loop_seg.len();

    let avail_tail = len.saturating_sub(s1);
    let max_quarter = (loop_len / 4).min(s1 / 4).min(avail_tail);
    let xfade = if max_quarter >= 8 {
        ((0.010 * sr_f) as usize).min(max_quarter).max(8)
    } else {
        0
    };

    let decay_rate: f64 = if matches!(inst_key, "piano" | "lyre" | "guitar" | "bass") {
        0.65
    } else {
        0.25
    };
    let step_mul = (-decay_rate / sr_f).exp();

    let mut out = vec![0.0_f32; total_out_f];
    if xfade > 0 {
        let head_copy = s1;
        out[..head_copy].copy_from_slice(&base_wav[..head_copy]);

        let mut cycle = Vec::with_capacity(loop_len);
        let denom = if xfade > 1 { (xfade - 1) as f32 } else { 1.0 };
        for i in 0..xfade {
            let lin = if xfade > 1 { (i as f32) / denom } else { 0.0 };
            let fade_in = 0.5_f32 * (1.0_f32 - (PI * lin).cos());
            let fade_out = 1.0_f32 - fade_in;
            cycle.push(base_wav[s1 + i] * fade_out + loop_seg[i] * fade_in);
        }
        cycle.extend_from_slice(&loop_seg[xfade..]);

        let c_len = cycle.len();
        let mut c_idx = 0usize;
        let mut env = 1.0_f64;
        for (i, dst) in out[head_copy..total_out_f].iter_mut().enumerate() {
            if (i & 4095) == 0 {
                env = (-(i as f64) * decay_rate / sr_f).exp();
            }
            *dst = cycle[c_idx] * (env as f32);
            env *= step_mul;
            c_idx += 1;
            if c_idx == c_len {
                c_idx = 0;
            }
        }
    } else {
        let head_f = s1.min(total_out_f);
        out[..head_f].copy_from_slice(&base_wav[..head_f]);
        let mut c_idx = 0usize;
        let mut env = 1.0_f64;
        for (i, dst) in out[head_f..total_out_f].iter_mut().enumerate() {
            if (i & 4095) == 0 {
                env = (-(i as f64) * decay_rate / sr_f).exp();
            }
            *dst = loop_seg[c_idx] * (env as f32);
            env *= step_mul;
            c_idx += 1;
            if c_idx == loop_len {
                c_idx = 0;
            }
        }
    }

    if total_out_f > rel_f {
        apply_power_fadeout(&mut out[total_out_f - rel_f..total_out_f], 1.5);
    }
    Cow::Owned(out)
}

/// Exact port of `GrowtopiaAudioEngine.shape_waveform_for_duration()`:
/// - Drums or standard 1-step notes (`|dt - st| <= max(2, st / 12)`) return `base_wav` unchanged.
/// - Short notes (`dt < st`): staccato gate at `target_f` + `16..45ms` `^1.6` release fade.
/// - Long notes (`dt > st`, capped at `12.0s`): gates if `base_wav` already exceeds `target_f + 65ms`,
///   otherwise performs a forward positive-zero-crossing OLA loop across `0.15..0.50` of `base_wav`
///   with `<= 10ms` cosine crossfade, exponential sustain decay (`0.65` plucked / `0.25` sustained),
///   and `65ms` `^1.5` release fade.
pub fn shape_waveform_for_duration(
    base_wav: &[f32],
    inst_key: &str,
    dur_ticks: u32,
    step_ticks: u32,
    sec_per_tick: f64,
    sample_rate: u32,
) -> Vec<f32> {
    shape_waveform_for_duration_cow(
        base_wav,
        inst_key,
        dur_ticks,
        step_ticks,
        sec_per_tick,
        sample_rate,
    )
    .into_owned()
}

/// Accumulates `wav * gain` into `mix_buffer` starting at `onset_frame` (supporting negative offsets).
pub fn mix_add_waveform(mix_buffer: &mut [f32], wav: &[f32], onset_frame: isize, gain: f32) {
    let total_frames = mix_buffer.len() as isize;
    let wav_len = wav.len() as isize;
    if onset_frame >= total_frames || (onset_frame + wav_len) <= 0 {
        return;
    }
    let src_start = (-onset_frame).max(0) as usize;
    let src_end = wav_len.min(total_frames - onset_frame) as usize;
    let dst_start = onset_frame.max(0) as usize;
    for (dst, &src) in mix_buffer[dst_start..dst_start + (src_end - src_start)]
        .iter_mut()
        .zip(&wav[src_start..src_end])
    {
        *dst += src * gain;
    }
}

/// Applies `tanh` soft-clipping to a mono mix buffer and expands to interleaved stereo `[L0, R0, ...]`.
pub fn tanh_stereo_interleaved(mono_mix: &[f32]) -> Vec<f32> {
    let mut stereo = Vec::with_capacity(mono_mix.len() * 2);
    for &s in mono_mix {
        let clipped = s.tanh();
        stereo.push(clipped);
        stereo.push(clipped);
    }
    stereo
}

/// Fallible version of [`tanh_stereo_interleaved`] using `try_reserve_exact` to avoid OOM traps.
pub fn try_tanh_stereo_interleaved(mono_mix: &[f32]) -> Result<Vec<f32>, AudioError> {
    let stereo_len = mono_mix.len().checked_mul(2).ok_or_else(|| {
        AudioError::RenderLimitExceeded("Stereo sample count overflow".to_string())
    })?;
    let mut stereo = Vec::new();
    stereo.try_reserve_exact(stereo_len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!(
            "Failed to allocate {stereo_len} stereo samples: {e}"
        ))
    })?;
    for &s in mono_mix {
        let clipped = s.tanh();
        stereo.push(clipped);
        stereo.push(clipped);
    }
    Ok(stereo)
}

/// Applies a click-free boundary fadeout (`power = 1.5`) to the last `fade_frames` stereo frames
/// of an interleaved `[L, R, ...]` stereo buffer.
pub fn apply_stereo_boundary_fadeout(
    stereo_interleaved: &mut [f32],
    fade_frames: usize,
    power: f32,
) {
    let total_frames = stereo_interleaved.len() / 2;
    if total_frames == 0 || fade_frames == 0 {
        return;
    }
    let n = fade_frames.min(total_frames);
    let start_frame = total_frames - n;
    if n == 1 {
        return;
    }
    let denom = (n - 1) as f32;
    if (power - 1.5_f32).abs() == 0.0 {
        for i in 0..n {
            let lin = (1.0_f32 - (i as f32) / denom).max(0.0_f32);
            let gain = lin * lin.sqrt();
            let idx = (start_frame + i) * 2;
            stereo_interleaved[idx] *= gain;
            stereo_interleaved[idx + 1] *= gain;
        }
    } else {
        for i in 0..n {
            let lin = (1.0_f32 - (i as f32) / denom).max(0.0_f32);
            let gain = lin.powf(power);
            let idx = (start_frame + i) * 2;
            stereo_interleaved[idx] *= gain;
            stereo_interleaved[idx + 1] *= gain;
        }
    }
}
