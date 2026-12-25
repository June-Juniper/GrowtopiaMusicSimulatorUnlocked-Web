use std::borrow::Cow;
use std::f32::consts::PI;

use gms_audio::{
    apply_power_fadeout, fallback_base_midi_by_key, shape_waveform_for_duration,
    shape_waveform_for_duration_cow, synthesize_fallback,
};

#[test]
fn h15_ola_loop_crossfade_preserves_phase_and_amplitude() {
    let sr = 44100_u32;
    let sr_f = sr as f64;
    // 1.0s pure 440 Hz sine wave (wind/bowed "flute" uses 0.25 decay rate)
    let sine_440: Vec<f32> = (0..sr as usize)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * (i as f64) / sr_f).sin() as f32)
        .collect();
    let shaped = shape_waveform_for_duration(&sine_440, "flute", 1920, 120, 0.5 / 480.0, sr);
    assert!(shaped.len() > sine_440.len());

    // Measure 10ms RMS across the looped sustain region (0.45s .. 1.85s)
    let win = (0.010 * sr_f) as usize;
    let start_f = (0.45 * sr_f) as usize;
    let end_f = (1.85 * sr_f) as usize;
    let mut min_ratio = f32::MAX;
    for pos in (start_f..end_f).step_by(win / 2) {
        let rms =
            (shaped[pos..pos + win].iter().map(|&s| s * s).sum::<f32>() / (win as f32)).sqrt();
        // Sine RMS is 1/sqrt(2) * exp(-0.25 * (t - 0.5))
        let t_sus = (((pos + win / 2) as f64 / sr_f) - 0.5).max(0.0) as f32;
        let expected_rms = std::f32::consts::FRAC_1_SQRT_2 * (-0.25 * t_sus).exp();
        let ratio = rms / expected_rms;
        min_ratio = min_ratio.min(ratio);
    }
    assert!(
        min_ratio > 0.85,
        "OLA loop should not suffer phase-cancellation dip, min_ratio={min_ratio}"
    );

    // Also verify bass uses plucked 0.65 decay rather than 0.25 wind/bowed decay
    let shaped_bass = shape_waveform_for_duration(&sine_440, "bass", 1920, 120, 0.5 / 480.0, sr);
    let probe = (1.5 * sr_f) as usize;
    let bass_rms = (shaped_bass[probe..probe + win]
        .iter()
        .map(|&s| s * s)
        .sum::<f32>()
        / (win as f32))
        .sqrt();
    let flute_rms = (shaped[probe..probe + win]
        .iter()
        .map(|&s| s * s)
        .sum::<f32>()
        / (win as f32))
        .sqrt();
    assert!(
        bass_rms < flute_rms * 0.8,
        "bass should decay faster (0.65) than flute (0.25): bass={bass_rms}, flute={flute_rms}"
    );
}

