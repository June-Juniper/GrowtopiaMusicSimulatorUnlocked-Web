//! Web Audio API engine (`wasm32`) and native audio stub (`#[cfg(not(target_arch = "wasm32"))]`).
//!
//! Features:
//! - Instant `0ms` procedural `SampleBank` fallback on startup
//! - Async `fetch("assets/notes.zip")` + `IndexedDB` cache keyed by `(zip_sha256, sample_rate)`
//! - `AudioContext` lazy resume on first user gesture
//! - Hardware-timed `AudioBufferSourceNode` playback & looping with `audio_ctx.current_time()` clock
//! - Inline Blob-registered `AudioWorkletProcessor` (`gms-click-processor`) with pooled fallback
//!   for zero-latency `audition_single_cell` click auditioning

#[cfg(target_arch = "wasm32")]
use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;
#[cfg(target_arch = "wasm32")]
use std::rc::Weak;

use gms_audio::bank::{format_bank_cache_key, sha256_hex, SampleBank};
#[cfg(target_arch = "wasm32")]
use gms_audio::bank::normalize_sample_key;
use gms_audio::render::{
    audition_single_cell, try_render_gmsu_slice_pcm, AudioSliceBuffer, SliceRenderOptions,
};
use gms_core_public::models::gmsu::GMSUProject;

#[cfg(target_arch = "wasm32")]
use crate::storage::{idb_get_bytes, idb_put_bytes, IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY, NOTES_ZIP_SHA_KEY};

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

