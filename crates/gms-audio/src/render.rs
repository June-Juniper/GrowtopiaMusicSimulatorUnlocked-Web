use std::collections::{BTreeSet, HashMap};

use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::{
    resolve_project_step_ticks, try_unroll_gmsu_events, unroll_repeat_grid_columns,
    unroll_tempo_map,
};
use gms_core_public::models::cells::{is_musical_note_id, Cell};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject, TempoSegment};
use gms_core_public::registry::{
    note_id_to_instrument_key, ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS,
    STAFF_ROWS,
};

use crate::bank::SampleBank;
use crate::dsp::{
    apply_stereo_boundary_fadeout, mix_add_waveform, shape_waveform_for_duration,
    tanh_stereo_interleaved, try_tanh_stereo_interleaved,
};
use crate::error::AudioError;
use crate::riff::{pcm16_to_wav_bytes, try_f32_to_pcm16_bytes, try_pcm16_to_wav_bytes};

/// Maximum rendered timeline duration in seconds on WASM (10 minutes).
#[cfg(target_arch = "wasm32")]
pub const MAX_RENDER_SECONDS: f64 = 600.0;
/// Maximum mono mix-buffer frame count on WASM (`48_000 * 600` = 28.8M frames).
#[cfg(target_arch = "wasm32")]
pub const MAX_RENDER_SAMPLES: usize = 48_000 * 600;

/// Maximum rendered timeline duration in seconds (30 minutes).
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_RENDER_SECONDS: f64 = 1800.0;
/// Maximum mono mix-buffer frame count (`48_000 * 1800` = 86.4M frames).
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_RENDER_SAMPLES: usize = 48_000 * 1800;

fn checked_render_frames(span_sec: f64, sr: u32) -> Result<usize, AudioError> {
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

fn alloc_zeroed_f32(len: usize) -> Result<Vec<f32>, AudioError> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|e| {
        AudioError::RenderLimitExceeded(format!("Failed to allocate {len} audio samples: {e}"))
    })?;
    buf.resize(len, 0.0_f32);
    Ok(buf)
}

/// Rendered stereo audio buffer (`[L0, R0, L1, R1, ...]`) produced by `render_gmsu_events`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedAudio {
    pub stereo_interleaved: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
}

/// Rendered stereo audio buffer + unrolled step-column timeline produced by `render_gmsf_grid`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedGmsfAudio {
    pub stereo_interleaved: Vec<f32>,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub col_timeline: Vec<usize>,
}

/// Configuration for `render_gmsu_slice_pcm` / `render_gmsu_slice_wav`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliceRenderOptions {
    pub start_tick: u32,
    /// Slice length in ticks; `None` defaults to a 4-bar window (`16 * project.ppqn`).
    pub duration_ticks: Option<u32>,
    pub step_ticks: Option<u32>,
    pub tail_sec: f64,
    pub include_tail: bool,
    pub include_overlapping: bool,
    pub inclusive_end: bool,
}

impl Default for SliceRenderOptions {
    fn default() -> Self {
        Self {
            start_tick: 0,
            duration_ticks: None,
            step_ticks: None,
            tail_sec: 0.0,
            include_tail: false,
            include_overlapping: false,
            inclusive_end: true,
        }
    }
}

/// 16-bit PCM / WAV buffer representing a rendered audition slice, matching `AudioSliceBuffer`.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSliceBuffer {
    pub raw_pcm: Vec<u8>,
    pub wav_bytes: Vec<u8>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: u16,
    pub duration_seconds: f64,
    pub start_tick: u32,
    pub duration_ticks: u32,
    pub events_count: usize,
    pub as_wav: bool,
}

impl AudioSliceBuffer {
    /// Returns either `wav_bytes` (when `as_wav == true`) or `raw_pcm`.
    pub fn payload(&self) -> &[u8] {
        if self.as_wav {
            &self.wav_bytes
        } else {
            &self.raw_pcm
        }
    }

