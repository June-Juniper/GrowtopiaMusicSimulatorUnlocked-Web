//! Main `GmsWebStudioApp` implementing `eframe::App` with dual-projection `GMSU` / `GMSF`
//! GPU sequencer (`gms-renderer`), 4-tab workstation notebook, Web Audio playback,
//! MIDI Import Studio modal, and typed `gms-server` integration.

mod actions;
mod input;
mod io;
mod playback;
mod projection;
mod server_ops;
mod state;
#[cfg(test)]
mod tests;
mod transforms;
mod ui;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use egui::Pos2;
use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::gmsu_io::serialize_gmsu_bytes;
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{MAX_GEAR_SLOTS, STAFF_ROWS};
use gms_core_public::settings::AppSettings;
use gms_renderer::sequencer::{
    SequencerRenderData, SequencerToolMode, SequencerViewMode, SequencerViewportState,
};
use gms_renderer::theme::{apply_theme, ThemeMode};

use crate::api::{
    ApiClient, AutoSweepResponse, BundleAction, BundleResponse, CompactTrackResultDto,
    GrooveResponse,
};
use crate::dialogs::{
    show_dialogs, DialogAction, NewSongDialogState, StudioDialogs, TutorialLiveState,
};
use crate::legal::{show_legal_modal, LegalDialogState, LegalTab};
use crate::midi_import::{show_midi_import_dialog, MidiImportState};
use crate::storage::{
    load_api_base_url, load_autosave, load_settings, load_tutorial_seen, save_api_base_url,
    save_autosave, save_tutorial_seen, AutosaveRecord,
};
use crate::web_audio::{spawn_load_default_sample_bank, SampleBankStatus, WebAudioEngine};

use self::io::replace_ext;

