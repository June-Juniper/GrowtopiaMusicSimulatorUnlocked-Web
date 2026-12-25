//! `notes.zip` fetching, compact `"GMSB2"` (16-bit LE PCM) / legacy `"GMSB"` decoded `SampleBank`
//! binary codec, and IndexedDB caching.

use std::cell::RefCell;
use std::rc::Rc;

#[cfg(target_arch = "wasm32")]
use gms_audio::bank::{format_bank_cache_key, sha256_hex};
use gms_audio::bank::{normalize_sample_key, SampleBank};

#[cfg(target_arch = "wasm32")]
use super::SampleBankStatus;
use super::WebAudioEngine;
#[cfg(target_arch = "wasm32")]
use crate::storage::{
    idb_get_bytes, idb_put_batch, idb_put_bytes, IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY,
    NOTES_ZIP_SHA_KEY,
};

const GMSB_LEGACY_MAGIC: &[u8; 4] = b"GMSB";
const GMSB2_MAGIC: &[u8; 5] = b"GMSB2";
const PCM16_MAX: f32 = 32767.0;
const PCM16_INV: f32 = 1.0 / 32767.0;
#[cfg(target_arch = "wasm32")]
const ASYNC_YIELD_EVERY_ENTRIES: usize = 8;

/// Encodes a decoded `SampleBank` into compact 16-bit LE signed PCM (`"GMSB2"`),
/// cutting IndexedDB size, JS<->WASM transfer, and warm-start RAM by 50% compared to legacy `"GMSB"`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn encode_decoded_bank(bank: &SampleBank) -> Vec<u8> {
    let items: Vec<(&str, i32, &[f32])> = bank.samples_iter().collect();
    let total_bytes: usize = 13
        + items
            .iter()
            .map(|(ikey, _, samples)| 1 + ikey.len().min(255) + 4 + 4 + samples.len() * 2)
            .sum::<usize>();
    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(GMSB2_MAGIC);
    out.extend_from_slice(&bank.sample_rate().to_le_bytes());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for (ikey, semi, samples) in items {
        let kb = ikey.as_bytes();
        let klen = kb.len().min(255);
        out.push(klen as u8);
        out.extend_from_slice(&kb[..klen]);
        out.extend_from_slice(&semi.to_le_bytes());
        out.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        for &s in samples {
            let q = (s.clamp(-1.0, 1.0) * PCM16_MAX).round() as i16;
            out.extend_from_slice(&q.to_le_bytes());
        }
    }
    out
}

/// Decodes either compact `"GMSB2"` (16-bit LE PCM) or legacy `"GMSB"` (32-bit LE `f32`),
/// returning `(SampleBank, is_legacy)` so callers can auto-migrate legacy entries in the background.
#[allow(dead_code)]
pub(crate) fn decode_decoded_bank_with_version(
    bytes: &[u8],
    expected_sr: u32,
) -> Option<(SampleBank, bool)> {
    let (is_v2, mut off) = if bytes.len() >= 13 && &bytes[..5] == GMSB2_MAGIC {
        (true, 5usize)
    } else if bytes.len() >= 12 && &bytes[..4] == GMSB_LEGACY_MAGIC {
        (false, 4usize)
    } else {
        return None;
    };

    let sr = u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?);
    off += 4;
    if sr != expected_sr {
        return None;
    }
    let count = u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?) as usize;
    off += 4;
    if count > gms_audio::bank::MAX_ZIP_ENTRIES {
        return None;
    }

    let mut bank = SampleBank::new(sr);
    let mut total_frames: usize = 0;
    for _ in 0..count {
        let klen = *bytes.get(off)? as usize;
        off = off.checked_add(1)?;
        let k_end = off.checked_add(klen)?;
        let kbytes = bytes.get(off..k_end)?;
        off = k_end;
        let key_str = std::str::from_utf8(kbytes).ok()?;
        let static_key = normalize_sample_key(key_str);

        let semi_end = off.checked_add(4)?;
        let semi = i32::from_le_bytes(bytes.get(off..semi_end)?.try_into().ok()?);
        if !(0..=gms_audio::bank::MAX_SAMPLE_SEMI_INDEX).contains(&semi) {
            return None;
        }
        off = semi_end;

        let slen_end = off.checked_add(4)?;
        let slen = u32::from_le_bytes(bytes.get(off..slen_end)?.try_into().ok()?) as usize;
        if slen > gms_audio::riff::MAX_SAMPLE_FRAMES {
            return None;
        }
        let next_total = total_frames.checked_add(slen)?;
        if next_total > gms_audio::bank::MAX_BANK_DECODED_FRAMES {
            return None;
        }
        total_frames = next_total;
        off = slen_end;

        let samples = if is_v2 {
            let byte_len = slen.checked_mul(2)?;
            let s_end = off.checked_add(byte_len)?;
            let sbytes = bytes.get(off..s_end)?;
            off = s_end;
            let mut buf = Vec::new();
            buf.try_reserve_exact(slen).ok()?;
            for &b in sbytes.as_chunks::<2>().0 {
                buf.push(i16::from_le_bytes(b) as f32 * PCM16_INV);
            }
            buf
        } else {
            let byte_len = slen.checked_mul(4)?;
            let s_end = off.checked_add(byte_len)?;
            let sbytes = bytes.get(off..s_end)?;
            off = s_end;
            let mut buf = Vec::new();
            buf.try_reserve_exact(slen).ok()?;
            for &b in sbytes.as_chunks::<4>().0 {
                buf.push(f32::from_le_bytes(b));
            }
            buf
        };
        bank.insert_sample(static_key, semi, samples);
    }

    if bank.sample_count() > 0 {
        Some((bank, !is_v2))
    } else {
        None
    }
}