    /// Returns the complete RIFF WAVE container bytes.
    pub fn to_wav(&self) -> &[u8] {
        &self.wav_bytes
    }

    /// Returns the raw interleaved 16-bit signed PCM bytes.
    pub fn to_pcm(&self) -> &[u8] {
        &self.raw_pcm
    }

    /// Number of audio frames (`raw_pcm.len() / (channels * bit_depth / 8)`).
    pub fn num_frames(&self) -> usize {
        let bpf = (self.channels as usize) * ((self.bit_depth as usize) / 8);
        self.raw_pcm.len().checked_div(bpf).unwrap_or(0)
    }
}

struct TickTiming {
    segments: Vec<TempoSegment>,
    ppqn_f: f64,
}

impl TickTiming {
    fn new(project: &GMSUProject) -> Self {
        Self {
            segments: project.build_tempo_segments(),
            ppqn_f: project.ppqn.max(1) as f64,
        }
    }

    fn tick_to_sec(&self, tick: u32) -> f64 {
        let t_val = tick as f64;
        let idx = self
            .segments
            .partition_point(|s| (s.start_tick as f64) <= t_val)
            .saturating_sub(1);
        let seg = self.segments[idx];
        seg.start_sec
            + ((t_val - seg.start_tick as f64) / self.ppqn_f)
                * (seg.us_per_qn as f64 / 1_000_000.0)
    }

    fn local_sec_per_tick(&self, tick: u32) -> f64 {
        let idx = self
            .segments
            .partition_point(|s| s.start_tick <= tick)
            .saturating_sub(1);
        let seg = self.segments[idx];
        (seg.us_per_qn as f64) / (1_000_000.0 * self.ppqn_f)
    }
}

fn build_tempo_segments_from(ppqn: u16, bpm: u16, tempo_map: &[(u32, u32)]) -> Vec<TempoSegment> {
    let default_us = (60_000_000.0 / bpm.max(1) as f64)
        .round_ties_even()
        .max(1.0) as u32;

    if tempo_map.is_empty() {
        return vec![TempoSegment {
            start_tick: 0,
            start_sec: 0.0,
            us_per_qn: default_us,
        }];
    }

    let mut entries: Vec<(u32, u32)> = tempo_map
        .iter()
        .map(|&(t_tick, us_qn)| (t_tick, if us_qn > 0 { us_qn } else { default_us }))
        .collect();
    entries.sort_by_key(|&(t_tick, _)| t_tick);

    let mut coalesced: Vec<(u32, u32)> = Vec::with_capacity(entries.len());
    for (t_tick, us_qn) in entries {
        if let Some(last) = coalesced.last_mut() {
            if last.0 == t_tick {
                last.1 = us_qn;
                continue;
            }
        }
        coalesced.push((t_tick, us_qn));
    }

    let mut segments = Vec::with_capacity(coalesced.len() + 1);
    let mut cur_tick = 0u32;
    let mut cur_sec = 0.0f64;
    let mut cur_us = default_us;
    let ppqn_f = ppqn.max(1) as f64;

    let mut idx = 0usize;
    if coalesced[0].0 == 0 {
        cur_us = coalesced[0].1;
        idx = 1;
    }

    segments.push(TempoSegment {
        start_tick: cur_tick,
        start_sec: cur_sec,
        us_per_qn: cur_us,
    });

    for &(t_tick, us_qn) in &coalesced[idx..] {
        if t_tick > cur_tick {
            cur_sec += ((t_tick - cur_tick) as f64 / ppqn_f) * (cur_us as f64 / 1_000_000.0);
            cur_tick = t_tick;
        }
        cur_us = us_qn;
        segments.push(TempoSegment {
            start_tick: cur_tick,
            start_sec: cur_sec,
            us_per_qn: cur_us,
        });
    }

    segments
}

