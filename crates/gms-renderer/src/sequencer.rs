//! 4-Layer Instanced Sequencer Viewport & `egui_wgpu::CallbackTrait` implementation
//! porting `gms_studio/ui/gui.py` and `gms_studio/ui/gpu_engine.py`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS, ID_AUDIO_GEAR, ID_REPEAT_END,
    ID_REPEAT_START, MAX_GEAR_SLOTS, NATURAL_PITCHES, STAFF_ROWS,
};
use wgpu::util::DeviceExt as _;

use crate::atlas::{GlyphAtlas, TextAnchor, TextInstance, TextStyle};
use crate::theme::{color32_to_rgba, hex, instrument_rgba, ThemeMode};

/// Default sticky left sidebar width in logical points (`sidebar_label_width = 152`).
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 152.0;
/// Default top ruler height in logical points (`header_height = 32`).
pub const DEFAULT_HEADER_HEIGHT: f32 = 32.0;

pub const DRUM_NAMES: [&str; 7] = ["Kick", "Snare", "CHat", "OHat", "LTom", "HTom", "Crash"];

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

/// Maps a Growtopia Note ID (`1..=34`) to `(letter, accidental)` matching `registry.py` + `gui.py`.
pub fn note_letter_and_accidental(note_id: u8) -> (&'static str, &'static str) {
    match note_id {
        1 => ("P", ""),
        2 => ("P", "#"),
        3 => ("P", "b"),
        4 => ("B", ""),
        5 => ("B", "#"),
        6 => ("B", "b"),
        7 => ("D", ""),
        9 => ("S", ""),
        10 => ("S", "#"),
        11 => ("S", "b"),
        12 => ("|:", ""),
        13 => (":|", ""),
        14 => ("S", ""),
        15 => ("@G", ""),
        16 => ("F", ""),
        17 => ("F", "#"),
        18 => ("F", "b"),
        19 => ("F", ""),
        20 => ("G", ""),
        21 => ("G", "#"),
        22 => ("G", "b"),
        23 => ("V", ""),
        24 => ("V", "#"),
        25 => ("V", "b"),
        26 => ("L", ""),
        27 => ("L", "#"),
        28 => ("L", "b"),
        29 => ("E", ""),
        30 => ("E", "#"),
        31 => ("E", "b"),
        32 => ("T", ""),
        33 => ("T", "#"),
        34 => ("T", "b"),
        _ => ("?", ""),
    }
}

/// Maps a Growtopia Note ID (`1..=34`) to its canonical instrument key.
pub fn note_instrument_key(note_id: u8) -> &'static str {
    match note_id {
        1..=3 => "piano",
        4..=6 => "bass",
        7 => "drum",
        9..=11 => "sax",
        14 => "spooky",
        16..=18 => "flute",
        19 => "festive",
        20..=22 => "guitar",
        23..=25 => "violin",
        26..=28 => "lyre",
        29..=31 => "eguitar",
        32..=34 => "trumpet",
        _ => "other",
    }
}

/// Camera, zoom, grid calibration, and overlay interaction state for the sequencer viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct SequencerViewportState {
    pub view_mode: SequencerViewMode,
    pub tool_mode: SequencerToolMode,
    pub theme: ThemeMode,
    /// Horizontal scroll offset in ticks (GMSU mode) or columns (GMSF mode).
    pub scroll_x_units: f32,
    /// Vertical scroll offset in logical points (`0.0` at top).
    pub scroll_y_px: f32,
    /// Row height in logical points (`14.0..=60.0`, default `28.0`).
    pub row_height: f32,
    /// Column width in logical points (`6.0..=96.0`, default `28.0`).
    pub pixels_per_col: f32,
    /// Tick scale in logical points per tick (`0.01..=2.50`, default `28.0 / 120.0`).
    pub pixels_per_tick: f32,
    /// Ticks per grid column (`ppqn / 4` when `1/16`, default `120`).
    pub step_ticks: u32,
    /// Active snap division in ticks (`1..=step_ticks`, e.g. `30` for 1/64).
    pub snap_step_ticks: u32,
    /// Active Draw tool duration in ticks (default `120`).
    pub draw_duration_ticks: u32,
    /// Locks `pixels_per_col == row_height` for 1:1 square grid cells.
    pub square_grid: bool,
    /// Enables 100-Step World Page mode with darkened out-of-page curtain.
    pub page_mode_100: bool,
    /// Columns per world page (default `100`).
    pub page_size_cols: u32,
    /// Active 0-based page index when `page_mode_100` is true.
    pub current_page: u32,
    /// Sticky left sidebar width in logical points (default `152.0`).
    pub sidebar_width: f32,
    /// Top ruler height in logical points (default `32.0`).
    pub header_height: f32,
    /// Hovered staff row (`0..13`), if pointer is over grid.
    pub hover_row: Option<u8>,
    /// Hovered column index, if pointer is over grid.
    pub hover_col: Option<u32>,
    /// Hovered tick (GMSU mode), if pointer is over grid.
    pub hover_tick: Option<u32>,
    /// Pointer position in viewport-local logical points `[x, y]`, if hovering over the grid.
    pub hover_local_pos: Option<[f32; 2]>,
    /// Active 2D marquee selection box in viewport-local logical points `[x0, y0, x1, y1]`.
    pub marquee_rect: Option<[f32; 4]>,
    /// Active playhead position (tick in GMSU mode, column in GMSF mode).
    pub playhead_unit: Option<f32>,
    /// Draws the top-right GPU FPS/latency HUD pill when `true`.
    pub show_gpu_hud: bool,
}

impl Default for SequencerViewportState {
    fn default() -> Self {
        let step_ticks = 120u32;
        Self {
            view_mode: SequencerViewMode::Gmsu,
            tool_mode: SequencerToolMode::Select,
            theme: ThemeMode::Dark,
            scroll_x_units: 0.0,
            scroll_y_px: 0.0,
            row_height: 28.0,
            pixels_per_col: 28.0,
            pixels_per_tick: 28.0 / step_ticks as f32,
            step_ticks,
            snap_step_ticks: step_ticks,
            draw_duration_ticks: step_ticks,
            square_grid: true,
            page_mode_100: false,
            page_size_cols: 100,
            current_page: 0,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            header_height: DEFAULT_HEADER_HEIGHT,
            hover_row: None,
            hover_col: None,
            hover_tick: None,
            hover_local_pos: None,
            marquee_rect: None,
            playhead_unit: None,
            show_gpu_hud: false,
        }
    }
}

impl SequencerViewportState {
    /// Clamps `row_height` (`14..=60`), `pixels_per_col` (`6..=96`), and `pixels_per_tick` (`0.01..=2.50`).
    pub fn clamp_params(&mut self) {
        self.row_height = self.row_height.clamp(14.0, 60.0);
        self.pixels_per_col = self.pixels_per_col.clamp(6.0, 96.0);
        self.pixels_per_tick = self.pixels_per_tick.clamp(0.01, 2.50);
        self.step_ticks = self.step_ticks.max(1);
        self.page_size_cols = self.page_size_cols.max(1);
        self.scroll_x_units = self.scroll_x_units.max(0.0);
        self.scroll_y_px = self.scroll_y_px.max(0.0);
    }

    /// Clamps vertical scroll offset so the 14 staff rows stay within `viewport_height_pt`.
    pub fn clamp_scroll_y(&mut self, viewport_height_pt: f32) {
        let total_grid_h = STAFF_ROWS as f32 * self.row_height;
        let visible_grid_h = (viewport_height_pt - self.header_height).max(0.0);
        let max_sy = (total_grid_h - visible_grid_h).max(0.0);
        self.scroll_y_px = self.scroll_y_px.clamp(0.0, max_sy);
    }

    /// Smooth continuous zoom (ideal for two-finger pinch gestures) without integer-step jumps.
    pub fn zoom_continuous(&mut self, factor: f32) {
        if factor <= 0.0 || !factor.is_finite() {
            return;
        }
        let st = self.step_ticks.max(1) as f32;
        if self.square_grid {
            self.row_height = (self.row_height * factor).clamp(14.0, 60.0);
            self.sync_square_grid();
        } else {
            match self.view_mode {
                SequencerViewMode::Gmsu => {
                    self.pixels_per_tick = (self.pixels_per_tick * factor).clamp(0.01, 2.50);
                    self.pixels_per_col = (self.pixels_per_tick * st).clamp(6.0, 96.0);
                }
                SequencerViewMode::Gmsf => {
                    self.pixels_per_col = (self.pixels_per_col * factor).clamp(6.0, 96.0);
                    self.pixels_per_tick = (self.pixels_per_col / st).clamp(0.01, 2.50);
                }
            }
        }
    }

    /// Calibrates `pixels_per_col` and `pixels_per_tick` to match `row_height` when `square_grid` is enabled.
    pub fn sync_square_grid(&mut self) {
        self.clamp_params();
        if self.square_grid {
            let st = self.step_ticks.max(1) as f32;
            self.pixels_per_tick = (self.row_height / st).clamp(0.01, 2.50);
            self.pixels_per_col = (self.pixels_per_tick * st).clamp(6.0, 96.0);
        }
    }

    /// Zooms by `factor` (> 1 zooms in, < 1 zooms out) matching `gui.py` zoom logic.
    pub fn zoom(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let st = self.step_ticks.max(1) as f32;
        if self.square_grid {
            let delta = ((self.row_height * (factor - 1.0)).abs().round()).max(2.0);
            let new_rh = if factor > 1.0 {
                self.row_height + delta
            } else {
                self.row_height - delta
            };
            self.row_height = new_rh.clamp(14.0, 60.0);
            self.sync_square_grid();
        } else {
            match self.view_mode {
                SequencerViewMode::Gmsu => {
                    self.pixels_per_tick = (self.pixels_per_tick * factor).clamp(0.01, 2.50);
                    self.pixels_per_col = (self.pixels_per_tick * st).clamp(6.0, 96.0);
                }
                SequencerViewMode::Gmsf => {
                    self.pixels_per_col = (self.pixels_per_col * factor).clamp(6.0, 96.0);
                    self.pixels_per_tick = (self.pixels_per_col / st).clamp(0.01, 2.50);
                }
            }
        }
    }

    /// Fits all `page_size_cols` horizontally inside `viewport_width_pt`.
    pub fn fit_100_page_width(&mut self, viewport_width_pt: f32) {
        let avail_w = (viewport_width_pt - self.sidebar_width - 4.0).max(200.0);
        let st = self.step_ticks.max(1) as f32;
        let cols = self.page_size_cols.max(1) as f32;
        self.pixels_per_col = (avail_w / cols).clamp(6.0, 96.0);
        self.pixels_per_tick = (self.pixels_per_col / st).clamp(0.01, 2.50);
    }

    #[inline]
    pub fn grid_bottom(&self) -> f32 {
        self.header_height - self.scroll_y_px + STAFF_ROWS as f32 * self.row_height
    }

    #[inline]
    pub fn page_col_bounds(&self) -> (u32, u32) {
        let ps = self.page_size_cols.max(1);
        let start = self.current_page.saturating_mul(ps);
        (start, start.saturating_add(ps))
    }

    #[inline]
    pub fn tick_to_x(&self, tick: f32) -> f32 {
        self.sidebar_width + (tick - self.scroll_x_units) * self.pixels_per_tick
    }

    #[inline]
    pub fn x_to_tick(&self, x: f32) -> i64 {
        let t = self.scroll_x_units + (x - self.sidebar_width) / self.pixels_per_tick.max(1e-6);
        t.floor().max(0.0) as i64
    }

    #[inline]
    pub fn col_to_x(&self, col: f32) -> f32 {
        self.sidebar_width + (col - self.scroll_x_units) * self.pixels_per_col
    }

    #[inline]
    pub fn x_to_col(&self, x: f32) -> u32 {
        let c = self.scroll_x_units + (x - self.sidebar_width) / self.pixels_per_col.max(1e-6);
        c.floor().max(0.0) as u32
    }

    #[inline]
    pub fn row_to_y(&self, row_y: u8) -> f32 {
        self.header_height - self.scroll_y_px + row_y as f32 * self.row_height
    }