/// Yielding async decoder for `"GMSB2"` / legacy `"GMSB"` on WASM so warm-start decoding
/// yields to the browser event loop every `ASYNC_YIELD_EVERY_ENTRIES` WAV entries.
#[cfg(target_arch = "wasm32")]
async fn decode_decoded_bank_async(bytes: &[u8], expected_sr: u32) -> Option<(SampleBank, bool)> {
    let (is_v2, mut off) = if bytes.len() >= 13 && &bytes[..5] == GMSB2_MAGIC {
        (true, 5usize)
    } else if bytes.len() >= 12 && &bytes[..4] == GMSB_LEGACY_MAGIC {
        (false, 4usize)
    } else {
        return None;
    };

    let sr = u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?);
    off += 4;
    if sr != expected_sr {
        return None;
    }
    let count = u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?) as usize;
    off += 4;
    if count > gms_audio::bank::MAX_ZIP_ENTRIES {
        return None;
    }

    let mut bank = SampleBank::new(sr);
    let mut total_frames: usize = 0;
    for idx in 0..count {
        let klen = *bytes.get(off)? as usize;
        off = off.checked_add(1)?;
        let k_end = off.checked_add(klen)?;
        let kbytes = bytes.get(off..k_end)?;
        off = k_end;
        let key_str = std::str::from_utf8(kbytes).ok()?;
        let static_key = normalize_sample_key(key_str);

        let semi_end = off.checked_add(4)?;
        let semi = i32::from_le_bytes(bytes.get(off..semi_end)?.try_into().ok()?);
        if !(0..=gms_audio::bank::MAX_SAMPLE_SEMI_INDEX).contains(&semi) {
            return None;
        }
        off = semi_end;

        let slen_end = off.checked_add(4)?;
        let slen = u32::from_le_bytes(bytes.get(off..slen_end)?.try_into().ok()?) as usize;
        if slen > gms_audio::riff::MAX_SAMPLE_FRAMES {
            return None;
        }
        let next_total = total_frames.checked_add(slen)?;
        if next_total > gms_audio::bank::MAX_BANK_DECODED_FRAMES {
            return None;
        }
        total_frames = next_total;
        off = slen_end;

        let samples = if is_v2 {
            let byte_len = slen.checked_mul(2)?;
            let s_end = off.checked_add(byte_len)?;
            let sbytes = bytes.get(off..s_end)?;
            off = s_end;
            let mut buf = Vec::new();
            buf.try_reserve_exact(slen).ok()?;
            for &b in sbytes.as_chunks::<2>().0 {
                buf.push(i16::from_le_bytes(b) as f32 * PCM16_INV);
            }
            buf
        } else {
            let byte_len = slen.checked_mul(4)?;
            let s_end = off.checked_add(byte_len)?;
            let sbytes = bytes.get(off..s_end)?;
            off = s_end;
            let mut buf = Vec::new();
            buf.try_reserve_exact(slen).ok()?;
            for &b in sbytes.as_chunks::<4>().0 {
                buf.push(f32::from_le_bytes(b));
            }
            buf
        };
        bank.insert_sample(static_key, semi, samples);

        if (idx + 1) % ASYNC_YIELD_EVERY_ENTRIES == 0 {
            gloo_timers::future::TimeoutFuture::new(0).await;
        }
    }

    if bank.sample_count() > 0 {
        Some((bank, !is_v2))
    } else {
        None
    }
}

