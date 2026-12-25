//! Camera, zoom, grid calibration, and coordinate-conversion state for the sequencer viewport.

use gms_core_public::registry::STAFF_ROWS;

use crate::theme::ThemeMode;

use super::model::{SequencerToolMode, SequencerViewMode};
use super::{DEFAULT_HEADER_HEIGHT, DEFAULT_SIDEBAR_WIDTH};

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
    /// Clamps `row_height` (`14..=60`), `pixels_per_col` (`6..=96`), and `pixels_per_tick` (`0.01..=2.50`),
    /// replacing non-finite values with defaults before clamping.
    pub fn clamp_params(&mut self) {
        self.step_ticks = self.step_ticks.max(1);
        self.page_size_cols = self.page_size_cols.max(1);
        if !self.row_height.is_finite() {
            self.row_height = 28.0;
        }
        if !self.pixels_per_col.is_finite() {
            self.pixels_per_col = 28.0;
        }
        if !self.pixels_per_tick.is_finite() {
            self.pixels_per_tick = 28.0 / 120.0;
        }
        if !self.scroll_x_units.is_finite() {
            self.scroll_x_units = 0.0;
        }
        if !self.scroll_y_px.is_finite() {
            self.scroll_y_px = 0.0;
        }
        self.row_height = self.row_height.clamp(14.0, 60.0);
        self.pixels_per_col = self.pixels_per_col.clamp(6.0, 96.0);
        self.pixels_per_tick = self.pixels_per_tick.clamp(0.01, 2.50);
        self.scroll_x_units = self.scroll_x_units.max(0.0);
        self.scroll_y_px = self.scroll_y_px.max(0.0);
    }

    /// Clamps vertical scroll offset so the 14 staff rows stay within `viewport_height_pt`.
    pub fn clamp_scroll_y(&mut self, viewport_height_pt: f32) {
        if !self.scroll_y_px.is_finite() {
            self.scroll_y_px = 0.0;
        }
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
        if !factor.is_finite() || factor <= 0.0 || (factor - 1.0).abs() < 1e-6 {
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

    /// Fits all `page_size_cols` horizontally inside `viewport_width_pt` and clears
    /// `square_grid` so a subsequent `sync_square_grid()` call does not revert the fit.
    pub fn fit_100_page_width(&mut self, viewport_width_pt: f32) {
        self.clamp_params();
        let avail_w = (viewport_width_pt - self.sidebar_width - 4.0).max(200.0);
        let st = self.step_ticks.max(1) as f32;
        let cols = self.page_size_cols.max(1) as f32;
        let raw_ppc = (avail_w / cols).clamp(6.0, 96.0);
        self.pixels_per_tick = (raw_ppc / st).clamp(0.01, 2.50);
        self.pixels_per_col = (self.pixels_per_tick * st).clamp(6.0, 96.0);
        self.square_grid = false;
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
        let r =
            ((y - self.header_height + self.scroll_y_px) / self.row_height.max(1.0)).floor() as i32;
        r.clamp(0, STAFF_ROWS as i32 - 1) as u8
    }
}