    #[inline]
    pub fn y_to_row(&self, y: f32) -> u8 {
        let r = ((y - self.header_height + self.scroll_y_px) / self.row_height.max(1.0)).floor()
            as i32;
        r.clamp(0, STAFF_ROWS as i32 - 1) as u8
    }
}

/// Visual classification of a rendered sequencer event or grid cell.
#[derive(Clone, Debug, PartialEq)]
pub enum RenderEventKind {
    Note {
        note_id: u8,
        letter: String,
        accidental: String,
        instrument_key: String,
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
                    letter: letter.to_string(),
                    accidental: acc.to_string(),
                    instrument_key: ikey.to_string(),
                }
            }
        }
    }
}

/// A single unquantized GMSU event ready for Layer 1 rendering.
#[derive(Clone, Debug, PartialEq)]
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
#[derive(Clone, Debug, PartialEq)]
pub struct SequencerGridCell {
    pub row_y: u8,
    pub col: u32,
    pub kind: RenderEventKind,
    pub is_primary_selected: bool,
    pub is_multi_selected: bool,
}

/// Pure decoupled render snapshot passed to [`SequencerWgpuCallback`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SequencerRenderData {
    /// Sorted by `tick` ascending for binary-search viewport culling.
    pub gmsu_events: Vec<SequencerEventItem>,
    /// Disables binary-search early break while dragging notes out of order.
    pub is_dragging_move: bool,
    /// Non-empty cells in quantized GMSF mode.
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

        for (r, row_slice) in gmsf.grid.iter().enumerate().take(gmsf.rows.min(STAFF_ROWS)) {
            for (col, cell) in row_slice.iter().enumerate().take(gmsf.columns) {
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
                            kind: RenderEventKind::from_note_id(*nid, 0),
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

// ============================================================================
// GPU Vertex & Instance Structs (matching shaders.wgsl)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ViewportUniforms {
    viewport_info: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct UnitVertex {
    unit_pos: [f32; 2],
}

const UNIT_QUAD_VERTICES: [UnitVertex; 6] = [
    UnitVertex {
        unit_pos: [0.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 1.0],
    },
    UnitVertex {
        unit_pos: [0.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 1.0],
    },
    UnitVertex {
        unit_pos: [0.0, 1.0],
    },
];

/// LOD bitflags passed via `QuadInstance::flags`.
pub mod quad_flags {
    pub const TOP_BEVEL: u32 = 1 << 0;
    pub const VELOCITY_BAR: u32 = 1 << 1;
    pub const RESIZE_HANDLE: u32 = 1 << 2;
    pub const GEAR_GOLD_BEVEL: u32 = 1 << 3;
    pub const RESIZE_PRIMARY_SEL: u32 = 1 << 4;
    pub const RESIZE_MULTI_SEL: u32 = 1 << 5;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    pub rect: [f32; 4],
    pub fill_color: [f32; 4],
    pub outline_color: [f32; 4],
    /// `[border_w, vel_frac, unused, unused]`
    pub params: [f32; 4],
    pub flags: u32,
    pub _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct StippleInstance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    /// `0` = `gray25`, `1` = `gray50`
    pub stipple_mode: u32,
    pub _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct LineInstance {
    pub endpoints: [f32; 4],
    pub color: [f32; 4],
    /// `[width, dash_on, dash_off, unused]`
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PolyVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
}

/// CPU-side 4-layer primitive queues before GPU upload.
#[derive(Clone, Debug, Default)]
pub struct LayerPrimitives {
    pub quads: Vec<QuadInstance>,
    pub stipples: Vec<StippleInstance>,
    pub lines: Vec<LineInstance>,
    pub polys: Vec<PolyVertex>,
    pub texts: Vec<TextInstance>,
}

impl LayerPrimitives {
    fn clear(&mut self) {
        self.quads.clear();
        self.stipples.clear();
        self.lines.clear();
        self.polys.clear();
        self.texts.clear();
    }
}

/// 4 Z-order layer batch accumulator (`0`: Grid/Ruler, `1`: Notes/Cells, `2`: Overlays/Playhead, `3`: Sidebar).
#[derive(Clone, Debug, Default)]
pub struct SequencerBatch {
    pub layers: [LayerPrimitives; 4],
}

impl SequencerBatch {
    pub fn clear(&mut self) {
        for l in &mut self.layers {
            l.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_quad(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        fill_color: [f32; 4],
        outline_color: [f32; 4],
        border_w: f32,
        vel_frac: f32,
        flags: u32,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.layers[layer].quads.push(QuadInstance {
            rect: [x0, y0, x1, y1],
            fill_color,
            outline_color,
            params: [border_w, vel_frac, 0.0, 0.0],
            flags,
            _pad: [0; 3],
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_stipple(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        gray50: bool,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.layers[layer].stipples.push(StippleInstance {
            rect: [x0, y0, x1, y1],
            color,
            stipple_mode: u32::from(gray50),
            _pad: [0; 3],
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_line(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        width: f32,
        dash: Option<(f32, f32)>,
    ) {
        let (dash_on, dash_off) = dash.unwrap_or((0.0, 0.0));
        self.layers[layer].lines.push(LineInstance {
            endpoints: [x0, y0, x1, y1],
            color,
            params: [width.max(1.0), dash_on, dash_off, 0.0],
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_dashed_rect_outline(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        width: f32,
        dash: Option<(f32, f32)>,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.push_line(layer, x0, y0, x1, y0, color, width, dash);
        self.push_line(layer, x1, y0, x1, y1, color, width, dash);
        self.push_line(layer, x1, y1, x0, y1, color, width, dash);
        self.push_line(layer, x0, y1, x0, y0, color, width, dash);
    }

    fn push_triangle(
        &mut self,
        layer: usize,
        p0: [f32; 2],
        p1: [f32; 2],
        p2: [f32; 2],
        color: [f32; 4],
    ) {
        let polys = &mut self.layers[layer].polys;
        polys.push(PolyVertex { pos: p0, color });
        polys.push(PolyVertex { pos: p1, color });
        polys.push(PolyVertex { pos: p2, color });
    }
}

/// Populates all 4 Z-order layers for the given viewport size, camera state, data, and glyph atlas.
pub fn build_sequencer_batches(
    width_pt: f32,
    height_pt: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    out: &mut SequencerBatch,
) {
    out.clear();
    let w = width_pt.max(1.0);
    let h = height_pt.max(1.0);
    let lw = vp.sidebar_width;
    let hh = vp.header_height;
    let rh = vp.row_height;
    let grid_bottom = vp.grid_bottom();
    let p = vp.theme.palette();
    let dark_mode = vp.theme.is_dark();

    // ------------------------------------------------------------------------
    // Layer 0: Base Grid, Row Bands, Range Highlight, Columns & Ruler
    // ------------------------------------------------------------------------
    if h > grid_bottom {
        out.push_quad(
            0,
            0.0,
            grid_bottom,
            w,
            h,
            color32_to_rgba(p.bg, 1.0),
            [0.0; 4],
            0.0,
            0.0,
            0,
        );
        out.push_line(
            0,
            0.0,
            grid_bottom + 0.5,
            w,
            grid_bottom + 0.5,
            color32_to_rgba(p.bevel_mid, 1.0),
            1.0,
            None,
        );
    }

    let grid_cell_rgba = color32_to_rgba(p.grid_cell, 1.0);
    let octave_rgba = color32_to_rgba(p.octave_line, 1.0);
    for r in 0..STAFF_ROWS {
        let y0 = vp.row_to_y(r as u8);
        let y1 = y0 + rh;
        if y1 <= hh {
            continue;
        }
        let cy0 = y0.max(hh);
        let is_hover = vp.hover_row == Some(r as u8);
        let row_col = if is_hover {
            p.row_hover
        } else if r % 2 == 0 {
            p.row_even
        } else {
            p.row_odd
        };
        out.push_quad(
            0,
            lw,
            cy0,
            w,
            y1,
            color32_to_rgba(row_col, 1.0),
            grid_cell_rgba,
            1.0,
            0.0,
            0,
        );
        if r == 7 && y0 >= hh {
            out.push_line(0, lw, y0, w, y0, octave_rgba, 2.0, None);
        }
    }

    match vp.view_mode {
        SequencerViewMode::Gmsu => {
            draw_gmsu_layers(w, lw, hh, rh, grid_bottom, vp, data, dark_mode, atlas, out);
        }
        SequencerViewMode::Gmsf => {
            draw_gmsf_layers(w, lw, hh, rh, grid_bottom, vp, data, dark_mode, atlas, out);
        }
    }

    // ------------------------------------------------------------------------
    // Layer 2: Marquee Selection, Ghost Cursor & Playhead
    // ------------------------------------------------------------------------
    if let Some([mx0, my0, mx1, my1]) = vp.marquee_rect {
        let bx0 = mx0.min(mx1).max(lw);
        let bx1 = mx0.max(mx1).min(w);
        let by0 = my0.min(my1).max(hh);
        let by1 = my0.max(my1).min(grid_bottom);
        if bx1 > bx0 && by1 > by0 {
            out.push_stipple(
                2,
                bx0,
                by0,
                bx1,
                by1,
                color32_to_rgba(hex("#005577"), 1.0),
                false,
            );
            out.push_dashed_rect_outline(
                2,
                bx0,
                by0,
                bx1,
                by1,
                color32_to_rgba(hex("#00ffff"), 1.0),
                1.0,
                Some((3.0, 2.0)),
            );
        }
    }

    if let (Some(h_row), Some(h_col)) = (vp.hover_row, vp.hover_col) {
        if vp.playhead_unit.is_none() {
            let st = vp.step_ticks.max(1);
            let (hx0, hx1) = match vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let ht0 = vp.hover_tick.unwrap_or_else(|| h_col.saturating_mul(st));
                    let preview_dur = if vp.tool_mode == SequencerToolMode::Draw {
                        vp.draw_duration_ticks.max(1)
                    } else if vp.snap_step_ticks > 1 {
                        vp.snap_step_ticks
                    } else {
                        (st / 8).max(4)
                    };
                    let x0 = vp.tick_to_x(ht0 as f32);
                    let x1 = vp.tick_to_x(ht0.saturating_add(preview_dur) as f32).max(x0 + 4.0);
                    (x0, x1)
                }
                SequencerViewMode::Gmsf => {
                    let x0 = vp.col_to_x(h_col as f32);
                    (x0, x0 + vp.pixels_per_col)
                }
            };
            let hy0 = vp.row_to_y(h_row);
            let hy1 = hy0 + rh;
            if hx1 > lw && hx0 < w && hy1 > hh {
                let outline_col = match vp.tool_mode {
                    SequencerToolMode::Draw => hex("#ffff00"),
                    SequencerToolMode::Erase => hex("#ff5555"),
                    SequencerToolMode::Select => hex("#00ffff"),
                };
                out.push_dashed_rect_outline(
                    2,
                    hx0.max(lw),
                    hy0.max(hh),
                    hx1.min(w),
                    hy1,
                    color32_to_rgba(outline_col, 1.0),
                    1.0,
                    Some((2.0, 2.0)),
                );
            }
        }
    }

    if let Some(pu) = vp.playhead_unit {
        let px = match vp.view_mode {
            SequencerViewMode::Gmsu => vp.tick_to_x(pu),
            SequencerViewMode::Gmsf => vp.col_to_x(pu) + vp.pixels_per_col * 0.5,
        };
        if px >= lw && px <= w {
            let green = color32_to_rgba(hex("#00ff00"), 1.0);
            out.push_line(2, px, 0.0, px, grid_bottom, green, 2.0, None);
            out.push_triangle(2, [px - 6.0, 0.0], [px + 6.0, 0.0], [px, 10.0], green);
        }
    }

    // ------------------------------------------------------------------------
    // Layer 3: Sticky 152px Left Row Sidebar (3D Raised Key Rack)
    // ------------------------------------------------------------------------
    let sidebar_bg = color32_to_rgba(p.sidebar_bg, 1.0);
    let sidebar_hover = color32_to_rgba(p.sidebar_hover, 1.0);
    let bevel_light = color32_to_rgba(p.bevel_light, 1.0);
    let bevel_mid = color32_to_rgba(p.bevel_mid, 1.0);
    let bevel_dark = color32_to_rgba(p.bevel_dark, 1.0);
    let sidebar_text = color32_to_rgba(p.sidebar_text, 1.0);
    let sidebar_hover_text = color32_to_rgba(p.sidebar_hover_text, 1.0);

    out.push_quad(
        3,
        0.0,
        0.0,
        lw,
        grid_bottom.max(hh),
        sidebar_bg,
        bevel_mid,
        1.0,
        0.0,
        0,
    );

    let drum_order = if data.legacy_drums {
        DRUM_ROWS_LEGACY_BUGGY
    } else {
        DRUM_ROWS_FIXED
    };
    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let compact_sidebar = lw < 120.0;
    const SHORT_DRUMS: [&str; 7] = ["Kck", "Snr", "CHt", "OHt", "LTm", "HTm", "Crs"];

    for r in 0..STAFF_ROWS {
        let ry0 = vp.row_to_y(r as u8);
        let ry1 = ry0 + rh;
        if ry1 <= hh {
            continue;
        }
        let cy0 = ry0.max(hh);
        let y_mid = ry0 + rh * 0.5;
        let semi = NATURAL_PITCHES[r];
        let note_ltr = GT_ROW_NOTE_LETTERS[r];
        let is_upper_oct = r < 7;
        let is_hover_r = vp.hover_row == Some(r as u8);

        let d_tag = drum_order
            .iter()
            .position(|&dr| dr == r)
            .map(|idx| {
                if compact_sidebar {
                    format!(" {}", SHORT_DRUMS[idx])
                } else {
                    format!(" /{}", DRUM_NAMES[idx])
                }
            })
            .unwrap_or_default();

        let row_bg = if is_hover_r { sidebar_hover } else { sidebar_bg };
        out.push_quad(3, 1.0, cy0, lw - 1.0, ry1, row_bg, [0.0; 4], 0.0, 0.0, 0);
        if ry0 >= hh {
            out.push_line(3, 1.0, ry0 + 0.5, lw - 2.0, ry0 + 0.5, bevel_light, 1.0, None);
        }
        out.push_line(3, 1.5, cy0, 1.5, ry1 - 1.0, bevel_light, 1.0, None);
        out.push_line(
            3,
            1.0,
            ry1 - 0.5,
            lw - 1.0,
            ry1 - 0.5,
            if r == 6 { bevel_dark } else { bevel_mid },
            if r == 6 { 2.0 } else { 1.0 },
            None,
        );
        out.push_line(3, lw - 0.5, cy0, lw - 0.5, ry1, bevel_mid, 1.0, None);

        if y_mid >= hh + 4.0 && ry1 - cy0 >= 10.0 {
            let badge_x0 = if compact_sidebar { 3.0 } else { 6.0 };
            let badge_x1 = if compact_sidebar { 19.0 } else { 25.0 };
            let badge_h = (rh * 0.5 - 2.0).clamp(5.0, 9.0);
            let badge_bg = if is_upper_oct {
                if is_hover_r {
                    hex("#0033aa")
                } else {
                    hex("#001f66")
                }
            } else if is_hover_r {
                hex("#007777")
            } else {
                hex("#004d4d")
            };
            out.push_quad(
                3,
                badge_x0,
                (y_mid - badge_h).max(hh + 1.0),
                badge_x1,
                y_mid + badge_h,
                color32_to_rgba(badge_bg, 1.0),
                black,
                1.0,
                0.0,
                0,
            );
            atlas.layout_text(
                (badge_x0 + badge_x1) * 0.5,
                y_mid,
                note_ltr,
                TextStyle::mono_bold(if compact_sidebar { 7 } else { 8 }),
                TextAnchor::Center,
                white,
                &mut out.layers[3].texts,
            );

            let row_lbl = if compact_sidebar {
                format!("R{r:02}{d_tag}")
            } else {
                format!("R{r:02}(+{semi:2}st){d_tag}")
            };
            atlas.layout_text(
                if compact_sidebar { 22.0 } else { 30.0 },
                y_mid,
                &row_lbl,
                if is_hover_r {
                    TextStyle::mono_bold(if compact_sidebar { 7 } else { 8 })
                } else {
                    TextStyle::mono(if compact_sidebar { 7 } else { 8 })
                },
                TextAnchor::W,
                if is_hover_r {
                    sidebar_hover_text
                } else {
                    sidebar_text
                },
                &mut out.layers[3].texts,
            );
        }
    }

    // Sticky top-left corner header drawn last so scrolled rows never overlap it.
    out.push_quad(3, 0.0, 0.0, lw, hh, sidebar_bg, bevel_mid, 1.0, 0.0, 0);
    out.push_line(3, 0.0, 0.5, lw - 1.0, 0.5, bevel_light, 1.0, None);
    out.push_line(3, 0.5, 0.0, 0.5, hh - 1.0, bevel_light, 1.0, None);
    out.push_line(3, 0.0, hh - 0.5, lw, hh - 0.5, bevel_dark, 1.0, None);
    let header_lbl = if lw < 76.0 {
        "Key"
    } else if compact_sidebar {
        "Pitch / Drum"
    } else {
        "Pitch / Drum [Click]"
    };
    atlas.layout_text(
        lw * 0.5,
        hh * 0.5,
        header_lbl,
        TextStyle::sans_bold(8),
        TextAnchor::Center,
        sidebar_text,
        &mut out.layers[3].texts,
    );

    // Optional GPU Telemetry HUD Pill (Layer 3)
    if vp.show_gpu_hud {
        let mut hud_txt = format!(
            "GPU: {:4.0} FPS | {:4.2}ms | {}",
            data.telemetry_fps,
            data.telemetry_frame_ms,
            data.adapter_name.chars().take(24).collect::<String>()
        );
        let hud_style = TextStyle::mono(8);
        let (mut tw, _) = atlas.measure_text(&hud_txt, hud_style);
        let max_pill_w = (w - lw - 16.0).max(40.0);
        let max_text_w = (max_pill_w - 16.0).max(20.0);
        if tw > max_text_w {
            while hud_txt.chars().count() > 4 {
                hud_txt.pop();
                let candidate = format!("{hud_txt}...");
                let (cw, _) = atlas.measure_text(&candidate, hud_style);
                if cw <= max_text_w {
                    hud_txt = candidate;
                    tw = cw;
                    break;
                }
            }
        }
        let hud_w = (tw + 16.0).min(max_pill_w);
        let hud_h = 22.0;
        let x0 = (w - hud_w - 12.0).max(lw + 4.0);
        let y0 = 8.0;
        let x1 = (w - 12.0).max(x0 + 20.0);
        let y1 = y0 + hud_h;
        let hud_fg = color32_to_rgba(p.accent_fg, 1.0);
        out.push_quad(
            3,
            x0,
            y0,
            x1,
            y1,
            [0.05, 0.08, 0.12, 0.88],
            hud_fg,
            1.0,
            0.0,
            0,
        );
        atlas.layout_text(
            x0 + 8.0,
            y0 + hud_h * 0.5,
            &hud_txt,
            hud_style,
            TextAnchor::W,
            hud_fg,
            &mut out.layers[3].texts,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsu_layers(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    dark_mode: bool,
    atlas: &mut GlyphAtlas,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();
    let st = vp.step_ticks.max(1);
    let start_t = vp.x_to_tick(lw).clamp(0, u32::MAX as i64) as u32;
    let end_t = vp.x_to_tick(w).clamp(0, u32::MAX as i64) as u32;
    let (page_start_col, page_end_col) = vp.page_col_bounds();
    let page_start_t = page_start_col.saturating_mul(st);
    let page_end_t = page_end_col.saturating_mul(st);
    let render_start_t = if vp.page_mode_100 {
        start_t.max(page_start_t)
    } else {
        start_t
    };
    let render_end_t = if vp.page_mode_100 {
        end_t.min(page_end_t)
    } else {
        end_t
    };
    let end_limit = (render_end_t as u64).saturating_add(st as u64);

    // Range Highlight
    let (st_t, en_t) = if data.range_start_tick <= data.range_end_tick {
        (data.range_start_tick, data.range_end_tick)
    } else {
        (data.range_end_tick, data.range_start_tick)
    };
    let rx0 = vp.tick_to_x(st_t as f32).max(lw);
    let rx1 = vp.tick_to_x(en_t as f32).min(w);
    if rx1 > rx0 {
        out.push_stipple(
            0,
            rx0,
            hh,
            rx1,
            grid_bottom,
            color32_to_rgba(hex("#00384d"), 1.0),
            false,
        );
        let cyan = color32_to_rgba(hex("#00ffff"), 1.0);
        out.push_line(0, rx0, hh, rx0, grid_bottom, cyan, 1.0, Some((4.0, 2.0)));
        out.push_line(0, rx1, hh, rx1, grid_bottom, cyan, 1.0, Some((4.0, 2.0)));
    }

    // Sub-step snap division lines
    let snap_q = vp.snap_step_ticks;
    if snap_q > 1 && snap_q < st && (snap_q as f32 * vp.pixels_per_tick) >= 6.0 {
        let mut sub_t = ((render_start_t / snap_q) as u64) * (snap_q as u64);
        let st_u64 = st as u64;
        let snap_u64 = snap_q as u64;
        let sub_col = color32_to_rgba(
            if dark_mode {
                hex("#182436")
            } else {
                hex("#d4d0c8")
            },
            1.0,
        );
        while sub_t <= end_limit {
            if !sub_t.is_multiple_of(st_u64) {
                let sx = vp.tick_to_x(sub_t as f32);
                if sx > lw && sx < w {
                    out.push_line(0, sx, hh, sx, grid_bottom, sub_col, 1.0, Some((1.0, 3.0)));
                }
            }
            sub_t = sub_t.saturating_add(snap_u64);
        }
    }

    // Ruler background & bevel
    out.push_quad(
        0,
        lw,
        0.0,
        w,
        hh,
        color32_to_rgba(p.ruler_bg, 1.0),
        color32_to_rgba(p.bevel_mid, 1.0),
        1.0,
        0.0,
        0,
    );
    out.push_line(
        0,
        lw,
        0.5,
        w,
        0.5,
        color32_to_rgba(p.bevel_light, 1.0),
        1.0,
        None,
    );
    out.push_line(
        0,
        lw,
        hh - 0.5,
        w,
        hh - 0.5,
        color32_to_rgba(p.bevel_dark, 1.0),
        1.0,
        None,
    );

    let st_u64 = st as u64;
    let first_step = ((render_start_t / st) as u64) * st_u64;
    let px_per_step = st as f32 * vp.pixels_per_tick;
    let stride: u64 = if px_per_step >= 5.0 {
        1
    } else if px_per_step >= 2.0 {
        4
    } else {
        16
    };

    let page_sz_u64 = vp.page_size_cols.max(1) as u64;
    let mut step_idx = first_step / st_u64;
    let mut curr_t = first_step;
    let mut last_col_right_x = -9999.0f32;
    let mut last_tick_right_x = -9999.0f32;
    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);
    let ruler_tick = color32_to_rgba(p.ruler_tick, 1.0);

    while curr_t <= end_limit {
        if step_idx.is_multiple_of(stride) {
            let x = vp.tick_to_x(curr_t as f32);
            let is_beat = step_idx.is_multiple_of(4);
            let is_bar = step_idx.is_multiple_of(16);
            let is_100_boundary = step_idx > 0 && step_idx.is_multiple_of(page_sz_u64);
            let line_col = if is_100_boundary {
                amber
            } else if is_bar {
                color32_to_rgba(p.grid_bar, 1.0)
            } else if is_beat {
                color32_to_rgba(p.grid_beat, 1.0)
            } else {
                color32_to_rgba(p.grid_cell, 1.0)
            };
            out.push_line(
                0,
                x,
                hh,
                x,
                grid_bottom,
                line_col,
                if is_100_boundary { 2.0 } else { 1.0 },
                None,
            );
            let tick_h = if is_bar {
                8.0
            } else if is_beat {
                5.0
            } else {
                3.0
            };
            out.push_line(
                0,
                x,
                hh - tick_h,
                x,
                hh - 1.0,
                ruler_tick,
                if is_bar { 2.0 } else { 1.0 },
                None,
            );

            let note_num_1 = step_idx.saturating_add(1);
            if is_bar || (is_beat && px_per_step >= 16.0) {
                let col_lbl = format!("C{note_num_1}");
                let style = if is_bar {
                    TextStyle::mono_bold(8)
                } else {
                    TextStyle::mono(8)
                };
                let (est_w, _) = atlas.measure_text(&col_lbl, style);
                if x + 2.0 >= last_col_right_x && (x + 2.0 + est_w <= x + px_per_step - 1.0 || is_bar)
                {
                    let fg = if is_100_boundary {
                        color32_to_rgba(p.compact_fg, 1.0)
                    } else if is_bar {
                        color32_to_rgba(p.ruler_bar_fg, 1.0)
                    } else {
                        color32_to_rgba(p.ruler_beat_fg, 1.0)
                    };
                    atlas.layout_text(
                        x + 2.0,
                        8.0,
                        &col_lbl,
                        style,
                        TextAnchor::W,
                        fg,
                        &mut out.layers[0].texts,
                    );
                    last_col_right_x = x + 2.0 + est_w + 4.0;
                }
            } else if px_per_step >= 24.0 && curr_t < (render_end_t as u64) {
                let sub_lbl = format!("{note_num_1}");
                let style = TextStyle::mono(7);
                let (est_w, _) = atlas.measure_text(&sub_lbl, style);
                if x + 2.0 >= last_col_right_x && (x + 2.0 + est_w <= x + px_per_step - 1.0) {
                    atlas.layout_text(
                        x + 2.0,
                        8.0,
                        &sub_lbl,
                        style,
                        TextAnchor::W,
                        color32_to_rgba(p.ruler_sub_fg, 1.0),
                        &mut out.layers[0].texts,
                    );
                    last_col_right_x = x + 2.0 + est_w + 3.0;
                }
            }

            if is_bar || (is_beat && px_per_step >= 20.0) {
                let tick_lbl = format!("t={curr_t}");
                let style = TextStyle::mono(7);
                let (est_tw, _) = atlas.measure_text(&tick_lbl, style);
                let beat_span_px = (if is_beat { 4.0 } else { 16.0 }) * px_per_step;
                if x + 2.0 >= last_tick_right_x && (is_bar || est_tw + 6.0 <= beat_span_px) {
                    let fg = if is_100_boundary {
                        amber
                    } else {
                        color32_to_rgba(p.ruler_sub_fg, 1.0)
                    };
                    atlas.layout_text(
                        x + 2.0,
                        20.0,
                        &tick_lbl,
                        style,
                        TextAnchor::W,
                        fg,
                        &mut out.layers[0].texts,
                    );
                    last_tick_right_x = x + 2.0 + est_tw + 6.0;
                }
            }
        }
        curr_t = curr_t.saturating_add(st_u64);
        step_idx = step_idx.saturating_add(1);
    }

    // Layer 2 Overlays: Page-100 Curtain, Song End & World Limit
    if vp.page_mode_100 {
        let px_end = vp.tick_to_x(page_end_t as f32);
        if px_end >= lw && px_end < w {
            out.push_stipple(
                2,
                px_end,
                hh,
                w,
                grid_bottom,
                color32_to_rgba(hex("#050505"), 1.0),
                true,
            );
            out.push_line(
                2,
                px_end,
                0.0,
                px_end,
                grid_bottom,
                amber,
                2.0,
                Some((4.0, 2.0)),
            );
            let lbl = format!(
                "End of Page {} (Steps {}..{})",
                vp.current_page + 1,
                page_start_col + 1,
                page_end_col
            );
            let fg = color32_to_rgba(p.compact_fg, 1.0);
            atlas.layout_text(
                px_end + 6.0,
                hh * 0.5 - 2.0,
                &lbl,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }

    let tot_cols = data.total_project_cols;
    let track_end_tick = (tot_cols as u64).saturating_mul(st_u64);
    if track_end_tick >= (render_start_t as u64) && track_end_tick <= end_limit {
        let ex = vp.tick_to_x(track_end_tick as f32);
        if ex >= lw && ex <= w {
            let song_end_col = color32_to_rgba(hex("#00ff88"), 1.0);
            out.push_line(
                2,
                ex,
                0.0,
                ex,
                grid_bottom,
                song_end_col,
                2.0,
                Some((4.0, 2.0)),
            );
            let fg = color32_to_rgba(p.ok_fg, 1.0);
            let lbl = format!("Song End ({tot_cols} Steps) — Draw here or +Step to extend");
            atlas.layout_text(
                ex + 4.0,
                hh - 10.0,
                &lbl,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }

    let w_lim_cols = data.world_limit_cols.max(1);
    let limit_tick = (w_lim_cols as u64).saturating_mul(st_u64);
    if limit_tick >= (render_start_t as u64) && limit_tick <= (render_end_t as u64) {
        let lx = vp.tick_to_x(limit_tick as f32);
        if lx >= lw && lx <= w {
            out.push_line(
                2,
                lx,
                0.0,
                lx,
                grid_bottom,
                color32_to_rgba(hex("#ff3333"), 1.0),
                2.0,
                Some((6.0, 3.0)),
            );
            let fg = color32_to_rgba(p.danger_fg, 1.0);
            let lbl = format!("{w_lim_cols}-Step World Limit");
            atlas.layout_text(
                lx + 4.0,
                10.0,
                &lbl,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }

    // Layer 1: Sequencer Notes, AudioGears & Repeat Cells
    let ev_list = &data.gmsu_events;
    let cutoff_t: u64 = if vp.page_mode_100 {
        page_end_t as u64
    } else {
        (render_end_t as u64).saturating_add(1)
    };
    let max_dur = if data.project_max_dur > 0 {
        data.project_max_dur
    } else {
        ev_list.iter().map(|e| e.duration_ticks).max().unwrap_or(0)
    };
    let start_search_t = render_start_t.saturating_sub(max_dur);
    let start_idx = if data.is_dragging_move {
        0
    } else {
        ev_list.partition_point(|e| e.tick < start_search_t)
    };

    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let cyan = [0.0, 1.0, 1.0, 1.0];
    let yellow = [1.0, 1.0, 0.0, 1.0];
    let gold = color32_to_rgba(hex("#ffcc00"), 1.0);

    struct VisibleGmsu<'a> {
        ev: &'a SequencerEventItem,
        x0: f32,
        x1: f32,
        y0: f32,
        y1: f32,
        raw_y0: f32,
    }

    let mut visible: Vec<VisibleGmsu<'_>> = Vec::new();
    for ev in &ev_list[start_idx..] {
        if (ev.tick as u64) >= cutoff_t {
            if data.is_dragging_move {
                continue;
            } else {
                break;
            }
        }
        let ev_end_t = ev.tick.saturating_add(ev.duration_ticks.max(1));
        if ev_end_t < render_start_t {
            continue;
        }
        let x0 = vp.tick_to_x(ev.tick as f32) + 1.0;
        let x1 = match ev.kind {
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                (vp.tick_to_x(ev_end_t as f32) - 1.0).max(x0 + 16.0)
            }
            _ => (vp.tick_to_x(ev_end_t as f32) - 1.0).max(x0 + 5.0),
        };
        let raw_y0 = vp.row_to_y(ev.row_y) + 1.0;
        let y1 = raw_y0 + rh - 2.0;
        if y1 <= hh + 1.0 {
            continue;
        }
        let y0 = raw_y0.max(hh);
        visible.push(VisibleGmsu {
            ev,
            x0,
            x1,
            y0,
            y1,
            raw_y0,
        });
    }

    let hovered_idx = vp.hover_local_pos.and_then(|[hx, hy]| {
        visible
            .iter()
            .enumerate()
            .rev()
            .find(|(_, item)| hx >= item.x0 && hx <= item.x1 && hy >= item.y0 && hy <= item.y1)
            .map(|(i, _)| i)
    });

    // O(N) per-row backward sweep to compute unoccluded horizontal spans against later notes.
    let mut row_stacks: [Vec<(f32, f32)>; STAFF_ROWS] = Default::default();
    let mut vis_spans = vec![(0.0f32, 0.0f32); visible.len()];
    for (idx, item) in visible.iter().enumerate().rev() {
        let r = item.ev.row_y as usize;
        if r >= STAFF_ROWS {
            vis_spans[idx] = (item.x0, item.x1);
            continue;
        }
        let stack = &mut row_stacks[r];
        let mut vis_x0 = item.x0;
        let mut vis_x1 = item.x1;

        if stack.last().is_none_or(|&(s, _)| item.x0 <= s) {
            if let Some(&(s0, e0)) = stack.last() {
                if s0 <= item.x0 {
                    vis_x0 = vis_x0.max(e0);
                    if stack.len() >= 2 {
                        let (s1, _) = stack[stack.len() - 2];
                        vis_x1 = vis_x1.min(s1);
                    }
                } else {
                    vis_x1 = vis_x1.min(s0);
                }
            }
            let mut merged_end = item.x1;
            while let Some(&(ts, te)) = stack.last() {
                if ts <= merged_end {
                    merged_end = merged_end.max(te);
                    stack.pop();
                } else {
                    break;
                }
            }
            stack.push((item.x0, merged_end));
        } else {
            for &(s, e) in stack.iter().rev() {
                if e <= vis_x0 {
                    continue;
                }
                if s <= vis_x0 {
                    vis_x0 = vis_x0.max(e);
                } else {
                    vis_x1 = vis_x1.min(s);
                    break;
                }
            }
            let mut ns = item.x0;
            let mut ne = item.x1;
            let mut next = Vec::with_capacity(stack.len() + 1);
            let mut inserted = false;
            for &(s, e) in stack.iter() {
                if e < ns {
                    if !inserted {
                        next.push((ns, ne));
                        inserted = true;
                    }
                    next.push((s, e));
                } else if s > ne {
                    next.push((s, e));
                } else {
                    ns = ns.min(s);
                    ne = ne.max(e);
                }
            }
            if !inserted {
                next.push((ns, ne));
            }
            *stack = next;
        }
        vis_spans[idx] = (vis_x0, vis_x1);
    }

    for (idx, item) in visible.iter().enumerate() {
        let ev = item.ev;
        let x0 = item.x0;
        let x1 = item.x1;
        let y0 = item.y0;
        let y1 = item.y1;
        let raw_y0 = item.raw_y0;
        let cell_w = x1 - x0;
        let show_row_text = (raw_y0 + y1) * 0.5 >= hh + 2.0;

        let (vis_x0, vis_x1) = vis_spans[idx];
        let vis_w = (vis_x1 - vis_x0).max(0.0);
        let is_hovered = hovered_idx == Some(idx);

        let is_sel = ev.is_primary_selected || ev.is_multi_selected;
        let outline_col = if ev.is_primary_selected {
            white
        } else if ev.is_multi_selected {
            cyan
        } else {
            black
        };
        let outline_w = if is_sel { 2.0 } else { 1.0 };

        // Yellow delta_tick tether from nearest step grid
        let nearest_grid_t = ((ev.tick as f64 / st as f64).round() as i64) * st as i64;
        let dt = ev.tick as i64 - nearest_grid_t;
        if dt != 0 && dt.unsigned_abs() < st as u64 && cell_w >= 10.0 {
            let gx = vp.tick_to_x(nearest_grid_t as f32);
            let ym = (y0 + y1) * 0.5;
            out.push_line(1, gx, ym, x0, ym, yellow, 1.0, Some((2.0, 2.0)));
        }

        match &ev.kind {
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                let is_start = matches!(ev.kind, RenderEventKind::RepeatStart);
                let rep_col = color32_to_rgba(
                    if is_start {
                        hex("#00c000")
                    } else {
                        hex("#e00040")
                    },
                    1.0,
                );
                let sym = if is_start { "|:" } else { ":|" };
                let flags = if cell_w >= 8.0 {
                    quad_flags::TOP_BEVEL
                } else {
                    0
                };
                out.push_quad(
                    1,
                    x0,
                    y0,
                    x1,
                    y1,
                    rep_col,
                    outline_col,
                    outline_w,
                    0.0,
                    flags,
                );
                if show_row_text {
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(sym, style);
                    if tw + 3.0 <= vis_w {
                        atlas.layout_text(
                            (vis_x0 + vis_x1) * 0.5,
                            (y0 + y1) * 0.5,
                            sym,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        let pad = 4.0;
                        let pill_w = (tw + pad * 2.0).max(cell_w);
                        let px0 = vis_x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(2, px0, y0, px1, y1, rep_col, white, 1.5, 0.0, quad_flags::TOP_BEVEL);
                        atlas.layout_text(
                            (px0 + px1) * 0.5,
                            (y0 + y1) * 0.5,
                            sym,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[2].texts,
                        );
                    }
                }
            }
            RenderEventKind::AudioGear { slot_count } => {
                let mut flags = quad_flags::GEAR_GOLD_BEVEL;
                if cell_w >= 8.0 {
                    flags |= quad_flags::TOP_BEVEL;
                }
                out.push_quad(1, x0, y0, x1, y1, gold, outline_col, outline_w, 0.0, flags);
                if show_row_text {
                    let full_lbl = format!("@Gear({slot_count}) {}%", ev.vol_pct);
                    let short_lbl = format!("@{slot_count}");
                    let style = TextStyle::mono_bold(7);
                    let (full_w, _) = atlas.measure_text(&full_lbl, style);
                    let (short_w, _) = atlas.measure_text(&short_lbl, style);

                    if full_w + 6.0 <= vis_w {
                        atlas.layout_text(
                            vis_x0 + 3.0,
                            (y0 + y1) * 0.5,
                            &full_lbl,
                            style,
                            TextAnchor::W,
                            black,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        let pad = 5.0;
                        let pill_w = (full_w + pad * 2.0).max(cell_w);
                        let px0 = vis_x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(2, px0, y0, px1, y1, gold, white, 1.5, 0.0, flags);
                        atlas.layout_text(
                            px0 + pad,
                            (y0 + y1) * 0.5,
                            &full_lbl,
                            style,
                            TextAnchor::W,
                            black,
                            &mut out.layers[2].texts,
                        );
                    } else if short_w + 4.0 <= vis_w {
                        atlas.layout_text(
                            (vis_x0 + vis_x1) * 0.5,
                            (y0 + y1) * 0.5,
                            &short_lbl,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[1].texts,
                        );
                    }
                }
            }
            RenderEventKind::Note {
                note_id,
                letter,
                accidental,
                instrument_key,
            } => {
                let fill_col = instrument_rgba(instrument_key, 1.0);
                let mut flags = 0u32;
                if cell_w >= 8.0 {
                    flags |= quad_flags::TOP_BEVEL;
                }
                if cell_w >= 12.0 {
                    flags |= quad_flags::VELOCITY_BAR;
                }
                if cell_w >= 14.0 {
                    flags |= quad_flags::RESIZE_HANDLE;
                    if ev.is_primary_selected || ev.is_multi_selected {
                        flags |= quad_flags::RESIZE_PRIMARY_SEL;
                    }
                }
                let vel_frac = (ev.vol_pct as f32 / 100.0).clamp(0.0, 1.0);
                out.push_quad(
                    1,
                    x0,
                    y0,
                    x1,
                    y1,
                    fill_col,
                    outline_col,
                    outline_w,
                    vel_frac,
                    flags,
                );
                if show_row_text {
                    let dt_str = if dt != 0 {
                        format!("{dt:+}t")
                    } else {
                        String::new()
                    };
                    let dur_str = if ev.duration_ticks != st {
                        let col_len = ev.duration_ticks as f32 / st as f32;
                        if col_len >= 0.25 {
                            let num = format!("{:.2}", col_len);
                            let trimmed = num.trim_end_matches('0').trim_end_matches('.');
                            format!(" {trimmed}c")
                        } else {
                            format!(" {}t", ev.duration_ticks)
                        }
                    } else {
                        String::new()
                    };

                    let full_lbl = format!("{letter}{accidental}[{note_id}]{dt_str}{dur_str}");
                    let med_lbl = if !dur_str.is_empty() {
                        Some(format!("{letter}{accidental}{dur_str}"))
                    } else {
                        None
                    };
                    let short_lbl = format!("{letter}{accidental}");

                    let style_lg = TextStyle::mono_bold(8);
                    let style_sm = TextStyle::mono_bold(7);
                    let (full_w, _) = atlas.measure_text(&full_lbl, style_lg);

                    let full_fits = full_w + 6.0 <= vis_w;
                    let needs_popout = is_hovered && !full_fits;

                    if needs_popout {
                        let pad = 5.0;
                        let pill_w = (full_w + pad * 2.0).max(vis_w);
                        let px0 = vis_x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(
                            2,
                            px0,
                            y0,
                            px1,
                            y1,
                            fill_col,
                            white,
                            1.5,
                            vel_frac,
                            quad_flags::TOP_BEVEL | quad_flags::VELOCITY_BAR,
                        );
                        atlas.layout_text(
                            px0 + pad,
                            (y0 + y1) * 0.5 - 1.0,
                            &full_lbl,
                            style_lg,
                            TextAnchor::W,
                            white,
                            &mut out.layers[2].texts,
                        );
                    } else {
                        // Pick the longest label variant that strictly fits inside the unoccluded box.
                        let chosen: Option<(&str, TextStyle, f32)> = if full_fits {
                            Some((&full_lbl, style_lg, full_w))
                        } else if let Some(ref med) = med_lbl {
                            let (mw, _) = atlas.measure_text(med, style_lg);
                            if mw + 6.0 <= vis_w {
                                Some((med.as_str(), style_lg, mw))
                            } else {
                                let (sw, _) = atlas.measure_text(&short_lbl, style_lg);
                                if sw + 4.0 <= vis_w {
                                    Some((&short_lbl, style_lg, sw))
                                } else {
                                    let (lw_txt, _) = atlas.measure_text(letter, style_sm);
                                    if lw_txt + 3.0 <= vis_w {
                                        Some((letter.as_str(), style_sm, lw_txt))
                                    } else {
                                        None
                                    }
                                }
                            }
                        } else {
                            let (sw, _) = atlas.measure_text(&short_lbl, style_lg);
                            if sw + 4.0 <= vis_w {
                                Some((&short_lbl, style_lg, sw))
                            } else {
                                let (lw_txt, _) = atlas.measure_text(letter, style_sm);
                                if lw_txt + 3.0 <= vis_w {
                                    Some((letter.as_str(), style_sm, lw_txt))
                                } else {
                                    None
                                }
                            }
                        };

                        if let Some((txt_lbl, style, tw)) = chosen {
                            let left_align = vis_w >= 38.0 && tw + 6.0 <= vis_w;
                            let (tx, anchor) = if left_align {
                                (vis_x0 + 3.0, TextAnchor::W)
                            } else {
                                ((vis_x0 + vis_x1) * 0.5, TextAnchor::Center)
                            };
                            atlas.layout_text(
                                tx,
                                (y0 + y1) * 0.5 - 1.0,
                                txt_lbl,
                                style,
                                anchor,
                                white,
                                &mut out.layers[1].texts,
                            );
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsf_layers(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    _dark_mode: bool,
    atlas: &mut GlyphAtlas,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();

    // Range Highlight
    let (st_c, en_c) = if data.range_start_col <= data.range_end_col {
        (data.range_start_col, data.range_end_col)
    } else {
        (data.range_end_col, data.range_start_col)
    };
    let rx0 = vp.col_to_x(st_c as f32).max(lw);
    let rx1 = vp.col_to_x(en_c as f32).min(w);
    if rx1 > rx0 {
        out.push_stipple(
            0,
            rx0,
            hh,
            rx1,
            grid_bottom,
            color32_to_rgba(hex("#00384d"), 1.0),
            false,
        );
        let cyan = color32_to_rgba(hex("#00ffff"), 1.0);
        out.push_line(0, rx0, hh, rx0, grid_bottom, cyan, 1.0, Some((4.0, 2.0)));
        out.push_line(0, rx1, hh, rx1, grid_bottom, cyan, 1.0, Some((4.0, 2.0)));
    }

    let (page_start_col, page_end_col) = vp.page_col_bounds();
    let page_sz = vp.page_size_cols.max(1);
    let start_c_raw = vp.x_to_col(lw);
    let vis_end_c = vp.x_to_col(w).saturating_add(1);
    let start_c = if vp.page_mode_100 {
        start_c_raw.max(page_start_col)
    } else {
        start_c_raw
    };
    let end_c = if vp.page_mode_100 {
        vis_end_c.min(page_end_col.saturating_sub(1))
    } else {
        vis_end_c.min(data.gmsf_total_cols.saturating_sub(1))
    };

    // Ruler Header
    out.push_quad(
        0,
        lw,
        0.0,
        w,
        hh,
        color32_to_rgba(p.ruler_bg, 1.0),
        color32_to_rgba(p.bevel_mid, 1.0),
        1.0,
        0.0,
        0,
    );
    out.push_line(
        0,
        lw,
        0.5,
        w,
        0.5,
        color32_to_rgba(p.bevel_light, 1.0),
        1.0,
        None,
    );
    out.push_line(
        0,
        lw,
        hh - 0.5,
        w,
        hh - 0.5,
        color32_to_rgba(p.bevel_dark, 1.0),
        1.0,
        None,
    );

    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);
    let ruler_tick = color32_to_rgba(p.ruler_tick, 1.0);
    let mut last_gmsf_lbl_x = -9999.0f32;

    if data.gmsf_total_cols > 0 && start_c <= end_c {
        for col_idx in start_c..=end_c {
            let x0 = vp.col_to_x(col_idx as f32);
            let is_beat = col_idx % 4 == 0;
            let is_bar = col_idx % 16 == 0;
            let is_100_boundary = col_idx > 0 && col_idx % page_sz == 0;

            let line_col = if is_100_boundary {
                amber
            } else if is_bar {
                color32_to_rgba(p.grid_bar, 1.0)
            } else if is_beat {
                color32_to_rgba(p.grid_beat, 1.0)
            } else {
                color32_to_rgba(p.grid_cell, 1.0)
            };
            out.push_line(
                0,
                x0,
                hh,
                x0,
                grid_bottom,
                line_col,
                if is_100_boundary { 2.0 } else { 1.0 },
                None,
            );
            let tick_h = if is_bar {
                10.0
            } else if is_beat {
                7.0
            } else {
                4.0
            };
            out.push_line(
                0,
                x0,
                hh - tick_h,
                x0,
                hh - 1.0,
                ruler_tick,
                if is_bar { 2.0 } else { 1.0 },
                None,
            );

            let note_num_1 = (col_idx as u64).saturating_add(1);
            let local_num_1 = (col_idx % page_sz) + 1;
            if vp.pixels_per_col >= 24.0 {
                let lbl_txt = if is_beat || vp.pixels_per_col >= 32.0 {
                    format!("C{note_num_1}")
                } else {
                    format!("{note_num_1}")
                };
                let style = TextStyle::mono(8);
                let (est_w, _) = atlas.measure_text(&lbl_txt, style);
                let lbl_col = if is_bar {
                    color32_to_rgba(p.ruler_bar_fg, 1.0)
                } else if is_beat {
                    color32_to_rgba(p.ruler_beat_fg, 1.0)
                } else {
                    color32_to_rgba(p.ruler_sub_fg, 1.0)
                };
                if x0 + 2.0 >= last_gmsf_lbl_x && (is_bar || est_w + 2.0 <= vp.pixels_per_col) {
                    if vp.page_mode_100 && vp.current_page > 0 {
                        atlas.layout_text(
                            x0 + 2.0,
                            9.0,
                            &lbl_txt,
                            if is_beat {
                                TextStyle::mono_bold(7)
                            } else {
                                TextStyle::mono(7)
                            },
                            TextAnchor::W,
                            lbl_col,
                            &mut out.layers[0].texts,
                        );
                        let local_lbl = format!("#{local_num_1}");
                        atlas.layout_text(
                            x0 + 2.0,
                            21.0,
                            &local_lbl,
                            TextStyle::mono(7),
                            TextAnchor::W,
                            if is_beat {
                                amber
                            } else {
                                color32_to_rgba(p.ruler_sub_fg, 1.0)
                            },
                            &mut out.layers[0].texts,
                        );
                    } else {
                        atlas.layout_text(
                            x0 + 2.0,
                            hh * 0.5 - 2.0,
                            &lbl_txt,
                            if is_bar {
                                TextStyle::mono_bold(8)
                            } else {
                                TextStyle::mono(8)
                            },
                            TextAnchor::W,
                            lbl_col,
                            &mut out.layers[0].texts,
                        );
                    }
                    last_gmsf_lbl_x = x0 + 2.0 + est_w + 3.0;
                }
            } else if is_bar || (is_beat && vp.pixels_per_col >= 18.0) {
                let lbl_txt = format!("C{note_num_1}");
                let style = TextStyle::mono(8);
                let (est_w, _) = atlas.measure_text(&lbl_txt, style);
                if x0 + 2.0 >= last_gmsf_lbl_x {
                    atlas.layout_text(
                        x0 + 2.0,
                        hh * 0.5 - 2.0,
                        &lbl_txt,
                        style,
                        TextAnchor::W,
                        color32_to_rgba(p.ruler_beat_fg, 1.0),
                        &mut out.layers[0].texts,
                    );
                    last_gmsf_lbl_x = x0 + 2.0 + est_w + 4.0;
                }
            }
        }
    }

    // Layer 1: GMSF Cells
    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let cyan = [0.0, 1.0, 1.0, 1.0];
    let gold = color32_to_rgba(hex("#ffcc00"), 1.0);

    if let Some((er, ec)) = data.selected_empty_gmsf_cell {
        if data.gmsf_total_cols > 0 && ec >= start_c && ec <= end_c && ec < data.gmsf_total_cols {
            let x0 = vp.col_to_x(ec as f32) + 1.0;
            let x1 = x0 + vp.pixels_per_col - 2.0;
            let raw_y0 = vp.row_to_y(er) + 1.0;
            let y1 = raw_y0 + rh - 2.0;
            if y1 > hh + 1.0 {
                out.push_quad(1, x0, raw_y0.max(hh), x1, y1, [0.0; 4], cyan, 2.0, 0.0, 0);
            }
        }
    }

    for cell in &data.gmsf_cells {
        if cell.col < start_c || cell.col > end_c || cell.col >= data.gmsf_total_cols {
            continue;
        }
        let x0 = vp.col_to_x(cell.col as f32) + 1.0;
        let x1 = x0 + vp.pixels_per_col - 2.0;
        let raw_y0 = vp.row_to_y(cell.row_y) + 1.0;
        let y1 = raw_y0 + rh - 2.0;
        if y1 <= hh + 1.0 {
            continue;
        }
        let y0 = raw_y0.max(hh);
        let show_row_text = (raw_y0 + y1) * 0.5 >= hh + 2.0;
        let cell_w = x1 - x0;
        let is_sel = cell.is_primary_selected || cell.is_multi_selected;
        let out_col = if cell.is_primary_selected {
            white
        } else if cell.is_multi_selected {
            cyan
        } else {
            black
        };
        let out_w = if is_sel { 2.0 } else { 1.0 };

        let mut flags = 0u32;
        if cell_w >= 8.0 {
            flags |= quad_flags::TOP_BEVEL;
        }
        if is_sel && cell_w >= 10.0 {
            flags |= quad_flags::RESIZE_HANDLE;
            if cell.is_primary_selected {
                flags |= quad_flags::RESIZE_PRIMARY_SEL;
            } else {
                flags |= quad_flags::RESIZE_MULTI_SEL;
            }
        }

        let is_hovered = vp.hover_local_pos.is_some_and(|[hx, hy]| {
            hx >= x0 && hx <= x1 && hy >= y0 && hy <= y1
        });

        match &cell.kind {
            RenderEventKind::AudioGear { slot_count } => {
                flags |= quad_flags::GEAR_GOLD_BEVEL;
                out.push_quad(1, x0, y0, x1, y1, gold, out_col, out_w, 0.0, flags);
                if show_row_text && (x0 + x1) * 0.5 >= lw + 4.0 {
                    let lbl = format!("@{slot_count}");
                    let style = TextStyle::mono_bold(7);
                    let (tw, _) = atlas.measure_text(&lbl, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            &lbl,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        let pad = 4.0;
                        let pill_w = (tw + pad * 2.0).max(cell_w);
                        let px0 = x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(2, px0, y0, px1, y1, gold, white, 1.5, 0.0, flags);
                        atlas.layout_text(
                            (px0 + px1) * 0.5,
                            (y0 + y1) * 0.5,
                            &lbl,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[2].texts,
                        );
                    }
                }
            }
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                let is_start = matches!(cell.kind, RenderEventKind::RepeatStart);
                let r_col = color32_to_rgba(
                    if is_start {
                        hex("#00c000")
                    } else {
                        hex("#e00040")
                    },
                    1.0,
                );
                let sym = if is_start { "|:" } else { ":|" };
                out.push_quad(1, x0, y0, x1, y1, r_col, out_col, out_w, 0.0, flags);
                if show_row_text && (x0 + x1) * 0.5 >= lw + 4.0 {
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(sym, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            sym,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        let pad = 4.0;
                        let pill_w = (tw + pad * 2.0).max(cell_w);
                        let px0 = x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(2, px0, y0, px1, y1, r_col, white, 1.5, 0.0, flags);
                        atlas.layout_text(
                            (px0 + px1) * 0.5,
                            (y0 + y1) * 0.5,
                            sym,
                            style,
                            TextAnchor::Center,
                            black,
                            &mut out.layers[2].texts,
                        );
                    }
                }
            }
            RenderEventKind::Note {
                letter,
                accidental,
                instrument_key,
                ..
            } => {
                let fill_col = instrument_rgba(instrument_key, 1.0);
                out.push_quad(1, x0, y0, x1, y1, fill_col, out_col, out_w, 0.0, flags);
                if show_row_text && (x0 + x1) * 0.5 >= lw + 4.0 {
                    let lbl = format!("{letter}{accidental}");
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(&lbl, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            &lbl,
                            style,
                            TextAnchor::Center,
                            white,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        let pad = 4.0;
                        let pill_w = (tw + pad * 2.0).max(cell_w);
                        let px0 = x0.max(lw + 1.0).min((w - 2.0 - pill_w).max(lw + 1.0));
                        let px1 = px0 + pill_w;
                        out.push_quad(2, px0, y0, px1, y1, fill_col, white, 1.5, 0.0, flags);
                        atlas.layout_text(
                            (px0 + px1) * 0.5,
                            (y0 + y1) * 0.5,
                            &lbl,
                            style,
                            TextAnchor::Center,
                            white,
                            &mut out.layers[2].texts,
                        );
                    } else {
                        let style_sm = TextStyle::mono_bold(7);
                        let (lw_txt, _) = atlas.measure_text(letter, style_sm);
                        if lw_txt + 2.0 <= cell_w {
                            atlas.layout_text(
                                (x0 + x1) * 0.5,
                                (y0 + y1) * 0.5,
                                letter,
                                style_sm,
                                TextAnchor::Center,
                                white,
                                &mut out.layers[1].texts,
                            );
                        }
                    }
                }
            }
        }
    }

    // Layer 2 Overlays: Page-100, Song End, Target & World Limit
    if vp.page_mode_100 {
        let px_end = vp.col_to_x(page_end_col as f32);
        if px_end >= lw && px_end < w {
            out.push_stipple(
                2,
                px_end,
                hh,
                w,
                grid_bottom,
                color32_to_rgba(hex("#050505"), 1.0),
                true,
            );
            out.push_line(
                2,
                px_end,
                0.0,
                px_end,
                grid_bottom,
                amber,
                2.0,
                Some((4.0, 2.0)),
            );
            let lbl = format!(
                "End of Page {} (Steps {}..{})",
                vp.current_page + 1,
                page_start_col + 1,
                page_end_col
            );
            let fg = color32_to_rgba(p.compact_fg, 1.0);
            atlas.layout_text(
                px_end + 6.0,
                hh * 0.5 - 2.0,
                &lbl,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }

    let tot_cols = data.total_project_cols;
    let ex = vp.col_to_x(tot_cols as f32);
    if ex >= lw && ex <= w {
        let song_end_col = color32_to_rgba(hex("#00ff88"), 1.0);
        out.push_line(
            2,
            ex,
            0.0,
            ex,
            grid_bottom,
            song_end_col,
            2.0,
            Some((4.0, 2.0)),
        );
        let fg = color32_to_rgba(p.ok_fg, 1.0);
        let lbl = format!("Song End ({tot_cols} Steps) — Draw here or +Step to extend");
        atlas.layout_text(
            ex + 4.0,
            hh - 10.0,
            &lbl,
            TextStyle::sans_bold(8),
            TextAnchor::W,
            fg,
            &mut out.layers[2].texts,
        );
    }

    let target_c = data.target_cols.max(1);
    let w_lim_c = data.world_limit_cols.max(1);
    for (lim_col, col_hex, lbl) in [
        (target_c, "#00ffff", format!("Target ({target_c})")),
        (w_lim_c, "#ff3333", format!("World Limit ({w_lim_c})")),
    ] {
        let lx = vp.col_to_x(lim_col as f32);
        if lx >= lw && lx <= w {
            let line_c = color32_to_rgba(hex(col_hex), 1.0);
            out.push_line(2, lx, 0.0, lx, grid_bottom, line_c, 2.0, Some((6.0, 3.0)));
            let fg = if col_hex == "#00ffff" {
                color32_to_rgba(p.accent_fg, 1.0)
            } else {
                color32_to_rgba(p.danger_fg, 1.0)
            };
            atlas.layout_text(
                lx + 4.0,
                10.0,
                &lbl,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }
}

// ============================================================================
// wgpu Pipelines & egui_wgpu::CallbackTrait
// ============================================================================

struct DynamicGpuBuffer {
    buffer: wgpu::Buffer,
    capacity_bytes: u64,
    usage: wgpu::BufferUsages,
    label: &'static str,
}

impl DynamicGpuBuffer {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        initial_bytes: u64,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let max_buf = (device.limits().max_buffer_size & !3).max(64);
        let cap = initial_bytes.max(64).min(max_buf);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: cap,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_bytes: cap,
            usage,
            label,
        }
    }

    fn write_slice<T: Pod>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &[T],
    ) -> usize {
        if data.is_empty() {
            return 0;
        }
        let elem_size = std::mem::size_of::<T>() as u64;
        let max_buf = (device.limits().max_buffer_size & !3).max(64);
        let max_elems = if elem_size == 0 {
            data.len()
        } else {
            usize::try_from(max_buf / elem_size).unwrap_or(usize::MAX)
        };
        let write_count = data.len().min(max_elems);
        if write_count == 0 {
            return 0;
        }
        let bytes = bytemuck::cast_slice(&data[..write_count]);
        let needed = bytes.len() as u64;
        if needed > self.capacity_bytes {
            let next_cap = needed
                .next_power_of_two()
                .max(self.capacity_bytes.saturating_mul(2))
                .min(max_buf);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: next_cap,
                usage: self.usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity_bytes = next_cap;
        }
        queue.write_buffer(&self.buffer, 0, bytes);
        write_count
    }
}

#[derive(Clone, Default)]
struct LayerSliceRanges {
    quads: Range<u32>,
    stipples: Range<u32>,
    lines: Range<u32>,
    polys: Range<u32>,
    texts: Range<u32>,
}

struct PreparedViewportBuffers {
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    quad_instances: DynamicGpuBuffer,
    stipple_instances: DynamicGpuBuffer,
    line_instances: DynamicGpuBuffer,
    poly_vertices: DynamicGpuBuffer,
    text_instances: DynamicGpuBuffer,
    layer_ranges: [LayerSliceRanges; 4],
}

/// Persistent `wgpu` pipelines, glyph atlas, and per-viewport instance buffers stored inside
/// `egui_wgpu::CallbackResources`.
pub struct SequencerGpuResources {
    target_format: wgpu::TextureFormat,
    unit_quad_buffer: wgpu::Buffer,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    atlas_bind_group_layout: wgpu::BindGroupLayout,
    quad_pipeline: wgpu::RenderPipeline,
    stipple_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    text_pipeline: wgpu::RenderPipeline,
    poly_pipeline: wgpu::RenderPipeline,
    pub atlas: GlyphAtlas,
    scratch_batch: SequencerBatch,
    viewports: HashMap<u64, PreparedViewportBuffers>,
}

impl SequencerGpuResources {
    /// Compiles WGSL shaders and builds all 5 WebGPU/WebGL2-compatible render pipelines.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gms_sequencer_shaders"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders.wgsl"))),
        });

        let unit_quad_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gms_unit_quad_vb"),
            contents: bytemuck::cast_slice(&UNIT_QUAD_VERTICES),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gms_viewport_uniform_bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<ViewportUniforms>() as u64,
                        ),
                    },
                    count: None,
                }],
            });

        let atlas_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gms_atlas_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let basic_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("gms_basic_pipeline_layout"),
                bind_group_layouts: &[&uniform_bind_group_layout],
                push_constant_ranges: &[],
            });

        let text_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("gms_text_pipeline_layout"),
                bind_group_layouts: &[&uniform_bind_group_layout, &atlas_bind_group_layout],
                push_constant_ranges: &[],
            });

        let alpha_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };

        let unit_vb_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UnitVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2],
        };

        let quad_pipeline = Self::create_pipeline(
            device,
            "gms_quad_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_quad",
            "fs_quad",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<QuadInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                        4 => Float32x4,
                        5 => Uint32,
                    ],
                },
            ],
        );

        let stipple_pipeline = Self::create_pipeline(
            device,
            "gms_stipple_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_stipple",
            "fs_stipple",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<StippleInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Uint32,
                    ],
                },
            ],
        );

        let line_pipeline = Self::create_pipeline(
            device,
            "gms_line_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_line",
            "fs_line",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<LineInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                    ],
                },
            ],
        );

        let text_pipeline = Self::create_pipeline(
            device,
            "gms_text_pipeline",
            &text_pipeline_layout,
            &module,
            "vs_text",
            "fs_text",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout,
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TextInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                    ],
                },
            ],
        );

        let poly_pipeline = Self::create_pipeline(
            device,
            "gms_poly_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_poly",
            "fs_poly",
            target_format,
            alpha_blend,
            &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PolyVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
            }],
        );

        Self {
            target_format,
            unit_quad_buffer,
            uniform_bind_group_layout,
            atlas_bind_group_layout,
            quad_pipeline,
            stipple_pipeline,
            line_pipeline,
            text_pipeline,
            poly_pipeline,
            atlas: GlyphAtlas::new(),
            scratch_batch: SequencerBatch::default(),
            viewports: HashMap::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pipeline(
        device: &wgpu::Device,
        label: &str,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        vs_entry: &str,
        fs_entry: &str,
        target_format: wgpu::TextureFormat,
        blend: wgpu::BlendState,
        buffers: &[wgpu::VertexBufferLayout<'_>],
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vs_entry),
                buffers,
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview: None,
            cache: None,
        })
    }

    fn get_or_create_viewport(
        &mut self,
        device: &wgpu::Device,
        viewport_id: u64,
    ) -> &mut PreparedViewportBuffers {
        let uniform_bgl = &self.uniform_bind_group_layout;
        self.viewports.entry(viewport_id).or_insert_with(|| {
            let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("gms_viewport_uniform_buf"),
                contents: bytemuck::cast_slice(&[ViewportUniforms {
                    viewport_info: [800.0, 480.0, 1.0, 0.0],
                }]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gms_viewport_uniform_bg"),
                layout: uniform_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                }],
            });
            PreparedViewportBuffers {
                uniform_buffer,
                uniform_bind_group,
                quad_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_quad_instances",
                    4096 * std::mem::size_of::<QuadInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                stipple_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_stipple_instances",
                    64 * std::mem::size_of::<StippleInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                line_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_line_instances",
                    2048 * std::mem::size_of::<LineInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                poly_vertices: DynamicGpuBuffer::new(
                    device,
                    "gms_poly_vertices",
                    128 * std::mem::size_of::<PolyVertex>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                text_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_text_instances",
                    4096 * std::mem::size_of::<TextInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                layer_ranges: Default::default(),
            }
        })
    }
}

