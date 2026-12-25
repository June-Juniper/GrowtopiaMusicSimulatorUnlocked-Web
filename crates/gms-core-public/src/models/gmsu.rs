//! Unquantized `GMSUEvent` and `GMSUProject` container models.
//! Exact port of `gms_studio/models/gmsu.py`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::models::cells::is_musical_note_id;
pub use crate::registry::intern_instrument_key;
use crate::registry::{
    choose_pitch_candidate, compute_raw_midi_for_cell, default_base_midi_for_key,
    default_base_midi_map, instrument_key_to_index, instrument_pitch_lookup, remap_gm_drum_to_gt,
    resolve_base_midi_table, static_instrument_key, PitchCandidate, DRUM_MIDI_NOTES,
    DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START,
    MAX_GEAR_SLOTS, STAFF_ROWS,
};
use crate::{bpm_to_us_per_qn, midi_vel_to_vol_pct};

fn deserialize_interned_key<'de, D>(deserializer: D) -> Result<Cow<'static, str>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct KeyVisitor;
    impl<'de> serde::de::Visitor<'de> for KeyVisitor {
        type Value = Cow<'static, str>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an instrument key string")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(intern_instrument_key(v))
        }

        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(match static_instrument_key(&v) {
                Some(k) => Cow::Borrowed(k),
                None => Cow::Owned(v),
            })
        }
    }
    deserializer.deserialize_str(KeyVisitor)
}

/// Represents an unquantized Growtopia musical event in tick-space.
/// `cell_type`: `0` = Note, `1` = Unquantized AudioGear bundle, `2` = Repeat Marker (`12` or `13`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GMSUEvent {
    pub tick: u32,
    pub duration_ticks: u32,
    pub cell_type: u8,
    pub note_id: u8,
    pub row_y: u8,
    pub vol_pct: u8,
    pub raw_midi: u8,
    pub raw_eff_vel: u8,
    #[serde(deserialize_with = "deserialize_interned_key")]
    pub key: Cow<'static, str>,
    pub gear_data: [u8; 10],
    #[serde(default)]
    pub source_track_idx: u32,
    #[serde(default)]
    pub force_gear: bool,
}

impl GMSUEvent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tick: i64,
        duration_ticks: i64,
        cell_type: i32,
        note_id: i32,
        row_y: i32,
        vol_pct: i32,
        raw_midi: i32,
        raw_eff_vel: i32,
        key: Option<&str>,
        gear_data: Option<&[u8]>,
    ) -> Self {
        let mut gd = [0u8; 10];
        if let Some(src) = gear_data {
            let n = src.len().min(10);
            gd[..n].copy_from_slice(&src[..n]);
        }
        Self {
            tick: tick.clamp(0, u32::MAX as i64) as u32,
            duration_ticks: duration_ticks.clamp(1, u32::MAX as i64) as u32,
            cell_type: cell_type.clamp(0, 2) as u8,
            note_id: note_id.clamp(0, 255) as u8,
            row_y: row_y.clamp(0, (STAFF_ROWS - 1) as i32) as u8,
            vol_pct: vol_pct.clamp(1, 100) as u8,
            raw_midi: raw_midi.clamp(0, 127) as u8,
            raw_eff_vel: raw_eff_vel.clamp(1, 127) as u8,
            key: intern_instrument_key(key.unwrap_or("other")),
            gear_data: gd,
            source_track_idx: 0,
            force_gear: false,
        }
    }

    /// Clamps event fields into valid invariants after untrusted parsing or deserialization.
    pub fn sanitize(&mut self) {
        self.duration_ticks = self.duration_ticks.max(1);
        self.cell_type = self.cell_type.min(2);
        self.row_y = self.row_y.min((STAFF_ROWS - 1) as u8);
        self.vol_pct = self.vol_pct.clamp(1, 100);
        self.raw_midi = self.raw_midi.min(127);
        self.raw_eff_vel = self.raw_eff_vel.clamp(1, 127);
        if self.cell_type == 1 {
            for s in 0..MAX_GEAR_SLOTS {
                self.gear_data[s * 2 + 1] = self.gear_data[s * 2 + 1].min((STAFF_ROWS - 1) as u8);
            }
        } else if self.cell_type == 2
            && self.note_id != ID_REPEAT_START
            && self.note_id != ID_REPEAT_END
        {
            self.cell_type = 0;
        }
        if let Cow::Owned(ref s) = self.key {
            if let Some(static_k) = static_instrument_key(s) {
                self.key = Cow::Borrowed(static_k);
            }
        }
    }

    /// Returns `true` if this event is a repeat marker (`|:` or `:|`).
    #[inline]
    pub fn is_repeat(&self) -> bool {
        self.cell_type == 2
            || (self.cell_type == 0 && matches!(self.note_id, ID_REPEAT_START | ID_REPEAT_END))
    }
}

