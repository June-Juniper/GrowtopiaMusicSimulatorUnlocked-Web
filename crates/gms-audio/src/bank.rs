use std::borrow::Cow;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::io::{Cursor, Read};

use gms_core_public::registry::{note_id_to_instrument_key, GT_REGISTRY, STAFF_ROWS};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::dsp::apply_power_fadeout;
use crate::error::AudioError;
use crate::riff::{
    decode_riff_wav_bytes, linear_resample_interp, prefix_to_inst_key, MAX_SAMPLE_FRAMES,
};

/// Maximum number of entries allowed in a sample bank ZIP archive.
pub const MAX_ZIP_ENTRIES: usize = 2048;
/// Maximum decompressed size of a single sample bank ZIP entry (16 MiB).
pub const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum cumulative decompressed bytes read across a sample bank ZIP archive (128 MiB).
pub const MAX_ZIP_TOTAL_BYTES: u64 = 128 * 1024 * 1024;

/// Longest-first prefix list matching `GrowtopiaAudioEngine.SAMPLE_FILE_RE`.
const SAMPLE_PREFIXES: &[&str] = &[
    "electric_guitar",
    "mexican_trumpet",
    "spanish_guitar",
    "festive",
    "spooky",
    "violin",
    "piano",
    "flute",
    "drum",
    "bass",
    "lyre",
    "sax",
];

/// Computes lowercase hex SHA-256 of arbitrary bytes (e.g. `notes.zip` for IndexedDB cache keying).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Builds a deterministic cache key `(zip_sha256, target_sr)` for IndexedDB / persistent sample caches.
pub fn format_bank_cache_key(zip_sha256: &str, target_sr: u32) -> String {
    format!("{zip_sha256}:{target_sr}")
}

/// Computes SHA-256 + sample-rate cache key directly from raw `notes.zip` bytes.
pub fn zip_cache_key(zip_bytes: &[u8], target_sr: u32) -> String {
    format_bank_cache_key(&sha256_hex(zip_bytes), target_sr)
}

/// Parses a ZIP member name like `"notes/spanish_guitar_12.wav"` into `("guitar", 12)`.
pub fn parse_sample_filename(member_name: &str) -> Option<(&'static str, i32)> {
    let base = member_name.rsplit(['/', '\\']).next()?;
    let stem = base.strip_suffix(".wav")?;
    let (lhs, idx_str) = stem.rsplit_once('_')?;
    if idx_str.is_empty() || idx_str.len() > 2 || !idx_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let semi_idx: i32 = idx_str.parse().ok()?;
    for &prefix in SAMPLE_PREFIXES {
        if lhs == prefix || lhs.ends_with(prefix) {
            return prefix_to_inst_key(prefix).map(|ikey| (ikey, semi_idx));
        }
    }
    None
}

/// Normalizes an instrument key to a static `&'static str` (`"other"` or unknown -> `"piano"`).
pub fn normalize_sample_key(inst_key: &str) -> &'static str {
    match inst_key {
        "piano" => "piano",
        "bass" => "bass",
        "drum" => "drum",
        "sax" => "sax",
        "flute" => "flute",
        "guitar" => "guitar",
        "violin" => "violin",
        "lyre" => "lyre",
        "eguitar" => "eguitar",
        "trumpet" => "trumpet",
        "spooky" => "spooky",
        "festive" => "festive",
        _ => "piano",
    }
}

/// Default BaseMIDI per instrument key matching `gms_studio.common.registry.DEFAULT_BASE_MIDI_BY_KEY`.
pub fn default_base_midi_by_key(ikey: &str) -> i32 {
    match ikey {
        "piano" => 50,
        "bass" => 28,
        "drum" => 0,
        "sax" => 54,
        "flute" => 66,
        "guitar" => 50,
        "violin" => 62,
        "lyre" => 54,
        "eguitar" => 50,
        "trumpet" => 54,
        "spooky" => 50,
        "festive" => 50,
        _ => 50,
    }
}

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