/// Yielding async encoder for `"GMSB2"` on WASM so post-decode cache serialization
/// yields to the browser event loop every `ASYNC_YIELD_EVERY_ENTRIES` WAV entries.
#[cfg(target_arch = "wasm32")]
async fn encode_decoded_bank_async(
    engine: &Rc<RefCell<WebAudioEngine>>,
    target_sr: u32,
    expected_gen: u64,
) -> Option<Vec<u8>> {
    let items: Vec<(&'static str, i32)> = {
        let eng = engine.borrow();
        if eng.sample_rate != target_sr || eng.bank_generation != expected_gen {
            return None;
        }
        eng.bank
            .samples_iter()
            .map(|(k, semi, _)| (k, semi))
            .collect()
    };
    let mut out = Vec::with_capacity(2 * 1024 * 1024);
    out.extend_from_slice(GMSB2_MAGIC);
    out.extend_from_slice(&target_sr.to_le_bytes());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());

    for (idx, (ikey, semi)) in items.into_iter().enumerate() {
        {
            let eng = engine.borrow();
            if eng.sample_rate != target_sr || eng.bank_generation != expected_gen {
                return None;
            }
            let samples = eng.bank.get_exact(ikey, semi)?;
            let kb = ikey.as_bytes();
            let klen = kb.len().min(255);
            out.push(klen as u8);
            out.extend_from_slice(&kb[..klen]);
            out.extend_from_slice(&semi.to_le_bytes());
            out.extend_from_slice(&(samples.len() as u32).to_le_bytes());
            for &s in samples {
                let q = (s.clamp(-1.0, 1.0) * PCM16_MAX).round() as i16;
                out.extend_from_slice(&q.to_le_bytes());
            }
        }
        if (idx + 1) % ASYNC_YIELD_EVERY_ENTRIES == 0 {
            gloo_timers::future::TimeoutFuture::new(0).await;
        }
    }
    if engine.borrow().bank_generation != expected_gen {
        return None;
    }
    Some(out)
}

