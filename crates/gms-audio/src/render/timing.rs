use gms_core_public::bpm_to_us_per_qn;
use gms_core_public::codecs::unroll::unroll_tempo_map;
use gms_core_public::models::gmsu::{build_tempo_segments_from_map, GMSUProject, TempoSegment};

pub(super) struct TickTiming {
    segments: Vec<TempoSegment>,
    ppqn_f: f64,
}

impl TickTiming {
    pub(super) fn new(project: &GMSUProject) -> Self {
        Self {
            segments: project.build_tempo_segments(),
            ppqn_f: project.ppqn.max(1) as f64,
        }
    }

    pub(super) fn tick_to_sec(&self, tick: u32) -> f64 {
        let t_val = tick as f64;
        let idx = self
            .segments
            .partition_point(|s| (s.start_tick as f64) <= t_val)
            .saturating_sub(1);
        let seg = self.segments[idx];
        seg.start_sec
            + ((t_val - seg.start_tick as f64) / self.ppqn_f) * (seg.us_per_qn as f64 / 1_000_000.0)
    }

    pub(super) fn local_sec_per_tick(&self, tick: u32) -> f64 {
        let idx = self
            .segments
            .partition_point(|s| s.start_tick <= tick)
            .saturating_sub(1);
        let seg = self.segments[idx];
        (seg.us_per_qn as f64) / (1_000_000.0 * self.ppqn_f)
    }
}

pub(super) fn unrolled_tick_timing(
    project: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
) -> TickTiming {
    let base = TickTiming::new(project);
    if col_timeline.is_empty() || project.tempo_map.is_empty() {
        return base;
    }

    let default_us = bpm_to_us_per_qn(project.bpm.max(1) as f64);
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

    let mut unrolled_tmap = unroll_tempo_map(&project.tempo_map, col_timeline, step_ticks, init_us);
    if origin_tick > 0 {
        for (t, _) in &mut unrolled_tmap {
            *t = t.saturating_add(origin_tick);
        }
        if unrolled_tmap.first().is_none_or(|&(t, _)| t > 0) {
            unrolled_tmap.insert(0, (0, init_us));
        }
    }

    TickTiming {
        segments: build_tempo_segments_from_map(
            &unrolled_tmap,
            project.bpm.max(1) as f64,
            project.ppqn,
        ),
        ppqn_f: project.ppqn.max(1) as f64,
    }
}