fn unrolled_tick_timing(
    project: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
) -> TickTiming {
    let base = TickTiming::new(project);
    if col_timeline.is_empty() || project.tempo_map.is_empty() {
        return base;
    }

    let default_us = (60_000_000.0 / project.bpm.max(1) as f64)
        .round_ties_even()
        .max(1.0) as u32;
    let origin_tick = (col_timeline[0] as u64)
        .saturating_mul(step_ticks.max(1) as u64)
        .min(u32::MAX as u64) as u32;
    let init_us = if origin_tick > 0 {
        let idx = base
            .segments
            .partition_point(|s| s.start_tick <= origin_tick)
            .saturating_sub(1);
        base.segments[idx].us_per_qn
    } else {
        default_us
    };

    let mut unrolled_tmap =
        unroll_tempo_map(&project.tempo_map, col_timeline, step_ticks, init_us);
    if origin_tick > 0 {
        for (t, _) in &mut unrolled_tmap {
            *t = t.saturating_add(origin_tick);
        }
        if unrolled_tmap.first().is_none_or(|&(t, _)| t > 0) {
            unrolled_tmap.insert(0, (0, init_us));
        }
    }

    TickTiming {
        segments: build_tempo_segments_from(project.ppqn, project.bpm, &unrolled_tmap),
        ppqn_f: project.ppqn.max(1) as f64,
    }
}

fn apply_render_boundary_fade(
    stereo: &mut [f32],
    total_frames: usize,
    sr_f: f64,
    is_hard_slice: bool,
) {
    if total_frames < 8 {
        return;
    }
    let target = if is_hard_slice {
        32
    } else {
        ((0.015 * sr_f) as usize).max(32)
    };
    let fade_len = target.min(total_frames / 4).max(2);
    apply_stereo_boundary_fadeout(stereo, fade_len, 1.5);
}

fn collect_event_pairs(events: &[GMSUEvent]) -> BTreeSet<(u8, u8)> {
    let mut pairs = BTreeSet::new();
    for ev in events {
        let is_gear =
            (ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR) && ev.gear_data != [0u8; 10];
        if is_gear {
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1];
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    pairs.insert((sub_id, sub_y.min((STAFF_ROWS - 1) as u8)));
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            pairs.insert((ev.note_id, ev.row_y.min((STAFF_ROWS - 1) as u8)));
        }
    }
    pairs
}

fn prefetch_waveforms(
    bank: &SampleBank,
    pairs: &BTreeSet<(u8, u8)>,
) -> HashMap<(u8, u8), Vec<f32>> {
    let mut cache = HashMap::with_capacity(pairs.len());
    for &(nid, ry) in pairs {
        cache.insert((nid, ry), bank.get_note_waveform(nid, ry).into_owned());
    }
    cache
}