#[test]
fn a2_power_fadeout_and_ola_sustain_parity_within_1e6() {
    // 1. apply_power_fadeout(power = 1.5) vs reference lin.powf(1.5)
    for len in [1usize, 2, 32, 529, 2866] {
        let mut opt: Vec<f32> = (0..len).map(|i| ((i as f32) * 0.013).sin()).collect();
        let mut ref_buf = opt.clone();
        apply_power_fadeout(&mut opt, 1.5);
        if len > 1 {
            let denom = (len - 1) as f32;
            for (i, sample) in ref_buf.iter_mut().enumerate() {
                let lin = 1.0_f32 - (i as f32) / denom;
                *sample *= lin.powf(1.5);
            }
        }
        let max_diff = opt
            .iter()
            .zip(&ref_buf)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff <= 1e-6,
            "apply_power_fadeout(1.5) len={len} max_diff={max_diff} > 1e-6"
        );
    }

    // 2. shape_waveform_for_duration_cow zero-copy pass-through
    let sr = 44100_u32;
    let base: Vec<f32> = (0..(sr as usize / 2))
        .map(|i| (2.0 * std::f64::consts::PI * 330.0 * (i as f64) / (sr as f64)).sin() as f32)
        .collect();
    let borrowed = shape_waveform_for_duration_cow(&base, "piano", 120, 120, 0.5 / 480.0, sr);
    assert!(matches!(borrowed, Cow::Borrowed(_)));
    let borrowed_drum = shape_waveform_for_duration_cow(&base, "drum", 1920, 120, 0.5 / 480.0, sr);
    assert!(matches!(borrowed_drum, Cow::Borrowed(_)));

    // 3. OLA sustain loop parity against direct per-sample exp(-t * decay_rate) + modulo
    for &(ikey, decay_rate) in &[("piano", 0.65_f32), ("flute", 0.25_f32)] {
        let opt = shape_waveform_for_duration(&base, ikey, 3840, 120, 0.5 / 480.0, sr);
        assert!(opt.len() > base.len() + 8192);

        // Compute exact reference OLA output using direct per-sample exp and modulo
        let sr_f = sr as f64;
        let target_f = ((3840.0 * (0.5 / 480.0)) * sr_f).round_ties_even() as usize;
        let rel_f = (0.065 * sr_f) as usize;
        let total_out_f = (target_f + rel_f).min((sr_f * 12.0) as usize);
        let len = base.len();
        let s0_raw = ((len as f64 * 0.15) as usize).max(16).min(len - 2);
        let s1_raw = ((len as f64 * 0.50) as usize).max(s0_raw + 32).min(len - 1);
        let find_zc = |start_idx: usize, hi_idx: usize, target_idx: usize| -> usize {
            let seg = &base[start_idx..hi_idx];
            let mut best = target_idx;
            let mut best_dist = usize::MAX;
            for i in 0..(seg.len() - 1) {
                if seg[i] <= 0.0 && seg[i + 1] > 0.0 {
                    let cand = start_idx + i + 1;
                    let dist = cand.abs_diff(target_idx);
                    if dist < best_dist {
                        best_dist = dist;
                        best = cand;
                    }
                }
            }
            best
        };
        let s0 = find_zc(
            s0_raw.saturating_sub(256).max(8),
            (s0_raw + 256).min(len.saturating_sub(34)),
            s0_raw,
        );
        let s1 = find_zc(
            s1_raw.saturating_sub(256).max(s0 + 32),
            (s1_raw + 256).min(len - 1),
            s1_raw,
        );
        let loop_seg = &base[s0..s1];
        let loop_len = loop_seg.len();
        let avail_tail = len.saturating_sub(s1);
        let max_quarter = (loop_len / 4).min(s1 / 4).min(avail_tail);
        let xfade = ((0.010 * sr_f) as usize).min(max_quarter).max(8);

        let mut cycle = Vec::with_capacity(loop_len);
        let denom = (xfade - 1) as f32;
        for i in 0..xfade {
            let lin = (i as f32) / denom;
            let fade_in = 0.5_f32 * (1.0_f32 - (PI * lin).cos());
            cycle.push(base[s1 + i] * (1.0_f32 - fade_in) + loop_seg[i] * fade_in);
        }
        cycle.extend_from_slice(&loop_seg[xfade..]);

        let mut ref_out = vec![0.0_f32; total_out_f];
        ref_out[..s1].copy_from_slice(&base[..s1]);
        for i in 0..(total_out_f - s1) {
            let t_sus = ((i as f64) / sr_f) as f32;
            ref_out[s1 + i] = cycle[i % cycle.len()] * (-t_sus * decay_rate).exp();
        }
        let fade_slice = &mut ref_out[total_out_f - rel_f..total_out_f];
        let f_denom = (fade_slice.len() - 1) as f32;
        for (i, sample) in fade_slice.iter_mut().enumerate() {
            let lin = 1.0_f32 - (i as f32) / f_denom;
            *sample *= lin.powf(1.5);
        }

        assert_eq!(opt.len(), ref_out.len());
        let max_diff = opt
            .iter()
            .zip(&ref_out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff <= 1e-6,
            "OLA sustain parity ({ikey}) max_diff={max_diff} > 1e-6"
        );
    }
}

