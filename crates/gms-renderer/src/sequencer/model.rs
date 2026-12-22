//! Sequencer view/tool modes, note metadata adapters, and decoupled render snapshot models.

use std::collections::HashSet;

use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS, STAFF_ROWS,
};

pub use gms_core_public::registry::note_letter_and_accidental;

/// Active dual-projection sequencer mode (`Tab` toggles between GMSU and GMSF).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SequencerViewMode {
    /// Unquantized tick-resolution Piano Roll.
    #[default]
    Gmsu,
    /// Quantized 14xW Step Matrix Grid.
    Gmsf,
}

/// Active editing tool mode (`1`, `2`, `3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SequencerToolMode {
    #[default]
    Select,
    Draw,
    Erase,
}

/// Maps a Growtopia Note ID (`1..=34`) to its canonical instrument key.
#[inline]
pub fn note_instrument_key(note_id: u8) -> &'static str {
    gms_core_public::registry::note_id_to_instrument_key(note_id).unwrap_or("other")
}

/// Visual classification of a rendered sequencer event or grid cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderEventKind {
    Note {
        note_id: u8,
        letter: &'static str,
        accidental: &'static str,
        instrument_key: &'static str,
    },
    AudioGear {
        slot_count: u8,
    },
    RepeatStart,
    RepeatEnd,
}

impl RenderEventKind {
    /// Builds a `RenderEventKind` from a canonical Growtopia `note_id` (`1..=34`).
    pub fn from_note_id(note_id: u8, slot_count: u8) -> Self {
        match note_id {
            12 => Self::RepeatStart,
            13 => Self::RepeatEnd,
            15 => Self::AudioGear {
                slot_count: slot_count.min(5),
            },
            id => {
                let (letter, acc) = note_letter_and_accidental(id);
                let ikey = note_instrument_key(id);
                Self::Note {
                    note_id: id,
                    letter,
                    accidental: acc,
                    instrument_key: ikey,
                }
            }
        }
    }
}

/// A single unquantized GMSU event ready for Layer 1 rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencerEventItem {
    pub tick: u32,
    pub duration_ticks: u32,
    pub row_y: u8,
    pub vol_pct: u8,
    pub kind: RenderEventKind,
    pub is_primary_selected: bool,
    pub is_multi_selected: bool,
}

/// A single occupied GMSF 14xW grid cell ready for Layer 1 rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencerGridCell {
    pub row_y: u8,
    pub col: u32,
    pub kind: RenderEventKind,
    pub is_primary_selected: bool,
    pub is_multi_selected: bool,
}

/// Pure decoupled render snapshot passed to [`super::SequencerWgpuCallback`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SequencerRenderData {
    /// Sorted by `tick` ascending for binary-search viewport culling.
    pub gmsu_events: Vec<SequencerEventItem>,
    /// Disables binary-search early break while dragging notes out of order.
    pub is_dragging_move: bool,
    /// Non-empty cells in quantized GMSF mode, sorted by `col` ascending (column-major)
    /// for binary-search viewport culling.
    pub gmsf_cells: Vec<SequencerGridCell>,
    /// Empty cell with active primary selection outline (`#00ffff`), if any.
    pub selected_empty_gmsf_cell: Option<(u8, u32)>,
    pub gmsf_total_cols: u32,
    pub total_project_cols: u32,
    pub target_cols: u32,
    pub world_limit_cols: u32,
    pub range_start_tick: u32,
    pub range_end_tick: u32,
    pub range_start_col: u32,
    pub range_end_col: u32,
    pub legacy_drums: bool,
    /// Maximum `duration_ticks` across `gmsu_events` (used for viewport culling lookback).
    pub project_max_dur: u32,
    pub telemetry_fps: f32,
    pub telemetry_frame_ms: f32,
    pub adapter_name: String,
}