/// Optional eager initializer for [`SequencerGpuResources`] using an `egui_wgpu::RenderState`.
pub fn init_sequencer_resources(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if renderer
        .callback_resources
        .get::<SequencerGpuResources>()
        .is_none()
    {
        renderer.callback_resources.insert(SequencerGpuResources::new(
            &render_state.device,
            render_state.target_format,
        ));
    }
}

/// Custom `egui_wgpu::CallbackTrait` rendering the 4-layer GMSU/GMSF sequencer directly into
/// the active swapchain render pass with zero readback.
pub struct SequencerWgpuCallback {
    pub viewport_id: u64,
    pub target_format: wgpu::TextureFormat,
    pub viewport_size_pt: [f32; 2],
    pub viewport: SequencerViewportState,
    pub data: Arc<SequencerRenderData>,
}

impl SequencerWgpuCallback {
    /// Creates an [`egui::Shape::Callback`] ready to submit to `ui.painter().add(...)`.
    pub fn paint_shape(
        rect: egui::Rect,
        target_format: wgpu::TextureFormat,
        viewport: SequencerViewportState,
        data: Arc<SequencerRenderData>,
    ) -> egui::Shape {
        Self::paint_shape_with_id(0, rect, target_format, viewport, data)
    }

    /// Creates an [`egui::Shape::Callback`] with an explicit `viewport_id` when multiple
    /// sequencer canvases exist in the same frame.
    pub fn paint_shape_with_id(
        viewport_id: u64,
        rect: egui::Rect,
        target_format: wgpu::TextureFormat,
        viewport: SequencerViewportState,
        data: Arc<SequencerRenderData>,
    ) -> egui::Shape {
        let cb = Self {
            viewport_id,
            target_format,
            viewport_size_pt: [rect.width(), rect.height()],
            viewport,
            data,
        };
        egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(rect, cb))
    }
}