#[allow(clippy::too_many_arguments)]
fn mix_shaped_note(
    mix_buffer: &mut [f32],
    wav_cache: &HashMap<(u8, u8), Vec<f32>>,
    shaped_cache: &mut HashMap<(u8, u8, isize, bool), Vec<f32>>,
    note_id: u8,
    row_y: u8,
    onset_frame: isize,
    gain: f32,
    ev_dur: u32,
    step_ticks: u32,
    sec_per_tick: f64,
    sample_rate: u32,
) {
    let Some(base_wav) = wav_cache.get(&(note_id, row_y)) else {
        return;
    };
    let st = step_ticks.max(1) as i64;
    let dt = ev_dur.max(1) as i64;
    if (dt - st).abs() > (st / 12).max(2) {
        let dur_key = ((ev_dur as f64) * sec_per_tick * (sample_rate as f64)).round_ties_even()
            as isize;
        let is_staccato = dt < st;
        let s_key = (note_id, row_y, dur_key, is_staccato);
        let shaped = shaped_cache.entry(s_key).or_insert_with(|| {
            let ikey = note_id_to_instrument_key(note_id).unwrap_or("piano");
            shape_waveform_for_duration(
                base_wav,
                ikey,
                ev_dur,
                step_ticks,
                sec_per_tick,
                sample_rate,
            )
        });
        mix_add_waveform(mix_buffer, shaped, onset_frame, gain);
    } else {
        mix_add_waveform(mix_buffer, base_wav, onset_frame, gain);
    }
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to stereo `f32`.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsu_events(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> Result<RenderedAudio, AudioError> {
    let sr = bank.sample_rate().max(1);
    let sr_f = sr as f64;
    let st = resolve_project_step_ticks(project, step_ticks);

    let (active_evs, col_timeline, _) =
        try_unroll_gmsu_events(project, start_tick, end_tick, Some(st))
            .map_err(|e| AudioError::RenderLimitExceeded(e.to_string()))?;
    let timing = unrolled_tick_timing(project, &col_timeline, st);
    if active_evs.is_empty() {
        let frames = checked_render_frames(0.25, sr)?;
        let stereo_len = frames.checked_mul(2).ok_or_else(|| {
            AudioError::RenderLimitExceeded("Stereo frame count overflow".to_string())
        })?;
        return Ok(RenderedAudio {
            stereo_interleaved: alloc_zeroed_f32(stereo_len)?,
            duration_seconds: 0.25,
            sample_rate: sr,
        });
    }

    let start_sec = timing.tick_to_sec(start_tick);
    let max_t = active_evs
        .iter()
        .map(|e| e.tick.saturating_add(e.duration_ticks))
        .max()
        .unwrap_or(0);
    let span_sec = ((timing.tick_to_sec(max_t) - start_sec) + 2.2).max(0.25);
    let total_frames = checked_render_frames(span_sec, sr)?;

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let pairs = collect_event_pairs(&active_evs);
    let wav_cache = prefetch_waveforms(bank, &pairs);
    let mut shaped_cache: HashMap<(u8, u8, isize, bool), Vec<f32>> = HashMap::new();

    for ev in &active_evs {
        let onset_sec = timing.tick_to_sec(ev.tick) - start_sec;
        let onset_frame = (onset_sec * sr_f).round_ties_even() as isize;
        if onset_frame >= total_frames as isize {
            continue;
        }
        let ev_spt = timing.local_sec_per_tick(ev.tick);
        let gain = (ev.vol_pct.clamp(1, 100) as f32 / 100.0) * 0.35;
        let ev_dur = ev.duration_ticks.max(1);

        let is_gear =
            (ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR) && ev.gear_data != [0u8; 10];
        if is_gear {
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1];
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    mix_shaped_note(
                        &mut mix_buffer,
                        &wav_cache,
                        &mut shaped_cache,
                        sub_id,
                        sub_y.min((STAFF_ROWS - 1) as u8),
                        onset_frame,
                        gain,
                        ev_dur,
                        st,
                        ev_spt,
                        sr,
                    );
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            mix_shaped_note(
                &mut mix_buffer,
                &wav_cache,
                &mut shaped_cache,
                ev.note_id,
                ev.row_y.min((STAFF_ROWS - 1) as u8),
                onset_frame,
                gain,
                ev_dur,
                st,
                ev_spt,
                sr,
            );
        }
    }

    drop(wav_cache);
    drop(shaped_cache);
    let mut stereo_interleaved = try_tanh_stereo_interleaved(&mix_buffer)?;
    drop(mix_buffer);
    apply_render_boundary_fade(&mut stereo_interleaved, total_frames, sr_f, false);

    Ok(RenderedAudio {
        stereo_interleaved,
        duration_seconds: (total_frames as f64) / sr_f,
        sample_rate: sr,
    })
}

/// Renders an unquantized `GMSUProject` (including repeat loops and `tempo_map`) to stereo `f32`.
/// Mirrors `GrowtopiaAudioEngine.render_gmsu_events()`.
/// Returns an empty `RenderedAudio` if the timeline exceeds render limits.
pub fn render_gmsu_events(
    project: &GMSUProject,
    bank: &SampleBank,
    start_tick: u32,
    end_tick: Option<u32>,
    step_ticks: Option<u32>,
) -> RenderedAudio {
    try_render_gmsu_events(project, bank, start_tick, end_tick, step_ticks).unwrap_or_else(|_| {
        RenderedAudio {
            stereo_interleaved: Vec::new(),
            duration_seconds: 0.0,
            sample_rate: bank.sample_rate().max(1),
        }
    })
}

/// Renders a quantized 14xW `.GMSF` grid (unrolling repeat markers) to stereo `f32`.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsf_grid(
    gmsf: &GMSFProject,
    bank: &SampleBank,
    start_col: usize,
) -> Result<RenderedGmsfAudio, AudioError> {
    let sr = bank.sample_rate().max(1);
    let sr_f = sr as f64;
    let bpm = gmsf.bpm.clamp(1, 1000);
    let width = gmsf.columns;
    let rows = gmsf.rows.min(gmsf.grid.len());
    let audio_gear_id = if gmsf.audio_gear_id != 0 {
        gmsf.audio_gear_id
    } else {
        ID_AUDIO_GEAR
    };
    let sec_per_step = 15.0 / (bpm as f64);

    let col_timeline =
        unroll_repeat_grid_columns(&gmsf.grid, width, rows, start_col, None, None);
    let total_sec = ((col_timeline.len() as f64) * sec_per_step + 2.2).max(0.25);
    let total_frames = checked_render_frames(total_sec, sr)?;

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let unique_cols: BTreeSet<usize> = col_timeline.iter().copied().collect();
    let mut unique_pairs = BTreeSet::new();
    for col_x in unique_cols {
        for (y, row_cells) in gmsf.grid.iter().enumerate().take(rows) {
            let Some(cell) = row_cells.get(col_x) else {
                continue;
            };
            let cid = cell.id();
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            match cell {
                Cell::AudioGear(gear) if cid == audio_gear_id => {
                    for s in 0..MAX_GEAR_SLOTS {
                        let sub_id = gear.gear_data[s * 2];
                        let sub_y = gear.gear_data[s * 2 + 1];
                        if sub_id != 0 && is_musical_note_id(sub_id) {
                            unique_pairs.insert((sub_id, sub_y.min((STAFF_ROWS - 1) as u8)));
                        }
                    }
                }
                Cell::Note(id) if is_musical_note_id(*id) => {
                    unique_pairs.insert((*id, (y as u8).min((STAFF_ROWS - 1) as u8)));
                }
                _ => {}
            }
        }
    }

    let wav_cache = prefetch_waveforms(bank, &unique_pairs);

    for (play_step, &col_x) in col_timeline.iter().enumerate() {
        let onset_f = ((play_step as f64) * sec_per_step * sr_f).round_ties_even() as isize;
        if onset_f >= total_frames as isize {
            break;
        }
        for (y, row_cells) in gmsf.grid.iter().enumerate().take(rows) {
            let Some(cell) = row_cells.get(col_x) else {
                continue;
            };
            let cid = cell.id();
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            match cell {
                Cell::AudioGear(gear) if cid == audio_gear_id => {
                    let gain = (gear.volume.clamp(1, 100) as f32 / 100.0) * 0.35;
                    for s in 0..MAX_GEAR_SLOTS {
                        let sub_id = gear.gear_data[s * 2];
                        let sub_y = gear.gear_data[s * 2 + 1];
                        if sub_id != 0 && is_musical_note_id(sub_id) {
                            let ry = sub_y.min((STAFF_ROWS - 1) as u8);
                            if let Some(wav) = wav_cache.get(&(sub_id, ry)) {
                                mix_add_waveform(&mut mix_buffer, wav, onset_f, gain);
                            }
                        }
                    }
                }
                Cell::Note(id) if is_musical_note_id(*id) => {
                    let ry = (y as u8).min((STAFF_ROWS - 1) as u8);
                    if let Some(wav) = wav_cache.get(&(*id, ry)) {
                        mix_add_waveform(&mut mix_buffer, wav, onset_f, 0.35);
                    }
                }
                _ => {}
            }
        }
    }

    drop(wav_cache);
    let mut stereo_interleaved = try_tanh_stereo_interleaved(&mix_buffer)?;
    drop(mix_buffer);
    apply_render_boundary_fade(&mut stereo_interleaved, total_frames, sr_f, false);

    Ok(RenderedGmsfAudio {
        stereo_interleaved,
        duration_seconds: (total_frames as f64) / sr_f,
        sample_rate: sr,
        col_timeline,
    })
}