/// Spawns async startup load of `assets/notes.zip` using IndexedDB cache keyed by `(zip_sha256, sample_rate)`.
#[cfg(target_arch = "wasm32")]
pub fn spawn_load_default_sample_bank(
    engine: Rc<RefCell<WebAudioEngine>>,
    ctx: Option<egui::Context>,
) {
    let (target_sr, my_gen) = {
        let mut eng = engine.borrow_mut();
        let gen = eng.bump_bank_generation();
        eng.status = SampleBankStatus::Loading("Checking cache...".to_string());
        (eng.sample_rate, gen)
    };
    if let Some(ref c) = ctx {
        c.request_repaint();
    }

    wasm_bindgen_futures::spawn_local(async move {
        let notify = || {
            if let Some(ref c) = ctx {
                c.request_repaint();
            }
        };
        let is_stale = |eng: &WebAudioEngine, expected_gen: u64| -> bool {
            eng.sample_rate != target_sr || eng.bank_generation != expected_gen
        };

        // 1. Check IndexedDB for cached SHA + decoded SampleBank at target_sr
        if let Ok(Some(sha_bytes)) = idb_get_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_SHA_KEY).await {
            if is_stale(&engine.borrow(), my_gen) {
                return;
            }
            if let Ok(sha) = String::from_utf8(sha_bytes) {
                let cache_key = format_bank_cache_key(&sha, target_sr);
                if let Ok(Some(decoded_bytes)) = idb_get_bytes(IDB_STORE_SAMPLES, &cache_key).await
                {
                    if is_stale(&engine.borrow(), my_gen) {
                        return;
                    }
                    if let Some((bank, is_legacy)) =
                        decode_decoded_bank_async(&decoded_bytes, target_sr).await
                    {
                        let cnt = bank.sample_count();
                        let applied_gen = {
                            let mut eng = engine.borrow_mut();
                            if !is_stale(&eng, my_gen) {
                                eng.bank = bank;
                                eng.loaded_zip_sha256 = Some(sha);
                                eng.status = SampleBankStatus::Loaded {
                                    count: cnt,
                                    source: "IndexedDB Cache".to_string(),
                                    cache_key: cache_key.clone(),
                                };
                                Some(eng.bump_bank_generation())
                            } else {
                                None
                            }
                        };
                        let Some(encode_gen) = applied_gen else {
                            return;
                        };
                        notify();
                        // Auto-migrate legacy "GMSB" float32 cache entry to compact "GMSB2" i16 PCM.
                        if is_legacy {
                            if let Some(v2_bytes) =
                                encode_decoded_bank_async(&engine, target_sr, encode_gen).await
                            {
                                if !is_stale(&engine.borrow(), encode_gen) {
                                    let _ = idb_put_bytes(IDB_STORE_SAMPLES, &cache_key, &v2_bytes)
                                        .await;
                                }
                            }
                        }
                        return;
                    }
                }
            }
        }

        if is_stale(&engine.borrow(), my_gen) {
            return;
        }

        // 2. Check IndexedDB for raw notes.zip bytes (e.g. sample rate changed after previous download)
        let (mut zip_bytes, mut fetched_fresh) =
            match idb_get_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY).await {
                Ok(Some(cached_zip)) if !cached_zip.is_empty() => (cached_zip, false),
                _ => {
                    {
                        let mut eng = engine.borrow_mut();
                        if is_stale(&eng, my_gen) {
                            return;
                        }
                        eng.status =
                            SampleBankStatus::Loading("Fetching assets/notes.zip...".to_string());
                    }
                    notify();
                    match fetch_notes_zip().await {
                        Ok(bytes) => (bytes, true),
                        Err(err) => {
                            let mut eng = engine.borrow_mut();
                            if !is_stale(&eng, my_gen) {
                                eng.status = SampleBankStatus::Error(err);
                                drop(eng);
                                notify();
                            }
                            return;
                        }
                    }
                }
            };

        {
            let mut eng = engine.borrow_mut();
            if is_stale(&eng, my_gen) {
                return;
            }
            eng.status = SampleBankStatus::Loading("Decoding WAV samples...".to_string());
        }
        notify();
        gloo_timers::future::TimeoutFuture::new(0).await;

        let mut load_res = {
            let mut eng = engine.borrow_mut();
            if is_stale(&eng, my_gen) {
                return;
            }
            match eng.load_zip_bytes_sync(&zip_bytes, "assets/notes.zip") {
                Ok((_, key)) => {
                    let sha = eng
                        .loaded_zip_sha256
                        .clone()
                        .unwrap_or_else(|| sha256_hex(&zip_bytes));
                    Ok((key, sha, eng.bank_generation))
                }
                Err(err) => Err(err),
            }
        };

        // If cached NOTES_ZIP_RAW_KEY failed to decode (corrupted/incompatible), fall back to a
        // fresh fetch of assets/notes.zip and overwrite the bad IndexedDB entry.
        if load_res.is_err() && !fetched_fresh {
            {
                let mut eng = engine.borrow_mut();
                if is_stale(&eng, my_gen) {
                    return;
                }
                eng.status =
                    SampleBankStatus::Loading("Refreshing cached assets/notes.zip...".to_string());
            }
            notify();
            match fetch_notes_zip().await {
                Ok(fresh_bytes) => {
                    zip_bytes = fresh_bytes;
                    fetched_fresh = true;
                    {
                        let mut eng = engine.borrow_mut();
                        if is_stale(&eng, my_gen) {
                            return;
                        }
                        eng.status =
                            SampleBankStatus::Loading("Decoding WAV samples...".to_string());
                    }
                    notify();
                    gloo_timers::future::TimeoutFuture::new(0).await;
                    let mut eng = engine.borrow_mut();
                    if is_stale(&eng, my_gen) {
                        return;
                    }
                    load_res = match eng.load_zip_bytes_sync(&zip_bytes, "assets/notes.zip") {
                        Ok((_, key)) => {
                            let sha = eng
                                .loaded_zip_sha256
                                .clone()
                                .unwrap_or_else(|| sha256_hex(&zip_bytes));
                            Ok((key, sha, eng.bank_generation))
                        }
                        Err(err) => Err(err),
                    };
                }
                Err(err) => {
                    load_res = Err(err);
                }
            }
        }

        let load_res = match load_res {
            Ok(ok) => Some(ok),
            Err(err) => {
                let mut eng = engine.borrow_mut();
                if !is_stale(&eng, my_gen) {
                    eng.status = SampleBankStatus::Error(err);
                }
                None
            }
        };
        notify();

        if let Some((cache_key, sha, encode_gen)) = load_res {
            gloo_timers::future::TimeoutFuture::new(0).await;
            if let Some(encoded) = encode_decoded_bank_async(&engine, target_sr, encode_gen).await {
                if is_stale(&engine.borrow(), encode_gen) {
                    return;
                }
                if fetched_fresh {
                    let _ = idb_put_batch(
                        IDB_STORE_SAMPLES,
                        &[
                            (NOTES_ZIP_RAW_KEY, zip_bytes.as_slice()),
                            (NOTES_ZIP_SHA_KEY, sha.as_bytes()),
                            (cache_key.as_str(), encoded.as_slice()),
                        ],
                    )
                    .await;
                } else {
                    let _ = idb_put_batch(
                        IDB_STORE_SAMPLES,
                        &[
                            (NOTES_ZIP_SHA_KEY, sha.as_bytes()),
                            (cache_key.as_str(), encoded.as_slice()),
                        ],
                    )
                    .await;
                }
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_load_default_sample_bank(
    _engine: Rc<RefCell<WebAudioEngine>>,
    _ctx: Option<egui::Context>,
) {
}

/// Stores a user-uploaded `notes.zip` into the engine and persists it to IndexedDB under `(sha256, sample_rate)`.
pub fn load_custom_notes_zip(
    engine: Rc<RefCell<WebAudioEngine>>,
    zip_bytes: Vec<u8>,
    source_name: String,
) -> Result<(usize, String), String> {
    if zip_bytes.len() > gms_audio::bank::MAX_ZIP_TOTAL_BYTES as usize {
        return Err(format!(
            "ZIP file '{source_name}' exceeds maximum allowed size ({} MiB).",
            gms_audio::bank::MAX_ZIP_TOTAL_BYTES / (1024 * 1024)
        ));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let (count, cache_key, encoded, sha, my_gen) = {
            let mut eng = engine.borrow_mut();
            let (count, cache_key) = eng.load_zip_bytes_sync(&zip_bytes, &source_name)?;
            let encoded = encode_decoded_bank(&eng.bank);
            let sha = eng
                .loaded_zip_sha256
                .clone()
                .unwrap_or_else(|| sha256_hex(&zip_bytes));
            (count, cache_key, encoded, sha, eng.bank_generation)
        };

        let cache_key_bg = cache_key.clone();
        let engine_bg = engine.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if engine_bg.borrow().bank_generation != my_gen {
                return;
            }
            let _ = idb_put_batch(
                IDB_STORE_SAMPLES,
                &[
                    (NOTES_ZIP_RAW_KEY, zip_bytes.as_slice()),
                    (NOTES_ZIP_SHA_KEY, sha.as_bytes()),
                    (cache_key_bg.as_str(), encoded.as_slice()),
                ],
            )
            .await;
        });

        Ok((count, cache_key))
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut eng = engine.borrow_mut();
        eng.load_zip_bytes_sync(&zip_bytes, &source_name)
    }
}

#[cfg(target_arch = "wasm32")]
async fn fetch_notes_zip() -> Result<Vec<u8>, String> {
    use gloo_net::http::Request;
    let resp = Request::get("assets/notes.zip")
        .send()
        .await
        .map_err(|e| format!("Fetch assets/notes.zip failed: {e}"))?;
    if !(200..300).contains(&resp.status()) {
        return Err(format!("HTTP {} fetching assets/notes.zip", resp.status()));
    }
    resp.binary()
        .await
        .map_err(|e| format!("Failed reading assets/notes.zip bytes: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_legacy_gmsb(bank: &SampleBank) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(GMSB_LEGACY_MAGIC);
        out.extend_from_slice(&bank.sample_rate().to_le_bytes());
        let items: Vec<(&str, i32, &[f32])> = bank.samples_iter().collect();
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for (ikey, semi, samples) in items {
            let kb = ikey.as_bytes();
            out.push(kb.len().min(255) as u8);
            out.extend_from_slice(&kb[..kb.len().min(255)]);
            out.extend_from_slice(&semi.to_le_bytes());
            out.extend_from_slice(&(samples.len() as u32).to_le_bytes());
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn gmsb2_roundtrip_snr_exceeds_90db_and_halves_size() {
        let sr = 44_100u32;
        let mut bank = SampleBank::new(sr);
        let sine: Vec<f32> = (0..4096)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.85)
            .collect();
        let ramp: Vec<f32> = (0..2048)
            .map(|i| -1.0 + 2.0 * (i as f32 / 2047.0))
            .collect();
        bank.insert_sample("piano", 12, sine.clone());
        bank.insert_sample("drum", 0, ramp.clone());

        let v2_bytes = encode_decoded_bank(&bank);
        let legacy_bytes = encode_legacy_gmsb(&bank);
        assert!(v2_bytes.starts_with(GMSB2_MAGIC));
        assert!(
            v2_bytes.len() < legacy_bytes.len() * 55 / 100,
            "GMSB2 ({} B) should be ~50% of legacy GMSB ({} B)",
            v2_bytes.len(),
            legacy_bytes.len()
        );

        let (decoded, is_legacy) = decode_decoded_bank_with_version(&v2_bytes, sr).unwrap();
        assert!(!is_legacy);
        assert_eq!(decoded.sample_count(), 2);

        let dec_sine = decoded.get_exact("piano", 12).unwrap();
        assert_eq!(dec_sine.len(), sine.len());
        let sig_pow: f64 = sine.iter().map(|&x| (x as f64) * (x as f64)).sum();
        let err_pow: f64 = sine
            .iter()
            .zip(dec_sine.iter())
            .map(|(&a, &b)| {
                let d = a as f64 - b as f64;
                d * d
            })
            .sum();
        let snr_db = 10.0 * (sig_pow / err_pow.max(1e-20)).log10();
        assert!(
            snr_db > 90.0,
            "Expected GMSB2 round-trip SNR > 90 dB, got {snr_db:.2} dB"
        );

        // Wrong sample rate must reject.
        assert!(decode_decoded_bank_with_version(&v2_bytes, 48_000).is_none());
    }

    #[test]
    fn gmsb_legacy_format_remains_readable_and_flagged_for_migration() {
        let sr = 44_100u32;
        let mut bank = SampleBank::new(sr);
        let original = vec![0.0_f32, 0.25, -0.5, 0.75, -1.0, 1.0];
        bank.insert_sample("guitar", 7, original.clone());

        let legacy_bytes = encode_legacy_gmsb(&bank);
        assert!(legacy_bytes.starts_with(GMSB_LEGACY_MAGIC));

        let (decoded, is_legacy) = decode_decoded_bank_with_version(&legacy_bytes, sr).unwrap();
        assert!(is_legacy);
        assert_eq!(decoded.sample_count(), 1);
        assert_eq!(decoded.get_exact("guitar", 7).unwrap(), original.as_slice());
    }

    #[test]
    fn load_custom_notes_zip_rejects_oversized_zip_bytes() {
        let engine = WebAudioEngine::new(44_100);
        let oversized = vec![0u8; gms_audio::bank::MAX_ZIP_TOTAL_BYTES as usize + 1];
        let err = load_custom_notes_zip(engine, oversized, "huge.zip".to_string()).unwrap_err();
        assert!(
            err.contains("exceeds maximum allowed size"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn gmsb2_rejects_out_of_range_semi_and_excess_cumulative_frames() {
        let sr = 44_100u32;
        for bad_semi in [-1_i32, gms_audio::bank::MAX_SAMPLE_SEMI_INDEX + 1, i32::MAX] {
            let mut bad = Vec::new();
            bad.extend_from_slice(GMSB2_MAGIC);
            bad.extend_from_slice(&sr.to_le_bytes());
            bad.extend_from_slice(&1u32.to_le_bytes());
            bad.push(5u8);
            bad.extend_from_slice(b"piano");
            bad.extend_from_slice(&bad_semi.to_le_bytes());
            bad.extend_from_slice(&2u32.to_le_bytes());
            bad.extend_from_slice(&[0u8; 4]);
            assert!(
                decode_decoded_bank_with_version(&bad, sr).is_none(),
                "semi={bad_semi} should be rejected"
            );
        }

        // Cumulative frames exceeding MAX_BANK_DECODED_FRAMES (12 entries * 2_880_000 = 34_560_000 > 32_000_000)
        // Even with truncated payload, the cumulative frame check rejects before allocating/slicing.
        let mut over = Vec::new();
        over.extend_from_slice(GMSB2_MAGIC);
        over.extend_from_slice(&sr.to_le_bytes());
        over.extend_from_slice(&12u32.to_le_bytes());
        for i in 0i32..12 {
            over.push(5u8);
            over.extend_from_slice(b"piano");
            over.extend_from_slice(&i.to_le_bytes());
            over.extend_from_slice(&(gms_audio::riff::MAX_SAMPLE_FRAMES as u32).to_le_bytes());
        }
        assert!(decode_decoded_bank_with_version(&over, sr).is_none());
    }
}
