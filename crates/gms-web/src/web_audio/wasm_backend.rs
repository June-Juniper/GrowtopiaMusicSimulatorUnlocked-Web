//! Browser (`wasm32`) Web Audio API + inline Blob `AudioWorkletProcessor` + iOS WebKit unlock.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::{
    compute_loop_frames, prepare_looped_channel, prepare_looped_channel_in_place,
    resample_stereo_channels, PlaybackSyncState, WebAudioEngine,
};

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
    let Ok(session) = js_sys::Reflect::get(&nav, &wasm_bindgen::JsValue::from_str("audioSession"))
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

fn detect_ios_webkit() -> bool {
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

fn is_ios_webkit() -> bool {
    thread_local! {
        static IS_IOS_WEBKIT: Cell<Option<bool>> = const { Cell::new(None) };
    }
    IS_IOS_WEBKIT.with(|cached| {
        if let Some(val) = cached.get() {
            return val;
        }
        let detected = detect_ios_webkit();
        cached.set(Some(detected));
        detected
    })
}

fn create_silent_wav_blob_url() -> Option<String> {
    let sample_rate: u32 = 8000;
    let data_len: u32 = 4000;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    gms_audio::riff::write_wav_header(&mut wav, 1, 1, sample_rate, 8, data_len);
    wav.resize(44 + data_len as usize, 0x80);

    let u8_arr = js_sys::Uint8Array::from(wav.as_slice());
    let parts = js_sys::Array::of1(&u8_arr.buffer());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("audio/wav");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

type VisListenerSlot = Option<(
    web_sys::Document,
    wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
)>;

fn is_keepalive_playing(doc: &web_sys::Document, el: &web_sys::Element) -> bool {
    let doc_hidden = js_sys::Reflect::get(doc, &wasm_bindgen::JsValue::from_str("hidden"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let el_paused = js_sys::Reflect::get(el, &wasm_bindgen::JsValue::from_str("paused"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    !doc_hidden && !el_paused
}

fn start_ios_keepalive_html_audio(
    el_slot: &mut Option<web_sys::Element>,
    blob_url_slot: &mut Option<String>,
    vis_listener_slot: &mut VisListenerSlot,
    unlocked_slot: &Rc<RefCell<bool>>,
    in_flight_slot: &Rc<RefCell<bool>>,
    ctx_generation: &Rc<Cell<u64>>,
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

        if let Some((old_doc, old_cb)) = vis_listener_slot.take() {
            let _ = old_doc.remove_event_listener_with_callback(
                "visibilitychange",
                old_cb.as_ref().unchecked_ref(),
            );
        }
        let el_for_vis = el.clone();
        let unlocked_for_vis = unlocked_slot.clone();
        let doc_for_vis = document.clone();
        let on_vis = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
            let hidden =
                js_sys::Reflect::get(&doc_for_vis, &wasm_bindgen::JsValue::from_str("hidden"))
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
        let _ = document
            .add_event_listener_with_callback("visibilitychange", on_vis.as_ref().unchecked_ref());
        *vis_listener_slot = Some((document.clone(), on_vis));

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
                    let my_gen = ctx_generation.get();
                    let ctx_gen_c = ctx_generation.clone();
                    let doc_c = document.clone();
                    let el_c = el.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        let res = wasm_bindgen_futures::JsFuture::from(promise).await;
                        if ctx_gen_c.get() != my_gen {
                            return;
                        }
                        *in_flight_c.borrow_mut() = false;
                        if res.is_ok() && is_keepalive_playing(&doc_c, &el_c) {
                            *unlocked_c.borrow_mut() = true;
                        }
                    });
                } else if is_keepalive_playing(&document, el) {
                    *unlocked_slot.borrow_mut() = true;
                }
            }
        }
    }
}

#[derive(Default)]
struct PlaybackSync {
    gen: u64,
    state: PlaybackSyncState,
}