/// Renders a quantized 14xW `.GMSF` grid (unrolling repeat markers) to stereo `f32`.
/// Mirrors `GrowtopiaAudioEngine.render_gmsf_grid()`.
/// Returns an empty `RenderedGmsfAudio` if the timeline exceeds render limits.
pub fn render_gmsf_grid(
    gmsf: &GMSFProject,
    bank: &SampleBank,
    start_col: usize,
) -> RenderedGmsfAudio {
    try_render_gmsf_grid(gmsf, bank, start_col).unwrap_or_else(|_| RenderedGmsfAudio {
        stereo_interleaved: Vec::new(),
        duration_seconds: 0.0,
        sample_rate: bank.sample_rate().max(1),
        col_timeline: Vec::new(),
    })
}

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
            sample_rate: sr,
            channels: 2,
            bit_depth: 16,
            duration_seconds: 0.0,
            start_tick,
            duration_ticks,
            events_count: 0,
            as_wav,
        });
    }

    let mut active_evs: Vec<GMSUEvent> = Vec::new();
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
            active_evs.push(ev.clone());
        }
    }

    if active_evs.is_empty() {
        let pcm_bytes_len = total_frames.checked_mul(4).ok_or_else(|| {
            AudioError::RenderLimitExceeded("PCM buffer size overflow".to_string())
        })?;
        let mut raw_pcm = Vec::new();
        raw_pcm.try_reserve_exact(pcm_bytes_len).map_err(|e| {
            AudioError::RenderLimitExceeded(format!("Failed to allocate PCM slice: {e}"))
        })?;
        raw_pcm.resize(pcm_bytes_len, 0u8);
        let wav_bytes = pcm16_to_wav_bytes(&raw_pcm, sr, 2);
        return Ok(AudioSliceBuffer {
            raw_pcm,
            wav_bytes,
            sample_rate: sr,
            channels: 2,
            bit_depth: 16,
            duration_seconds: (total_frames as f64) / sr_f,
            start_tick,
            duration_ticks,
            events_count: 0,
            as_wav,
        });
    }

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let pairs = collect_event_pairs(&active_evs);
    let wav_cache = prefetch_waveforms(bank, &pairs);
    let mut shaped_cache: HashMap<(u8, u8, isize, bool), Vec<f32>> = HashMap::new();

    for ev in &active_evs {
        let onset_frame =
            ((timing.tick_to_sec(ev.tick) - slice_start_sec) * sr_f).round_ties_even() as isize;
        let ev_spt = timing.local_sec_per_tick(ev.tick);
        let gain = (ev.vol_pct.clamp(1, 100) as f32 / 100.0) * 0.35;
        let ev_dur = ev.duration_ticks.max(1);

        let is_gear =
            (ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR) && ev.gear_data != [0u8; 10];
        if is_gear {
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_y = ev.gear_data[s * 2 + 1];
                if sub_id != 0 && is_musical_note_id(sub_id) {
                    mix_shaped_note(
                        &mut mix_buffer,
                        &wav_cache,
                        &mut shaped_cache,
                        sub_id,
                        sub_y.min((STAFF_ROWS - 1) as u8),
                        onset_frame,
                        gain,
                        ev_dur,
                        step_ticks,
                        ev_spt,
                        sr,
                    );
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            mix_shaped_note(
                &mut mix_buffer,
                &wav_cache,
                &mut shaped_cache,
                ev.note_id,
                ev.row_y.min((STAFF_ROWS - 1) as u8),
                onset_frame,
                gain,
                ev_dur,
                step_ticks,
                ev_spt,
                sr,
            );
        }
    }

    drop(wav_cache);
    drop(shaped_cache);
    let mut stereo = try_tanh_stereo_interleaved(&mix_buffer)?;
    drop(mix_buffer);
    apply_render_boundary_fade(&mut stereo, total_frames, sr_f, tail_sec <= 0.0);

    let raw_pcm = try_f32_to_pcm16_bytes(&stereo)?;
    drop(stereo);
    let wav_bytes = try_pcm16_to_wav_bytes(&raw_pcm, sr, 2)?;

    Ok(AudioSliceBuffer {
        raw_pcm,
        wav_bytes,
        sample_rate: sr,
        channels: 2,
        bit_depth: 16,
        duration_seconds: (total_frames as f64) / sr_f,
        start_tick,
        duration_ticks,
        events_count: active_evs.len(),
        as_wav,
    })
}