impl egui_wgpu::CallbackTrait for SequencerWgpuCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let needs_create = callback_resources
            .get::<SequencerGpuResources>()
            .is_none_or(|r| r.target_format != self.target_format);

        if needs_create {
            callback_resources.insert(SequencerGpuResources::new(device, self.target_format));
        }

        let res = callback_resources
            .get_mut::<SequencerGpuResources>()
            .expect("SequencerGpuResources inserted");

        let dpr = screen_descriptor.pixels_per_point;
        res.atlas.begin_frame();
        res.atlas.set_dpr(dpr);

        let w = self.viewport_size_pt[0].max(1.0);
        let h = self.viewport_size_pt[1].max(1.0);

        let mut batch = std::mem::take(&mut res.scratch_batch);
        build_sequencer_batches(w, h, &self.viewport, &self.data, &mut res.atlas, &mut batch);

        let _ = res
            .atlas
            .sync_gpu(device, queue, &res.atlas_bind_group_layout);

        // Flatten 4 layers into contiguous slice ranges for single-buffer instanced draws.
        let mut all_quads = Vec::new();
        let mut all_stipples = Vec::new();
        let mut all_lines = Vec::new();
        let mut all_polys = Vec::new();
        let mut all_texts = Vec::new();
        let mut ranges: [LayerSliceRanges; 4] = Default::default();

        for (i, layer) in batch.layers.iter().enumerate() {
            let q0 = all_quads.len() as u32;
            all_quads.extend_from_slice(&layer.quads);
            let q1 = all_quads.len() as u32;

            let s0 = all_stipples.len() as u32;
            all_stipples.extend_from_slice(&layer.stipples);
            let s1 = all_stipples.len() as u32;

            let l0 = all_lines.len() as u32;
            all_lines.extend_from_slice(&layer.lines);
            let l1 = all_lines.len() as u32;

            let p0 = all_polys.len() as u32;
            all_polys.extend_from_slice(&layer.polys);
            let p1 = all_polys.len() as u32;

            let t0 = all_texts.len() as u32;
            all_texts.extend_from_slice(&layer.texts);
            let t1 = all_texts.len() as u32;

            ranges[i] = LayerSliceRanges {
                quads: q0..q1,
                stipples: s0..s1,
                lines: l0..l1,
                polys: p0..p1,
                texts: t0..t1,
            };
        }

        res.scratch_batch = batch;

        let target_is_srgb = if self.target_format.is_srgb() {
            1.0
        } else {
            0.0
        };
        let vp_bufs = res.get_or_create_viewport(device, self.viewport_id);
        let uniforms = ViewportUniforms {
            viewport_info: [w, h, dpr, target_is_srgb],
        };
        queue.write_buffer(&vp_bufs.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        let max_q = vp_bufs
            .quad_instances
            .write_slice(device, queue, &all_quads)
            .min(u32::MAX as usize) as u32;
        let max_s = vp_bufs
            .stipple_instances
            .write_slice(device, queue, &all_stipples)
            .min(u32::MAX as usize) as u32;
        let max_l = vp_bufs
            .line_instances
            .write_slice(device, queue, &all_lines)
            .min(u32::MAX as usize) as u32;
        let max_p = vp_bufs
            .poly_vertices
            .write_slice(device, queue, &all_polys)
            .min(u32::MAX as usize) as u32;
        let max_t = vp_bufs
            .text_instances
            .write_slice(device, queue, &all_texts)
            .min(u32::MAX as usize) as u32;
        for r in &mut ranges {
            r.quads = r.quads.start.min(max_q)..r.quads.end.min(max_q);
            r.stipples = r.stipples.start.min(max_s)..r.stipples.end.min(max_s);
            r.lines = r.lines.start.min(max_l)..r.lines.end.min(max_l);
            r.polys = r.polys.start.min(max_p)..r.polys.end.min(max_p);
            r.texts = r.texts.start.min(max_t)..r.texts.end.min(max_t);
        }
        vp_bufs.layer_ranges = ranges;

        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = callback_resources.get::<SequencerGpuResources>() else {
            return;
        };
        let Some(vp_bufs) = res.viewports.get(&self.viewport_id) else {
            return;
        };
        let Some(atlas_gpu) = &res.atlas.gpu_bind_group() else {
            return;
        };

        for layer_range in &vp_bufs.layer_ranges {
            // Pass 1: Instanced Note/Cell/Grid Quads
            if !layer_range.quads.is_empty() {
                render_pass.set_pipeline(&res.quad_pipeline);
                render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
                render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                render_pass.set_vertex_buffer(1, vp_bufs.quad_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.quads.clone());
            }

            // Pass 1B: Screen-Space Stippled Quads (gray25 / gray50)
            if !layer_range.stipples.is_empty() {
                render_pass.set_pipeline(&res.stipple_pipeline);
                render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
                render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                render_pass.set_vertex_buffer(1, vp_bufs.stipple_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.stipples.clone());
            }

            // Pass 2: Flat Polygons (Playhead top triangle, etc.)
            if !layer_range.polys.is_empty() {
                render_pass.set_pipeline(&res.poly_pipeline);
                render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
                render_pass.set_vertex_buffer(0, vp_bufs.poly_vertices.buffer.slice(..));
                render_pass.draw(layer_range.polys.clone(), 0..1);
            }

            // Pass 3: Instanced Thick / Dashed Lines
            if !layer_range.lines.is_empty() {
                render_pass.set_pipeline(&res.line_pipeline);
                render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
                render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                render_pass.set_vertex_buffer(1, vp_bufs.line_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.lines.clone());
            }

            // Pass 4: Textured Glyph Atlas Quads
            if !layer_range.texts.is_empty() {
                render_pass.set_pipeline(&res.text_pipeline);
                render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
                render_pass.set_bind_group(1, *atlas_gpu, &[]);
                render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                render_pass.set_vertex_buffer(1, vp_bufs.text_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.texts.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_zoom_and_coordinate_round_trip() {
        let mut vp = SequencerViewportState::default();
        vp.sync_square_grid();
        assert_eq!(vp.pixels_per_col, 28.0);
        assert_eq!(vp.row_height, 28.0);

        vp.zoom(1.25);
        assert!(vp.row_height > 28.0 && vp.row_height <= 60.0);
        assert_eq!(vp.pixels_per_col, vp.row_height);

        let x = vp.col_to_x(10.0);
        assert_eq!(vp.x_to_col(x + 1.0), 10);

        let y = vp.row_to_y(7);
        assert_eq!(vp.y_to_row(y + 2.0), 7);
    }

    #[test]
    fn batch_builder_populates_all_four_z_layers() {
        let mut vp = SequencerViewportState {
            page_mode_100: true,
            playhead_unit: Some(60.0),
            hover_row: Some(3),
            hover_col: Some(2),
            marquee_rect: Some([170.0, 40.0, 310.0, 180.0]),
            show_gpu_hud: true,
            ..Default::default()
        };
        vp.sync_square_grid();

        let data = SequencerRenderData {
            gmsu_events: vec![
                SequencerEventItem {
                    tick: 15, // micro-timing delta_tick != 0 triggers yellow tether
                    duration_ticks: 120,
                    row_y: 2,
                    vol_pct: 90,
                    kind: RenderEventKind::from_note_id(2, 0),
                    is_primary_selected: true,
                    is_multi_selected: false,
                },
                SequencerEventItem {
                    tick: 240,
                    duration_ticks: 120,
                    row_y: 5,
                    vol_pct: 80,
                    kind: RenderEventKind::from_note_id(15, 3),
                    is_primary_selected: false,
                    is_multi_selected: false,
                },
            ],
            total_project_cols: 16,
            target_cols: 295,
            world_limit_cols: 400,
            range_start_tick: 0,
            range_end_tick: 480,
            adapter_name: "TestGPU".to_string(),
            ..Default::default()
        };

        let mut atlas = GlyphAtlas::new();
        let mut batch = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);

        // Layer 0: 14 rows + ruler + range stipple + ruler labels
        assert!(batch.layers[0].quads.len() >= 15);
        assert!(!batch.layers[0].stipples.is_empty());
        assert!(!batch.layers[0].lines.is_empty());
        assert!(!batch.layers[0].texts.is_empty());

        // Layer 1: 2 events + yellow delta_tick tether + labels
        assert_eq!(batch.layers[1].quads.len(), 2);
        assert!(batch.layers[1].quads[0].flags & quad_flags::TOP_BEVEL != 0);
        assert!(batch.layers[1].quads[0].flags & quad_flags::VELOCITY_BAR != 0);
        assert!(batch.layers[1].quads[0].flags & quad_flags::RESIZE_HANDLE != 0);
        assert!(!batch.layers[1].lines.is_empty()); // yellow delta_tick tether
        assert!(!batch.layers[1].texts.is_empty());

        // Layer 2: marquee stipple + playhead triangle + playhead/song-end lines
        assert!(!batch.layers[2].stipples.is_empty());
        assert_eq!(batch.layers[2].polys.len(), 3);
        assert!(!batch.layers[2].lines.is_empty());

        // Layer 3: sticky 152px sidebar (background + 14 row fills + 14 pitch badges + HUD)
        assert!(batch.layers[3].quads.len() >= 29);
        assert!(batch.layers[3].texts.len() >= 29);
    }

    #[test]
    fn gmsf_mode_batch_builder_and_core_adapters() {
        use gms_core_public::models::cells::AudioGearCell;
        use gms_core_public::models::gmsu::GMSUEvent;

        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = 960;
        proj.events.push(GMSUEvent::new(0, 120, 0, 1, 0, 100, 71, 127, Some("piano"), None));
        proj.events.push(GMSUEvent::new(120, 120, 1, 15, 4, 80, 0, 100, Some("other"), Some(&[1, 0, 4, 5])));

        let mut data = SequencerRenderData::from_gmsu_project(&proj, Some(0), &[1], None);
        assert_eq!(data.gmsu_events.len(), 2);
        assert!(data.gmsu_events[0].is_primary_selected);
        assert!(data.gmsu_events[1].is_multi_selected);

        let mut grid = vec![vec![Cell::Note(0); 8]; STAFF_ROWS];
        grid[0][0] = Cell::Note(1);
        grid[1][1] = Cell::AudioGear(AudioGearCell::new(15, &[1, 0, 4, 5], 90));
        grid[2][2] = Cell::Note(ID_REPEAT_START);
        grid[2][4] = Cell::Note(ID_REPEAT_END);
        let gmsf = GMSFProject {
            ver: 1,
            magic: 0,
            audio_gear_id: 15,
            bpm: 120,
            columns: 8,
            rows: STAFF_ROWS,
            grid,
            metadata: String::new(),
        };
        data.populate_from_gmsf(&gmsf, Some((3, 3)), &[(1, 1)]);
        assert_eq!(data.gmsf_cells.len(), 4);
        assert_eq!(data.selected_empty_gmsf_cell, Some((3, 3)));

        let vp = SequencerViewportState {
            view_mode: SequencerViewMode::Gmsf,
            page_mode_100: true,
            theme: ThemeMode::Light,
            ..Default::default()
        };
        let mut atlas = GlyphAtlas::new();
        let mut batch = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);

        // 4 occupied cells + 1 empty selected outline
        assert_eq!(batch.layers[1].quads.len(), 5);
        assert!(!batch.layers[1].texts.is_empty());
    }

    #[test]
    fn wgsl_shader_contains_all_required_pipelines() {
        let src = include_str!("shaders.wgsl");
        for entry in [
            "vs_quad",
            "fs_quad",
            "vs_stipple",
            "fs_stipple",
            "vs_line",
            "fs_line",
            "vs_text",
            "fs_text",
            "vs_poly",
            "fs_poly",
            "@builtin(position)",
            "linear_from_gamma_rgb",
        ] {
            assert!(src.contains(entry), "missing {entry} in shaders.wgsl");
        }
    }

    #[test]
    fn draw_gmsu_layers_handles_u32_max_ticks_without_overflow_or_hang() {
        // Case 1: duration_ticks = u32::MAX with st = 120 and event near u32::MAX
        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = u32::MAX;
        proj.events.push(gms_core_public::models::gmsu::GMSUEvent::new(
            (u32::MAX - 10) as i64,
            120,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
        let data = SequencerRenderData::from_gmsu_project(&proj, None, &[], Some(120));
        let mut vp = SequencerViewportState {
            step_ticks: 120,
            snap_step_ticks: 30,
            scroll_x_units: (u32::MAX - 2400) as f32,
            ..Default::default()
        };
        vp.sync_square_grid();
        let mut atlas = GlyphAtlas::new();
        let mut batch = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);
        assert!(!batch.layers[0].lines.is_empty());

        // Case 2: exact release infinite-loop trigger (st = 255, render_end_t + st == u32::MAX)
        let vp_loop = SequencerViewportState {
            step_ticks: 255,
            snap_step_ticks: 51,
            pixels_per_tick: 28.0 / 255.0,
            scroll_x_units: 4_294_956_750.0,
            ..Default::default()
        };
        build_sequencer_batches(1280.0, 520.0, &vp_loop, &data, &mut atlas, &mut batch);
        assert!(!batch.layers[0].lines.is_empty());
    }

    #[test]
    fn sequencer_regression_fixes_long_note_zoom_nan_zero_gmsf_cols_and_dur_label() {
        // 1. zoom(NaN / Inf / <= 0) must be a no-op
        let mut vp = SequencerViewportState::default();
        vp.sync_square_grid();
        let orig_rh = vp.row_height;
        let orig_ppc = vp.pixels_per_col;
        vp.zoom(f32::NAN);
        vp.zoom(f32::INFINITY);
        vp.zoom(0.0);
        vp.zoom(-2.0);
        assert_eq!(vp.row_height, orig_rh);
        assert_eq!(vp.pixels_per_col, orig_ppc);

        // 2. Long note > 15360 ticks stays visible when scrolled past tick + 15360
        let mut proj = GMSUProject::new(480, 120.0);
        proj.duration_ticks = 60_000;
        proj.events.push(gms_core_public::models::gmsu::GMSUEvent::new(
            0,
            40_000,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
        let data = SequencerRenderData::from_gmsu_project(&proj, None, &[], Some(120));
        assert_eq!(data.project_max_dur, 40_000);
        let mut vp_scrolled = SequencerViewportState {
            step_ticks: 120,
            scroll_x_units: 30_000.0,
            ..Default::default()
        };
        vp_scrolled.sync_square_grid();
        let mut atlas = GlyphAtlas::new();
        let mut batch = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp_scrolled, &data, &mut atlas, &mut batch);
        assert_eq!(batch.layers[1].quads.len(), 1);

        // 3. Duplicate "cc" duration label fixed (2.00 cols -> " 2c", not " 2.00cc")
        let mut proj_dur = GMSUProject::new(480, 120.0);
        proj_dur.duration_ticks = 960;
        proj_dur.events.push(gms_core_public::models::gmsu::GMSUEvent::new(
            0,
            240, // 2 cols at step_ticks=120
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
        let data_dur = SequencerRenderData::from_gmsu_project(&proj_dur, None, &[], Some(120));
        let mut vp_dur = SequencerViewportState {
            step_ticks: 120,
            pixels_per_col: 96.0,
            pixels_per_tick: 96.0 / 120.0,
            square_grid: false,
            ..Default::default()
        };
        vp_dur.clamp_params();
        let mut atlas_dur = GlyphAtlas::new();
        let mut batch_dur = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp_dur, &data_dur, &mut atlas_dur, &mut batch_dur);
        // "C[1] 2c" -> 6 visible glyphs (space has 0x0 bitmap), NOT 10 ("C[1] 2.00cc")!
        assert_eq!(batch_dur.layers[1].texts.len(), 6);

        // 4. gmsf_total_cols == 0 draws no phantom column lines
        let empty_gmsf_data = SequencerRenderData {
            gmsf_total_cols: 0,
            ..Default::default()
        };
        let vp_gmsf = SequencerViewportState {
            view_mode: SequencerViewMode::Gmsf,
            ..Default::default()
        };
        let mut batch_gmsf = SequencerBatch::default();
        build_sequencer_batches(1280.0, 520.0, &vp_gmsf, &empty_gmsf_data, &mut atlas_dur, &mut batch_gmsf);
        // Only the grid bottom bevel (1) + octave divider (1) + ruler top/bottom bevels (2) = 4 lines (no phantom column lines or labels).
        assert_eq!(batch_gmsf.layers[0].lines.len(), 4);
        assert!(batch_gmsf.layers[0].texts.is_empty());

        // 5. from_gmsu_project extends total_project_cols to trailing notes past duration_ticks
        let mut proj_trail = GMSUProject::new(480, 120.0);
        proj_trail.duration_ticks = 240; // 2 cols
        proj_trail.events.push(gms_core_public::models::gmsu::GMSUEvent::new(
            480, 240, 0, 1, 0, 100, 60, 100, Some("piano"), None,
        )); // ends at 720 => 6 cols
        let data_trail = SequencerRenderData::from_gmsu_project(&proj_trail, None, &[], Some(120));
        assert_eq!(data_trail.total_project_cols, 6);

        // 6. sync_square_grid keeps pixels_per_col == pixels_per_tick * step_ticks when row_height/st < 0.01
        let mut vp_sq = SequencerViewportState {
            square_grid: true,
            row_height: 14.0,
            step_ticks: 1920,
            ..Default::default()
        };
        vp_sq.sync_square_grid();
        assert!((vp_sq.pixels_per_tick - 0.01).abs() < 1e-6);
        assert!((vp_sq.pixels_per_col - vp_sq.pixels_per_tick * 1920.0).abs() < 1e-4);
    }
}