/// Piecewise-linear tempo segment `(start_tick, start_sec, us_per_qn)`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct TempoSegment {
    pub start_tick: u32,
    pub start_sec: f64,
    pub us_per_qn: u32,
}

/// Builds sorted piecewise-linear tempo segments from a raw `tempo_map`,
/// coalescing duplicate ticks (last wins).
pub fn build_tempo_segments_from_map(
    tempo_map: &[(u32, u32)],
    default_bpm: f64,
    ppqn: u16,
) -> Vec<TempoSegment> {
    let default_us = bpm_to_us_per_qn(default_bpm);

    if tempo_map.is_empty() {
        return vec![TempoSegment {
            start_tick: 0,
            start_sec: 0.0,
            us_per_qn: default_us,
        }];
    }

    let ppqn_f = ppqn.max(1) as f64;
    let is_strictly_sorted = tempo_map.windows(2).all(|w| w[0].0 < w[1].0);

    if is_strictly_sorted {
        let mut segments = Vec::with_capacity(tempo_map.len() + 1);
        let mut cur_tick = 0u32;
        let mut cur_sec = 0.0f64;
        let mut cur_us = default_us;

        let mut idx = 0usize;
        if tempo_map[0].0 == 0 {
            let us0 = tempo_map[0].1;
            cur_us = if us0 > 0 { us0 } else { default_us };
            idx = 1;
        }

        segments.push(TempoSegment {
            start_tick: cur_tick,
            start_sec: cur_sec,
            us_per_qn: cur_us,
        });

        for &(t_tick, raw_us) in &tempo_map[idx..] {
            let us_qn = if raw_us > 0 { raw_us } else { default_us };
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

        return segments;
    }

    let mut entries: Vec<(u32, u32)> = tempo_map
        .iter()
        .map(|&(t_tick, us_qn)| (t_tick, if us_qn > 0 { us_qn } else { default_us }))
        .collect();

    // Stable sort by tick so the last event at a given tick remains last.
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

/// Reusable precomputed piecewise-linear tempo timeline for O(1) (single-tempo)
/// or O(log N) (multi-tempo) tick <-> seconds conversions without per-call allocation.
#[derive(Clone, Debug, PartialEq)]
pub struct TempoTimeline {
    ppqn: u16,
    segments: Vec<TempoSegment>,
}

impl TempoTimeline {
    /// Builds a `TempoTimeline` from a `GMSUProject`.
    pub fn from_project(project: &GMSUProject) -> Self {
        Self {
            ppqn: project.ppqn,
            segments: project.build_tempo_segments(),
        }
    }

    /// Builds a `TempoTimeline` directly from a raw `tempo_map`, default BPM, and PPQN.
    pub fn from_tempo_map(tempo_map: &[(u32, u32)], default_bpm: f64, ppqn: u16) -> Self {
        Self {
            ppqn,
            segments: build_tempo_segments_from_map(tempo_map, default_bpm, ppqn),
        }
    }

    #[inline]
    pub fn ppqn(&self) -> u16 {
        self.ppqn
    }

    #[inline]
    pub fn segments(&self) -> &[TempoSegment] {
        &self.segments
    }

    /// Converts a tick position to seconds.
    #[inline]
    pub fn tick_to_seconds(&self, tick: f64) -> f64 {
        let t_val = tick.max(0.0);
        if self.ppqn == 0 || t_val <= 0.0 || self.segments.is_empty() {
            return 0.0;
        }
        let seg = if self.segments.len() == 1 {
            self.segments[0]
        } else {
            let idx = self
                .segments
                .partition_point(|s| (s.start_tick as f64) <= t_val)
                .saturating_sub(1);
            self.segments[idx]
        };
        seg.start_sec
            + ((t_val - seg.start_tick as f64) / self.ppqn as f64)
                * (seg.us_per_qn as f64 / 1_000_000.0)
    }

    /// Converts elapsed seconds back to ticks.
    #[inline]
    pub fn seconds_to_tick(&self, seconds: f64) -> f64 {
        let sec_val = seconds.max(0.0);
        if self.ppqn == 0 || sec_val <= 0.0 || self.segments.is_empty() {
            return 0.0;
        }
        let seg = if self.segments.len() == 1 {
            self.segments[0]
        } else {
            let idx = self
                .segments
                .partition_point(|s| s.start_sec <= sec_val)
                .saturating_sub(1);
            self.segments[idx]
        };
        seg.start_tick as f64
            + ((sec_val - seg.start_sec) * 1_000_000.0 / seg.us_per_qn as f64) * (self.ppqn as f64)
    }
}

#[derive(Deserialize)]
struct GMSUProjectRaw {
    ver: u8,
    ppqn: u16,
    bpm: u16,
    audio_gear_id: u8,
    rows: u8,
    fold_octave: bool,
    legacy_drums: bool,
    vel_tolerance: u8,
    duration_ticks: u32,
    tempo_map: Vec<(u32, u32)>,
    base_midi_by_key: BTreeMap<String, i32>,
    force_gear_keys: BTreeSet<String>,
    events: Vec<GMSUEvent>,
    metadata: String,
    mapping_stats: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    import_quantize_params: Option<BTreeMap<String, serde_json::Value>>,
}

impl From<GMSUProjectRaw> for GMSUProject {
    fn from(raw: GMSUProjectRaw) -> Self {
        let mut proj = Self {
            ver: raw.ver,
            ppqn: raw.ppqn,
            bpm: raw.bpm,
            audio_gear_id: raw.audio_gear_id,
            rows: raw.rows,
            fold_octave: raw.fold_octave,
            legacy_drums: raw.legacy_drums,
            vel_tolerance: raw.vel_tolerance,
            duration_ticks: raw.duration_ticks,
            tempo_map: raw.tempo_map,
            base_midi_by_key: raw.base_midi_by_key,
            force_gear_keys: raw.force_gear_keys,
            events: raw.events,
            metadata: raw.metadata,
            mapping_stats: raw.mapping_stats,
            import_quantize_params: raw.import_quantize_params,
        };
        proj.sanitize();
        proj
    }
}

/// Unquantized Growtopia Music container (`.GMSU`).
/// Preserves exact MIDI PPQN, tempo map, and tick timings while binding every event
/// to Growtopia's 14-row staff and 34 Note IDs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(from = "GMSUProjectRaw")]
pub struct GMSUProject {
    pub ver: u8,
    pub ppqn: u16,
    pub bpm: u16,
    pub audio_gear_id: u8,
    pub rows: u8,
    pub fold_octave: bool,
    pub legacy_drums: bool,
    pub vel_tolerance: u8,
    pub duration_ticks: u32,
    pub tempo_map: Vec<(u32, u32)>,
    pub base_midi_by_key: BTreeMap<String, i32>,
    pub force_gear_keys: BTreeSet<String>,
    pub events: Vec<GMSUEvent>,
    pub metadata: String,
    pub mapping_stats: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_quantize_params: Option<BTreeMap<String, serde_json::Value>>,
}

impl Default for GMSUProject {
    fn default() -> Self {
        Self::new(480, 120.0)
    }
}

impl GMSUProject {
    pub fn new(ppqn: u16, bpm: f64) -> Self {
        let ppqn_clamped = ppqn.max(1);
        let eff_bpm = if bpm.is_finite() {
            bpm.clamp(1.0, 1000.0)
        } else {
            120.0
        };
        let bpm_clamped = (eff_bpm.round_ties_even() as i64).clamp(1, 1000) as u16;
        let us_per_qn = bpm_to_us_per_qn(eff_bpm);
        Self {
            ver: 1,
            ppqn: ppqn_clamped,
            bpm: bpm_clamped,
            audio_gear_id: ID_AUDIO_GEAR,
            rows: STAFF_ROWS as u8,
            fold_octave: false,
            legacy_drums: false,
            vel_tolerance: 5,
            duration_ticks: 0,
            tempo_map: vec![(0, us_per_qn)],
            base_midi_by_key: default_base_midi_map(),
            force_gear_keys: BTreeSet::new(),
            events: Vec::new(),
            metadata: String::new(),
            mapping_stats: BTreeMap::new(),
            import_quantize_params: None,
        }
    }

    /// Clamps header, tempo map, and event fields into safe invariants.
    pub fn sanitize(&mut self) {
        self.ver = 1;
        self.ppqn = self.ppqn.max(1);
        self.bpm = self.bpm.clamp(1, 1000);
        if self.audio_gear_id == 0 {
            self.audio_gear_id = ID_AUDIO_GEAR;
        }
        self.rows = self.rows.clamp(1, STAFF_ROWS as u8);
        self.vel_tolerance = self.vel_tolerance.min(50);
        let default_us = bpm_to_us_per_qn(self.bpm as f64);
        for (_, us_qn) in &mut self.tempo_map {
            if *us_qn == 0 {
                *us_qn = default_us;
            }
        }
        for ev in &mut self.events {
            ev.sanitize();
        }
    }

    /// Returns sorted piecewise-linear tempo segments, coalescing duplicate ticks (last wins).
    pub fn build_tempo_segments(&self) -> Vec<TempoSegment> {
        build_tempo_segments_from_map(&self.tempo_map, self.bpm.max(1) as f64, self.ppqn)
    }

    /// Builds a reusable [`TempoTimeline`] for repeated tick <-> seconds queries.
    pub fn tempo_timeline(&self) -> TempoTimeline {
        TempoTimeline::from_project(self)
    }

    /// Converts an unrolled or timeline tick position to seconds using `tempo_map`.
    pub fn tick_to_seconds(&self, tick: f64) -> f64 {
        let t_val = tick.max(0.0);
        if self.bpm == 0 || self.ppqn == 0 || t_val <= 0.0 {
            return 0.0;
        }
        let ppqn_f = self.ppqn as f64;
        if self.tempo_map.len() <= 1 {
            let default_us = bpm_to_us_per_qn(self.bpm.max(1) as f64);
            return match self.tempo_map.first() {
                None => (t_val / ppqn_f) * (default_us as f64 / 1_000_000.0),
                Some(&(0, us0)) => {
                    let eff_us = if us0 > 0 { us0 } else { default_us };
                    (t_val / ppqn_f) * (eff_us as f64 / 1_000_000.0)
                }
                Some(&(t0, us0)) => {
                    let eff_us = if us0 > 0 { us0 } else { default_us };
                    let t0_f = t0 as f64;
                    if t_val < t0_f {
                        (t_val / ppqn_f) * (default_us as f64 / 1_000_000.0)
                    } else {
                        let sec0 = (t0_f / ppqn_f) * (default_us as f64 / 1_000_000.0);
                        sec0 + ((t_val - t0_f) / ppqn_f) * (eff_us as f64 / 1_000_000.0)
                    }
                }
            };
        }
        let segments = self.build_tempo_segments();
        let idx = segments
            .partition_point(|s| (s.start_tick as f64) <= t_val)
            .saturating_sub(1);
        let seg = segments[idx];
        seg.start_sec
            + ((t_val - seg.start_tick as f64) / ppqn_f) * (seg.us_per_qn as f64 / 1_000_000.0)
    }

    /// Converts elapsed playback seconds back to timeline ticks using `tempo_map`.
    pub fn seconds_to_tick(&self, seconds: f64) -> f64 {
        let sec_val = seconds.max(0.0);
        if self.bpm == 0 || self.ppqn == 0 || sec_val <= 0.0 {
            return 0.0;
        }
        let ppqn_f = self.ppqn as f64;
        if self.tempo_map.len() <= 1 {
            let default_us = bpm_to_us_per_qn(self.bpm.max(1) as f64);
            return match self.tempo_map.first() {
                None => (sec_val * 1_000_000.0 / default_us as f64) * ppqn_f,
                Some(&(0, us0)) => {
                    let eff_us = if us0 > 0 { us0 } else { default_us };
                    (sec_val * 1_000_000.0 / eff_us as f64) * ppqn_f
                }
                Some(&(t0, us0)) => {
                    let eff_us = if us0 > 0 { us0 } else { default_us };
                    let t0_f = t0 as f64;
                    let sec0 = (t0_f / ppqn_f) * (default_us as f64 / 1_000_000.0);
                    if sec_val < sec0 {
                        (sec_val * 1_000_000.0 / default_us as f64) * ppqn_f
                    } else {
                        t0_f + ((sec_val - sec0) * 1_000_000.0 / eff_us as f64) * ppqn_f
                    }
                }
            };
        }
        let segments = self.build_tempo_segments();
        let idx = segments
            .partition_point(|s| s.start_sec <= sec_val)
            .saturating_sub(1);
        let seg = segments[idx];
        seg.start_tick as f64
            + ((sec_val - seg.start_sec) * 1_000_000.0 / seg.us_per_qn as f64) * ppqn_f
    }

    /// Returns total project duration in seconds.
    pub fn duration_seconds(&self) -> f64 {
        if self.bpm == 0 || self.ppqn == 0 {
            return 0.0;
        }
        let max_ev_t = self
            .events
            .iter()
            .map(|e| e.tick as u64 + e.duration_ticks as u64)
            .max()
            .unwrap_or(0);
        let max_t = (self.duration_ticks as u64).max(max_ev_t);
        if max_t == 0 {
            return 0.0;
        }
        self.tick_to_seconds(max_t as f64)
    }

    /// Computes the lossless MIDI note number for a `(note_id, row_y)` cell using project settings.
    pub fn compute_raw_midi_for_cell(&self, note_id: u8, row_y: usize) -> u8 {
        compute_raw_midi_for_cell(
            self.rows as usize,
            self.legacy_drums,
            &self.base_midi_by_key,
            note_id,
            row_y,
        )
    }

    /// Re-evaluates `(note_id, row_y, vol_pct)` for all plain note events from their
    /// lossless `(raw_midi, raw_eff_vel, key)` attributes using current GMSU settings.
    /// Returns the number of events dropped due to being out of pitch range.
    pub fn remap_all_pitches(&mut self, base_midi_mode: &str) -> usize {
        self.remap_all_pitches_with(
            base_midi_mode,
            |raw_midi| remap_gm_drum_to_gt(raw_midi as i32),
            |_key, _midis, _pmap, default_base| default_base,
        )
    }

    /// Re-evaluates `(note_id, row_y, vol_pct)` for all plain note events using caller-supplied
    /// drum-remapping and auto-BaseMIDI solver callbacks (provided server-side by `gms-private`).
    pub fn remap_all_pitches_with<FDrum, FSolver>(
        &mut self,
        base_midi_mode: &str,
        mut drum_mapper: FDrum,
        mut auto_solver: FSolver,
    ) -> usize
    where
        FDrum: FnMut(u8) -> u8,
        FSolver: FnMut(&str, &[i32], &BTreeMap<i32, Vec<PitchCandidate>>, i32) -> i32,
    {
        let lookup = instrument_pitch_lookup();

        if base_midi_mode == "auto" {
            let mut by_key: BTreeMap<Cow<'static, str>, Vec<i32>> = BTreeMap::new();
            for ev in &self.events {
                if ev.cell_type == 0 && ev.key != "drum" && is_musical_note_id(ev.note_id) {
                    by_key
                        .entry(ev.key.clone())
                        .or_default()
                        .push(ev.raw_midi as i32);
                }
            }
            for (&k, pmap) in lookup {
                if k == "drum" {
                    continue;
                }
                if let Some(evs_for_k) = by_key.get(k) {
                    let inst_default = default_base_midi_for_key(k);
                    self.base_midi_by_key
                        .insert(k.to_string(), auto_solver(k, evs_for_k, pmap, inst_default));
                }
            }
            if let Some(other_evs) = by_key.get("other") {
                if let Some(piano_pmap) = lookup.get("piano") {
                    let def = default_base_midi_for_key("other");
                    self.base_midi_by_key.insert(
                        "other".to_string(),
                        auto_solver("other", other_evs, piano_pmap, def),
                    );
                }
            } else if !self.base_midi_by_key.contains_key("other") {
                let p_base = self
                    .base_midi_by_key
                    .get("piano")
                    .copied()
                    .unwrap_or_else(|| default_base_midi_for_key("piano"));
                self.base_midi_by_key.insert("other".to_string(), p_base);
            }
        } else if base_midi_mode == "default" {
            self.base_midi_by_key = default_base_midi_map();
        }

        let base_midi_table = resolve_base_midi_table(&self.base_midi_by_key);

        let mut pmap_bounds: BTreeMap<&'static str, (i32, i32)> = BTreeMap::new();
        for (&k, pm) in lookup {
            if let (Some(&min_s), Some(&max_s)) = (pm.keys().next(), pm.keys().next_back()) {
                pmap_bounds.insert(k, (min_s, max_s));
            }
        }

        let mut kept = Vec::with_capacity(self.events.len());
        let mut dropped_range = 0usize;
        let old_events = std::mem::take(&mut self.events);

        for mut ev in old_events {
            if ev.cell_type == 1 || ev.is_repeat() {
                kept.push(ev);
                continue;
            }

            let mut vol_pct = midi_vel_to_vol_pct(ev.raw_eff_vel);
            if vol_pct >= 100u8.saturating_sub(self.vel_tolerance) {
                vol_pct = 100;
            }
            ev.vol_pct = vol_pct;

            if ev.key == "drum" {
                let target_drum = drum_mapper(ev.raw_midi);
                let Some(d_idx) = DRUM_MIDI_NOTES.iter().position(|&d| d == target_drum) else {
                    dropped_range += 1;
                    continue;
                };
                ev.note_id = 7;
                ev.row_y = if self.legacy_drums {
                    DRUM_ROWS_LEGACY_BUGGY[d_idx] as u8
                } else {
                    DRUM_ROWS_FIXED[d_idx] as u8
                };
                kept.push(ev);
            } else {
                let key_str: &str = ev.key.as_ref();
                let lookup_key = if key_str == "other" { "piano" } else { key_str };
                let pmap = lookup
                    .get(lookup_key)
                    .or_else(|| lookup.get("piano"))
                    .expect("piano pitch map always present");
                let base_m = if let Some(idx) = instrument_key_to_index(key_str) {
                    base_midi_table[idx]
                } else {
                    self.base_midi_by_key
                        .get(key_str)
                        .or_else(|| self.base_midi_by_key.get(lookup_key))
                        .copied()
                        .unwrap_or_else(|| default_base_midi_for_key(lookup_key))
                };

                let mut rel = (ev.raw_midi as i32).saturating_sub(base_m);
                if self.fold_octave && !pmap.contains_key(&rel) {
                    if let Some(&(min_s, max_s)) = pmap_bounds
                        .get(lookup_key)
                        .or_else(|| pmap_bounds.get("piano"))
                    {
                        if rel < min_s {
                            let steps = (min_s as i64 - rel as i64 + 11) / 12;
                            rel = (rel as i64 + steps * 12) as i32;
                        }
                        if rel > max_s {
                            let steps = (rel as i64 - max_s as i64 + 11) / 12;
                            rel = (rel as i64 - steps * 12) as i32;
                        }
                    }
                }

                let Some(cands) = pmap.get(&rel) else {
                    dropped_range += 1;
                    continue;
                };
                if let Some(chosen) = choose_pitch_candidate(cands, ev.raw_midi as i32) {
                    ev.note_id = chosen.note_id;
                    ev.row_y = chosen.row_y as u8;
                    kept.push(ev);
                } else {
                    dropped_range += 1;
                }
            }
        }

        self.events = kept;
        dropped_range
    }
}