/// Shared audio engine state held by `GmsWebStudioApp` (`Rc<RefCell<...>>` for async callbacks).
pub struct WebAudioEngine {
    pub bank: SampleBank,
    pub status: SampleBankStatus,
    pub sample_rate: u32,
    pub playback: Option<PlaybackClock>,
    pub loaded_zip_sha256: Option<String>,
    #[cfg(target_arch = "wasm32")]
    backend: WasmAudioBackend,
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
            #[cfg(target_arch = "wasm32")]
            backend: WasmAudioBackend::default(),
        }));
        #[cfg(target_arch = "wasm32")]
        register_audio_gesture_unlock(&engine);
        engine
    }

    #[allow(dead_code)]
    pub fn zip_sha256(&self) -> Option<&str> {
        self.bank
            .zip_sha256()
            .or(self.loaded_zip_sha256.as_deref())
    }

    pub fn is_playing(&self) -> bool {
        self.playback.is_some()
    }

    /// Ensures `AudioContext` is resumed if already created (safe to call from `rAF`).
    pub fn resume_on_gesture(&mut self) {
        #[cfg(target_arch = "wasm32")]
        self.backend.unlock_on_gesture(self.sample_rate, false);
    }

    #[cfg(target_arch = "wasm32")]
    fn resume_on_dom_gesture(&mut self) {
        self.backend.unlock_on_gesture(self.sample_rate, true);
    }

    /// Stops any active song or slice playback immediately.
    pub fn stop(&mut self) {
        self.playback = None;
        #[cfg(target_arch = "wasm32")]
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
        #[cfg(target_arch = "wasm32")]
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

        #[cfg(target_arch = "wasm32")]
        {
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

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (
                origin_song_sec,
                total_duration_sec,
                loop_enabled,
                eff_loop_span,
                is_range_loop,
            );
            Err("Web Audio playback is only active in wasm32 browser builds".to_string())
        }
    }

    /// Plays a 16-bit stereo `AudioSliceBuffer` produced by `render_gmsu_slice_pcm`.
    pub fn play_slice_buffer(
        &mut self,
        slice: &AudioSliceBuffer,
        origin_song_sec: f64,
        loop_enabled: bool,
    ) -> Result<(), String> {
        let pcm = slice.to_pcm();
        let mut stereo_f32 = Vec::with_capacity(pcm.len() / 2);
        for &[b0, b1] in pcm.as_chunks::<2>().0 {
            let s = i16::from_le_bytes([b0, b1]) as f32 / 32768.0;
            stereo_f32.push(s);
        }
        let span = slice.duration_seconds.max(0.1);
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
        let origin_sec = project.tick_to_seconds(slice.start_tick as f64);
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
        #[cfg(target_arch = "wasm32")]
        if samples.len() >= 2 {
            self.backend
                .play_click_samples(self.sample_rate, &samples, self.bank.sample_rate());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = samples;
    }

    /// Returns the current playback song time in seconds using hardware `AudioContext.currentTime()`,
    /// or `None` if stopped (automatically clearing `self.playback` once non-looping playback ends).
    pub fn poll_song_seconds(&mut self) -> Option<f64> {
        let mut clk = self.playback.as_ref()?.clone();
        #[cfg(target_arch = "wasm32")]
        {
            match self.backend.playback_sync_state() {
                PlaybackSyncState::Pending => {
                    return Some(clk.origin_song_sec);
                }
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
            let now = self.backend.current_time();
            let elapsed = (now - clk.start_ctx_time).max(0.0);
            if clk.loop_enabled {
                let span = clk.loop_span_sec.max(0.05);
                let pos = elapsed % span;
                Some(clk.origin_song_sec + pos)
            } else if elapsed >= clk.total_duration_sec {
                self.stop();
                None
            } else {
                Some(clk.origin_song_sec + elapsed)
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = &mut clk;
            None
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
        Ok((count, cache_key))
    }
}

/// Binary cache codec (`"GMSB"`) for storing pre-decoded `SampleBank` keyed by `(zip_sha256, sample_rate)`.
fn encode_decoded_bank(bank: &SampleBank) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 * 1024 * 1024);
    out.extend_from_slice(b"GMSB");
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

#[cfg(target_arch = "wasm32")]
fn decode_decoded_bank(bytes: &[u8], expected_sr: u32, sha: &str, source: &str) -> Option<SampleBank> {
    if bytes.len() < 12 || &bytes[..4] != b"GMSB" {
        return None;
    }
    let sr = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if sr != expected_sr {
        return None;
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    if count > gms_audio::bank::MAX_ZIP_ENTRIES {
        return None;
    }
    let mut off = 12usize;
    let mut bank = SampleBank::new(sr);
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
        off = semi_end;
        let slen_end = off.checked_add(4)?;
        let slen = u32::from_le_bytes(bytes.get(off..slen_end)?.try_into().ok()?) as usize;
        if slen > gms_audio::riff::MAX_SAMPLE_FRAMES {
            return None;
        }
        off = slen_end;
        let byte_len = slen.checked_mul(4)?;
        let s_end = off.checked_add(byte_len)?;
        let sbytes = bytes.get(off..s_end)?;
        off = s_end;
        let mut samples = Vec::with_capacity(slen);
        for &b in sbytes.as_chunks::<4>().0 {
            samples.push(f32::from_le_bytes(b));
        }
        bank.insert_sample(static_key, semi, samples);
    }
    let _ = (sha, source);
    if bank.sample_count() > 0 {
        Some(bank)
    } else {
        None
    }
}

/// Spawns async startup load of `assets/notes.zip` using IndexedDB cache keyed by `(zip_sha256, sample_rate)`.
#[cfg(target_arch = "wasm32")]
pub fn spawn_load_default_sample_bank(
    engine: Rc<RefCell<WebAudioEngine>>,
    ctx: Option<egui::Context>,
) {
    let target_sr = engine.borrow().sample_rate;
    engine.borrow_mut().status = SampleBankStatus::Loading("Checking cache...".to_string());
    if let Some(ref c) = ctx {
        c.request_repaint();
    }

    wasm_bindgen_futures::spawn_local(async move {
        let notify = || {
            if let Some(ref c) = ctx {
                c.request_repaint();
            }
        };

        // 1. Check IndexedDB for cached SHA + decoded SampleBank at target_sr
        if let Ok(Some(sha_bytes)) = idb_get_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_SHA_KEY).await {
            if let Ok(sha) = String::from_utf8(sha_bytes) {
                let cache_key = format_bank_cache_key(&sha, target_sr);
                if let Ok(Some(decoded_bytes)) = idb_get_bytes(IDB_STORE_SAMPLES, &cache_key).await
                {
                    if let Some(bank) =
                        decode_decoded_bank(&decoded_bytes, target_sr, &sha, "IndexedDB Cache")
                    {
                        let cnt = bank.sample_count();
                        let mut eng = engine.borrow_mut();
                        if eng.sample_rate == target_sr {
                            eng.bank = bank;
                            eng.loaded_zip_sha256 = Some(sha);
                            eng.status = SampleBankStatus::Loaded {
                                count: cnt,
                                source: "IndexedDB Cache".to_string(),
                                cache_key,
                            };
                        }
                        notify();
                        return;
                    }
                }
            }
        }

        // 2. Check IndexedDB for raw notes.zip bytes (e.g. sample rate changed after previous download)
        let zip_bytes = match idb_get_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY).await {
            Ok(Some(cached_zip)) if !cached_zip.is_empty() => cached_zip,
            _ => {
                engine.borrow_mut().status =
                    SampleBankStatus::Loading("Fetching assets/notes.zip...".to_string());
                notify();
                match fetch_notes_zip().await {
                    Ok(bytes) => {
                        let _ = idb_put_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY, &bytes).await;
                        bytes
                    }
                    Err(err) => {
                        engine.borrow_mut().status = SampleBankStatus::Error(err);
                        notify();
                        return;
                    }
                }
            }
        };

        let sha = sha256_hex(&zip_bytes);
        let _ = idb_put_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_SHA_KEY, sha.as_bytes()).await;

        let encoded_cache = {
            let mut eng = engine.borrow_mut();
            if eng.sample_rate != target_sr {
                return;
            }
            match eng.load_zip_bytes_sync(&zip_bytes, "assets/notes.zip") {
                Ok((_, key)) => Some((key, encode_decoded_bank(&eng.bank))),
                Err(err) => {
                    eng.status = SampleBankStatus::Error(err);
                    None
                }
            }
        };
        notify();

        if let Some((cache_key, encoded)) = encoded_cache {
            let _ = idb_put_bytes(IDB_STORE_SAMPLES, &cache_key, &encoded).await;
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
    let (count, cache_key, encoded, sha) = {
        let mut eng = engine.borrow_mut();
        let (count, cache_key) = eng.load_zip_bytes_sync(&zip_bytes, &source_name)?;
        let encoded = encode_decoded_bank(&eng.bank);
        let sha = sha256_hex(&zip_bytes);
        (count, cache_key, encoded, sha)
    };

    let cache_key_bg = cache_key.clone();
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let _ = idb_put_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_RAW_KEY, &zip_bytes).await;
        let _ = idb_put_bytes(IDB_STORE_SAMPLES, NOTES_ZIP_SHA_KEY, sha.as_bytes()).await;
        let _ = idb_put_bytes(IDB_STORE_SAMPLES, &cache_key_bg, &encoded).await;
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (&encoded, &sha, &cache_key_bg);

    Ok((count, cache_key))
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

// ============================================================================
// WASM Web Audio API + Inline Blob AudioWorkletProcessor Backend
// ============================================================================

#[cfg(target_arch = "wasm32")]
const CLICK_WORKLET_JS: &str = r#"
class GmsClickProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.voices = [];
    this.port.onmessage = (e) => {
      const d = e.data;
      if (d && d.l && d.r) {
        this.voices.push({ l: d.l, r: d.r, pos: 0 });
        if (this.voices.length > 24) this.voices.shift();
      }
    };
  }
  process(_inputs, outputs) {
    const out = outputs[0];
    if (!out || out.length === 0) return true;
    const outL = out[0];
    const outR = out.length > 1 ? out[1] : out[0];
    outL.fill(0);
    if (outR !== outL) outR.fill(0);
    for (let v = this.voices.length - 1; v >= 0; v--) {
      const voice = this.voices[v];
      const len = voice.l.length;
      const p = voice.pos;
      const n = Math.min(outL.length, len - p);
      for (let i = 0; i < n; i++) {
        outL[i] += voice.l[p + i];
        if (outR !== outL) outR[i] += voice.r[p + i];
      }
      voice.pos = p + n;
      if (voice.pos >= len) {
        this.voices.splice(v, 1);
      }
    }
    for (let i = 0; i < outL.length; i++) {
      outL[i] = Math.tanh(outL[i]);
    }
    if (outR !== outL) {
      for (let i = 0; i < outR.length; i++) {
        outR[i] = Math.tanh(outR[i]);
      }
    }
    return true;
  }
}
registerProcessor('gms-click-processor', GmsClickProcessor);
"#;