/// Sample bank storing decoded mono `f32` instrument waveforms keyed by `(inst_key, semi_idx)`.
///
/// Mirrors `GrowtopiaAudioEngine`'s sample loading, nearest-semitone pitch-shifting, and
/// procedural fallback synthesis (`_synthesize_fallback`).
#[derive(Debug, Clone)]
pub struct SampleBank {
    sample_rate: u32,
    samples: HashMap<(&'static str, i32), Vec<f32>>,
    loaded_source: String,
    zip_sha256: Option<String>,
}

impl SampleBank {
    /// Creates an empty `SampleBank` that uses procedural fallback synthesis at `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            samples: HashMap::new(),
            loaded_source: "Procedural Synth Fallback (No sample bank loaded)".to_string(),
            zip_sha256: None,
        }
    }

    /// Loads and decodes all matching `<prefix>_<0..25>.wav` entries from in-memory `notes.zip` bytes.
    pub fn from_zip_bytes(zip_bytes: &[u8], target_sr: u32) -> Result<Self, AudioError> {
        let mut bank = Self::new(target_sr);
        bank.load_zip_bytes(zip_bytes)?;
        Ok(bank)
    }

    /// Replaces this bank's samples with decoded WAVs from in-memory `notes.zip` bytes.
    /// Returns the number of decoded samples loaded.
    pub fn load_zip_bytes(&mut self, zip_bytes: &[u8]) -> Result<usize, AudioError> {
        let sha = sha256_hex(zip_bytes);
        let reader = Cursor::new(zip_bytes);
        let mut archive =
            ZipArchive::new(reader).map_err(|e| AudioError::ZipError(e.to_string()))?;

        if archive.len() > MAX_ZIP_ENTRIES {
            return Err(AudioError::ZipError(format!(
                "ZIP archive contains {} entries, exceeding maximum {MAX_ZIP_ENTRIES}",
                archive.len()
            )));
        }

        let mut new_samples: HashMap<(&'static str, i32), Vec<f32>> = HashMap::new();
        let mut raw_buf = Vec::new();
        let mut total_bytes_read: u64 = 0;

        for idx in 0..archive.len() {
            let file = archive
                .by_index(idx)
                .map_err(|e| AudioError::ZipError(e.to_string()))?;
            if file.is_dir() {
                continue;
            }
            let Some((ikey, semi_idx)) = parse_sample_filename(file.name()) else {
                continue;
            };

            if file.size() > MAX_ZIP_ENTRY_BYTES {
                return Err(AudioError::ZipError(format!(
                    "ZIP entry '{}' declared size {} exceeds limit {MAX_ZIP_ENTRY_BYTES} bytes",
                    file.name(),
                    file.size()
                )));
            }
            let remaining = MAX_ZIP_TOTAL_BYTES.saturating_sub(total_bytes_read);
            if remaining == 0 {
                return Err(AudioError::ZipError(format!(
                    "ZIP cumulative decompressed size exceeds limit {MAX_ZIP_TOTAL_BYTES} bytes"
                )));
            }
            let entry_cap = MAX_ZIP_ENTRY_BYTES.min(remaining);

            raw_buf.clear();
            let mut limited = file.take(entry_cap.saturating_add(1));
            if limited.read_to_end(&mut raw_buf).is_err() {
                continue;
            }
            if (raw_buf.len() as u64) > entry_cap {
                return Err(AudioError::ZipError(format!(
                    "ZIP decompressed size exceeds per-entry ({MAX_ZIP_ENTRY_BYTES}B) or cumulative ({MAX_ZIP_TOTAL_BYTES}B) limit"
                )));
            }
            total_bytes_read = total_bytes_read.saturating_add(raw_buf.len() as u64);

            if let Ok(decoded) = decode_riff_wav_bytes(&raw_buf, self.sample_rate) {
                if decoded.len() > 4 {
                    new_samples.insert((ikey, semi_idx), decoded);
                }
            }
        }

        let loaded = new_samples.len();
        if loaded == 0 {
            return Err(AudioError::ZipError(
                "No valid WAV samples found in ZIP archive".to_string(),
            ));
        }
        self.zip_sha256 = Some(sha);
        self.samples = new_samples;
        self.loaded_source = format!("ZIP ({loaded} WAVs)");
        Ok(loaded)
    }

    /// Inserts or replaces a pre-decoded mono `f32` waveform (e.g. when restoring from IndexedDB).
    pub fn insert_sample(&mut self, inst_key: &str, semi: i32, waveform: Vec<f32>) {
        let key = normalize_sample_key(inst_key);
        self.samples.insert((key, semi), waveform);
        self.loaded_source = format!("Cache ({} WAVs)", self.samples.len());
    }

    /// Target sample rate of all waveforms in this bank.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Number of decoded WAV samples currently loaded.
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Human-readable description of the active sample source.
    pub fn loaded_source(&self) -> &str {
        &self.loaded_source
    }

    /// SHA-256 hex digest of the loaded `notes.zip` bytes, if loaded from ZIP.
    pub fn zip_sha256(&self) -> Option<&str> {
        self.zip_sha256.as_deref()
    }

    /// Cache key (`"<sha256>:<sample_rate>"`) if a ZIP was loaded.
    pub fn cache_key(&self) -> Option<String> {
        self.zip_sha256
            .as_deref()
            .map(|sha| format_bank_cache_key(sha, self.sample_rate))
    }

    /// Direct lookup of an exact loaded sample without pitch-shifting or fallback.
    pub fn get_exact(&self, inst_key: &str, semi: i32) -> Option<&[f32]> {
        let key = normalize_sample_key(inst_key);
        self.samples.get(&(key, semi)).map(Vec::as_slice)
    }

    /// Iterates over all loaded `(inst_key, semi, pcm_f32)` entries (useful for cache serialization).
    pub fn samples_iter(&self) -> impl Iterator<Item = (&'static str, i32, &[f32])> {
        self.samples
            .iter()
            .map(|(&(k, s), v)| (k, s, v.as_slice()))
    }

    /// Resolves a mono `f32` waveform for `(inst_key, semi)`:
    /// 1. Exact sample hit from loaded bank,
    /// 2. Nearest-semitone linear pitch-shift (`ratio = 2^((semi - nearest)/12)`) for non-drums,
    /// 3. Procedural fallback synthesizer (`synthesize_fallback`).
    pub fn get_waveform_for_key_semi(&self, inst_key: &str, semi: i32) -> Cow<'_, [f32]> {
        let sample_key = normalize_sample_key(inst_key);
        if let Some(wav) = self.samples.get(&(sample_key, semi)) {
            return Cow::Borrowed(wav.as_slice());
        }

        if sample_key != "drum" {
            let nearest = self
                .samples
                .keys()
                .filter(|&&(k, _)| k == sample_key)
                .map(|&(_, idx)| idx)
                .min_by_key(|&idx| ((idx - semi).abs(), idx));

            if let Some(nearest_idx) = nearest {
                let base_wav = &self.samples[&(sample_key, nearest_idx)];
                if base_wav.len() <= 1 {
                    return Cow::Borrowed(base_wav.as_slice());
                }
                let ratio = 2.0_f64.powf((semi - nearest_idx) as f64 / 12.0);
                let new_len = (((base_wav.len() as f64) / ratio)
                    .round_ties_even()
                    .max(1.0) as usize)
                    .min(MAX_SAMPLE_FRAMES);
                return Cow::Owned(linear_resample_interp(base_wav, new_len, ratio));
            }
        }

        Cow::Owned(synthesize_fallback(sample_key, semi, self.sample_rate))
    }

    /// Resolves a mono `f32` waveform for a Growtopia `(note_id, row_y)` pair,
    /// matching `GrowtopiaAudioEngine.get_note_waveform()`.
    pub fn get_note_waveform(&self, note_id: u8, row_y: u8) -> Cow<'_, [f32]> {
        let r = (row_y as usize).min(STAFF_ROWS - 1);
        let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
        let Some(pitches) = GT_REGISTRY.notes.get(note_id as usize).and_then(|n| n.pitches) else {
            return Cow::Owned(vec![0.0]);
        };
        let semi = pitches[r] as i32;
        self.get_waveform_for_key_semi(ikey, semi)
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
        let mut noise = Vec::with_capacity(n);
        for _ in 0..n {
            noise.push(rng.next_uniform_bipolar());
        }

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
                for (i, &nz) in noise.iter().enumerate() {
                    let t = ((i as f64) * dur / (n as f64)) as f32;
                    let body = (2.0_f32 * std::f32::consts::PI * 185.0_f32 * t).sin()
                        * (-t * 18.0_f32).exp();
                    out.push((0.45_f32 * body + 0.55_f32 * nz) * (-t * 13.0_f32).exp());
                }
            }
            2 | 3 => {
                let decay = if semi == 2 { 28.0_f32 } else { 8.0_f32 };
                let mut prev_n = 0.0_f32;
                for (i, &nz) in noise.iter().enumerate() {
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

    let base_midi = fallback_base_midi_by_key(inst_key) + semi;
    let freq = 440.0_f64 * 2.0_f64.powf(((base_midi - 69) as f64) / 12.0);
    let dur = 0.65_f64;
    let n = (sr * dur) as usize;
    let decay_rate = if matches!(
        inst_key,
        "piano" | "lyre" | "guitar" | "spanish_guitar" | "bass"
    ) {
        5.5_f32
    } else {
        2.8_f32
    };
    let freq_f = freq as f32;
    let tau_f = 2.0_f32 * std::f32::consts::PI * freq_f;

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = ((i as f64) * dur / (n as f64)) as f32;
        let attack = (t / 0.008_f32).min(1.0_f32);
        let decay = (-t * decay_rate).exp();
        let w = 0.65_f32 * (tau_f * t).sin()
            + 0.22_f32 * (2.0_f32 * tau_f * t).sin()
            + 0.09_f32 * (3.0_f32 * tau_f * t).sin()
            + 0.04_f32 * (4.0_f32 * tau_f * t).sin();
        out.push(w * attack * decay * 0.45_f32);
    }
    apply_fallback_end_fade(&mut out, sr);
    out
}
