use std::f64::consts::PI;

use crate::dsp::apply_power_fadeout;

/// C-aligned BaseMIDI for procedural fallback synthesis so `semi = 1` (`'c'`)
/// matches the octave and C-tuning of `assets/notes.zip` across instruments.
pub fn fallback_base_midi_by_key(ikey: &str) -> i32 {
    match ikey {
        "piano" | "other" => 59,
        "bass" => 23,
        "drum" => 0,
        "sax" => 47,
        "flute" => 71,
        "guitar" | "spanish_guitar" => 47,
        "violin" => 59,
        "lyre" => 59,
        "eguitar" | "electric_guitar" => 47,
        "trumpet" | "mexican_trumpet" => 59,
        "spooky" => 59,
        "festive" => 59,
        _ => 59,
    }
}

/// Deterministic SplitMix64 PRNG for procedural drum noise fallback (seeded with `100 + semi`).
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: i64) -> Self {
        Self(seed as u64)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform `f32` in `[-1.0, 1.0)`.
    fn next_uniform_bipolar(&mut self) -> f32 {
        let u = ((self.next_u64() >> 11) as f64) / ((1_u64 << 53) as f64);
        (u * 2.0 - 1.0) as f32
    }
}

fn apply_fallback_end_fade(out: &mut [f32], sr: f64) {
    if out.len() >= 2 {
        let fade_len = ((0.012 * sr) as usize).max(2).min(out.len());
        let start = out.len() - fade_len;
        apply_power_fadeout(&mut out[start..], 1.5);
    }
}

/// Exact port of `GrowtopiaAudioEngine._synthesize_fallback(ikey, semi)`:
/// - Procedural drums for `ikey == "drum"` (`0..=6`)
/// - 4-harmonic additive synthesizer with 8ms attack, exponential decay, and clean end fadeout.
pub fn synthesize_fallback(inst_key: &str, semi: i32, sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate.max(1) as f64;
    if inst_key == "drum" {
        let mut rng = SplitMix64::new(100 + semi as i64);
        if !(0..=5).contains(&semi) {
            let dur = 0.75_f64;
            let n = (sr * dur) as usize;
            let mut out = Vec::with_capacity(n);
            let mut prev_n = 0.0_f32;
            for i in 0..n {
                let t = ((i as f64) * dur / (n as f64)) as f32;
                let cur_n = rng.next_uniform_bipolar();
                let hp = cur_n - prev_n;
                prev_n = cur_n;
                out.push(hp * (-t * 3.8_f32).exp() * 0.5_f32);
            }
            apply_fallback_end_fade(&mut out, sr);
            return out;
        }

        let dur = 0.28_f64;
        let n = (sr * dur) as usize;
        let mut out = Vec::with_capacity(n);

        match semi {
            0 => {
                let mut cum_freq = 0.0_f64;
                for i in 0..n {
                    let t = ((i as f64) * dur / (n as f64)) as f32;
                    let freq = 130.0_f32 * (-t * 18.0_f32).exp() + 42.0_f32;
                    cum_freq += freq as f64;
                    let phase = 2.0 * PI * cum_freq / sr;
                    out.push((phase.sin() as f32) * (-t * 11.0_f32).exp());
                }
            }
            1 => {
                for i in 0..n {
                    let nz = rng.next_uniform_bipolar();
                    let t = ((i as f64) * dur / (n as f64)) as f32;
                    let body = (2.0_f32 * std::f32::consts::PI * 185.0_f32 * t).sin()
                        * (-t * 18.0_f32).exp();
                    out.push((0.45_f32 * body + 0.55_f32 * nz) * (-t * 13.0_f32).exp());
                }
            }
            2 | 3 => {
                let decay = if semi == 2 { 28.0_f32 } else { 8.0_f32 };
                let mut prev_n = 0.0_f32;
                for i in 0..n {
                    let nz = rng.next_uniform_bipolar();
                    let t = ((i as f64) * dur / (n as f64)) as f32;
                    let hp = nz - prev_n;
                    prev_n = nz;
                    out.push(hp * (-t * decay).exp() * 0.6_f32);
                }
            }
            4 | 5 => {
                let f0 = if semi == 4 { 110.0_f32 } else { 165.0_f32 };
                for i in 0..n {
                    let t = ((i as f64) * dur / (n as f64)) as f32;
                    out.push(
                        (2.0_f32 * std::f32::consts::PI * f0 * t).sin() * (-t * 10.0_f32).exp(),
                    );
                }
            }
            _ => unreachable!(),
        }
        apply_fallback_end_fade(&mut out, sr);
        return out;
    }

    let semi_from_a4 =
        ((fallback_base_midi_by_key(inst_key) as i64) + (semi as i64) - 69).clamp(-120, 120);
    let freq = 440.0_f64 * 2.0_f64.powf((semi_from_a4 as f64) / 12.0);
    let dur = 0.65_f64;
    let n = (sr * dur) as usize;
    let decay_rate = if matches!(
        inst_key,
        "piano" | "lyre" | "guitar" | "spanish_guitar" | "bass"
    ) {
        5.5_f64
    } else {
        2.8_f64
    };
    let freq_f = freq as f32;
    let tau_f = 2.0_f32 * std::f32::consts::PI * freq_f;

    let mut out = Vec::with_capacity(n);
    if n > 0 {
        let dt = dur / (n as f64);
        let decay_mul = (-dt * decay_rate).exp();
        let mut decay_env = 1.0_f64;
        for i in 0..n {
            if (i & 4095) == 0 {
                decay_env = (-(i as f64) * dt * decay_rate).exp();
            }
            let t = ((i as f64) * dt) as f32;
            let attack = (t / 0.008_f32).min(1.0_f32);
            let (s, c) = (tau_f * t).sin_cos();
            let s_sq = s * s;
            let s2 = 2.0_f32 * s * c;
            let s3 = s * (3.0_f32 - 4.0_f32 * s_sq);
            let s4 = 2.0_f32 * s2 * (1.0_f32 - 2.0_f32 * s_sq);
            let w = 0.65_f32 * s + 0.22_f32 * s2 + 0.09_f32 * s3 + 0.04_f32 * s4;
            out.push(w * attack * (decay_env as f32) * 0.45_f32);
            decay_env *= decay_mul;
        }
    }
    apply_fallback_end_fade(&mut out, sr);
    out
}