fn context_state(ctx: &web_sys::AudioContext) -> String {
    js_sys::Reflect::get(ctx, &wasm_bindgen::JsValue::from_str("state"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

#[derive(Default)]
pub(super) struct WasmAudioBackend {
    ctx: Option<web_sys::AudioContext>,
    ctx_generation: Rc<Cell<u64>>,
    master_gain: Option<web_sys::GainNode>,
    active_source: Option<web_sys::AudioBufferSourceNode>,
    worklet_node: Rc<RefCell<Option<web_sys::AudioWorkletNode>>>,
    worklet_init_started: Rc<Cell<bool>>,
    worklet_init_in_flight: Rc<Cell<bool>>,
    worklet_init_failed: Rc<Cell<bool>>,
    resume_in_flight: Rc<Cell<bool>>,
    keepalive_audio: Option<web_sys::Element>,
    keepalive_blob_url: Option<String>,
    keepalive_vis_listener: VisListenerSlot,
    html_audio_unlocked: Rc<RefCell<bool>>,
    html_audio_in_flight: Rc<RefCell<bool>>,
    playback_sync: Rc<RefCell<PlaybackSync>>,
}

impl Drop for WasmAudioBackend {
    fn drop(&mut self) {
        self.reset_context();
        if let Some(url) = self.keepalive_blob_url.take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    }
}

impl WasmAudioBackend {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn register_gesture_unlock(&self, engine: &Rc<RefCell<WebAudioEngine>>) {
        register_audio_gesture_unlock(engine);
    }

    pub(super) fn reset_context(&mut self) {
        use wasm_bindgen::JsCast as _;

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
        self.worklet_init_failed.set(false);
        self.resume_in_flight.set(false);
        if let Some((doc, cb)) = self.keepalive_vis_listener.take() {
            let _ = doc.remove_event_listener_with_callback(
                "visibilitychange",
                cb.as_ref().unchecked_ref(),
            );
        }
        if let Some(el) = self.keepalive_audio.take() {
            if let Ok(pause_fn) =
                js_sys::Reflect::get(&el, &wasm_bindgen::JsValue::from_str("pause"))
            {
                if pause_fn.is_function() {
                    let f: js_sys::Function = pause_fn.unchecked_into();
                    let _ = f.call0(&el);
                }
            }
            let _ = el.remove_attribute("src");
            if let Ok(load_fn) = js_sys::Reflect::get(&el, &wasm_bindgen::JsValue::from_str("load"))
            {
                if load_fn.is_function() {
                    let f: js_sys::Function = load_fn.unchecked_into();
                    let _ = f.call0(&el);
                }
            }
        }
        if let Some(url) = self.keepalive_blob_url.take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
        *self.html_audio_unlocked.borrow_mut() = false;
        *self.html_audio_in_flight.borrow_mut() = false;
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
        let ctx =
            web_sys::AudioContext::new().map_err(|e| format!("AudioContext init failed: {e:?}"))?;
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

    pub(super) fn unlock_on_gesture(&mut self, sample_rate: u32, from_dom_gesture: bool) {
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
                &mut self.keepalive_vis_listener,
                &self.html_audio_unlocked,
                &self.html_audio_in_flight,
                &self.ctx_generation,
            );
        }
        self.ensure_context_and_worklet(sample_rate);
    }

    fn ensure_context_and_worklet(&mut self, sample_rate: u32) {
        let Ok(ctx) = self.ensure_context(sample_rate) else {
            return;
        };
        if self.worklet_init_started.get()
            || self.worklet_init_in_flight.get()
            || self.worklet_init_failed.get()
        {
            return;
        }
        if is_ios_webkit() {
            return;
        }
        let Ok(worklet) = ctx.audio_worklet() else {
            self.worklet_init_failed.set(true);
            return;
        };

        let parts = js_sys::Array::new();
        parts.push(&wasm_bindgen::JsValue::from_str(CLICK_WORKLET_JS));
        let bag = web_sys::BlobPropertyBag::new();
        bag.set_type("text/javascript");
        let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &bag) else {
            self.worklet_init_failed.set(true);
            return;
        };
        let Ok(blob_url) = web_sys::Url::create_object_url_with_blob(&blob) else {
            self.worklet_init_failed.set(true);
            return;
        };
        let Ok(promise) = worklet.add_module(&blob_url) else {
            let _ = web_sys::Url::revoke_object_url(&blob_url);
            self.worklet_init_failed.set(true);
            return;
        };

        self.worklet_init_in_flight.set(true);
        let my_gen = self.ctx_generation.get();
        let ctx_gen_c = self.ctx_generation.clone();
        let started_c = self.worklet_init_started.clone();
        let in_flight_c = self.worklet_init_in_flight.clone();
        let failed_c = self.worklet_init_failed.clone();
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
                } else {
                    failed_c.set(true);
                }
            } else {
                failed_c.set(true);
            }
        });
    }

    pub(super) fn stop_active_source(&mut self) {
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

    pub(super) fn poll_clock(&self) -> Option<(PlaybackSyncState, f64)> {
        let sync_state = self.playback_sync.borrow().state;
        let now = self.ctx.as_ref().map(|c| c.current_time()).unwrap_or(0.0);
        Some((sync_state, now))
    }

    fn start_audio_buffer(
        &mut self,
        ctx: web_sys::AudioContext,
        audio_buf: &web_sys::AudioBuffer,
        loop_enabled: bool,
        loop_end_sec: f64,
    ) -> Result<f64, String> {
        let src = ctx
            .create_buffer_source()
            .map_err(|e| format!("create_buffer_source failed: {e:?}"))?;
        src.set_buffer(Some(audio_buf));
        if loop_enabled {
            let buf_dur = audio_buf.duration();
            let eff_end = if buf_dur > 0.0 {
                loop_end_sec.clamp(0.05_f64.min(buf_dur), buf_dur)
            } else {
                loop_end_sec.max(0.05)
            };
            src.set_loop(true);
            src.set_loop_start(0.0);
            src.set_loop_end(eff_end);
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

    pub(super) fn play_mono_buffer(
        &mut self,
        ctx_sr: u32,
        mono: &[f32],
        buffer_sr: u32,
        loop_enabled: bool,
        loop_end_sec: f64,
    ) -> Result<f64, String> {
        self.ensure_context_and_worklet(ctx_sr);
        let ctx = self.ensure_context(ctx_sr)?;
        self.stop_active_source();

        let sr = buffer_sr.max(1);
        let (buf_slice, eff_loop_end_sec): (Cow<'_, [f32]>, f64) = if loop_enabled {
            let loop_frames = compute_loop_frames(mono.len(), sr, loop_end_sec);
            let prepared = prepare_looped_channel(mono, loop_frames, sr);
            let dur = prepared.len() as f64 / sr as f64;
            (Cow::Owned(prepared), dur)
        } else {
            (Cow::Borrowed(mono), loop_end_sec)
        };

        let audio_buf = ctx
            .create_buffer(2, buf_slice.len() as u32, sr as f32)
            .map_err(|e| format!("create_buffer failed: {e:?}"))?;
        audio_buf
            .copy_to_channel(&buf_slice, 0)
            .map_err(|e| format!("copy_to_channel(0) failed: {e:?}"))?;
        audio_buf
            .copy_to_channel(&buf_slice, 1)
            .map_err(|e| format!("copy_to_channel(1) failed: {e:?}"))?;
        self.start_audio_buffer(ctx, &audio_buf, loop_enabled, eff_loop_end_sec)
    }

    pub(super) fn play_stereo_buffer(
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

        let sr = buffer_sr.max(1);
        let frames = stereo_interleaved.len() / 2;
        let out_frames = if loop_enabled {
            compute_loop_frames(frames, sr, loop_end_sec)
        } else {
            frames
        };
        let eff_loop_end_sec = if loop_enabled {
            out_frames as f64 / sr as f64
        } else {
            loop_end_sec
        };
        let audio_buf = ctx
            .create_buffer(2, out_frames as u32, sr as f32)
            .map_err(|e| format!("create_buffer failed: {e:?}"))?;

        // Reuse a single channel scratch Vec sequentially for L then R (-50% peak scratch RAM).
        let pairs = stereo_interleaved.as_chunks::<2>().0;
        let mut scratch = Vec::with_capacity(frames);
        for &[l, _] in pairs {
            scratch.push(l);
        }
        if loop_enabled {
            prepare_looped_channel_in_place(&mut scratch, out_frames, sr);
        }
        audio_buf
            .copy_to_channel(&scratch, 0)
            .map_err(|e| format!("copy_to_channel(0) failed: {e:?}"))?;
        scratch.clear();
        for &[_, r] in pairs {
            scratch.push(r);
        }
        if loop_enabled {
            prepare_looped_channel_in_place(&mut scratch, out_frames, sr);
        }
        audio_buf
            .copy_to_channel(&scratch, 1)
            .map_err(|e| format!("copy_to_channel(1) failed: {e:?}"))?;

        self.start_audio_buffer(ctx, &audio_buf, loop_enabled, eff_loop_end_sec)
    }

    pub(super) fn play_click_samples(
        &mut self,
        ctx_sr: u32,
        stereo_interleaved: &[f32],
        buffer_sr: u32,
    ) {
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
                let (wl, wr): (Cow<'_, [f32]>, Cow<'_, [f32]>) =
                    if buffer_sr != actual_ctx_sr && actual_ctx_sr > 0 {
                        let (rl, rr) =
                            resample_stereo_channels(&left, &right, buffer_sr, actual_ctx_sr);
                        (Cow::Owned(rl), Cow::Owned(rr))
                    } else {
                        (Cow::Borrowed(&left), Cow::Borrowed(&right))
                    };
                let obj = js_sys::Object::new();
                let l_arr = js_sys::Float32Array::from(wl.as_ref());
                let r_arr = js_sys::Float32Array::from(wr.as_ref());
                let transfer = js_sys::Array::of2(&l_arr.buffer(), &r_arr.buffer());
                let _ = js_sys::Reflect::set(
                    &obj,
                    &wasm_bindgen::JsValue::from_str("l"),
                    l_arr.as_ref(),
                );
                let _ = js_sys::Reflect::set(
                    &obj,
                    &wasm_bindgen::JsValue::from_str("r"),
                    r_arr.as_ref(),
                );
                if port.post_message_with_transferable(&obj, &transfer).is_ok() {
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

thread_local! {
    static AUDIO_ENGINES_FOR_GESTURE: RefCell<Vec<Weak<RefCell<WebAudioEngine>>>> =
        const { RefCell::new(Vec::new()) };
    static GESTURE_LISTENERS_INSTALLED: RefCell<bool> = const { RefCell::new(false) };
}

/// Registers an engine so synchronous DOM user gestures (`touchend`, `pointerup`,
/// `mousedown`, `click`, `keydown`) unlock/resume `AudioContext` reliably on iOS Safari & mobile Chrome.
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
    for evt in ["touchend", "pointerup", "mousedown", "click", "keydown"] {
        let _ = window.add_event_listener_with_callback_and_add_event_listener_options(
            evt,
            unlock_cb.as_ref().unchecked_ref(),
            &opts,
        );
    }
    unlock_cb.forget();
}