#[test]
fn a5_synthesize_fallback_parity_within_1e6() {
    let sr = 44100_u32;
    let sr_f = sr as f64;
    let dur = 0.65_f64;
    let n = (sr_f * dur) as usize;

    for &(ikey, semi, decay_rate) in &[
        ("piano", 12, 5.5_f32),
        ("bass", 1, 5.5_f32),
        ("flute", 24, 2.8_f32),
        ("sax", 15, 2.8_f32),
    ] {
        let opt = synthesize_fallback(ikey, semi, sr);

        let base_midi = fallback_base_midi_by_key(ikey) + semi;
        let freq = 440.0_f64 * 2.0_f64.powf(((base_midi - 69) as f64) / 12.0);
        let tau_f = 2.0_f32 * PI * (freq as f32);
        let mut ref_out = Vec::with_capacity(n);
        let mut orig_f32_out = Vec::with_capacity(n);
        for i in 0..n {
            let t = ((i as f64) * dur / (n as f64)) as f32;
            let attack = (t / 0.008_f32).min(1.0_f32);
            let decay = (-t * decay_rate).exp();
            let theta = (tau_f * t) as f64;
            let w_exact = 0.65_f64 * theta.sin()
                + 0.22_f64 * (2.0 * theta).sin()
                + 0.09_f64 * (3.0 * theta).sin()
                + 0.04_f64 * (4.0 * theta).sin();
            ref_out.push((w_exact as f32) * attack * decay * 0.45_f32);

            let w_orig = 0.65_f32 * (tau_f * t).sin()
                + 0.22_f32 * (2.0_f32 * tau_f * t).sin()
                + 0.09_f32 * (3.0_f32 * tau_f * t).sin()
                + 0.04_f32 * (4.0_f32 * tau_f * t).sin();
            orig_f32_out.push(w_orig * attack * decay * 0.45_f32);
        }
        let fade_len = ((0.012 * sr_f) as usize).max(2).min(ref_out.len());
        let start = ref_out.len() - fade_len;
        let f_denom = (fade_len - 1) as f32;
        for i in 0..fade_len {
            let gain = (1.0_f32 - (i as f32) / f_denom).powf(1.5);
            ref_out[start + i] *= gain;
            orig_f32_out[start + i] *= gain;
        }

        assert_eq!(opt.len(), ref_out.len());
        let max_diff = opt
            .iter()
            .zip(&ref_out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff <= 1e-6,
            "synthesize_fallback({ikey}, {semi}) max_diff={max_diff} > 1e-6"
        );
        let max_lsb_diff = opt
            .iter()
            .zip(&orig_f32_out)
            .map(|(&a, &b)| {
                let qa = (a * 32767.0_f32).round_ties_even() as i32;
                let qb = (b * 32767.0_f32).round_ties_even() as i32;
                (qa - qb).abs()
            })
            .max()
            .unwrap_or(0);
        assert!(
            max_lsb_diff <= 1,
            "synthesize_fallback({ikey}, {semi}) 16-bit PCM diff={max_lsb_diff} LSB"
        );
    }
}

#[test]
fn shape_waveform_guards_non_finite_and_clamps_extreme_durations() {
    let sr = 44100_u32;
    let base: Vec<f32> = (0..2048)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * (i as f64) / (sr as f64)).sin() as f32)
        .collect();

    for bad_spt in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let out = shape_waveform_for_duration_cow(&base, "piano", 960, 120, bad_spt, sr);
        assert!(
            matches!(out, Cow::Borrowed(_)),
            "non-finite sec_per_tick={bad_spt} should return Cow::Borrowed"
        );
    }

    // Extreme finite duration clamps to 12.0s without usize overflow
    let out_huge = shape_waveform_for_duration_cow(&base, "piano", u32::MAX, 120, 1e200, sr);
    assert_eq!(out_huge.len(), (sr as f64 * 12.0) as usize);

    // Staccato branch with huge finite sec_per_tick clamps cleanly to base_wav.len()
    let out_stac = shape_waveform_for_duration_cow(&base, "piano", 60, 120, 1e200, sr);
    assert_eq!(out_stac.len(), base.len());
}