const MAX_UNDO_DEPTH: usize = 25;
const MAX_LARGE_UNDO_DEPTH: usize = 5;
const LARGE_PROJECT_UNDO_THRESHOLD: usize = 10_000;
const MAX_CLIENT_EVENTS: usize = 50_000;
const MAX_GMSF_CACHE_COLS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioTool {
    Select,
    Draw,
    Erase,
    Pan,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightTab {
    NoteAndSong,
    TransposeAndGear,
    TimingAndGrid,
    CompressSheet,
}

#[derive(Clone, Debug)]
struct UndoSnapshot {
    project: GMSUProject,
    selected_idx: Option<usize>,
    multi_indices: Vec<usize>,
    range_start_tick: u32,
    range_end_tick: u32,
    c5_pinned_ranges: Vec<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub(super) struct EventPosDelta {
    pub idx: usize,
    pub tick: u32,
    pub row_y: u8,
    pub gear_data: [u8; 10],
    pub raw_midi: u8,
}

#[derive(Clone, Debug)]
pub(super) struct EventDurDelta {
    pub idx: usize,
    pub duration_ticks: u32,
}

#[derive(Clone, Debug)]
enum UndoEntry {
    FullSnapshot(Box<UndoSnapshot>),
    MoveEvents {
        deltas: Vec<EventPosDelta>,
        selected_idx: Option<usize>,
        multi_indices: Vec<usize>,
    },
    ResizeEvents {
        deltas: Vec<EventDurDelta>,
        selected_idx: Option<usize>,
        multi_indices: Vec<usize>,
    },
    TailEvents {
        start_idx: usize,
        events: Vec<GMSUEvent>,
        is_undo_remove: bool,
        duration_ticks: u32,
        selected_idx: Option<usize>,
        multi_indices: Vec<usize>,
    },
    ErasedSequence {
        steps: Vec<(usize, GMSUEvent)>,
        is_undo_restore: bool,
        selected_idx: Option<usize>,
        multi_indices: Vec<usize>,
    },
    BatchErase {
        items: Vec<(usize, GMSUEvent)>,
        is_undo_restore: bool,
        selected_idx: Option<usize>,
        multi_indices: Vec<usize>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct DocumentSpatialIndex {
    pub rows: [Vec<usize>; STAFF_ROWS],
    pub row_max_dur: [u32; STAFF_ROWS],
    pub built_epoch: u64,
    pub built_len: usize,
}

#[derive(Clone, Debug)]
enum DragOperation {
    None,
    DrawNote {
        event_idx: usize,
        anchor_tick: u32,
        anchor_local_x: f32,
        stretched: bool,
        last_dur: u32,
    },
    DrawGmsfPaint {
        last_cell: Option<(u8, u32)>,
        start_idx: usize,
        prev_duration_ticks: u32,
        prev_selected_idx: Option<usize>,
        prev_multi_indices: Vec<usize>,
    },
    EraseNotes {
        erased_any: bool,
        steps: Vec<(usize, GMSUEvent)>,
        prev_selected_idx: Option<usize>,
        prev_multi_indices: Vec<usize>,
    },
    MoveNotes {
        orig_positions: Vec<(usize, u32, u8, [u8; 10])>,
        start_tick: i64,
        start_row: i32,
        last_applied_dt: i64,
        last_applied_dr: i32,
        moved: bool,
    },
    ResizeNotes {
        orig_durs: Vec<(usize, u32)>,
        start_tick: i64,
        last_applied_dt: i64,
        resized: bool,
    },
    Marquee {
        origin_local: Pos2,
        current_local: Pos2,
        base_indices: Vec<usize>,
    },
    RangeSelect {
        anchor_tick: u32,
    },
    Pan {
        start_x: f32,
        start_y: f32,
        orig_scroll_x: f32,
        orig_scroll_y: f32,
    },
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub enum AppAsyncMsg {
    BundleOk {
        epoch: u64,
        action: BundleAction,
        resp: BundleResponse,
        push_undo: bool,
    },
    GrooveOk {
        epoch: u64,
        resp: GrooveResponse,
    },
    CompactOk {
        epoch: u64,
        resp: CompactTrackResultDto,
        download_gmsf: bool,
    },
    AutoSweepOk {
        epoch: u64,
        resp: AutoSweepResponse,
        download_gmsf: bool,
    },
    ApiErr {
        epoch: u64,
        err: String,
    },
    FileOpened {
        filename: String,
        bytes: Result<Vec<u8>, String>,
    },
    SampleZipLoaded {
        filename: String,
        bytes: Result<Vec<u8>, String>,
    },
    AutosaveRestored(Option<AutosaveRecord>),
    AutosaveErr(String),
}

/// Resolved `(tick_range, tick_ranges)` pair for Compact 5.1 API requests.
pub type ActiveCompactTickRanges = (Option<(u32, u32)>, Option<Vec<(u32, u32)>>);

type ArcRenderCache = std::sync::Arc<SequencerRenderData>;

/// Canonical `GMSUProject` document state, cached `GMSF` projection, and stale-async epoch.
pub struct DocumentState {
    pub project: GMSUProject,
    pub project_epoch: u64,
    pub user_initialized_project: bool,
    pub current_path: String,
    pub is_dirty: bool,
    pub gmsf_cache: Option<GMSFProject>,
    gmsf_col_map: Option<projection::GmsfColumnMap>,
    pub gmsf_dirty: bool,
    gmsf_playback_bpm: u16,
    pub world_limit: u32,
    pub(super) cached_total_cols: u32,
    pub(super) cached_step_ticks: u32,
    pub(super) cols_cache_valid: bool,
    pub(super) spatial_index: Option<DocumentSpatialIndex>,
}

/// Active note/cell selection, timeline range, clipboard, undo/redo stacks, and drag state.
pub struct EditorSelectionState {
    pub selected_idx: Option<usize>,
    pub multi_indices: Vec<usize>,
    pub selected_gmsf_cell: Option<(u8, u32)>,
    pub multi_gmsf_cells: Vec<(u8, u32)>,
    pub range_start_tick: u32,
    pub range_end_tick: u32,
    clipboard: Vec<GMSUEvent>,
    undo_stack: VecDeque<UndoEntry>,
    redo_stack: VecDeque<UndoEntry>,
    drag_op: DragOperation,
    pending_drag_undo: Option<UndoEntry>,
}

/// Sequencer viewport camera, active drawing tool, snap/duration presets, and render batch cache.
pub struct EditorToolState {
    pub vp: SequencerViewportState,
    pub tool: StudioTool,
    pub snap_to_grid: bool,
    pub snap_division: String,
    pub draw_dur_preset: String,
    pub audition_on_click: bool,
    pub active_note_id: u8,
    pub draw_vol_pct: u8,
    pub render_cache: Option<ArcRenderCache>,
}

/// Audio playback loop/scroll flags and unrolled repeat-timeline mapping.
pub struct PlaybackState {
    pub loop_playback: bool,
    pub auto_scroll_playback: bool,
    playback_timeline_cols: Vec<usize>,
    playback_unrolled_tempo_proj: Option<GMSUProject>,
    playback_step_ticks: u32,
}

/// Inspector Tab 1 ("Note & Song") form fields.
pub struct NoteSongPanelState {
    ui_bpm: u16,
    ui_ppqn: u16,
    ui_vel_tol: u8,
    ui_total_cols: u32,
    ui_fold_oct: bool,
    ui_legacy_drums: bool,
    ev_tick: u32,
    ev_dur: u32,
    ev_nid: u8,
    ev_row: u8,
    ev_vol: u8,
    ev_midi: u8,
    gear_slots: [(u8, u8); MAX_GEAR_SLOTS],
    gear_vol: u8,
}

/// Inspector Tab 2 ("Transpose & Audio Gear") form fields.
pub struct TransposeGearPanelState {
    transpose_semi: i32,
    transpose_key: String,
    transpose_in_range: bool,
    manual_base_midi: i32,
    rep_from_key: String,
    rep_to_key: String,
    rep_remap_pitch: bool,
    rep_include_gear: bool,
    replace_in_range: bool,
    bundle_win_ticks: u32,
    unbundle_mode: String,
    unbundle_lock_inst: bool,
    force_gear_key: String,
    delete_inst_key: String,
}

/// Inspector Tab 3 ("Timing & Sheet Grid") form fields.
pub struct TimingGridPanelState {
    q_step_ticks: u32,
    q_groove: f64,
    q_swing: f64,
    q_humanize: i32,
    q_seed: u32,
    q_mode: String,
    q_sustain_roll: String,
    q_empty_repeats: bool,
}

/// Inspector Tab 4 ("Compress Sheet" / Compact 5.1) parameters, pinned ranges, and results.
pub struct Compact5PanelState {
    c5_target_cols: u32,
    c5_max_passes: u32,
    c5_max_loops: u32,
    c5_max_subpasses: u32,
    c5_tempo_mode: String,
    c5_gap_mode: String,
    c5_balance_mode: String,
    c5_balance_bias: f64,
    c5_recal_bpm: bool,
    c5_fallback: bool,
    c5_strict_payoff: bool,
    c5_selected_range_only: bool,
    c5_pinned_ranges: Vec<(u32, u32)>,
    c5_report_text: String,
    c5_leaderboard: Vec<CompactTrackResultDto>,
}

/// Active inspector tab, status bar text, mobile drawers, autosave debounce, and FPS telemetry.
pub struct RuntimeUiState {
    pub right_tab: RightTab,
    pub status_text: String,
    pub busy_api: bool,
    pub adapter_name: Arc<str>,
    short_adapter: String,
    last_viewport_width: f32,
    mobile_inspector_open: bool,
    mobile_edit_bar_open: bool,
    multi_touch_active: bool,
    last_viewport_height: f32,
    last_primary_press_time: f64,
    last_autosave_check_sec: f64,
    autosave_pending: bool,
    last_theme_applied: Option<ThemeMode>,
    last_frame_time: f64,
    telemetry_fps: f32,
    telemetry_frame_ms: f32,
}

/// 100%-Rust GMSU Studio Web Application (`eframe::App`).
pub struct GmsWebStudioApp {
    pub settings: AppSettings,
    pub api: ApiClient,
    pub audio: Rc<RefCell<WebAudioEngine>>,

    pub doc: DocumentState,
    pub sel: EditorSelectionState,
    pub tools: EditorToolState,
    pub playback: PlaybackState,
    pub note_panel: NoteSongPanelState,
    pub transpose_panel: TransposeGearPanelState,
    pub timing_panel: TimingGridPanelState,
    pub compact5: Compact5PanelState,
    pub ui: RuntimeUiState,

    pub dialogs: StudioDialogs,
    pub legal: LegalDialogState,
    pub midi_import: Option<MidiImportState>,
    pub inbox: Rc<RefCell<Vec<AppAsyncMsg>>>,
    pub imported_settings_slot: Rc<RefCell<Option<Result<AppSettings, String>>>>,
    egui_ctx: egui::Context,
}

impl GmsWebStudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut settings = load_settings();
        settings.validate();

        let api_url = load_api_base_url();
        let api = ApiClient::new(api_url);
        let audio = WebAudioEngine::new(settings.audio.sample_rate);
        spawn_load_default_sample_bank(audio.clone(), Some(cc.egui_ctx.clone()));

        let mut adapter_name: Arc<str> = Arc::from("Software / WebGPU");
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            gms_renderer::init_sequencer_resources(rs);
            let info = rs.adapter.get_info();
            adapter_name = Arc::from(format!("{} ({:?})", info.name, info.backend));
        }

        let theme = if settings.ui.theme.eq_ignore_ascii_case("light") {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        apply_theme(&cc.egui_ctx, theme);

        let mut app =
            Self::build_initial_state(settings, api, audio, adapter_name, cc.egui_ctx.clone());
        if !load_tutorial_seen() {
            app.dialogs.tutorial.open_fresh(
                app.doc.project.events.len(),
                app.tools.vp.view_mode,
                false,
            );
        }
        let inbox = app.inbox.clone();

        #[cfg(target_arch = "wasm32")]
        {
            let ctx_c = cc.egui_ctx.clone();
            let inbox_c = inbox;
            wasm_bindgen_futures::spawn_local(async move {
                if let Ok(rec) = load_autosave().await {
                    inbox_c
                        .borrow_mut()
                        .push(AppAsyncMsg::AutosaveRestored(rec));
                    ctx_c.request_repaint();
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (load_autosave, inbox);

        app
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        let mut settings = AppSettings::default();
        settings.validate();
        let api = ApiClient::default();
        let audio = WebAudioEngine::new(settings.audio.sample_rate);
        Self::build_initial_state(
            settings,
            api,
            audio,
            Arc::from("Test"),
            egui::Context::default(),
        )
    }

    /// Updates the status bar message shown in the studio footer.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.ui.status_text = msg.into();
    }

    fn build_initial_state(
        settings: AppSettings,
        api: ApiClient,
        audio: Rc<RefCell<WebAudioEngine>>,
        adapter_name: Arc<str>,
        egui_ctx: egui::Context,
    ) -> Self {
        let short_adapter: String = if adapter_name.chars().count() > 26 {
            let mut s: String = adapter_name.chars().take(25).collect();
            s.push('…');
            s
        } else {
            adapter_name.to_string()
        };
        let ppqn = settings.project_defaults.ppqn.clamp(24, 1920) as u16;
        let bpm = settings.project_defaults.bpm.clamp(1, 1000) as u16;
        let cols = settings.project_defaults.new_cols.clamp(1, 10000);
        let step_t = (ppqn as u32 / 4).max(1);

        let mut project = GMSUProject::new(ppqn, bpm as f64);
        project.duration_ticks = cols.saturating_mul(step_t);
        project.fold_octave = settings.project_defaults.fold_octave;
        project.legacy_drums = settings.project_defaults.legacy_drums;
        project.vel_tolerance = settings.project_defaults.vel_tolerance as u8;
        project.metadata = format!("Created in GMSU Web Studio ({cols} cols @ {bpm} BPM)");

        let theme = if settings.ui.theme.eq_ignore_ascii_case("light") {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };

        let mut vp = SequencerViewportState {
            theme,
            view_mode: if settings.ui.default_view_mode.eq_ignore_ascii_case("gmsf") {
                SequencerViewMode::Gmsf
            } else {
                SequencerViewMode::Gmsu
            },
            square_grid: settings.ui.square_grid,
            row_height: settings.ui.row_height as f32,
            pixels_per_col: settings.ui.pixels_per_col as f32,
            step_ticks: step_t,
            page_mode_100: settings.ui.page_mode_100,
            show_gpu_hud: settings.gpu.overlay,
            ..Default::default()
        };
        vp.sync_square_grid();

        let tool = match settings.ui.default_tool_mode.to_ascii_lowercase().as_str() {
            "draw" => StudioTool::Draw,
            "range" => StudioTool::Range,
            _ => StudioTool::Select,
        };
        vp.tool_mode = match tool {
            StudioTool::Draw => SequencerToolMode::Draw,
            StudioTool::Erase => SequencerToolMode::Erase,
            StudioTool::Select | StudioTool::Pan | StudioTool::Range => SequencerToolMode::Select,
        };

        let inbox = Rc::new(RefCell::new(Vec::new()));
        let mut app = Self {
            settings: settings.clone(),
            api,
            audio,
            doc: DocumentState {
                project,
                project_epoch: 0,
                user_initialized_project: false,
                current_path: "untitled.gmsu".to_string(),
                is_dirty: false,
                gmsf_cache: None,
                gmsf_col_map: None,
                gmsf_dirty: true,
                gmsf_playback_bpm: bpm,
                world_limit: settings.project_defaults.world_limit.clamp(1, 100_000),
                cached_total_cols: cols,
                cached_step_ticks: step_t,
                cols_cache_valid: false,
                spatial_index: None,
            },
            sel: EditorSelectionState {
                selected_idx: None,
                multi_indices: Vec::new(),
                selected_gmsf_cell: None,
                multi_gmsf_cells: Vec::new(),
                range_start_tick: 0,
                range_end_tick: step_t.saturating_mul(16),
                clipboard: Vec::new(),
                undo_stack: VecDeque::new(),
                redo_stack: VecDeque::new(),
                drag_op: DragOperation::None,
                pending_drag_undo: None,
            },
            tools: EditorToolState {
                vp,
                tool,
                snap_to_grid: settings.ui.snap_to_grid,
                snap_division: settings.ui.snap_division.clone(),
                draw_dur_preset: settings.ui.draw_dur_preset.clone(),
                audition_on_click: settings.ui.audition_on_click,
                active_note_id: settings.ui.default_active_note_id.clamp(1, 34),
                draw_vol_pct: settings.ui.default_draw_vol_pct.clamp(1, 100),
                render_cache: None,
            },
            playback: PlaybackState {
                loop_playback: settings.ui.loop_playback,
                auto_scroll_playback: true,
                playback_timeline_cols: Vec::new(),
                playback_unrolled_tempo_proj: None,
                playback_step_ticks: step_t,
            },
            note_panel: NoteSongPanelState {
                ui_bpm: bpm,
                ui_ppqn: ppqn,
                ui_vel_tol: settings.project_defaults.vel_tolerance as u8,
                ui_total_cols: cols,
                ui_fold_oct: settings.project_defaults.fold_octave,
                ui_legacy_drums: settings.project_defaults.legacy_drums,
                ev_tick: 0,
                ev_dur: step_t,
                ev_nid: settings.ui.default_active_note_id.clamp(1, 34),
                ev_row: 6,
                ev_vol: 100,
                ev_midi: 60,
                gear_slots: [(0, 0); MAX_GEAR_SLOTS],
                gear_vol: 100,
            },
            transpose_panel: TransposeGearPanelState {
                transpose_semi: 0,
                transpose_key: "ALL".to_string(),
                transpose_in_range: false,
                manual_base_midi: 50,
                rep_from_key: "piano".to_string(),
                rep_to_key: "guitar".to_string(),
                rep_remap_pitch: true,
                rep_include_gear: true,
                replace_in_range: false,
                bundle_win_ticks: 0,
                unbundle_mode: "safe".to_string(),
                unbundle_lock_inst: settings.quantizer.unbundle_lock_instrument,
                force_gear_key: "piano".to_string(),
                delete_inst_key: "drum".to_string(),
            },
            timing_panel: TimingGridPanelState {
                q_step_ticks: settings.quantizer.step_ticks,
                q_groove: settings.quantizer.groove_q,
                q_swing: settings.quantizer.swing,
                q_humanize: settings.quantizer.humanize_ticks as i32,
                q_seed: settings.quantizer.seed.max(1) as u32,
                q_mode: settings.quantizer.quant_mode.clone(),
                q_sustain_roll: settings.project_defaults.sustain_roll.clone(),
                q_empty_repeats: settings.quantizer.compress_empty_repeats,
            },
            compact5: Compact5PanelState {
                c5_target_cols: settings.compact5.target_cols,
                c5_max_passes: settings.compact5.max_passes,
                c5_max_loops: settings.compact5.max_loops,
                c5_max_subpasses: settings.compact5.max_subpasses,
                c5_tempo_mode: settings.compact5.tempo_mode.clone(),
                c5_gap_mode: settings.compact5.gap_mode.clone(),
                c5_balance_mode: settings.compact5.balance_mode.clone(),
                c5_balance_bias: settings.compact5.balance_bias,
                c5_recal_bpm: settings.compact5.recalibrate_bpm,
                c5_fallback: settings.compact5.fallback_compaction,
                c5_strict_payoff: settings.compact5.strict_payoff,
                c5_selected_range_only: false,
                c5_pinned_ranges: Vec::new(),
                c5_report_text: "Ready. Run Compress or Auto-Fit Sheet to see length savings, repeat loops, and any dropped notes.".to_string(),
                c5_leaderboard: Vec::new(),
            },
            ui: RuntimeUiState {
                right_tab: RightTab::NoteAndSong,
                status_text: "Ready. Drag-and-drop .mid / .gmsu / .gmsf / notes.zip or click Draw [2] to compose.".to_string(),
                busy_api: false,
                adapter_name,
                short_adapter,
                last_viewport_width: 960.0,
                mobile_inspector_open: false,
                mobile_edit_bar_open: false,
                multi_touch_active: false,
                last_viewport_height: 500.0,
                last_primary_press_time: 0.0,
                last_autosave_check_sec: 0.0,
                autosave_pending: false,
                last_theme_applied: None,
                last_frame_time: 0.0,
                telemetry_fps: 60.0,
                telemetry_frame_ms: 16.6,
            },
            dialogs: StudioDialogs {
                new_song: NewSongDialogState::from_settings(&settings),
                ..Default::default()
            },
            legal: LegalDialogState::default(),
            midi_import: None,
            inbox,
            imported_settings_slot: Rc::new(RefCell::new(None)),
            egui_ctx,
        };

        app.sync_snap_division();
        app.sync_draw_duration_preset();
        app.sync_ui_from_project();
        app
    }

    pub(super) fn apply_imported_midi_project(
        &mut self,
        fname: String,
        imported_proj: GMSUProject,
    ) {
        self.stop_playback();
        self.cancel_active_drag();
        self.push_undo();
        self.timing_panel.q_step_ticks = 0;
        self.doc.project = imported_proj;
        self.doc.current_path = replace_ext(&fname, "gmsu");
        self.sel.selected_idx = None;
        self.sel.multi_indices.clear();
        self.sel.selected_gmsf_cell = None;
        self.sel.multi_gmsf_cells.clear();
        self.compact5.c5_leaderboard.clear();
        self.compact5.c5_pinned_ranges.clear();
        self.tools.vp.current_page = 0;
        self.tools.vp.scroll_x_units = 0.0;
        self.mark_project_mutated();
        self.sync_ui_from_project();
        let st = self.active_step_ticks().max(1);
        self.sel.range_start_tick = 0;
        self.sel.range_end_tick = self.doc.project.duration_ticks.min(st.saturating_mul(16));
        self.ui.status_text = format!(
            "Imported {} ({} events @ {} BPM).",
            fname,
            self.doc.project.events.len(),
            self.doc.project.bpm
        );
    }
}

impl eframe::App for GmsWebStudioApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        if self.ui.last_frame_time > 0.0 && now > self.ui.last_frame_time {
            let dt = (now - self.ui.last_frame_time).clamp(0.0001, 0.5);
            self.ui.telemetry_frame_ms = (dt * 1000.0) as f32;
            self.ui.telemetry_fps = (1.0 / dt) as f32;
        }
        self.ui.last_frame_time = now;

        if self.ui.last_theme_applied != Some(self.tools.vp.theme) {
            apply_theme(ctx, self.tools.vp.theme);
            self.ui.last_theme_applied = Some(self.tools.vp.theme);
        }

        self.process_inbox(ctx);
        self.handle_dropped_files(ctx);
        if self.midi_import.is_some() {
            self.tools.vp.playhead_unit = None;
        } else {
            self.update_playhead(ctx);
        }
        self.handle_keyboard_shortcuts(ctx);

        // Periodic IndexedDB autosave (~2s debounce); skip while actively dragging
        let drag_active = !matches!(self.sel.drag_op, DragOperation::None);
        if !drag_active
            && self.ui.autosave_pending
            && (now - self.ui.last_autosave_check_sec) >= 2.0
        {
            self.ui.autosave_pending = false;
            self.ui.last_autosave_check_sec = now;
            let bytes = serialize_gmsu_bytes(&self.doc.project);
            let fname = self.doc.current_path.clone();
            #[cfg(target_arch = "wasm32")]
            {
                let inbox_c = self.inbox.clone();
                let ctx_c = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    if let Err(err) = save_autosave(&fname, &bytes).await {
                        inbox_c.borrow_mut().push(AppAsyncMsg::AutosaveErr(err));
                        ctx_c.request_repaint();
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            let _ = (save_autosave, fname, bytes);
        }
        if self.ui.autosave_pending {
            ctx.request_repaint_after(Duration::from_secs(2));
        }

        let (sample_status_text, sample_has_error) = {
            let eng = self.audio.borrow();
            (
                eng.status.badge_text(),
                matches!(eng.status, SampleBankStatus::Error(_)),
            )
        };

        self.show_menu_bar(ctx);
        self.show_toolbar(ctx);
        self.show_status_bar(ctx, &sample_status_text, sample_has_error);
        self.show_right_notebook(ctx);
        self.show_central_sequencer(ctx, frame);

        // Modals
        if let Some(ref mut imp_state) = self.midi_import {
            if let Some((fname, imported_proj)) =
                show_midi_import_dialog(ctx, imp_state, &self.api, &self.audio)
            {
                self.apply_imported_midi_project(fname, imported_proj);
            }
        }
        if self.midi_import.as_ref().is_some_and(|m| !m.open) {
            self.midi_import = None;
        }

        let is_playing = self.audio.borrow().is_playing();
        let is_compact = Self::is_compact_layout(ctx);
        let tutorial_live = TutorialLiveState {
            event_count: self.doc.project.events.len(),
            is_playing,
            view_mode: self.tools.vp.view_mode,
            midi_import_open: self.midi_import.is_some(),
            compress_tab_visible: self.ui.right_tab == RightTab::CompressSheet
                && (!is_compact || self.ui.mobile_inspector_open),
            health_check_open: self.dialogs.health_check_open,
        };
        let actions = show_dialogs(
            ctx,
            &mut self.dialogs,
            &self.doc.project,
            self.doc.project_epoch,
            &self.doc.current_path,
            self.doc.world_limit,
            self.timing_panel.q_step_ticks,
            &sample_status_text,
            sample_has_error,
            &self.ui.adapter_name,
            &self.imported_settings_slot,
            tutorial_live,
            is_compact,
        );
        for act in actions {
            match act {
                DialogAction::ApplySettings(s) | DialogAction::ImportSettingsJson(s) => {
                    self.apply_settings(s, ctx);
                }
                DialogAction::ApplySettingsAndReload(s) => {
                    self.apply_settings(s, ctx);
                    #[cfg(target_arch = "wasm32")]
                    {
                        if let Some(win) = web_sys::window() {
                            let _ = win.location().reload();
                        }
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.ui.status_text =
                            "GPU preference saved. Restart the application to switch adapters."
                                .to_string();
                    }
                }
                DialogAction::CreateNewSong { cols, bpm, ppqn } => {
                    self.stop_playback();
                    self.cancel_active_drag();
                    self.doc.user_initialized_project = true;
                    self.bump_project_epoch();
                    self.sel.undo_stack.clear();
                    self.sel.redo_stack.clear();
                    self.timing_panel.q_step_ticks = 0;
                    let st = (ppqn as u32 / 4).max(1);
                    let mut proj = GMSUProject::new(ppqn, bpm as f64);
                    proj.duration_ticks = cols.saturating_mul(st);
                    proj.fold_octave = self.note_panel.ui_fold_oct;
                    proj.legacy_drums = self.note_panel.ui_legacy_drums;
                    proj.vel_tolerance = self.note_panel.ui_vel_tol;
                    proj.metadata = format!("Created in GMSU Web Studio ({cols} cols @ {bpm} BPM)");
                    self.doc.project = proj;
                    self.doc.current_path = "untitled.gmsu".to_string();
                    self.sel.selected_idx = None;
                    self.sel.multi_indices.clear();
                    self.sel.selected_gmsf_cell = None;
                    self.sel.multi_gmsf_cells.clear();
                    self.compact5.c5_leaderboard.clear();
                    self.compact5.c5_pinned_ranges.clear();
                    self.sel.range_start_tick = 0;
                    self.sel.range_end_tick = cols.saturating_mul(st).min(st.saturating_mul(16));
                    self.tools.vp.current_page = 0;
                    self.tools.vp.scroll_x_units = 0.0;
                    self.doc.is_dirty = false;
                    self.doc.gmsf_dirty = true;
                    self.doc.cols_cache_valid = false;
                    self.doc.spatial_index = None;
                    self.tools.render_cache = None;
                    self.sync_ui_from_project();
                    self.ui.autosave_pending = true;
                    self.ui.status_text = format!("New blank song ({cols} cols @ {bpm} BPM).");
                }
                DialogAction::SaveApiBaseUrl(url) => match ApiClient::try_new(url) {
                    Ok(client) => {
                        self.api = client;
                        if let Err(e) = save_api_base_url(&self.api.base_url) {
                            self.ui.status_text = e;
                        } else {
                            self.ui.status_text = "Server connection URL updated.".to_string();
                        }
                    }
                    Err(e) => {
                        self.ui.status_text = format!("Invalid server URL: {e}");
                    }
                },
                DialogAction::TriggerLoadSampleZip => {
                    self.trigger_open_sample_zip_dialog(ctx);
                }
                DialogAction::RetryLoadDefaultSamples => {
                    spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                }
                DialogAction::OpenLegalModal => {
                    self.legal.open_tab(LegalTab::Notice);
                }
                DialogAction::SetTutorialSeen(seen) => {
                    let _ = save_tutorial_seen(seen);
                }
            }
        }

        show_legal_modal(ctx, &mut self.legal);
    }
}