#[cfg(target_arch = "wasm32")]
fn configure_ios_audio_session() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(nav) = js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("navigator"))
    else {
        return;
    };
    if nav.is_undefined() || nav.is_null() {
        return;
    }
    let Ok(session) =
        js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("audioSession"))
    else {
        return;
    };
    if session.is_undefined() || session.is_null() {
        return;
    }
    let type_key = wasm_bindgen::JsValue::from_str("type");
    let already_playback = js_sys::Reflect::get(&session, &type_key)
        .ok()
        .and_then(|v| v.as_string())
        .map(|s| s == "playback")
        .unwrap_or(false);
    if !already_playback {
        let _ = js_sys::Reflect::set(
            &session,
            &type_key,
            &wasm_bindgen::JsValue::from_str("playback"),
        );
    }
}

#[cfg(target_arch = "wasm32")]
fn is_ios_webkit() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let Ok(nav) = js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("navigator"))
    else {
        return false;
    };
    let ua = js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("userAgent"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("iPod") {
        return true;
    }
    let max_touch = js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("maxTouchPoints"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    ua.contains("Macintosh") && max_touch > 1.0
}

#[cfg(target_arch = "wasm32")]
fn create_silent_wav_blob_url() -> Option<String> {
    let sample_rate: u32 = 8000;
    let data_len: u32 = 4000;
    let riff_size: u32 = 36 + data_len;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0x80);

    let u8_arr = js_sys::Uint8Array::from(wav.as_slice());
    let parts = js_sys::Array::of1(&u8_arr.buffer());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("audio/wav");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

#[cfg(target_arch = "wasm32")]
fn start_ios_keepalive_html_audio(
    el_slot: &mut Option<web_sys::Element>,
    blob_url_slot: &mut Option<String>,
    unlocked_slot: &Rc<RefCell<bool>>,
    in_flight_slot: &Rc<RefCell<bool>>,
) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    if *unlocked_slot.borrow() || *in_flight_slot.borrow() {
        return;
    }
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };

    if el_slot.is_none() {
        let Ok(el) = document.create_element("audio") else {
            return;
        };
        let Some(url) = create_silent_wav_blob_url() else {
            return;
        };
        let _ = js_sys::Reflect::set(
            &el,
            &wasm_bindgen::JsValue::from_str("playsInline"),
            &wasm_bindgen::JsValue::TRUE,
        );
        let _ = js_sys::Reflect::set(
            &el,
            &wasm_bindgen::JsValue::from_str("loop"),
            &wasm_bindgen::JsValue::TRUE,
        );
        let _ = el.set_attribute("playsinline", "");
        let _ = el.set_attribute("loop", "");
        let _ = el.set_attribute("preload", "auto");
        let _ = el.set_attribute("src", &url);

        let el_for_vis = el.clone();
        let unlocked_for_vis = unlocked_slot.clone();
        let doc_for_vis = document.clone();
        let on_vis = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
            let hidden = js_sys::Reflect::get(
                &doc_for_vis,
                &wasm_bindgen::JsValue::from_str("hidden"),
            )
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
            if hidden {
                if let Ok(pause_fn) =
                    js_sys::Reflect::get(&el_for_vis, &wasm_bindgen::JsValue::from_str("pause"))
                {
                    if pause_fn.is_function() {
                        let f: js_sys::Function = pause_fn.unchecked_into();
                        let _ = f.call0(&el_for_vis);
                    }
                }
                *unlocked_for_vis.borrow_mut() = false;
            }
        });
        let _ = document.add_event_listener_with_callback(
            "visibilitychange",
            on_vis.as_ref().unchecked_ref(),
        );
        on_vis.forget();

        *blob_url_slot = Some(url);
        *el_slot = Some(el);
    }

    let Some(ref el) = *el_slot else {
        return;
    };
    if let Ok(play_fn) = js_sys::Reflect::get(el, &wasm_bindgen::JsValue::from_str("play")) {
        if play_fn.is_function() {
            let f: js_sys::Function = play_fn.unchecked_into();
            if let Ok(promise_val) = f.call0(el) {
                if let Ok(promise) = promise_val.dyn_into::<js_sys::Promise>() {
                    *in_flight_slot.borrow_mut() = true;
                    let unlocked_c = unlocked_slot.clone();
                    let in_flight_c = in_flight_slot.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        let res = wasm_bindgen_futures::JsFuture::from(promise).await;
                        *in_flight_c.borrow_mut() = false;
                        if res.is_ok() {
                            *unlocked_c.borrow_mut() = true;
                        }
                    });
                } else {
                    *unlocked_slot.borrow_mut() = true;
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum PlaybackSyncState {
    #[default]
    None,
    Pending,
    Started(f64),
    Failed,
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct PlaybackSync {
    gen: u64,
    state: PlaybackSyncState,
}

#[cfg(target_arch = "wasm32")]
fn context_state(ctx: &web_sys::AudioContext) -> String {
    js_sys::Reflect::get(ctx, &wasm_bindgen::JsValue::from_str("state"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct WasmAudioBackend {
    ctx: Option<web_sys::AudioContext>,
    ctx_generation: Rc<Cell<u64>>,
    master_gain: Option<web_sys::GainNode>,
    active_source: Option<web_sys::AudioBufferSourceNode>,
    worklet_node: Rc<RefCell<Option<web_sys::AudioWorkletNode>>>,
    worklet_init_started: Rc<Cell<bool>>,
    worklet_init_in_flight: Rc<Cell<bool>>,
    resume_in_flight: Rc<Cell<bool>>,
    keepalive_audio: Option<web_sys::Element>,
    keepalive_blob_url: Option<String>,
    html_audio_unlocked: Rc<RefCell<bool>>,
    html_audio_in_flight: Rc<RefCell<bool>>,
    playback_sync: Rc<RefCell<PlaybackSync>>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for WasmAudioBackend {
    fn drop(&mut self) {
        self.reset_context();
        if let Some(url) = self.keepalive_blob_url.take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl WasmAudioBackend {
    fn reset_context(&mut self) {
        self.ctx_generation
            .set(self.ctx_generation.get().wrapping_add(1));
        self.stop_active_source();
        if let Some(ctx) = self.ctx.take() {
            let _ = ctx.close();
        }
        self.master_gain = None;
        *self.worklet_node.borrow_mut() = None;
        self.worklet_init_started.set(false);
        self.worklet_init_in_flight.set(false);
        self.resume_in_flight.set(false);
        if let Some(url) = self.keepalive_blob_url.take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
        self.keepalive_audio = None;
        *self.html_audio_unlocked.borrow_mut() = false;
    }

    fn kick_resume_once(&self, ctx: &web_sys::AudioContext) {
        if self.resume_in_flight.get() {
            return;
        }
        if let Ok(promise) = ctx.resume() {
            self.resume_in_flight.set(true);
            let flag = self.resume_in_flight.clone();
            let my_gen = self.ctx_generation.get();
            let ctx_gen = self.ctx_generation.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
                if ctx_gen.get() == my_gen {
                    flag.set(false);
                }
            });
        }
    }

    fn ensure_context(&mut self, _sample_rate: u32) -> Result<web_sys::AudioContext, String> {
        configure_ios_audio_session();
        if let Some(ref ctx) = self.ctx {
            let state_str = js_sys::Reflect::get(ctx, &"state".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            if state_str == "closed" {
                self.reset_context();
            } else {
                if state_str != "running" {
                    let _ = ctx.resume();
                }
                return Ok(ctx.clone());
            }
        }
        // Use the device's native hardware sample rate (e.g. 48 kHz on iOS/macOS) so WebKit
        // doesn't silence or distort output; AudioBuffer carries its own sample_rate for resampling.
        let ctx = web_sys::AudioContext::new()
            .map_err(|e| format!("AudioContext init failed: {e:?}"))?;
        let gain = ctx
            .create_gain()
            .map_err(|e| format!("create_gain failed: {e:?}"))?;
        gain.gain().set_value(0.95);
        gain.connect_with_audio_node(&ctx.destination())
            .map_err(|e| format!("gain connect failed: {e:?}"))?;
        let _ = ctx.resume();
        self.master_gain = Some(gain);
        self.ctx = Some(ctx.clone());
        Ok(ctx)
    }

    fn unlock_on_gesture(&mut self, sample_rate: u32, from_dom_gesture: bool) {
        if !from_dom_gesture {
            if let Some(ref ctx) = self.ctx {
                let state_str = js_sys::Reflect::get(ctx, &"state".into())
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                if state_str != "running" {
                    let _ = ctx.resume();
                }
            }
            return;
        }
        configure_ios_audio_session();
        if is_ios_webkit() {
            start_ios_keepalive_html_audio(
                &mut self.keepalive_audio,
                &mut self.keepalive_blob_url,
                &self.html_audio_unlocked,
                &self.html_audio_in_flight,
            );
        }
        self.ensure_context_and_worklet(sample_rate);
    }

    fn ensure_context_and_worklet(&mut self, sample_rate: u32) {
        let Ok(ctx) = self.ensure_context(sample_rate) else {
            return;
        };
        if self.worklet_init_started.get() || self.worklet_init_in_flight.get() {
            return;
        }
        if is_ios_webkit() {
            return;
        }
        let Ok(worklet) = ctx.audio_worklet() else {
            return;
        };

        let parts = js_sys::Array::new();
        parts.push(&wasm_bindgen::JsValue::from_str(CLICK_WORKLET_JS));
        let bag = web_sys::BlobPropertyBag::new();
        bag.set_type("text/javascript");
        let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &bag) else {
            return;
        };
        let Ok(blob_url) = web_sys::Url::create_object_url_with_blob(&blob) else {
            return;
        };
        let Ok(promise) = worklet.add_module(&blob_url) else {
            let _ = web_sys::Url::revoke_object_url(&blob_url);
            return;
        };

        self.worklet_init_in_flight.set(true);
        let my_gen = self.ctx_generation.get();
        let ctx_gen_c = self.ctx_generation.clone();
        let started_c = self.worklet_init_started.clone();
        let in_flight_c = self.worklet_init_in_flight.clone();
        let gain_opt = self.master_gain.clone();
        let slot = self.worklet_node.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let res = wasm_bindgen_futures::JsFuture::from(promise).await;
            let _ = web_sys::Url::revoke_object_url(&blob_url);
            if ctx_gen_c.get() != my_gen {
                return;
            }
            in_flight_c.set(false);
            if res.is_ok() {
                if let Ok(node) = web_sys::AudioWorkletNode::new(&ctx, "gms-click-processor") {
                    if let Some(gain) = gain_opt {
                        let _ = node.connect_with_audio_node(&gain);
                    } else {
                        let _ = node.connect_with_audio_node(&ctx.destination());
                    }
                    *slot.borrow_mut() = Some(node);
                    started_c.set(true);
                }
            }
        });
    }

    fn stop_active_source(&mut self) {
        {
            let mut sync = self.playback_sync.borrow_mut();
            sync.gen += 1;
            sync.state = PlaybackSyncState::None;
        }
        if let Some(src) = self.active_source.take() {
            #[allow(deprecated)]
            let _ = src.stop();
            let _ = src.disconnect();
        }
    }

    fn playback_sync_state(&self) -> PlaybackSyncState {
        self.playback_sync.borrow().state
    }

    fn current_time(&self) -> f64 {
        self.ctx.as_ref().map(|c| c.current_time()).unwrap_or(0.0)
    }

    fn play_stereo_buffer(
        &mut self,
        ctx_sr: u32,
        stereo_interleaved: &[f32],
        buffer_sr: u32,
        loop_enabled: bool,
        loop_end_sec: f64,
    ) -> Result<f64, String> {
        self.ensure_context_and_worklet(ctx_sr);
        let ctx = self.ensure_context(ctx_sr)?;
        self.stop_active_source();

        let frames = stereo_interleaved.len() / 2;
        let audio_buf = ctx
            .create_buffer(2, frames as u32, buffer_sr.max(1) as f32)
            .map_err(|e| format!("create_buffer failed: {e:?}"))?;

        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for &[l, r] in stereo_interleaved.as_chunks::<2>().0 {
            left.push(l);
            right.push(r);
        }
        audio_buf
            .copy_to_channel(&left, 0)
            .map_err(|e| format!("copy_to_channel(0) failed: {e:?}"))?;
        audio_buf
            .copy_to_channel(&right, 1)
            .map_err(|e| format!("copy_to_channel(1) failed: {e:?}"))?;

        let src = ctx
            .create_buffer_source()
            .map_err(|e| format!("create_buffer_source failed: {e:?}"))?;
        src.set_buffer(Some(&audio_buf));
        if loop_enabled {
            src.set_loop(true);
            src.set_loop_start(0.0);
            src.set_loop_end(loop_end_sec.max(0.05));
        }

        if let Some(ref gain) = self.master_gain {
            src.connect_with_audio_node(gain)
                .map_err(|e| format!("connect gain failed: {e:?}"))?;
        } else {
            src.connect_with_audio_node(&ctx.destination())
                .map_err(|e| format!("connect destination failed: {e:?}"))?;
        }

        if context_state(&ctx) == "running" {
            let start_time = ctx.current_time() + 0.005;
            src.start_with_when(start_time)
                .map_err(|e| format!("AudioBufferSourceNode.start failed: {e:?}"))?;
            self.active_source = Some(src);
            let mut sync = self.playback_sync.borrow_mut();
            sync.gen += 1;
            sync.state = PlaybackSyncState::Started(start_time);
            return Ok(start_time);
        }

        let promise = ctx
            .resume()
            .map_err(|e| format!("AudioContext.resume failed: {e:?}"))?;
        let my_gen = {
            let mut sync = self.playback_sync.borrow_mut();
            sync.gen += 1;
            sync.state = PlaybackSyncState::Pending;
            sync.gen
        };
        self.active_source = Some(src.clone());

        let ctx_c = ctx.clone();
        let sync_c = self.playback_sync.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let res = wasm_bindgen_futures::JsFuture::from(promise).await;
            let mut sync = sync_c.borrow_mut();
            if sync.gen != my_gen {
                return;
            }
            if res.is_ok() && context_state(&ctx_c) == "running" {
                let actual_start = ctx_c.current_time() + 0.005;
                if src.start_with_when(actual_start).is_ok() {
                    sync.state = PlaybackSyncState::Started(actual_start);
                } else {
                    sync.state = PlaybackSyncState::Failed;
                }
            } else {
                sync.state = PlaybackSyncState::Failed;
            }
        });

        Ok(ctx.current_time())
    }

    fn play_click_samples(&mut self, ctx_sr: u32, stereo_interleaved: &[f32], buffer_sr: u32) {
        self.ensure_context_and_worklet(ctx_sr);
        let frames = stereo_interleaved.len() / 2;
        if frames == 0 {
            return;
        }
        let Ok(ctx) = self.ensure_context(ctx_sr) else {
            return;
        };
        // Never queue bursts of AudioBufferSourceNode::start() or worklet messages while suspended.
        if context_state(&ctx) != "running" {
            self.kick_resume_once(&ctx);
            return;
        }

        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for &[l, r] in stereo_interleaved.as_chunks::<2>().0 {
            left.push(l);
            right.push(r);
        }

        // Prefer inline Blob-registered AudioWorkletProcessor when ready, resampling click buffer
        // to actual_ctx_sr if hardware sample rate (e.g. 48 kHz) differs from SampleBank rate.
        let actual_ctx_sr = ctx.sample_rate().round() as u32;
        if let Some(ref node) = *self.worklet_node.borrow() {
            if let Ok(port) = node.port() {
                let (wl, wr) = if buffer_sr != actual_ctx_sr && actual_ctx_sr > 0 {
                    resample_stereo_channels(left.clone(), right.clone(), buffer_sr, actual_ctx_sr)
                } else {
                    (left.clone(), right.clone())
                };
                let obj = js_sys::Object::new();
                let l_arr = js_sys::Float32Array::from(wl.as_slice());
                let r_arr = js_sys::Float32Array::from(wr.as_slice());
                let _ = js_sys::Reflect::set(
                    &obj,
                    &wasm_bindgen::JsValue::from_str("l"),
                    &l_arr.into(),
                );
                let _ = js_sys::Reflect::set(
                    &obj,
                    &wasm_bindgen::JsValue::from_str("r"),
                    &r_arr.into(),
                );
                if port.post_message(&obj).is_ok() {
                    return;
                }
            }
        }

        // Fallback: immediate one-shot AudioBufferSourceNode connected to master_gain.
        let Ok(buf) = ctx.create_buffer(2, frames as u32, buffer_sr.max(1) as f32) else {
            return;
        };
        if buf.copy_to_channel(&left, 0).is_err() || buf.copy_to_channel(&right, 1).is_err() {
            return;
        }
        let Ok(src) = ctx.create_buffer_source() else {
            return;
        };
        src.set_buffer(Some(&buf));
        if let Some(ref gain) = self.master_gain {
            let _ = src.connect_with_audio_node(gain);
        } else {
            let _ = src.connect_with_audio_node(&ctx.destination());
        }
        let _ = src.start();
    }
}

fn compute_eff_loop_span(loop_span_sec: f64, total_duration_sec: f64) -> f64 {
    if loop_span_sec > 0.0 {
        loop_span_sec.clamp(0.05, total_duration_sec.max(0.05))
    } else {
        total_duration_sec.max(0.05)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn resample_stereo_channels(
    left: Vec<f32>,
    right: Vec<f32>,
    src_sr: u32,
    dst_sr: u32,
) -> (Vec<f32>, Vec<f32>) {
    if src_sr == 0 || dst_sr == 0 || src_sr == dst_sr || left.is_empty() {
        return (left, right);
    }
    let step = src_sr as f64 / dst_sr as f64;
    let new_len = (((left.len() as f64) / step)
        .round_ties_even()
        .max(1.0) as usize)
        .min(gms_audio::riff::MAX_SAMPLE_FRAMES);
    let resampled_l = gms_audio::riff::linear_resample_interp(&left, new_len, step);
    let resampled_r = gms_audio::riff::linear_resample_interp(&right, new_len, step);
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
    }

    #[test]
    fn click_resample_44100_to_48000_preserves_duration() {
        let src_l = vec![0.5f32; 441];
        let src_r = vec![-0.25f32; 441];
        let (dst_l, dst_r) = resample_stereo_channels(src_l, src_r, 44_100, 48_000);
        assert_eq!(dst_l.len(), 480);
        assert_eq!(dst_r.len(), 480);
        assert!((dst_l[240] - 0.5).abs() < 1e-6);
        assert!((dst_r[240] + 0.25).abs() < 1e-6);
    }

    #[test]
    fn engine_reports_cached_zip_sha256() {
        let eng = WebAudioEngine::new(44_100);
        assert_eq!(eng.borrow().zip_sha256(), None);
        eng.borrow_mut().loaded_zip_sha256 = Some("abc123".to_string());
        assert_eq!(eng.borrow().zip_sha256(), Some("abc123"));
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static AUDIO_ENGINES_FOR_GESTURE: RefCell<Vec<Weak<RefCell<WebAudioEngine>>>> =
        const { RefCell::new(Vec::new()) };
    static GESTURE_LISTENERS_INSTALLED: RefCell<bool> = const { RefCell::new(false) };
}

/// Registers an engine so synchronous DOM user gestures (`touchstart`, `touchend`, `pointerdown`,
/// `mousedown`, `click`, `keydown`) unlock/resume `AudioContext` reliably on iOS Safari & mobile Chrome.
#[cfg(target_arch = "wasm32")]
fn register_audio_gesture_unlock(engine: &Rc<RefCell<WebAudioEngine>>) {
    AUDIO_ENGINES_FOR_GESTURE.with(|list| {
        let mut guard = list.borrow_mut();
        guard.retain(|w| w.strong_count() > 0);
        guard.push(Rc::downgrade(engine));
    });

    let already_installed = GESTURE_LISTENERS_INSTALLED.with(|flag| {
        let mut f = flag.borrow_mut();
        if *f {
            true
        } else {
            *f = true;
            false
        }
    });
    if already_installed {
        return;
    }

    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let Some(window) = web_sys::window() else {
        return;
    };

    let unlock_cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        AUDIO_ENGINES_FOR_GESTURE.with(|list| {
            let mut engines = list.borrow_mut();
            engines.retain(|w| {
                if let Some(rc) = w.upgrade() {
                    if let Ok(mut eng) = rc.try_borrow_mut() {
                        eng.resume_on_dom_gesture();
                    }
                    true
                } else {
                    false
                }
            });
        });
    });

    let opts = web_sys::AddEventListenerOptions::new();
    opts.set_capture(true);
    opts.set_passive(true);
    for evt in [
        "touchend",
        "pointerup",
        "mousedown",
        "click",
        "keydown",
    ] {
        let _ = window.add_event_listener_with_callback_and_add_event_listener_options(
            evt,
            unlock_cb.as_ref().unchecked_ref(),
            &opts,
        );
    }
    unlock_cb.forget();
}