fn empty_slice_fallback(bank: &SampleBank, opts: SliceRenderOptions, as_wav: bool) -> AudioSliceBuffer {
    let sr = bank.sample_rate().max(1);
    let duration_ticks = opts.duration_ticks.unwrap_or(0);
    let empty_pcm = Vec::new();
    let empty_wav = pcm16_to_wav_bytes(&empty_pcm, sr, 2);
    AudioSliceBuffer {
        raw_pcm: empty_pcm,
        wav_bytes: empty_wav,
        sample_rate: sr,
        channels: 2,
        bit_depth: 16,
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

/// Renders a single note or 5-slot AudioGear cell for immediate click auditioning,
/// returning interleaved stereo `f32` samples (or `None` for non-musical cells).
/// Mirrors `GrowtopiaAudioEngine.audition_single_cell()`.
#[allow(clippy::too_many_arguments)]
pub fn audition_single_cell(
    bank: &SampleBank,
    note_id: u8,
    row_y: u8,
    vol_pct: u8,
    gear_data: Option<&[u8]>,
    dur_ticks: Option<u32>,
    step_ticks: Option<u32>,
    sec_per_tick: Option<f64>,
) -> Option<Vec<f32>> {
    let sr = bank.sample_rate().max(1);
    let gain = (vol_pct.clamp(1, 100) as f32 / 100.0) * 0.40;
    let mut waves: Vec<Vec<f32>> = Vec::new();

    let mut push_note = |nid: u8, ry: u8| {
        let base = bank.get_note_waveform(nid, ry);
        let shaped = match (dur_ticks, step_ticks, sec_per_tick) {
            (Some(dt), Some(st), Some(spt)) => {
                let ikey = note_id_to_instrument_key(nid).unwrap_or("piano");
                shape_waveform_for_duration(&base, ikey, dt, st, spt, sr)
            }
            _ => base.into_owned(),
        };
        waves.push(shaped);
    };

    if let Some(gd) = gear_data {
        let num_slots = MAX_GEAR_SLOTS.min(gd.len() / 2);
        for s in 0..num_slots {
            let sub_id = gd[s * 2];
            let sub_y = gd[s * 2 + 1];
            if sub_id != 0 && is_musical_note_id(sub_id) {
                push_note(sub_id, sub_y);
            }
        }
    } else if is_musical_note_id(note_id) {
        push_note(note_id, row_y);
    }

    if waves.is_empty() {
        return None;
    }

    let max_len = waves.iter().map(Vec::len).max().unwrap_or(0);
    let mut mix = vec![0.0_f32; max_len];
    for w in &waves {
        for (dst, &src) in mix.iter_mut().zip(w.iter()) {
            *dst += src * gain;
        }
    }
    Some(tanh_stereo_interleaved(&mix))
}
