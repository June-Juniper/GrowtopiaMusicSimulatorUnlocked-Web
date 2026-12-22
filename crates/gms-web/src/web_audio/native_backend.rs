//! Native (`#[cfg(not(target_arch = "wasm32"))]`) no-op audio backend matching `WasmAudioBackend`.

use std::cell::RefCell;
use std::rc::Rc;

use super::{PlaybackSyncState, WebAudioEngine};

#[derive(Default)]
pub(super) struct NativeAudioBackend;

impl NativeAudioBackend {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn register_gesture_unlock(&self, _engine: &Rc<RefCell<WebAudioEngine>>) {}

    pub(super) fn unlock_on_gesture(&mut self, _sample_rate: u32, _from_dom_gesture: bool) {}

    pub(super) fn stop_active_source(&mut self) {}

    pub(super) fn reset_context(&mut self) {}

    pub(super) fn play_mono_buffer(
        &mut self,
        _ctx_sr: u32,
        _mono: &[f32],
        _buffer_sr: u32,
        _loop_enabled: bool,
        _loop_end_sec: f64,
    ) -> Result<f64, String> {
        Err("Web Audio playback is only active in wasm32 browser builds".to_string())
    }

    pub(super) fn play_stereo_buffer(
        &mut self,
        _ctx_sr: u32,
        _stereo_interleaved: &[f32],
        _buffer_sr: u32,
        _loop_enabled: bool,
        _loop_end_sec: f64,
    ) -> Result<f64, String> {
        Err("Web Audio playback is only active in wasm32 browser builds".to_string())
    }

    pub(super) fn play_click_samples(
        &mut self,
        _ctx_sr: u32,
        _stereo_interleaved: &[f32],
        _buffer_sr: u32,
    ) {
    }

    pub(super) fn poll_clock(&self) -> Option<(PlaybackSyncState, f64)> {
        None
    }
}