impl SequencerRenderData {
    /// Builds a `SequencerRenderData` snapshot from a [`GMSUProject`] and selection state.
    pub fn from_gmsu_project(
        project: &GMSUProject,
        primary_idx: Option<usize>,
        multi_indices: &[usize],
        step_ticks_override: Option<u32>,
    ) -> Self {
        let st = resolve_project_step_ticks(project, step_ticks_override).max(1);
        let multi_set: HashSet<usize> = multi_indices.iter().copied().collect();
        let mut project_max_dur = 0u32;
        let mut max_ev_t = 0u32;
        let mut events: Vec<SequencerEventItem> = project
            .events
            .iter()
            .enumerate()
            .map(|(idx, ev)| {
                let kind = if ev.cell_type == 2
                    || ev.note_id == ID_REPEAT_START
                    || ev.note_id == ID_REPEAT_END
                {
                    if ev.note_id == ID_REPEAT_START {
                        RenderEventKind::RepeatStart
                    } else {
                        RenderEventKind::RepeatEnd
                    }
                } else if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
                    let slots = (0..MAX_GEAR_SLOTS)
                        .filter(|&s| ev.gear_data[s * 2] != 0)
                        .count() as u8;
                    RenderEventKind::AudioGear { slot_count: slots }
                } else {
                    RenderEventKind::from_note_id(ev.note_id, 0)
                };
                let dur = ev.duration_ticks.max(1);
                project_max_dur = project_max_dur.max(dur);
                max_ev_t = max_ev_t.max(ev.tick.saturating_add(dur));
                SequencerEventItem {
                    tick: ev.tick,
                    duration_ticks: dur,
                    row_y: ev.row_y,
                    vol_pct: ev.vol_pct,
                    kind,
                    is_primary_selected: primary_idx == Some(idx),
                    is_multi_selected: multi_set.contains(&idx),
                }
            })
            .collect();
        events.sort_by_key(|e| e.tick);

        let total_cols = project.duration_ticks.max(max_ev_t).div_ceil(st).max(1);
        Self {
            gmsu_events: events,
            total_project_cols: total_cols,
            target_cols: 295,
            world_limit_cols: 400,
            legacy_drums: project.legacy_drums,
            project_max_dur,
            ..Default::default()
        }
    }

    /// Populates the quantized `gmsf_cells` from a [`GMSFProject`] and selection state.
    pub fn populate_from_gmsf(
        &mut self,
        gmsf: &GMSFProject,
        primary_cell: Option<(u8, u32)>,
        multi_cells: &[(u8, u32)],
    ) {
        self.gmsf_cells.clear();
        self.gmsf_total_cols = gmsf.columns as u32;
        self.selected_empty_gmsf_cell = None;
        let multi_set: HashSet<(u8, u32)> = multi_cells.iter().copied().collect();

        let row_count = gmsf.rows.min(STAFF_ROWS).min(gmsf.grid.len());
        for col in 0..gmsf.columns {
            for (r, row_slice) in gmsf.grid.iter().enumerate().take(row_count) {
                let Some(&cell) = row_slice.get(col) else {
                    continue;
                };
                let pos = (r as u8, col as u32);
                let is_primary = primary_cell == Some(pos);
                let is_multi = multi_set.contains(&pos);
                match cell {
                    Cell::Note(0) => {
                        if is_primary {
                            self.selected_empty_gmsf_cell = Some(pos);
                        }
                    }
                    Cell::Note(nid) => {
                        self.gmsf_cells.push(SequencerGridCell {
                            row_y: r as u8,
                            col: col as u32,
                            kind: RenderEventKind::from_note_id(nid, 0),
                            is_primary_selected: is_primary,
                            is_multi_selected: is_multi,
                        });
                    }
                    Cell::AudioGear(gear) => {
                        let slots = (0..MAX_GEAR_SLOTS)
                            .filter(|&s| gear.gear_data[s * 2] != 0)
                            .count() as u8;
                        self.gmsf_cells.push(SequencerGridCell {
                            row_y: r as u8,
                            col: col as u32,
                            kind: RenderEventKind::AudioGear { slot_count: slots },
                            is_primary_selected: is_primary,
                            is_multi_selected: is_multi,
                        });
                    }
                }
            }
        }
    }
}
