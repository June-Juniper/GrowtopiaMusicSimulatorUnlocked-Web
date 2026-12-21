//! Main `GmsWebStudioApp` implementing `eframe::App` with dual-projection `GMSU` / `GMSF`
//! GPU sequencer (`gms-renderer`), 4-tab workstation notebook, Web Audio playback,
//! MIDI Import Studio modal, and typed `gms-server` integration.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use egui::{CornerRadius, Key, Modifiers, PointerButton, Pos2, Rect, RichText, Sense, Vec2};
use gms_audio::export::{encode_flac_stereo_f32, encode_wav_stereo_f32};
use gms_audio::render::{try_render_gmsf_grid, try_render_gmsu_events};
use gms_core_public::codecs::gmsf_io::{
    parse_gmsf_bytes, serialize_gmsf_project, GMSFProject,
};
use gms_core_public::codecs::gmsu_io::{parse_gmsu_bytes, serialize_gmsu_bytes};
use gms_core_public::codecs::smf::{gmsf_to_midi_bytes, gmsu_to_midi_bytes};
use gms_core_public::codecs::unroll::{
    gmsf_to_gmsu, resolve_project_step_ticks, try_unroll_gmsu_events, unroll_tempo_map,
};
use gms_core_public::models::cells::{is_musical_note_id, AudioGearCell, Cell};
use gms_core_public::models::gmsu::{GMSUEvent, GMSUProject};
use gms_core_public::registry::{
    choose_pitch_candidate, default_base_midi_for_key, default_base_midi_map, get_note_info,
    instrument_pitch_lookup, note_id_to_instrument_key, DRUM_MIDI_NOTES, DRUM_ROWS_FIXED,
    DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS, ID_AUDIO_GEAR, ID_BLANK, ID_EMPTY,
    ID_REPEAT_END, ID_REPEAT_START, INSTRUMENT_KEYS, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use gms_core_public::round_half_up_clamped;
use gms_core_public::settings::AppSettings;
use gms_renderer::sequencer::{
    note_instrument_key, SequencerRenderData, SequencerToolMode, SequencerViewMode,
    SequencerViewportState, SequencerWgpuCallback, DRUM_NAMES,
};
use gms_renderer::theme::{apply_theme, instrument_color, ThemeMode};

use crate::api::{
    decode_gmsu_b64, encode_gmsu_b64, ApiClient, AutoSweepRequest, AutoSweepResponse,
    BundleAction, BundleRequest, BundleResponse, CompactRequest, CompactTrackResultDto,
    GrooveRequest, GrooveResponse,
};
use crate::dialogs::{show_dialogs, DialogAction, NewSongDialogState, StudioDialogs};
use crate::legal::{
    show_disclaimer_strip_inline, show_legal_modal, LegalDialogState, LegalTab,
};
use crate::midi_import::{show_midi_import_dialog, MidiImportState};
use crate::storage::{
    load_api_base_url, load_autosave, load_settings, open_file_picker, save_api_base_url,
    save_autosave, save_settings, trigger_file_download, AutosaveRecord,
};
use crate::web_audio::{
    load_custom_notes_zip, spawn_load_default_sample_bank, SampleBankStatus, WebAudioEngine,
};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapInstrumentMode {
    ByNoteId,
    ByInstrument,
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
enum DragOperation {
    None,
    DrawNote {
        event_idx: usize,
        anchor_tick: u32,
    },
    DrawGmsfPaint {
        last_cell: Option<(u8, u32)>,
    },
    EraseNotes {
        erased_any: bool,
    },
    MoveNotes {
        orig_positions: Vec<(usize, u32, u8, [u8; 10])>,
        start_tick: i64,
        start_row: i32,
        moved: bool,
    },
    ResizeNotes {
        orig_durs: Vec<(usize, u32)>,
        start_tick: i64,
        resized: bool,
    },
    Marquee {
        origin_local: Pos2,
        current_local: Pos2,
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
        bytes: Vec<u8>,
    },
    SampleZipLoaded {
        filename: String,
        bytes: Vec<u8>,
    },
    AutosaveRestored(Option<AutosaveRecord>),
    AutosaveErr(String),
}

/// 100%-Rust GMSU Studio Web Application (`eframe::App`).
pub struct GmsWebStudioApp {
    pub settings: AppSettings,
    pub api: ApiClient,
    pub audio: Rc<RefCell<WebAudioEngine>>,

    pub project: GMSUProject,
    pub project_epoch: u64,
    pub user_initialized_project: bool,
    pub current_path: String,
    pub is_dirty: bool,
    pub gmsf_cache: Option<GMSFProject>,
    pub gmsf_dirty: bool,
    gmsf_playback_bpm: u16,

    pub vp: SequencerViewportState,
    pub tool: StudioTool,
    pub snap_to_grid: bool,
    pub snap_division: String,
    pub draw_dur_preset: String,
    pub audition_on_click: bool,
    pub loop_playback: bool,
    pub auto_scroll_playback: bool,
    last_viewport_width: f32,
    pub active_note_id: u8,
    pub draw_vol_pct: u8,
    pub world_limit: u32,

    pub selected_idx: Option<usize>,
    pub multi_indices: Vec<usize>,
    pub selected_gmsf_cell: Option<(u8, u32)>,
    pub multi_gmsf_cells: Vec<(u8, u32)>,
    pub range_start_tick: u32,
    pub range_end_tick: u32,

    clipboard: Vec<GMSUEvent>,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    drag_op: DragOperation,
    pending_drag_undo: Option<UndoSnapshot>,

    pub right_tab: RightTab,
    pub status_text: String,
    pub busy_api: bool,
    pub adapter_name: String,
    pub render_cache: Option<ArcRenderCache>,

    // Right Tab 1: Note & Song fields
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

    // Right Tab 2: Transpose & Audio Gear
    transpose_semi: i32,
    transpose_key: String,
    transpose_in_range: bool,
    manual_base_midi: i32,
    swap_inst_mode: SwapInstrumentMode,
    rep_from_id: u8,
    rep_to_id: u8,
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

    // Right Tab 3: Timing & Sheet Grid
    q_step_ticks: u32,
    q_groove: f64,
    q_swing: f64,
    q_humanize: i32,
    q_seed: u32,
    q_mode: String,
    q_sustain_roll: String,
    q_empty_repeats: bool,

    // Right Tab 4: Compress Sheet (Compact 5.1)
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

    // Modals & Async Inboxes
    pub dialogs: StudioDialogs,
    pub legal: LegalDialogState,
    pub midi_import: Option<MidiImportState>,
    pub inbox: Rc<RefCell<Vec<AppAsyncMsg>>>,
    pub imported_settings_slot: Rc<RefCell<Option<Result<AppSettings, String>>>>,
    egui_ctx: egui::Context,

    // Mobile / Touch & Telemetry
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
    playback_timeline_cols: Vec<usize>,
    playback_unrolled_tempo_proj: Option<GMSUProject>,
    playback_step_ticks: u32,
}

type ArcRenderCache = std::sync::Arc<SequencerRenderData>;

impl GmsWebStudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut settings = load_settings();
        settings.validate();

        let api_url = load_api_base_url();
        let api = ApiClient::new(api_url);
        let audio = WebAudioEngine::new(settings.audio.sample_rate);
        spawn_load_default_sample_bank(audio.clone(), Some(cc.egui_ctx.clone()));

        let mut adapter_name = "Software / WebGPU".to_string();
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            gms_renderer::init_sequencer_resources(rs);
            let info = rs.adapter.get_info();
            adapter_name = format!("{} ({:?})", info.name, info.backend);
        }

        let theme = if settings.ui.theme.eq_ignore_ascii_case("light") {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        apply_theme(&cc.egui_ctx, theme);

        let app = Self::build_initial_state(
            settings,
            api,
            audio,
            adapter_name,
            cc.egui_ctx.clone(),
        );
        let inbox = app.inbox.clone();

        #[cfg(target_arch = "wasm32")]
        {
            let ctx_c = cc.egui_ctx.clone();
            let inbox_c = inbox;
            wasm_bindgen_futures::spawn_local(async move {
                if let Ok(rec) = load_autosave().await {
                    inbox_c.borrow_mut().push(AppAsyncMsg::AutosaveRestored(rec));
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
            "Test".to_string(),
            egui::Context::default(),
        )
    }

    fn build_initial_state(
        settings: AppSettings,
        api: ApiClient,
        audio: Rc<RefCell<WebAudioEngine>>,
        adapter_name: String,
        egui_ctx: egui::Context,
    ) -> Self {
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
            project,
            project_epoch: 0,
            user_initialized_project: false,
            current_path: "untitled.gmsu".to_string(),
            is_dirty: false,
            gmsf_cache: None,
            gmsf_dirty: true,
            gmsf_playback_bpm: bpm,
            vp,
            tool,
            snap_to_grid: settings.ui.snap_to_grid,
            snap_division: settings.ui.snap_division.clone(),
            draw_dur_preset: settings.ui.draw_dur_preset.clone(),
            audition_on_click: settings.ui.audition_on_click,
            loop_playback: settings.ui.loop_playback,
            auto_scroll_playback: true,
            last_viewport_width: 960.0,
            active_note_id: settings.ui.default_active_note_id.clamp(1, 34),
            draw_vol_pct: settings.ui.default_draw_vol_pct.clamp(1, 100),
            world_limit: settings.project_defaults.world_limit.clamp(1, 100_000),
            selected_idx: None,
            multi_indices: Vec::new(),
            selected_gmsf_cell: None,
            multi_gmsf_cells: Vec::new(),
            range_start_tick: 0,
            range_end_tick: step_t.saturating_mul(16),
            clipboard: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            drag_op: DragOperation::None,
            pending_drag_undo: None,
            right_tab: RightTab::NoteAndSong,
            status_text: "Ready. Drag-and-drop .mid / .gmsu / .gmsf / notes.zip or click Draw [2] to compose.".to_string(),
            busy_api: false,
            adapter_name,
            render_cache: None,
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
            transpose_semi: 0,
            transpose_key: "ALL".to_string(),
            transpose_in_range: false,
            manual_base_midi: 50,
            swap_inst_mode: SwapInstrumentMode::ByNoteId,
            rep_from_id: 1,
            rep_to_id: 20,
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
            q_step_ticks: settings.quantizer.step_ticks,
            q_groove: settings.quantizer.groove_q,
            q_swing: settings.quantizer.swing,
            q_humanize: settings.quantizer.humanize_ticks as i32,
            q_seed: settings.quantizer.seed.max(1) as u32,
            q_mode: settings.quantizer.quant_mode.clone(),
            q_sustain_roll: settings.project_defaults.sustain_roll.clone(),
            q_empty_repeats: settings.quantizer.compress_empty_repeats,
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
            dialogs: StudioDialogs {
                new_song: NewSongDialogState::from_settings(&settings),
                ..Default::default()
            },
            legal: LegalDialogState::new(),
            midi_import: None,
            inbox,
            imported_settings_slot: Rc::new(RefCell::new(None)),
            egui_ctx,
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
            playback_timeline_cols: Vec::new(),
            playback_unrolled_tempo_proj: None,
            playback_step_ticks: step_t,
        };

        app.sync_snap_division();
        app.sync_draw_duration_preset();
        app.sync_ui_from_project();
        app
    }

    // ========================================================================
    // Project / Grid Helpers
    // ========================================================================

    fn active_step_ticks(&self) -> u32 {
        let ov = (self.q_step_ticks > 0).then_some(self.q_step_ticks);
        resolve_project_step_ticks(&self.project, ov).max(1)
    }

    fn total_project_cols(&self) -> u32 {
        let st = self.active_step_ticks();
        let max_ev_t = self
            .project
            .events
            .iter()
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(0);
        let max_t = self.project.duration_ticks.max(max_ev_t);
        max_t.div_ceil(st).max(1)
    }

    fn snap_tick(&self, raw_tick: i64) -> u32 {
        let t = raw_tick.max(0) as u32;
        if !self.snap_to_grid {
            return t;
        }
        let div = self.vp.snap_step_ticks.max(1);
        (t / div) * div
    }

    fn sync_snap_division(&mut self) {
        let st = self.active_step_ticks().max(1);
        let ppqn = self.project.ppqn.max(1) as u32;
        self.vp.step_ticks = st;
        self.vp.snap_step_ticks = if !self.snap_to_grid || self.snap_division.starts_with("Free") {
            1
        } else if self.snap_division.starts_with("1/64") {
            (ppqn / 16).max(1)
        } else if self.snap_division.starts_with("1/32") {
            (ppqn / 8).max(1)
        } else if self.snap_division.starts_with("1/24") {
            (ppqn / 6).max(1)
        } else if self.snap_division.starts_with("1/8") {
            (ppqn / 2).max(1)
        } else if self.snap_division.starts_with("1/4") {
            ppqn
        } else {
            st
        };
        self.vp.sync_square_grid();
    }

    fn sync_draw_duration_preset(&mut self) {
        let st = self.active_step_ticks().max(1);
        let ppqn = self.project.ppqn.max(1) as u32;
        self.vp.draw_duration_ticks = if self.draw_dur_preset.starts_with("1/64") {
            (ppqn / 16).max(1)
        } else if self.draw_dur_preset.starts_with("1/32") {
            (ppqn / 8).max(1)
        } else if self.draw_dur_preset.starts_with("1/8") {
            (ppqn / 2).max(1)
        } else if self.draw_dur_preset.starts_with("1/4") {
            ppqn
        } else if self.draw_dur_preset.starts_with("1/2") {
            ppqn * 2
        } else if self.draw_dur_preset.starts_with("1 Bar") {
            ppqn * 4
        } else if self.draw_dur_preset.starts_with("2 Bars") {
            ppqn * 8
        } else {
            st
        };
    }

    fn sync_ui_from_project(&mut self) {
        self.ui_bpm = self.project.bpm;
        self.ui_ppqn = self.project.ppqn;
        self.ui_vel_tol = self.project.vel_tolerance;
        self.ui_total_cols = self.total_project_cols();
        self.ui_fold_oct = self.project.fold_octave;
        self.ui_legacy_drums = self.project.legacy_drums;
        self.sync_snap_division();
        self.sync_selected_inspector();
    }

    fn sync_selected_inspector(&mut self) {
        if let Some(idx) = self.selected_idx {
            if let Some(ev) = self.project.events.get(idx) {
                self.ev_tick = ev.tick;
                self.ev_dur = ev.duration_ticks;
                self.ev_nid = ev.note_id;
                self.ev_row = ev.row_y;
                self.ev_vol = ev.vol_pct;
                self.ev_midi = ev.raw_midi;
                for s in 0..MAX_GEAR_SLOTS {
                    self.gear_slots[s] = (ev.gear_data[s * 2], ev.gear_data[s * 2 + 1]);
                }
                self.gear_vol = ev.vol_pct;
            }
        }
    }

    fn max_undo_depth(&self) -> usize {
        if self.project.events.len() > LARGE_PROJECT_UNDO_THRESHOLD {
            MAX_LARGE_UNDO_DEPTH
        } else {
            MAX_UNDO_DEPTH
        }
    }

    fn bump_project_epoch(&mut self) {
        self.project_epoch = self.project_epoch.wrapping_add(1);
        self.busy_api = false;
    }

    fn mark_project_mutated(&mut self) {
        self.user_initialized_project = true;
        self.bump_project_epoch();
        self.is_dirty = true;
        self.gmsf_dirty = true;
        self.render_cache = None;
        self.autosave_pending = true;
        self.ui_total_cols = self.total_project_cols();
    }

    fn capture_undo_snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            project: self.project.clone(),
            selected_idx: self.selected_idx,
            multi_indices: self.multi_indices.clone(),
            range_start_tick: self.range_start_tick,
            range_end_tick: self.range_end_tick,
            c5_pinned_ranges: self.c5_pinned_ranges.clone(),
        }
    }

    fn push_undo(&mut self) {
        let snap = self.capture_undo_snapshot();
        self.push_undo_snapshot(snap);
    }

    fn push_undo_snapshot(&mut self, snap: UndoSnapshot) {
        self.undo_stack.push(snap);
        let cap = self.max_undo_depth();
        while self.undo_stack.len() > cap {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn undo(&mut self) {
        let Some(prev) = self.undo_stack.pop() else {
            self.status_text = "Nothing to undo.".to_string();
            return;
        };
        self.redo_stack.push(self.capture_undo_snapshot());
        self.project = prev.project;
        self.selected_idx = prev.selected_idx;
        self.multi_indices = prev.multi_indices;
        self.range_start_tick = prev.range_start_tick;
        self.range_end_tick = prev.range_end_tick;
        self.c5_pinned_ranges = prev.c5_pinned_ranges;
        self.mark_project_mutated();
        self.sync_ui_from_project();
        self.status_text = "Undid last edit.".to_string();
    }

    fn redo(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            self.status_text = "Nothing to redo.".to_string();
            return;
        };
        self.undo_stack.push(self.capture_undo_snapshot());
        self.project = next.project;
        self.selected_idx = next.selected_idx;
        self.multi_indices = next.multi_indices;
        self.range_start_tick = next.range_start_tick;
        self.range_end_tick = next.range_end_tick;
        self.c5_pinned_ranges = next.c5_pinned_ranges;
        self.mark_project_mutated();
        self.sync_ui_from_project();
        self.status_text = "Redid edit.".to_string();
    }

    /// Builds a direct quantized 14xW GMSF view snapshot from `self.project` when `gmsf_dirty`.
    fn ensure_gmsf_cache(&mut self) -> Result<&GMSFProject, String> {
        if self.gmsf_dirty || self.gmsf_cache.is_none() {
            let st = self.active_step_ticks().max(1);
            let cols = self.total_project_cols();
            let gmsf = build_gmsf_grid_from_project_with_opts(
                &self.project,
                st,
                cols,
                &self.q_mode,
                &self.q_sustain_roll,
                self.q_empty_repeats,
            )?;
            self.gmsf_cache = Some(gmsf);
            self.gmsf_dirty = false;
        }
        Ok(self.gmsf_cache.as_ref().unwrap())
    }

    fn build_render_data(&mut self) -> ArcRenderCache {
        if let Some(ref cached) = self.render_cache {
            return cached.clone();
        }
        let st = self.active_step_ticks().max(1);
        let mut data = SequencerRenderData::from_gmsu_project(
            &self.project,
            self.selected_idx,
            &self.multi_indices,
            Some(st),
        );
        data.is_dragging_move = matches!(self.drag_op, DragOperation::MoveNotes { .. });
        data.target_cols = self.c5_target_cols;
        data.world_limit_cols = self.world_limit;
        data.range_start_tick = self.range_start_tick;
        data.range_end_tick = self.range_end_tick;
        data.range_start_col = self.range_start_tick / st;
        data.range_end_col = self.range_end_tick.div_ceil(st).max(data.range_start_col + 1);
        data.telemetry_fps = self.telemetry_fps;
        data.telemetry_frame_ms = self.telemetry_frame_ms;
        data.adapter_name = self.adapter_name.clone();

        if self.vp.view_mode == SequencerViewMode::Gmsf {
            let sel_cell = self.selected_gmsf_cell;
            let multi_cells = self.multi_gmsf_cells.clone();
            match self.ensure_gmsf_cache() {
                Ok(gmsf) => {
                    let gmsf = gmsf.clone();
                    data.populate_from_gmsf(&gmsf, sel_cell, &multi_cells);
                }
                Err(msg) => {
                    self.vp.view_mode = SequencerViewMode::Gmsu;
                    self.status_text = msg;
                }
            }
        }

        let arc = std::sync::Arc::new(data);
        self.render_cache = Some(arc.clone());
        arc
    }

    // ========================================================================
    // Audio Playback & Audition
    // ========================================================================

    fn start_playback(&mut self, from_range: bool) {
        let st = self.active_step_ticks().max(1);
        let mut eng = self.audio.borrow_mut();
        eng.resume_on_gesture();

        match self.vp.view_mode {
            SequencerViewMode::Gmsu => {
                let start_tick = if from_range {
                    self.range_start_tick
                } else {
                    0
                };
                let end_tick = if from_range && self.range_end_tick > self.range_start_tick {
                    Some(self.range_end_tick)
                } else {
                    None
                };
                let rendered = match try_render_gmsu_events(
                    &self.project,
                    &eng.bank,
                    start_tick,
                    end_tick,
                    Some(st),
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        self.status_text = format!("Playback error: {e}");
                        return;
                    }
                };
                let (_, col_timeline, _) =
                    try_unroll_gmsu_events(&self.project, start_tick, end_tick, Some(st))
                        .unwrap_or_default();
                let (origin_sec, span_sec, unrolled_tempo_proj) = if col_timeline.is_empty() {
                    let o_sec = self.project.tick_to_seconds(start_tick as f64);
                    let s_sec = if let Some(et) = end_tick {
                        (self.project.tick_to_seconds(et as f64) - o_sec).max(0.1)
                    } else {
                        (self.project.duration_seconds() - o_sec).max(0.25)
                    };
                    (o_sec, s_sec, None)
                } else {
                    let u_proj = build_unrolled_tempo_project(&self.project, &col_timeline, st);
                    let (o_sec, s_sec) = compute_unrolled_gmsu_span_sec(
                        &u_proj,
                        &col_timeline,
                        st,
                        start_tick,
                        rendered.duration_seconds,
                        from_range,
                    );
                    (o_sec, s_sec, Some(u_proj))
                };
                self.playback_timeline_cols = col_timeline;
                self.playback_unrolled_tempo_proj = unrolled_tempo_proj;
                self.playback_step_ticks = st;
                match eng.play_stereo_f32(
                    &rendered.stereo_interleaved,
                    rendered.sample_rate,
                    origin_sec,
                    self.loop_playback,
                    span_sec,
                    from_range,
                ) {
                    Ok(()) => {
                        self.status_text = if from_range {
                            format!("Playing range [{start_tick}..{}]...", end_tick.unwrap_or(self.project.duration_ticks))
                        } else {
                            format!("Playing GMSU ({:.1}s)...", span_sec)
                        };
                    }
                    Err(e) => self.status_text = format!("Playback error: {e}"),
                }
            }
            SequencerViewMode::Gmsf => {
                drop(eng);
                let mut gmsf = match self.ensure_gmsf_cache() {
                    Ok(g) => g.clone(),
                    Err(msg) => {
                        self.status_text = format!("Playback error: {msg}");
                        return;
                    }
                };
                let start_col = if from_range {
                    ((self.range_start_tick / st) as usize).min(gmsf.columns.saturating_sub(1))
                } else {
                    0
                };
                if from_range && self.range_end_tick > self.range_start_tick {
                    let end_col_excl = (self.range_end_tick.div_ceil(st) as usize)
                        .clamp(start_col + 1, gmsf.columns.max(start_col + 1))
                        .min(gmsf.columns);
                    gmsf.columns = end_col_excl;
                    for row in &mut gmsf.grid {
                        row.truncate(end_col_excl);
                    }
                }
                let mut eng = self.audio.borrow_mut();
                let rendered = match try_render_gmsf_grid(&gmsf, &eng.bank, start_col) {
                    Ok(r) => r,
                    Err(e) => {
                        self.status_text = format!("Playback error: {e}");
                        return;
                    }
                };
                let sec_per_step = 15.0 / gmsf.bpm.clamp(1, 1000) as f64;
                let min_span = if from_range { 0.05 } else { 0.25 };
                let span_sec = (rendered.col_timeline.len() as f64 * sec_per_step).max(min_span);
                self.gmsf_playback_bpm = gmsf.bpm.clamp(1, 1000);
                self.playback_timeline_cols = rendered.col_timeline;
                self.playback_unrolled_tempo_proj = None;
                match eng.play_stereo_f32(
                    &rendered.stereo_interleaved,
                    rendered.sample_rate,
                    0.0,
                    self.loop_playback,
                    span_sec,
                    from_range,
                ) {
                    Ok(()) => {
                        self.status_text = if from_range {
                            format!(
                                "Playing 14-Row GMSF range [step {}..{}]...",
                                start_col + 1,
                                gmsf.columns
                            )
                        } else {
                            format!(
                                "Playing 14-Row GMSF sheet from step {}...",
                                start_col + 1
                            )
                        };
                    }
                    Err(e) => self.status_text = format!("Playback error: {e}"),
                }
            }
        }
    }

    fn stop_playback(&mut self) {
        self.audio.borrow_mut().stop();
        self.vp.playhead_unit = None;
        self.playback_timeline_cols.clear();
        self.playback_unrolled_tempo_proj = None;
        self.status_text = "Playback stopped.".to_string();
    }

    fn toggle_playback(&mut self) {
        if self.audio.borrow().is_playing() {
            self.stop_playback();
        } else {
            self.start_playback(false);
        }
    }

    fn update_playhead(&mut self, ctx: &egui::Context) {
        let song_sec_opt = self.audio.borrow_mut().poll_song_seconds();
        if let Some(sec) = song_sec_opt {
            let playhead_unit = match self.vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let tick = resolve_gmsu_playhead_tick(
                        &self.project,
                        self.playback_unrolled_tempo_proj.as_ref(),
                        &self.playback_timeline_cols,
                        self.playback_step_ticks,
                        sec,
                    );
                    self.vp.playhead_unit = Some(tick);
                    tick
                }
                SequencerViewMode::Gmsf => {
                    let bpm = self.gmsf_playback_bpm.clamp(1, 1000) as f64;
                    let sec_per_step = 15.0 / bpm;
                    let step_pos = (sec / sec_per_step).max(0.0);
                    let idx = (step_pos as usize)
                        .min(self.playback_timeline_cols.len().saturating_sub(1));
                    let col = self
                        .playback_timeline_cols
                        .get(idx)
                        .copied()
                        .unwrap_or(step_pos as usize);
                    self.vp.playhead_unit = Some(col as f32);
                    col as f32
                }
            };

            if self.auto_scroll_playback {
                let st = self.active_step_ticks().max(1) as f32;
                let units_per_col = match self.vp.view_mode {
                    SequencerViewMode::Gmsu => st,
                    SequencerViewMode::Gmsf => 1.0,
                };
                if self.vp.page_mode_100 {
                    let page_size = self.vp.page_size_cols.max(1);
                    let col = (playhead_unit / units_per_col).max(0.0) as u32;
                    let target_page = col / page_size;
                    if self.vp.current_page != target_page {
                        self.vp.current_page = target_page;
                        self.vp.scroll_x_units =
                            target_page.saturating_mul(page_size) as f32 * units_per_col;
                        self.render_cache = None;
                    }
                } else {
                    let grid_w = (self.last_viewport_width - self.vp.sidebar_width).max(120.0);
                    let ppc = self.vp.pixels_per_col.max(4.0);
                    let visible_units = (grid_w / ppc) * units_per_col;
                    if playhead_unit < self.vp.scroll_x_units
                        || playhead_unit > self.vp.scroll_x_units + visible_units * 0.82
                    {
                        self.vp.scroll_x_units =
                            (playhead_unit - visible_units * 0.18).max(0.0);
                    }
                }
            }
            ctx.request_repaint();
        } else if self.vp.playhead_unit.is_some() {
            self.vp.playhead_unit = None;
        }
    }

    fn audition_event(&mut self, ev: &GMSUEvent) {
        if !self.audition_on_click {
            return;
        }
        let mut eng = self.audio.borrow_mut();
        eng.resume_on_gesture();
        let gd = if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            Some(ev.gear_data.as_slice())
        } else {
            None
        };
        let st = self.active_step_ticks();
        let spt = (60.0 / self.project.bpm.max(1) as f64) / self.project.ppqn.max(1) as f64;
        eng.audition_cell(
            ev.note_id,
            ev.row_y,
            ev.vol_pct,
            gd,
            Some(ev.duration_ticks),
            Some(st),
            Some(spt),
        );
    }

    // ========================================================================
    // Editing Actions (Local Public Operations)
    // ========================================================================

    fn explicit_selected_note_indices(&self) -> Vec<usize> {
        let mut set = BTreeSet::new();
        if let Some(i) = self.selected_idx {
            if i < self.project.events.len() {
                set.insert(i);
            }
        }
        for &i in &self.multi_indices {
            if i < self.project.events.len() {
                set.insert(i);
            }
        }
        set.into_iter().collect()
    }

    /// Sets `range_start_tick..range_end_tick` to the step-aligned bounding span of selected notes.
    pub fn set_range_from_selected_notes(&mut self) {
        let indices = self.explicit_selected_note_indices();
        if indices.is_empty() {
            return;
        }
        let st = self.active_step_ticks().max(1);
        let mut min_tick = u32::MAX;
        let mut max_end_tick = 0u32;
        for idx in indices {
            let ev = &self.project.events[idx];
            min_tick = min_tick.min(ev.tick);
            let ev_end = ev.tick.saturating_add(ev.duration_ticks.max(1));
            max_end_tick = max_end_tick.max(ev_end);
        }
        let start_col = min_tick / st;
        let aligned_start = start_col.saturating_mul(st);
        let end_col = max_end_tick.div_ceil(st).max(start_col.saturating_add(1));
        let aligned_end = end_col.saturating_mul(st);
        self.range_start_tick = aligned_start;
        self.range_end_tick = aligned_end;
        self.render_cache = None;
    }

    /// Resolves `(tick_range, tick_ranges)` for Compact 5.1 requests based on UI mode & pins.
    pub fn active_compact_tick_ranges(&self) -> (Option<(u32, u32)>, Option<Vec<(u32, u32)>>) {
        if !self.c5_selected_range_only {
            return (None, None);
        }
        if !self.c5_pinned_ranges.is_empty() {
            return (None, Some(self.c5_pinned_ranges.clone()));
        }
        if self.range_end_tick > self.range_start_tick {
            return (Some((self.range_start_tick, self.range_end_tick)), None);
        }
        (None, None)
    }

    fn active_selection_indices(&self) -> Vec<usize> {
        let mut set = BTreeSet::new();
        if let Some(i) = self.selected_idx {
            if i < self.project.events.len() {
                set.insert(i);
            }
        }
        for &i in &self.multi_indices {
            if i < self.project.events.len() {
                set.insert(i);
            }
        }
        if set.is_empty() && self.range_end_tick > self.range_start_tick {
            for (idx, ev) in self.project.events.iter().enumerate() {
                if ev.tick >= self.range_start_tick && ev.tick < self.range_end_tick {
                    set.insert(idx);
                }
            }
        }
        set.into_iter().collect()
    }

    fn action_smart_delete(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            self.status_text = "No notes selected or in range to delete.".to_string();
            return;
        }
        self.push_undo();
        let del_set: BTreeSet<usize> = targets.into_iter().collect();
        let mut new_evs = Vec::with_capacity(self.project.events.len());
        for (i, ev) in self.project.events.iter().enumerate() {
            if !del_set.contains(&i) {
                new_evs.push(ev.clone());
            }
        }
        let removed = self.project.events.len() - new_evs.len();
        self.project.events = new_evs;
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = format!("Deleted {removed} note(s).");
    }

    fn action_delete_range(&mut self) {
        if self.range_end_tick <= self.range_start_tick {
            return;
        }
        self.push_undo();
        let before = self.project.events.len();
        let (r0, r1) = (self.range_start_tick, self.range_end_tick);
        self.project.events.retain(|e| e.tick < r0 || e.tick >= r1);
        let removed = before - self.project.events.len();
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = format!("Cleared {removed} note(s) in range [{r0}..{r1}].");
    }

    fn action_ripple_delete_range(&mut self) {
        if self.range_end_tick <= self.range_start_tick {
            return;
        }
        let span = self.range_end_tick - self.range_start_tick;
        let (r0, r1) = (self.range_start_tick, self.range_end_tick);
        self.push_undo();
        self.project.events.retain(|e| e.tick < r0 || e.tick >= r1);
        for ev in &mut self.project.events {
            if ev.tick >= r1 {
                ev.tick -= span;
            }
        }
        self.project.duration_ticks = self.project.duration_ticks.saturating_sub(span).max(1);
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = format!("Ripple-deleted {span} ticks.");
    }

    fn action_insert_silence_range(&mut self) {
        let span = self
            .range_end_tick
            .saturating_sub(self.range_start_tick)
            .max(self.active_step_ticks());
        let r0 = self.range_start_tick;
        self.push_undo();
        for ev in &mut self.project.events {
            if ev.tick >= r0 {
                ev.tick = ev.tick.saturating_add(span);
            }
        }
        self.project.duration_ticks = self.project.duration_ticks.saturating_add(span);
        self.mark_project_mutated();
        self.status_text = format!("Inserted {span} ticks of space at {r0}.");
    }

    fn action_copy(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            self.status_text = "Nothing selected to copy.".to_string();
            return;
        }
        let min_tick = targets
            .iter()
            .filter_map(|&i| self.project.events.get(i))
            .map(|e| e.tick)
            .min()
            .unwrap_or(0);
        self.clipboard = targets
            .iter()
            .filter_map(|&i| self.project.events.get(i).cloned())
            .map(|mut e| {
                e.tick = e.tick.saturating_sub(min_tick);
                e
            })
            .collect();
        self.status_text = format!("Copied {} note(s) to clipboard.", self.clipboard.len());
    }

    fn action_cut(&mut self) {
        self.action_copy();
        if !self.clipboard.is_empty() {
            self.action_smart_delete();
        }
    }

    fn action_paste(&mut self) {
        if self.clipboard.is_empty() {
            self.status_text = "Clipboard is empty.".to_string();
            return;
        }
        if self.project.events.len().saturating_add(self.clipboard.len()) > MAX_CLIENT_EVENTS {
            self.status_text = format!(
                "Cannot paste: would exceed {MAX_CLIENT_EVENTS} note limit."
            );
            return;
        }
        let anchor = self.range_start_tick;
        self.push_undo();
        let mut new_indices = Vec::with_capacity(self.clipboard.len());
        for ev in &self.clipboard {
            let mut copy = ev.clone();
            copy.tick = anchor.saturating_add(copy.tick);
            let idx = self.project.events.len();
            self.project.events.push(copy);
            new_indices.push(idx);
        }
        self.selected_idx = new_indices.first().copied();
        self.multi_indices = new_indices;
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.status_text = format!("Pasted {} note(s) at tick {anchor}.", self.clipboard.len());
    }

    fn action_duplicate(&mut self) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        if self.project.events.len().saturating_add(targets.len()) > MAX_CLIENT_EVENTS {
            self.status_text = format!(
                "Cannot duplicate: would exceed {MAX_CLIENT_EVENTS} note limit."
            );
            return;
        }
        let min_t = targets
            .iter()
            .filter_map(|&i| self.project.events.get(i))
            .map(|e| e.tick)
            .min()
            .unwrap_or(0);
        let max_t = targets
            .iter()
            .filter_map(|&i| self.project.events.get(i))
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(min_t);
        let st = self.active_step_ticks();
        let shift = (max_t.saturating_sub(min_t)).max(st);

        self.push_undo();
        let mut clones = Vec::with_capacity(targets.len());
        let mut new_indices = Vec::new();
        for &i in &targets {
            if let Some(mut ev) = self.project.events.get(i).cloned() {
                ev.tick = ev.tick.saturating_add(shift);
                clones.push(ev);
            }
        }
        for c in clones {
            new_indices.push(self.project.events.len());
            self.project.events.push(c);
        }
        self.selected_idx = new_indices.first().copied();
        self.multi_indices = new_indices;
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.status_text = format!("Duplicated {} note(s) (+{shift} ticks).", targets.len());
    }

    fn action_select_all(&mut self) {
        self.multi_indices = (0..self.project.events.len()).collect();
        self.selected_idx = self.multi_indices.first().copied();
        self.render_cache = None;
        self.sync_selected_inspector();
        self.status_text = format!("Selected all {} event(s).", self.multi_indices.len());
    }

    fn action_clear_all_notes(&mut self) {
        if self.project.events.is_empty() {
            return;
        }
        self.push_undo();
        self.project.events.clear();
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = "Cleared all notes from song.".to_string();
    }

    fn action_nudge_horizontal(&mut self, dir: i32, fine: bool) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let step = if fine {
            1i64
        } else {
            self.vp.snap_step_ticks.max(1) as i64
        };
        let delta = dir as i64 * step;
        self.push_undo();
        for i in targets {
            if let Some(ev) = self.project.events.get_mut(i) {
                ev.tick = (ev.tick as i64 + delta).max(0) as u32;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    fn action_nudge_vertical(&mut self, dir: i32) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        self.push_undo();
        for i in targets {
            let Some((cell_type, nid, cur_row, cur_gd)) = self
                .project
                .events
                .get(i)
                .map(|e| (e.cell_type, e.note_id, e.row_y, e.gear_data))
            else {
                continue;
            };
            let ny = (cur_row as i32 + dir).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
            let actual_delta = ny as i32 - cur_row as i32;
            let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
            let new_gd = if is_gear {
                shift_gear_data_rows(&cur_gd, actual_delta)
            } else {
                cur_gd
            };
            let raw_midi = if is_gear {
                compute_gear_raw_midi(&self.project, nid, ny, &new_gd)
            } else {
                self.project.compute_raw_midi_for_cell(nid, ny as usize)
            };
            if let Some(ev) = self.project.events.get_mut(i) {
                ev.row_y = ny;
                ev.gear_data = new_gd;
                ev.raw_midi = raw_midi;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    fn action_adjust_duration(&mut self, dir: i32, fine: bool) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let step = if fine {
            1i64
        } else {
            self.vp.snap_step_ticks.max(1) as i64
        };
        let delta = dir as i64 * step;
        self.push_undo();
        for i in targets {
            if let Some(ev) = self.project.events.get_mut(i) {
                ev.duration_ticks = (ev.duration_ticks as i64 + delta).max(1) as u32;
            }
        }
        self.mark_project_mutated();
        self.sync_selected_inspector();
    }

    fn action_slice_long_notes_to_steps(&mut self) {
        let st = self.active_step_ticks().max(1);
        let targets: BTreeSet<usize> = self.active_selection_indices().into_iter().collect();
        if targets.is_empty() {
            return;
        }
        let mut projected_total = self.project.events.len();
        for (i, ev) in self.project.events.iter().enumerate() {
            if targets.contains(&i) && ev.cell_type != 2 && ev.duration_ticks > st {
                let steps = (ev.duration_ticks / st).max(1) as usize;
                projected_total = projected_total.saturating_add(steps.saturating_sub(1));
                if projected_total > MAX_CLIENT_EVENTS {
                    self.status_text = format!(
                        "Cannot slice notes: would exceed {MAX_CLIENT_EVENTS} note limit."
                    );
                    return;
                }
            }
        }
        self.push_undo();
        let mut out = Vec::with_capacity(projected_total);
        let mut added = 0usize;
        for (i, ev) in self.project.events.iter().enumerate() {
            if !targets.contains(&i) || ev.cell_type == 2 || ev.duration_ticks <= st {
                out.push(ev.clone());
                continue;
            }
            let steps = (ev.duration_ticks / st).max(1);
            for s in 0..steps {
                let mut piece = ev.clone();
                piece.tick = ev.tick.saturating_add(s.saturating_mul(st));
                piece.duration_ticks = st;
                out.push(piece);
                if s > 0 {
                    added += 1;
                }
            }
        }
        self.project.events = out;
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = format!("Sliced held notes into {st}-tick steps (+{added} notes).");
    }

    fn action_stack_chord(&mut self, mode: &str) {
        let targets = self.active_selection_indices();
        if targets.is_empty() {
            return;
        }
        let intervals: &[i32] = match mode {
            "octave" => &[12],
            "fifth" => &[7],
            "triad" => &[4, 7],
            _ => &[],
        };
        let projected = self
            .project
            .events
            .len()
            .saturating_add(targets.len().saturating_mul(intervals.len()));
        if projected > MAX_CLIENT_EVENTS {
            self.status_text = format!(
                "Cannot stack chord: would exceed {MAX_CLIENT_EVENTS} note limit."
            );
            return;
        }
        self.push_undo();
        let mut created = 0usize;
        let orig_evs: Vec<GMSUEvent> = targets
            .iter()
            .filter_map(|&i| self.project.events.get(i).cloned())
            .collect();
        for ev in orig_evs {
            if ev.cell_type != 0 || !is_musical_note_id(ev.note_id) || ev.key == "drum" {
                continue;
            }
            let base_midi = self
                .project
                .compute_raw_midi_for_cell(ev.note_id, ev.row_y as usize) as i32;
            for &iv in intervals {
                let target_midi = (base_midi + iv).clamp(0, 127) as u8;
                let mut copy = ev.clone();
                copy.raw_midi = target_midi;
                // Map target MIDI back to best row/accidental for this instrument
                let base = self
                    .project
                    .base_midi_by_key
                    .get(&copy.key)
                    .copied()
                    .unwrap_or_else(|| default_base_midi_for_key(&copy.key));
                let rel = target_midi as i32 - base;
                if let Some(cand) = instrument_pitch_lookup()
                    .get(copy.key.as_str())
                    .and_then(|m| m.get(&rel))
                    .and_then(|cands| {
                        gms_core_public::registry::choose_pitch_candidate(cands, target_midi as i32)
                    })
                {
                    copy.note_id = cand.note_id;
                    copy.row_y = cand.row_y as u8;
                    self.project.events.push(copy);
                    created += 1;
                }
            }
        }
        self.mark_project_mutated();
        self.status_text = format!("Added {created} chord harmony note(s).");
    }

    fn action_set_total_columns(&mut self, new_cols: u32) {
        let cols = new_cols.clamp(1, 10000);
        let st = self.active_step_ticks().max(1);
        self.push_undo();
        self.project.duration_ticks = cols.saturating_mul(st);
        self.ui_total_cols = cols;
        self.mark_project_mutated();
        self.status_text = format!("Set song length to {cols} steps.");
    }

    fn action_append_columns(&mut self, add_cols: u32) {
        let cur = self.total_project_cols();
        self.action_set_total_columns(cur.saturating_add(add_cols));
    }

    fn action_insert_col_at_cursor(&mut self) {
        let st = self.active_step_ticks().max(1);
        let at_tick = (self.range_start_tick / st) * st;
        self.push_undo();
        for ev in &mut self.project.events {
            if ev.tick >= at_tick {
                ev.tick = ev.tick.saturating_add(st);
            }
        }
        self.project.duration_ticks = self.project.duration_ticks.saturating_add(st);
        self.mark_project_mutated();
        self.status_text = format!("Inserted 1 step at tick {at_tick}.");
    }

    fn action_remove_col_at_cursor(&mut self) {
        let st = self.active_step_ticks().max(1);
        let at_tick = (self.range_start_tick / st) * st;
        let end_tick = at_tick.saturating_add(st);
        self.push_undo();
        self.project
            .events
            .retain(|e| e.tick < at_tick || e.tick >= end_tick);
        for ev in &mut self.project.events {
            if ev.tick >= end_tick {
                ev.tick -= st;
            }
        }
        self.project.duration_ticks = self.project.duration_ticks.saturating_sub(st).max(st);
        self.selected_idx = None;
        self.multi_indices.clear();
        self.mark_project_mutated();
        self.status_text = format!("Removed step at tick {at_tick}.");
    }

    fn action_trim_empty_end(&mut self) {
        let st = self.active_step_ticks().max(1);
        let max_ev = self
            .project
            .events
            .iter()
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(st);
        let cols = max_ev.div_ceil(st).max(1);
        self.action_set_total_columns(cols);
    }

    fn action_transpose(&mut self) {
        if self.transpose_semi == 0 {
            return;
        }
        self.push_undo();
        let moved = transpose_project_events(
            &mut self.project,
            self.transpose_semi,
            &self.transpose_key,
            self.transpose_in_range,
            self.range_start_tick,
            self.range_end_tick,
        );
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.status_text = format!(
            "Transposed {moved} note(s) by {:+} semitones.",
            self.transpose_semi
        );
    }

    fn action_replace_note_id(&mut self) {
        let from_id = self.rep_from_id;
        let to_id = self.rep_to_id;
        self.push_undo();
        let count = replace_project_note_id(
            &mut self.project,
            from_id,
            to_id,
            self.replace_in_range,
            self.range_start_tick,
            self.range_end_tick,
        );
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.status_text = format!("Swapped {count} note(s) from ID {from_id} to {to_id}.");
    }

    fn action_reassign_instrument(&mut self) {
        let from_key = self.rep_from_key.clone();
        let to_key = self.rep_to_key.clone();
        let snap = self.capture_undo_snapshot();
        let (reassigned, skipped_oob) = reassign_project_instrument(
            &mut self.project,
            &from_key,
            &to_key,
            self.rep_remap_pitch,
            self.rep_include_gear,
            self.replace_in_range,
            self.range_start_tick,
            self.range_end_tick,
        );
        if reassigned == 0 {
            self.status_text = if skipped_oob > 0 {
                format!(
                    "No notes reassigned from '{from_key}' to '{to_key}' ({skipped_oob} skipped out of range)."
                )
            } else {
                format!("No matching '{from_key}' notes to reassign to '{to_key}'.")
            };
            return;
        }
        self.push_undo_snapshot(snap);
        self.mark_project_mutated();
        self.sync_selected_inspector();
        self.status_text = if skipped_oob > 0 {
            format!(
                "Reassigned {reassigned} note(s) from '{from_key}' to '{to_key}' ({skipped_oob} skipped out of range)."
            )
        } else {
            format!("Reassigned {reassigned} note(s) from '{from_key}' to '{to_key}'.")
        };
    }

    fn action_switch_page(&mut self, delta: i32) {
        let total_pages = self
            .total_project_cols()
            .div_ceil(self.vp.page_size_cols.max(1))
            .max(1);
        let next = (self.vp.current_page as i32 + delta).clamp(0, total_pages as i32 - 1) as u32;
        self.vp.current_page = next;
        let start_col = next.saturating_mul(self.vp.page_size_cols);
        self.vp.scroll_x_units = match self.vp.view_mode {
            SequencerViewMode::Gmsu => start_col.saturating_mul(self.vp.step_ticks) as f32,
            SequencerViewMode::Gmsf => start_col as f32,
        };
    }

    // ========================================================================
    // Server API Dispatchers (WASM async -> inbox)
    // ========================================================================

    fn dispatch_bundle(&mut self, action: BundleAction, push_undo: bool) {
        if self.busy_api {
            return;
        }
        self.busy_api = true;
        self.status_text = "Processing Audio Gear...".to_string();

        let sel_indices = if self.multi_indices.is_empty() {
            self.selected_idx.map(|i| vec![i])
        } else {
            Some(self.multi_indices.clone())
        };
        let tick_range = if self.range_end_tick > self.range_start_tick {
            Some((self.range_start_tick, self.range_end_tick))
        } else {
            None
        };
        let collision_mode = if self.unbundle_lock_inst {
            Some(if self.unbundle_mode.contains("unsafe") {
                "strict_unsafe".to_string()
            } else {
                "strict_safe".to_string()
            })
        } else {
            Some(self.unbundle_mode.clone())
        };

        let req = BundleRequest {
            gmsu_base64: encode_gmsu_b64(&self.project),
            action,
            window_ticks: self.bundle_win_ticks,
            selected_indices: sel_indices,
            tick_range,
            normalize_volume: true,
            dedupe_same_row: true,
            step_ticks: (self.q_step_ticks > 0).then_some(self.q_step_ticks),
            quantize_mode: self.q_mode.clone(),
            collision_mode,
            allow_instrument_change: !self.unbundle_lock_inst,
        };

        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.bundle(&req).await {
                Ok(resp) => AppAsyncMsg::BundleOk {
                    epoch,
                    resp,
                    push_undo,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, push_undo, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    fn dispatch_groove(&mut self) {
        if self.busy_api {
            return;
        }
        self.busy_api = true;
        self.status_text = "Applying Timing & Human Feel...".to_string();
        let req = GrooveRequest {
            gmsu_base64: encode_gmsu_b64(&self.project),
            step_ticks: (self.q_step_ticks > 0).then_some(self.q_step_ticks),
            strength: self.q_groove,
            swing: self.q_swing,
            humanize_ticks: self.q_humanize,
            seed: self.q_seed,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.groove(&req).await {
                Ok(resp) => AppAsyncMsg::GrooveOk { epoch, resp },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    fn dispatch_compact(&mut self, output_format: &str, download_gmsf: bool) {
        if self.busy_api {
            return;
        }
        self.busy_api = true;
        let (tick_range, tick_ranges) = self.active_compact_tick_ranges();
        let scope_label = compact_scope_label(tick_range, tick_ranges.as_deref());
        self.status_text = format!("Running Compact 5.1 ({output_format}){scope_label}...");
        let req = CompactRequest {
            gmsu_base64: encode_gmsu_b64(&self.project),
            target: self.c5_target_cols as usize,
            max_passes: self.c5_max_passes as usize,
            max_loops: Some(self.c5_max_loops as usize),
            max_subpasses: self.c5_max_subpasses as usize,
            balance_bias: self.c5_balance_bias,
            balance_mode: self.c5_balance_mode.clone(),
            tempo_mode: self.c5_tempo_mode.clone(),
            gap_mode: self.c5_gap_mode.clone(),
            recalibrate_bpm: self.c5_recal_bpm,
            fallback_compaction: self.c5_fallback,
            step_ticks: (self.q_step_ticks > 0).then_some(self.q_step_ticks),
            output_format: output_format.to_string(),
            groove_strength: self.q_groove,
            swing: self.q_swing,
            humanize_ticks: self.q_humanize,
            tick_range,
            tick_ranges,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.compact(&req).await {
                Ok(resp) => AppAsyncMsg::CompactOk {
                    epoch,
                    resp,
                    download_gmsf,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, download_gmsf, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    fn dispatch_auto_sweep(&mut self, output_format: &str, download_gmsf: bool) {
        if self.busy_api {
            return;
        }
        self.busy_api = true;
        let (tick_range, tick_ranges) = self.active_compact_tick_ranges();
        let scope_label = compact_scope_label(tick_range, tick_ranges.as_deref());
        self.status_text = format!(
            "Running 6-combo Compact 5.1 Auto-Sweep ({output_format}){scope_label}..."
        );
        let req = AutoSweepRequest {
            gmsu_base64: encode_gmsu_b64(&self.project),
            target: self.c5_target_cols as usize,
            max_passes: self.c5_max_passes as usize,
            max_loops: self.c5_max_loops as usize,
            max_subpasses: self.c5_max_subpasses as usize,
            balance_bias: self.c5_balance_bias,
            balance_mode: Some(self.c5_balance_mode.clone()),
            step_ticks: (self.q_step_ticks > 0).then_some(self.q_step_ticks),
            output_format: output_format.to_string(),
            groove_strength: self.q_groove,
            swing: self.q_swing,
            humanize_ticks: self.q_humanize,
            strict_payoff_only: self.c5_strict_payoff,
            combo_configs: None,
            tick_range,
            tick_ranges,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let epoch = self.project_epoch;
        let ctx_c = self.egui_ctx.clone();

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let msg = match api.compact_auto_sweep(&req).await {
                Ok(resp) => AppAsyncMsg::AutoSweepOk {
                    epoch,
                    resp,
                    download_gmsf,
                },
                Err(e) => AppAsyncMsg::ApiErr {
                    epoch,
                    err: e.to_string(),
                },
            };
            inbox.borrow_mut().push(msg);
            ctx_c.request_repaint();
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (api, req, download_gmsf, ctx_c);
            inbox.borrow_mut().push(AppAsyncMsg::ApiErr {
                epoch,
                err: "HTTP API calls require WASM browser build".to_string(),
            });
        }
    }

    fn process_inbox(&mut self, ctx: &egui::Context) {
        let msgs: Vec<AppAsyncMsg> = self.inbox.borrow_mut().drain(..).collect();
        for msg in msgs {
            match msg {
                AppAsyncMsg::BundleOk {
                    epoch,
                    resp,
                    push_undo,
                } => {
                    if epoch != self.project_epoch {
                        continue;
                    }
                    self.busy_api = false;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => {
                            if push_undo {
                                self.push_undo();
                            }
                            self.project = proj;
                            self.selected_idx = None;
                            self.multi_indices.clear();
                            self.mark_project_mutated();
                            self.sync_ui_from_project();
                            self.status_text = resp.message;
                        }
                        Err(e) => self.status_text = format!("Bundle decode error: {e}"),
                    }
                }
                AppAsyncMsg::GrooveOk { epoch, resp } => {
                    if epoch != self.project_epoch {
                        continue;
                    }
                    self.busy_api = false;
                    match decode_gmsu_b64(&resp.gmsu_base64) {
                        Ok(proj) => {
                            self.push_undo();
                            self.project = proj;
                            self.selected_idx = None;
                            self.multi_indices.clear();
                            self.mark_project_mutated();
                            self.sync_ui_from_project();
                            self.status_text = format!(
                                "Applied groove ({} boundary crossings, {} events).",
                                resp.boundary_crossings, resp.events_count
                            );
                        }
                        Err(e) => self.status_text = format!("Groove decode error: {e}"),
                    }
                }
                AppAsyncMsg::CompactOk {
                    epoch,
                    resp,
                    download_gmsf,
                } => {
                    if epoch != self.project_epoch {
                        continue;
                    }
                    self.busy_api = false;
                    self.c5_leaderboard = vec![resp.clone()];
                    self.apply_compact_result(&resp, download_gmsf);
                }
                AppAsyncMsg::AutoSweepOk {
                    epoch,
                    resp,
                    download_gmsf,
                } => {
                    if epoch != self.project_epoch {
                        continue;
                    }
                    self.busy_api = false;
                    self.c5_leaderboard = resp.leaderboard.clone();
                    self.apply_compact_result(&resp.best, download_gmsf);
                }
                AppAsyncMsg::ApiErr { epoch, err } => {
                    if epoch != self.project_epoch {
                        continue;
                    }
                    self.busy_api = false;
                    self.status_text = format!("Server error: {err}");
                }
                AppAsyncMsg::FileOpened { filename, bytes } => {
                    self.handle_opened_bytes(filename, bytes, ctx);
                }
                AppAsyncMsg::SampleZipLoaded { filename, bytes } => {
                    match load_custom_notes_zip(self.audio.clone(), bytes, filename.clone()) {
                        Ok((cnt, key)) => {
                            self.status_text =
                                format!("Loaded {cnt} WAV samples from {filename} (cache {key}).");
                        }
                        Err(e) => self.status_text = format!("Sample pack error: {e}"),
                    }
                }
                AppAsyncMsg::AutosaveRestored(Some(rec)) => {
                    if !self.user_initialized_project
                        && self.project.events.is_empty()
                        && !self.is_dirty
                    {
                        if let Ok(proj) = parse_gmsu_bytes(&rec.gmsu_bytes) {
                            self.q_step_ticks = 0;
                            self.project = proj;
                            self.current_path = rec.filename;
                            self.c5_pinned_ranges.clear();
                            self.bump_project_epoch();
                            self.gmsf_dirty = true;
                            self.render_cache = None;
                            self.sync_ui_from_project();
                            self.status_text = format!(
                                "Restored autosaved session ({}) from IndexedDB.",
                                self.current_path
                            );
                        }
                    }
                }
                AppAsyncMsg::AutosaveRestored(None) => {}
                AppAsyncMsg::AutosaveErr(err) => {
                    self.status_text = format!("Autosave failed: {err}");
                }
            }
        }
    }

    fn apply_compact_result(&mut self, res: &CompactTrackResultDto, download_gmsf: bool) {
        self.c5_report_text = format!(
            "Mode: {} / {} | Cols: {} -> {} ({}) | BPM: {} -> {} | Loops: {} macro (-{} cols), {} micro (-{} cols), HComp (-{} cols) | Collisions: {} | Payoff: {:.2}",
            res.tempo_mode,
            res.gap_mode,
            res.orig_cols,
            res.final_cols,
            if res.fits_target { "FITS TARGET" } else { "OVER TARGET" },
            res.orig_bpm,
            res.final_bpm,
            res.macro_loops,
            res.macro_saved,
            res.micro_loops,
            res.micro_saved,
            res.hcomp_saved,
            res.collisions,
            res.payoff_score
        );

        if download_gmsf && res.output_format.eq_ignore_ascii_case("gmsf") {
            if let Ok(bytes) = crate::api::decode_bytes_b64(&res.output_base64) {
                let out_name = replace_ext(&self.current_path, "GMSF");
                if let Err(e) = trigger_file_download(&out_name, &bytes, "application/octet-stream") {
                    self.status_text = e;
                    return;
                }
                if let Ok(gmsf) = parse_gmsf_bytes(&bytes) {
                    self.push_undo();
                    self.project = gmsf_to_gmsu(&gmsf, self.project.ppqn, self.project.legacy_drums);
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.mark_project_mutated();
                    self.gmsf_cache = Some(gmsf);
                    self.gmsf_dirty = false;
                    self.sync_ui_from_project();
                }
                self.status_text = format!("Compressed & exported {out_name} ({} cols).", res.final_cols);
                return;
            }
        }

        let gmsu_b64 = res
            .gmsu_base64
            .as_deref()
            .unwrap_or(&res.output_base64);
        match decode_gmsu_b64(gmsu_b64) {
            Ok(proj) => {
                self.push_undo();
                self.project = proj;
                self.selected_idx = None;
                self.multi_indices.clear();
                self.mark_project_mutated();
                self.sync_ui_from_project();
                self.status_text = format!(
                    "Compact 5.1 complete: {} -> {} cols (payoff {:.2}).",
                    res.orig_cols, res.final_cols, res.payoff_score
                );
            }
            Err(e) => self.status_text = format!("Compact result decode error: {e}"),
        }
    }

    // ========================================================================
    // File Open / Save / Export / Drag-and-Drop
    // ========================================================================

    fn handle_opened_bytes(&mut self, filename: String, bytes: Vec<u8>, ctx: &egui::Context) {
        let lower = filename.to_ascii_lowercase();
        if lower.ends_with(".mid") || lower.ends_with(".midi") {
            self.stop_playback();
            if let Err(e) = crate::midi_import::validate_midi_bytes(&bytes) {
                self.status_text = format!("Cannot open {filename}: {e}");
                return;
            }
            self.midi_import = Some(MidiImportState::open_for_file(
                filename,
                bytes,
                &self.api,
                ctx,
            ));
            return;
        }
        if lower.ends_with(".zip") {
            match load_custom_notes_zip(self.audio.clone(), bytes, filename.clone()) {
                Ok((cnt, key)) => {
                    self.status_text = format!("Loaded {cnt} WAVs from {filename} ({key}).");
                }
                Err(e) => self.status_text = format!("ZIP load error: {e}"),
            }
            return;
        }
        if lower.ends_with(".json") {
            match std::str::from_utf8(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|s| AppSettings::from_json_str(s).map_err(|e| e.to_string()))
            {
                Ok(mut s) => {
                    s.validate();
                    self.apply_settings(s, ctx);
                    self.status_text = format!("Imported settings from {filename}.");
                }
                Err(e) => self.status_text = format!("Settings JSON error: {e}"),
            }
            return;
        }
        if lower.ends_with(".gmsf") || (bytes.len() >= 4 && &bytes[..4] == b"GMSF") {
            match parse_gmsf_bytes(&bytes) {
                Ok(gmsf) => {
                    self.stop_playback();
                    self.user_initialized_project = true;
                    self.bump_project_epoch();
                    self.undo_stack.clear();
                    self.redo_stack.clear();
                    self.q_step_ticks = 0;
                    let proj = gmsf_to_gmsu(&gmsf, self.project.ppqn, self.project.legacy_drums);
                    self.project = proj;
                    self.gmsf_cache = Some(gmsf);
                    self.gmsf_dirty = false;
                    self.current_path = filename.clone();
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.selected_gmsf_cell = None;
                    self.multi_gmsf_cells.clear();
                    self.c5_leaderboard.clear();
                    self.c5_pinned_ranges.clear();
                    self.vp.current_page = 0;
                    self.vp.scroll_x_units = 0.0;
                    self.vp.view_mode = SequencerViewMode::Gmsf;
                    self.is_dirty = false;
                    self.render_cache = None;
                    self.sync_ui_from_project();
                    let st = self.active_step_ticks().max(1);
                    self.range_start_tick = 0;
                    self.range_end_tick = self.project.duration_ticks.min(st.saturating_mul(16));
                    self.autosave_pending = true;
                    self.status_text = format!("Opened GMSF sheet: {filename}");
                }
                Err(e) => self.status_text = format!("Failed to open GMSF: {e}"),
            }
            return;
        }
        // Default: try .gmsu
        match parse_gmsu_bytes(&bytes) {
            Ok(proj) => {
                self.stop_playback();
                self.user_initialized_project = true;
                self.bump_project_epoch();
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.q_step_ticks = 0;
                self.project = proj;
                self.current_path = filename.clone();
                self.selected_idx = None;
                self.multi_indices.clear();
                self.selected_gmsf_cell = None;
                self.multi_gmsf_cells.clear();
                self.c5_leaderboard.clear();
                self.c5_pinned_ranges.clear();
                self.vp.current_page = 0;
                self.vp.scroll_x_units = 0.0;
                self.vp.view_mode = SequencerViewMode::Gmsu;
                self.is_dirty = false;
                self.gmsf_dirty = true;
                self.render_cache = None;
                self.sync_ui_from_project();
                let st = self.active_step_ticks().max(1);
                self.range_start_tick = 0;
                self.range_end_tick = self.project.duration_ticks.min(st.saturating_mul(16));
                self.autosave_pending = true;
                self.status_text = format!("Opened GMSU project: {filename}");
            }
            Err(e) => self.status_text = format!("Failed to open {filename}: {e}"),
        }
    }

    fn trigger_open_file_dialog(&self, ctx: &egui::Context) {
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(".gmsu,.gmsf,.mid,.midi,.zip,.json", move |filename, bytes| {
            inbox
                .borrow_mut()
                .push(AppAsyncMsg::FileOpened { filename, bytes });
            ctx_c.request_repaint();
        });
    }

    fn trigger_open_sample_zip_dialog(&self, ctx: &egui::Context) {
        let inbox = self.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(".zip", move |filename, bytes| {
            inbox
                .borrow_mut()
                .push(AppAsyncMsg::SampleZipLoaded { filename, bytes });
            ctx_c.request_repaint();
        });
    }

    fn action_save_gmsu(&mut self) {
        let bytes = serialize_gmsu_bytes(&self.project);
        let fname = replace_ext(&self.current_path, "gmsu");
        match trigger_file_download(&fname, &bytes, "application/octet-stream") {
            Ok(()) => {
                self.is_dirty = false;
                self.status_text = format!("Downloaded {fname} ({} bytes).", bytes.len());
            }
            Err(e) => self.status_text = e,
        }
    }

    fn action_export_gmsf(&mut self) {
        let gmsf = match self.ensure_gmsf_cache() {
            Ok(g) => g.clone(),
            Err(msg) => {
                self.status_text = format!("GMSF export error: {msg}");
                return;
            }
        };
        match serialize_gmsf_project(&gmsf) {
            Ok(bytes) => {
                let fname = replace_ext(&self.current_path, "GMSF");
                match trigger_file_download(&fname, &bytes, "application/octet-stream") {
                    Ok(()) => self.status_text = format!("Exported {fname} ({} cols).", gmsf.columns),
                    Err(e) => self.status_text = e,
                }
            }
            Err(e) => self.status_text = format!("GMSF export error: {e}"),
        }
    }

    fn action_export_midi(&mut self) {
        let st = self.active_step_ticks();
        let res = match self.vp.view_mode {
            SequencerViewMode::Gmsu => gmsu_to_midi_bytes(&self.project, Some(st), true, None),
            SequencerViewMode::Gmsf => match self.ensure_gmsf_cache() {
                Ok(gmsf) => {
                    let gmsf = gmsf.clone();
                    gmsf_to_midi_bytes(&gmsf, self.project.ppqn, self.project.legacy_drums, true)
                }
                Err(msg) => {
                    self.status_text = format!("MIDI export failed: {msg}");
                    return;
                }
            },
        };
        match res {
            Ok(bytes) => {
                let fname = replace_ext(&self.current_path, "mid");
                match trigger_file_download(&fname, &bytes, "audio/midi") {
                    Ok(()) => {
                        self.status_text = format!("Exported MIDI {fname} ({} bytes).", bytes.len())
                    }
                    Err(e) => self.status_text = e,
                }
            }
            Err(e) => self.status_text = format!("MIDI export failed: {e}"),
        }
    }

    fn action_export_audio(&mut self, is_flac: bool) {
        let st = self.active_step_ticks();
        let (stereo, sr) = match self.vp.view_mode {
            SequencerViewMode::Gmsu => {
                let eng = self.audio.borrow();
                let r = match try_render_gmsu_events(&self.project, &eng.bank, 0, None, Some(st)) {
                    Ok(r) => r,
                    Err(e) => {
                        self.status_text = format!("Audio export failed: {e}");
                        return;
                    }
                };
                (r.stereo_interleaved, r.sample_rate)
            }
            SequencerViewMode::Gmsf => {
                let gmsf = match self.ensure_gmsf_cache() {
                    Ok(g) => g.clone(),
                    Err(msg) => {
                        self.status_text = format!("Audio export failed: {msg}");
                        return;
                    }
                };
                let eng = self.audio.borrow();
                let r = match try_render_gmsf_grid(&gmsf, &eng.bank, 0) {
                    Ok(r) => r,
                    Err(e) => {
                        self.status_text = format!("Audio export failed: {e}");
                        return;
                    }
                };
                (r.stereo_interleaved, r.sample_rate)
            }
        };

        let encoded = if is_flac {
            encode_flac_stereo_f32(&stereo, sr)
        } else {
            encode_wav_stereo_f32(&stereo, sr)
        };
        let ext = if is_flac { "flac" } else { "wav" };
        let mime = if is_flac { "audio/flac" } else { "audio/wav" };
        match encoded {
            Ok(bytes) => {
                let fname = replace_ext(&self.current_path, ext);
                match trigger_file_download(&fname, &bytes, mime) {
                    Ok(()) => self.status_text = format!("Exported {fname} ({} bytes).", bytes.len()),
                    Err(e) => self.status_text = e,
                }
            }
            Err(e) => self.status_text = format!("Audio export failed: {e}"),
        }
    }

    fn apply_settings(&mut self, mut s: AppSettings, ctx: &egui::Context) {
        s.validate();
        self.settings = s.clone();
        let save_err = save_settings(&self.settings).err();

        let theme = if s.ui.theme.eq_ignore_ascii_case("light") {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.vp.theme = theme;
        apply_theme(ctx, theme);
        self.last_theme_applied = Some(theme);

        self.vp.square_grid = s.ui.square_grid;
        self.vp.row_height = s.ui.row_height as f32;
        self.vp.pixels_per_col = s.ui.pixels_per_col as f32;
        self.vp.page_mode_100 = s.ui.page_mode_100;
        self.vp.show_gpu_hud = s.gpu.overlay;
        self.snap_to_grid = s.ui.snap_to_grid;
        self.snap_division = s.ui.snap_division.clone();
        self.draw_dur_preset = s.ui.draw_dur_preset.clone();
        self.audition_on_click = s.ui.audition_on_click;
        self.loop_playback = s.ui.loop_playback;
        self.world_limit = s.project_defaults.world_limit.clamp(1, 100_000);
        if !self.dialogs.new_song.open {
            self.dialogs.new_song = NewSongDialogState::from_settings(&s);
        }

        self.q_step_ticks = s.quantizer.step_ticks;
        self.q_groove = s.quantizer.groove_q;
        self.q_swing = s.quantizer.swing;
        self.q_humanize = s.quantizer.humanize_ticks as i32;
        self.q_seed = s.quantizer.seed.max(1) as u32;
        self.q_mode = s.quantizer.quant_mode.clone();
        self.q_sustain_roll = s.project_defaults.sustain_roll.clone();
        self.q_empty_repeats = s.quantizer.compress_empty_repeats;
        self.unbundle_lock_inst = s.quantizer.unbundle_lock_instrument;

        self.c5_target_cols = s.compact5.target_cols;
        self.c5_max_passes = s.compact5.max_passes;
        self.c5_max_loops = s.compact5.max_loops;
        self.c5_max_subpasses = s.compact5.max_subpasses;
        self.c5_tempo_mode = s.compact5.tempo_mode.clone();
        self.c5_gap_mode = s.compact5.gap_mode.clone();
        self.c5_balance_mode = s.compact5.balance_mode.clone();
        self.c5_balance_bias = s.compact5.balance_bias;
        self.c5_recal_bpm = s.compact5.recalibrate_bpm;
        self.c5_fallback = s.compact5.fallback_compaction;
        self.c5_strict_payoff = s.compact5.strict_payoff;

        let sr_changed = self.audio.borrow().sample_rate != s.audio.sample_rate;
        if sr_changed {
            self.audio.borrow_mut().set_sample_rate(s.audio.sample_rate);
            spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
        }

        self.sync_snap_division();
        self.sync_draw_duration_preset();
        self.render_cache = None;
        self.status_text = match save_err {
            Some(e) => format!("Preferences applied, but save failed: {e}"),
            None => "Preferences saved & applied.".to_string(),
        };
    }

    // ========================================================================
    // Keyboard Shortcuts & Viewport Pointer Interaction
    // ========================================================================

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            let mut closed_modal = false;
            if let Some(ref mut imp) = self.midi_import {
                if imp.open {
                    self.audio.borrow_mut().stop();
                    imp.auditioning_slice = false;
                    imp.open = false;
                    closed_modal = true;
                }
            }
            if self.midi_import.as_ref().is_some_and(|m| !m.open) {
                self.midi_import = None;
            }
            if self.legal.open {
                self.legal.open = false;
                closed_modal = true;
            }
            if self.dialogs.prefs.open {
                self.dialogs.prefs.open = false;
                closed_modal = true;
            }
            if self.dialogs.new_song.open {
                self.dialogs.new_song.open = false;
                closed_modal = true;
            }
            if self.dialogs.health_check_open {
                self.dialogs.health_check_open = false;
                closed_modal = true;
            }
            if self.dialogs.shortcuts_open {
                self.dialogs.shortcuts_open = false;
                closed_modal = true;
            }
            if self.dialogs.api_config.open {
                self.dialogs.api_config.open = false;
                closed_modal = true;
            }
            if self.dialogs.about_open {
                self.dialogs.about_open = false;
                closed_modal = true;
            }
            if self.mobile_inspector_open {
                self.mobile_inspector_open = false;
                closed_modal = true;
            }
            if closed_modal {
                return;
            }
        }

        if ctx.wants_keyboard_input() || self.midi_import.as_ref().is_some_and(|m| m.open) {
            return;
        }
        if self.dialogs.prefs.open
            || self.dialogs.new_song.open
            || self.dialogs.health_check_open
            || self.dialogs.shortcuts_open
            || self.dialogs.api_config.open
            || self.dialogs.about_open
            || self.legal.open
        {
            return;
        }

        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            else {
                continue;
            };

            let ctrl = modifiers.ctrl || modifiers.command;
            match key {
                Key::Tab if !ctrl => self.toggle_view_mode(),
                Key::Space if !ctrl => self.toggle_playback(),
                Key::L if !ctrl => {
                    self.loop_playback = !self.loop_playback;
                    self.status_text = format!(
                        "Loop playback: {}",
                        if self.loop_playback { "ON" } else { "OFF" }
                    );
                }
                Key::G if !ctrl => {
                    self.snap_to_grid = !self.snap_to_grid;
                    self.sync_snap_division();
                    self.status_text = format!(
                        "Grid Snap: {}",
                        if self.snap_to_grid { "ON" } else { "OFF" }
                    );
                }
                Key::Num1 if !ctrl => self.set_tool(StudioTool::Select),
                Key::Num2 if !ctrl => self.set_tool(StudioTool::Draw),
                Key::Num3 if !ctrl => self.set_tool(StudioTool::Range),
                Key::Num4 if !ctrl => self.set_tool(StudioTool::Erase),
                Key::Num5 if !ctrl => self.set_tool(StudioTool::Pan),
                Key::Z if ctrl && !modifiers.shift => self.undo(),
                Key::Z if ctrl && modifiers.shift => self.redo(),
                Key::Y if ctrl => self.redo(),
                Key::X if ctrl => self.action_cut(),
                Key::C if ctrl => self.action_copy(),
                Key::V if ctrl => self.action_paste(),
                Key::D if ctrl => self.action_duplicate(),
                Key::A if ctrl => self.action_select_all(),
                Key::S if ctrl && modifiers.shift => self.action_save_gmsu(),
                Key::S if ctrl => self.action_save_gmsu(),
                Key::O if ctrl => self.trigger_open_file_dialog(ctx),
                Key::N if ctrl => {
                    self.dialogs.new_song.open_with(&self.settings);
                }
                Key::Comma if ctrl => {
                    self.dialogs.prefs.open_with(&self.settings);
                }
                Key::B if ctrl && modifiers.shift => self.action_append_columns(16),
                Key::W if ctrl && modifiers.shift => self.action_append_columns(100),
                Key::I if ctrl && modifiers.shift => self.action_insert_col_at_cursor(),
                Key::Delete | Key::Backspace => {
                    if ctrl {
                        self.action_ripple_delete_range();
                    } else if modifiers.shift {
                        self.action_delete_range();
                    } else {
                        self.action_smart_delete();
                    }
                }
                Key::Insert if ctrl => self.action_insert_silence_range(),
                Key::ArrowLeft if modifiers.alt => {
                    self.action_adjust_duration(-1, modifiers.shift);
                }
                Key::ArrowRight if modifiers.alt => {
                    self.action_adjust_duration(1, modifiers.shift);
                }
                Key::ArrowLeft => self.action_nudge_horizontal(-1, modifiers.shift),
                Key::ArrowRight => self.action_nudge_horizontal(1, modifiers.shift),
                Key::ArrowUp => self.action_nudge_vertical(-1),
                Key::ArrowDown => self.action_nudge_vertical(1),
                Key::OpenBracket | Key::PageUp => self.action_switch_page(-1),
                Key::CloseBracket | Key::PageDown => self.action_switch_page(1),
                Key::Plus | Key::Equals => {
                    self.vp.zoom(1.25);
                    self.render_cache = None;
                }
                Key::Minus => {
                    self.vp.zoom(0.80);
                    self.render_cache = None;
                }
                Key::F1 | Key::Questionmark => {
                    self.dialogs.shortcuts_open = true;
                }
                _ => {}
            }
        }
    }

    fn set_tool(&mut self, tool: StudioTool) {
        self.tool = tool;
        self.vp.tool_mode = match tool {
            StudioTool::Draw => SequencerToolMode::Draw,
            StudioTool::Erase => SequencerToolMode::Erase,
            StudioTool::Select | StudioTool::Pan | StudioTool::Range => SequencerToolMode::Select,
        };
    }

    fn toggle_view_mode(&mut self) {
        self.vp.view_mode = match self.vp.view_mode {
            SequencerViewMode::Gmsu => {
                self.vp.scroll_x_units /= self.vp.step_ticks.max(1) as f32;
                SequencerViewMode::Gmsf
            }
            SequencerViewMode::Gmsf => {
                self.vp.scroll_x_units *= self.vp.step_ticks.max(1) as f32;
                SequencerViewMode::Gmsu
            }
        };
        self.render_cache = None;
        self.status_text = match self.vp.view_mode {
            SequencerViewMode::Gmsu => "Switched to Unquantized Piano Roll (.GMSU)".to_string(),
            SequencerViewMode::Gmsf => "Switched to 14-Row Quantized Sheet (.GMSF)".to_string(),
        };
    }

    fn hit_test_event(&self, local_pos: Pos2, touch_slop: f32) -> Option<(usize, bool)> {
        let lw = self.vp.sidebar_width;
        let hh = self.vp.header_height;
        if local_pos.x < lw || local_pos.y < hh || local_pos.y > self.vp.grid_bottom() {
            return None;
        }
        let target_row = self.vp.y_to_row(local_pos.y);
        let st = self.vp.step_ticks.max(1);
        let x_pad = 2.0 + touch_slop;

        // Search in reverse so topmost drawn item matches first
        for (idx, ev) in self.project.events.iter().enumerate().rev() {
            if ev.row_y != target_row {
                continue;
            }
            let (x0, x1) = match self.vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let x0 = self.vp.tick_to_x(ev.tick as f32);
                    let x1 = self
                        .vp
                        .tick_to_x(ev.tick.saturating_add(ev.duration_ticks.max(1)) as f32)
                        .max(x0 + 6.0);
                    (x0, x1)
                }
                SequencerViewMode::Gmsf => {
                    let c = (ev.tick as f64 / st as f64).round() as f32;
                    let x0 = self.vp.col_to_x(c);
                    (x0, x0 + self.vp.pixels_per_col)
                }
            };
            if local_pos.x >= x0 - x_pad && local_pos.x <= x1 + x_pad + 2.0 {
                let is_plain_note = ev.cell_type == 0
                    && ev.note_id != ID_REPEAT_START
                    && ev.note_id != ID_REPEAT_END
                    && ev.note_id != ID_AUDIO_GEAR;
                let resize_zone = 6.0 + touch_slop * 0.5;
                let near_right_edge = is_plain_note
                    && (x1 - local_pos.x).abs() <= resize_zone
                    && (x1 - x0) >= 14.0;
                return Some((idx, near_right_edge));
            }
        }
        None
    }

    fn cancel_accidental_touch_drag(&mut self, time_now: f64) {
        self.pending_drag_undo = None;
        self.vp.marquee_rect = None;
        match std::mem::replace(&mut self.drag_op, DragOperation::None) {
            DragOperation::DrawNote { event_idx, .. }
                if (time_now - self.last_primary_press_time) < 0.25 =>
            {
                if event_idx + 1 == self.project.events.len() {
                    self.project.events.pop();
                    self.undo_stack.pop();
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.mark_project_mutated();
                }
            }
            DragOperation::MoveNotes {
                orig_positions,
                moved: true,
                ..
            } => {
                for (idx, ot, orow, orig_gd) in orig_positions {
                    let Some((cell_type, nid)) = self
                        .project
                        .events
                        .get(idx)
                        .map(|e| (e.cell_type, e.note_id))
                    else {
                        continue;
                    };
                    let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
                    let raw_midi = if is_gear {
                        compute_gear_raw_midi(&self.project, nid, orow, &orig_gd)
                    } else {
                        self.project.compute_raw_midi_for_cell(nid, orow as usize)
                    };
                    if let Some(ev) = self.project.events.get_mut(idx) {
                        ev.tick = ot;
                        ev.row_y = orow;
                        ev.gear_data = orig_gd;
                        ev.raw_midi = raw_midi;
                    }
                }
                self.mark_project_mutated();
                self.sync_selected_inspector();
            }
            DragOperation::ResizeNotes {
                orig_durs,
                resized: true,
                ..
            } => {
                for (idx, od) in orig_durs {
                    if let Some(ev) = self.project.events.get_mut(idx) {
                        ev.duration_ticks = od;
                    }
                }
                self.mark_project_mutated();
                self.sync_selected_inspector();
            }
            _ => {}
        }
    }

    fn place_gmsf_cell_if_absent(&mut self, tick: u32, row: u8) -> bool {
        let st = self.vp.step_ticks.max(1);
        let col = tick / st;
        let nid = self.active_note_id;
        let already_exists = self.project.events.iter().any(|ev| {
            ev.row_y == row && ((ev.tick as f64 / st as f64).round() as u32) == col && ev.note_id == nid
        });
        if already_exists {
            return false;
        }
        let cell_type = if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
            2
        } else if nid == ID_AUDIO_GEAR {
            1
        } else {
            0
        };
        let ikey = note_id_to_instrument_key(nid).unwrap_or("other");
        let raw_midi = self.project.compute_raw_midi_for_cell(nid, row as usize);
        let dur = st;
        let raw_vel = ((self.draw_vol_pct as f64 * 127.0) / 100.0).round() as i32;
        let ev = GMSUEvent::new(
            (col * st) as i64,
            dur as i64,
            cell_type,
            nid as i32,
            row as i32,
            self.draw_vol_pct as i32,
            raw_midi as i32,
            raw_vel,
            Some(ikey),
            None,
        );
        self.audition_event(&ev);
        let idx = self.project.events.len();
        self.project.events.push(ev);
        let end_t = col.saturating_mul(st).saturating_add(dur);
        if end_t > self.project.duration_ticks {
            self.project.duration_ticks = end_t;
        }
        self.selected_idx = Some(idx);
        self.multi_indices = vec![idx];
        self.mark_project_mutated();
        self.sync_selected_inspector();
        true
    }

    fn erase_event_at(&mut self, local: Pos2, touch_slop: f32) -> bool {
        if let Some((idx, _)) = self.hit_test_event(local, touch_slop) {
            self.project.events.remove(idx);
            self.selected_idx = None;
            self.multi_indices.clear();
            self.mark_project_mutated();
            self.status_text = "Erased note.".to_string();
            true
        } else {
            false
        }
    }

    fn handle_viewport_input(&mut self, rect: Rect, response: &egui::Response, ui: &egui::Ui) {
        let lw = self.vp.sidebar_width;
        let hh = self.vp.header_height;
        let grid_bottom = self.vp.grid_bottom();
        let (multi_touch, any_touches, time_now) =
            ui.input(|i| (i.multi_touch(), i.any_touches(), i.time));
        let touch_slop = if any_touches { 8.0 } else { 2.0 };

        if !any_touches {
            self.multi_touch_active = false;
        }

        // Two-finger pan & pinch-zoom (works in any tool mode on touchscreens)
        if let Some(mt) = multi_touch {
            if rect.contains(mt.center_pos) || self.multi_touch_active {
                if !self.multi_touch_active {
                    self.cancel_accidental_touch_drag(time_now);
                    self.multi_touch_active = true;
                }
                let px_per_unit = match self.vp.view_mode {
                    SequencerViewMode::Gmsu => self.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => self.vp.pixels_per_col.max(1.0),
                };
                self.vp.scroll_x_units =
                    (self.vp.scroll_x_units - mt.translation_delta.x / px_per_unit).max(0.0);
                self.vp.scroll_y_px -= mt.translation_delta.y;
                self.vp.clamp_scroll_y(rect.height());

                if (mt.zoom_delta - 1.0).abs() > 0.001 {
                    let center_local_x = (mt.center_pos.x - rect.min.x).max(lw);
                    let anchor_unit = self.vp.scroll_x_units + (center_local_x - lw) / px_per_unit;
                    self.vp.zoom_continuous(mt.zoom_delta);
                    let new_px_per_unit = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => self.vp.pixels_per_tick.max(0.01),
                        SequencerViewMode::Gmsf => self.vp.pixels_per_col.max(1.0),
                    };
                    self.vp.scroll_x_units =
                        (anchor_unit - (center_local_x - lw) / new_px_per_unit).max(0.0);
                    self.vp.clamp_scroll_y(rect.height());
                    self.render_cache = None;
                }
                return;
            }
        }

        if self.multi_touch_active {
            return;
        }

        if let Some(hover) = response.hover_pos() {
            let local = hover - rect.min;
            if local.y >= hh && local.y <= grid_bottom {
                let row = self.vp.y_to_row(local.y);
                self.vp.hover_row = Some(row);
                if local.x >= lw {
                    self.vp.hover_local_pos = Some([local.x, local.y]);
                    let st = self.vp.step_ticks.max(1);
                    match self.vp.view_mode {
                        SequencerViewMode::Gmsu => {
                            let raw_t = self.vp.x_to_tick(local.x);
                            let snapped = self.snap_tick(raw_t);
                            self.vp.hover_tick = Some(snapped);
                            self.vp.hover_col = Some(snapped / st);
                        }
                        SequencerViewMode::Gmsf => {
                            let col = self.vp.x_to_col(local.x);
                            self.vp.hover_col = Some(col);
                            self.vp.hover_tick = Some(col.saturating_mul(st));
                        }
                    }
                } else {
                    self.vp.hover_col = None;
                    self.vp.hover_tick = None;
                    self.vp.hover_local_pos = None;
                }
            } else {
                self.vp.hover_row = None;
                self.vp.hover_col = None;
                self.vp.hover_tick = None;
                self.vp.hover_local_pos = None;
            }
        } else {
            self.vp.hover_row = None;
            self.vp.hover_col = None;
            self.vp.hover_tick = None;
            self.vp.hover_local_pos = None;
        }

        // Scroll Wheel handling (Zoom, Volume, Duration, Pan)
        if response.hovered() {
            let (scroll_delta, modifiers) =
                ui.input(|i| (i.raw_scroll_delta, i.modifiers));
            let wheel = if scroll_delta.y.abs() > 0.01 {
                scroll_delta.y
            } else {
                scroll_delta.x
            };
            if wheel.abs() > 0.01 {
                if modifiers.ctrl || modifiers.command {
                    let factor = if wheel > 0.0 { 1.15 } else { 0.87 };
                    self.vp.zoom(factor);
                    self.vp.clamp_scroll_y(rect.height());
                    self.render_cache = None;
                } else if modifiers.alt {
                    let dv = if wheel > 0.0 { 5 } else { -5 };
                    let targets = self.active_selection_indices();
                    if !targets.is_empty() {
                        self.push_undo();
                        for idx in targets {
                            if let Some(ev) = self.project.events.get_mut(idx) {
                                ev.vol_pct = (ev.vol_pct as i32 + dv).clamp(1, 100) as u8;
                            }
                        }
                        self.mark_project_mutated();
                        self.sync_selected_inspector();
                    } else {
                        self.draw_vol_pct = (self.draw_vol_pct as i32 + dv).clamp(1, 100) as u8;
                    }
                } else if modifiers.shift
                    && (self.selected_idx.is_some() || !self.multi_indices.is_empty())
                {
                    let dir = if wheel > 0.0 { 1 } else { -1 };
                    self.action_adjust_duration(dir, false);
                } else {
                    let pan_units = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => {
                            -(wheel / self.vp.pixels_per_tick.max(0.01)) * 0.65
                        }
                        SequencerViewMode::Gmsf => -(wheel / self.vp.pixels_per_col.max(1.0)) * 0.65,
                    };
                    self.vp.scroll_x_units = (self.vp.scroll_x_units + pan_units).max(0.0);
                }
            }
        }

        // Middle mouse drag pan
        if response.drag_started_by(PointerButton::Middle) {
            if let Some(pos) = response.interact_pointer_pos() {
                self.drag_op = DragOperation::Pan {
                    start_x: pos.x,
                    start_y: pos.y,
                    orig_scroll_x: self.vp.scroll_x_units,
                    orig_scroll_y: self.vp.scroll_y_px,
                };
            }
        }

        // Right click deletes note under pointer
        if response.secondary_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let local = pos - rect.min;
                if let Some((idx, _)) = self.hit_test_event(Pos2::new(local.x, local.y), 2.0) {
                    self.push_undo();
                    self.project.events.remove(idx);
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.mark_project_mutated();
                    self.status_text = "Removed note.".to_string();
                }
            }
        }

        // Primary pointer down
        if response.drag_started_by(PointerButton::Primary) || response.clicked_by(PointerButton::Primary) {
            if let Some(pos) = response.interact_pointer_pos() {
                self.last_primary_press_time = time_now;
                let local = Pos2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                if local.x < lw && local.y >= hh && local.y <= grid_bottom {
                    // Sticky sidebar click -> audition active note on that staff row
                    let row = self.vp.y_to_row(local.y);
                    let nid = self.active_note_id;
                    let mut eng = self.audio.borrow_mut();
                    eng.resume_on_gesture();
                    eng.audition_cell(nid, row, self.draw_vol_pct, None, None, None, None);
                    return;
                }

                if local.x >= lw && local.y < hh {
                    // Ruler click -> set range start cursor
                    let st = self.vp.step_ticks.max(1);
                    let tick = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => self.snap_tick(self.vp.x_to_tick(local.x)),
                        SequencerViewMode::Gmsf => self.vp.x_to_col(local.x).saturating_mul(st),
                    };
                    let span = self.range_end_tick.saturating_sub(self.range_start_tick).max(st);
                    self.range_start_tick = tick;
                    self.range_end_tick = tick.saturating_add(span);
                    self.render_cache = None;
                    return;
                }

                if local.x >= lw && local.y >= hh && local.y <= grid_bottom {
                    let row = self.vp.y_to_row(local.y);
                    let st = self.vp.step_ticks.max(1);
                    let tick = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => self.snap_tick(self.vp.x_to_tick(local.x)),
                        SequencerViewMode::Gmsf => self.vp.x_to_col(local.x).saturating_mul(st),
                    };

                    if response.drag_started_by(PointerButton::Primary) {
                        self.handle_primary_press(
                            pos,
                            local,
                            tick,
                            row,
                            ui.input(|i| i.modifiers),
                            touch_slop,
                        );
                    } else if matches!(self.drag_op, DragOperation::None) {
                        // Single click / tap without drag
                        self.handle_primary_press(
                            pos,
                            local,
                            tick,
                            row,
                            ui.input(|i| i.modifiers),
                            touch_slop,
                        );
                        self.finish_drag_op();
                    }
                }
            }
        }

        // Ongoing middle-mouse or Pan-tool drag
        if response.dragged_by(PointerButton::Middle) {
            if let (
                Some(pos),
                DragOperation::Pan {
                    start_x,
                    start_y,
                    orig_scroll_x,
                    orig_scroll_y,
                },
            ) = (response.interact_pointer_pos(), &self.drag_op)
            {
                let dx = pos.x - *start_x;
                let dy = pos.y - *start_y;
                let units = match self.vp.view_mode {
                    SequencerViewMode::Gmsu => dx / self.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => dx / self.vp.pixels_per_col.max(1.0),
                };
                self.vp.scroll_x_units = (*orig_scroll_x - units).max(0.0);
                self.vp.scroll_y_px = *orig_scroll_y - dy;
                self.vp.clamp_scroll_y(rect.height());
            }
        }

        if response.dragged_by(PointerButton::Primary) {
            if let Some(pos) = response.interact_pointer_pos() {
                let local = Pos2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                self.handle_primary_drag(pos, local, rect.height(), touch_slop);
            }
        }

        if response.drag_stopped_by(PointerButton::Primary)
            || response.drag_stopped_by(PointerButton::Middle)
        {
            self.finish_drag_op();
        }
    }

    fn handle_primary_press(
        &mut self,
        screen_pos: Pos2,
        local: Pos2,
        tick: u32,
        row: u8,
        modifiers: Modifiers,
        touch_slop: f32,
    ) {
        let st = self.vp.step_ticks.max(1);
        match self.tool {
            StudioTool::Pan => {
                self.drag_op = DragOperation::Pan {
                    start_x: screen_pos.x,
                    start_y: screen_pos.y,
                    orig_scroll_x: self.vp.scroll_x_units,
                    orig_scroll_y: self.vp.scroll_y_px,
                };
            }
            StudioTool::Erase => {
                self.pending_drag_undo = Some(self.capture_undo_snapshot());
                let erased = self.erase_event_at(local, touch_slop);
                self.drag_op = DragOperation::EraseNotes { erased_any: erased };
            }
            StudioTool::Draw => {
                if self.project.events.len() >= MAX_CLIENT_EVENTS {
                    self.status_text = format!(
                        "Cannot draw note: {MAX_CLIENT_EVENTS} note limit reached."
                    );
                    return;
                }
                self.push_undo();
                if self.vp.view_mode == SequencerViewMode::Gmsf {
                    let col = tick / st;
                    let _ = self.place_gmsf_cell_if_absent(tick, row);
                    self.drag_op = DragOperation::DrawGmsfPaint {
                        last_cell: Some((row, col)),
                    };
                } else {
                    let nid = self.active_note_id;
                    let cell_type = if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
                        2
                    } else if nid == ID_AUDIO_GEAR {
                        1
                    } else {
                        0
                    };
                    let ikey = note_id_to_instrument_key(nid).unwrap_or("other");
                    let raw_midi = self.project.compute_raw_midi_for_cell(nid, row as usize);
                    let dur = self.vp.draw_duration_ticks.max(1);
                    let raw_vel = ((self.draw_vol_pct as f64 * 127.0) / 100.0).round() as i32;
                    let ev = GMSUEvent::new(
                        tick as i64,
                        dur as i64,
                        cell_type,
                        nid as i32,
                        row as i32,
                        self.draw_vol_pct as i32,
                        raw_midi as i32,
                        raw_vel,
                        Some(ikey),
                        None,
                    );
                    self.audition_event(&ev);
                    let idx = self.project.events.len();
                    self.project.events.push(ev);
                    if tick.saturating_add(dur) > self.project.duration_ticks {
                        self.project.duration_ticks = tick.saturating_add(dur);
                    }
                    self.selected_idx = Some(idx);
                    self.multi_indices = vec![idx];
                    self.mark_project_mutated();
                    self.sync_selected_inspector();
                    self.drag_op = DragOperation::DrawNote {
                        event_idx: idx,
                        anchor_tick: tick,
                    };
                }
            }
            StudioTool::Select => {
                if let Some((idx, near_right)) = self.hit_test_event(local, touch_slop) {
                    if modifiers.shift {
                        if let Some(pos) = self.multi_indices.iter().position(|&x| x == idx) {
                            self.multi_indices.remove(pos);
                        } else {
                            self.multi_indices.push(idx);
                        }
                        self.selected_idx = Some(idx);
                    } else if !self.multi_indices.contains(&idx) {
                        self.selected_idx = Some(idx);
                        self.multi_indices = vec![idx];
                    } else {
                        self.selected_idx = Some(idx);
                    }
                    if let Some(ev) = self.project.events.get(idx).cloned() {
                        self.audition_event(&ev);
                    }
                    self.sync_selected_inspector();
                    self.render_cache = None;

                    let cur_tick = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => self.vp.x_to_tick(local.x),
                        SequencerViewMode::Gmsf => {
                            (self.vp.x_to_col(local.x).saturating_mul(st)) as i64
                        }
                    };
                    self.pending_drag_undo = Some(self.capture_undo_snapshot());

                    if near_right && self.vp.view_mode == SequencerViewMode::Gmsu {
                        let orig_durs = self
                            .multi_indices
                            .iter()
                            .filter_map(|&i| {
                                self.project
                                    .events
                                    .get(i)
                                    .map(|e| (i, e.duration_ticks))
                            })
                            .collect();
                        self.drag_op = DragOperation::ResizeNotes {
                            orig_durs,
                            start_tick: cur_tick,
                            resized: false,
                        };
                    } else {
                        let orig_positions = self
                            .multi_indices
                            .iter()
                            .filter_map(|&i| {
                                self.project
                                    .events
                                    .get(i)
                                    .map(|e| (i, e.tick, e.row_y, e.gear_data))
                            })
                            .collect();
                        self.drag_op = DragOperation::MoveNotes {
                            orig_positions,
                            start_tick: cur_tick,
                            start_row: row as i32,
                            moved: false,
                        };
                    }
                } else {
                    if !modifiers.shift {
                        self.selected_idx = None;
                        self.multi_indices.clear();
                    }
                    self.selected_gmsf_cell = Some((row, tick / st));
                    self.render_cache = None;
                    self.drag_op = DragOperation::Marquee {
                        origin_local: local,
                        current_local: local,
                    };
                    self.vp.marquee_rect = Some([local.x, local.y, local.x, local.y]);
                }
            }
            StudioTool::Range => {
                self.range_start_tick = tick;
                self.range_end_tick = tick.saturating_add(st);
                self.render_cache = None;
                self.drag_op = DragOperation::RangeSelect { anchor_tick: tick };
            }
        }
    }

    fn handle_primary_drag(
        &mut self,
        screen_pos: Pos2,
        local: Pos2,
        vp_height_pt: f32,
        touch_slop: f32,
    ) {
        let st = self.vp.step_ticks.max(1);
        let cur_raw_tick = match self.vp.view_mode {
            SequencerViewMode::Gmsu => self.vp.x_to_tick(local.x),
            SequencerViewMode::Gmsf => (self.vp.x_to_col(local.x).saturating_mul(st)) as i64,
        };
        let cur_snapped_tick = self.snap_tick(cur_raw_tick);
        let snap_div = if self.snap_to_grid {
            self.vp.snap_step_ticks.max(1) as i64
        } else {
            1
        };
        let cur_row = self.vp.y_to_row(local.y) as i32;

        if matches!(self.drag_op, DragOperation::EraseNotes { .. }) {
            let erased = self.erase_event_at(local, touch_slop);
            if erased {
                if let DragOperation::EraseNotes { erased_any } = &mut self.drag_op {
                    *erased_any = true;
                }
            }
            return;
        }
        if let DragOperation::DrawGmsfPaint { last_cell } = self.drag_op {
            if local.x >= self.vp.sidebar_width && local.y >= self.vp.header_height {
                let row = self.vp.y_to_row(local.y);
                let col = self.vp.x_to_col(local.x);
                if last_cell != Some((row, col)) {
                    if let DragOperation::DrawGmsfPaint { last_cell: lc } = &mut self.drag_op {
                        *lc = Some((row, col));
                    }
                    let _ = self.place_gmsf_cell_if_absent(col.saturating_mul(st), row);
                }
            }
            return;
        }

        match &mut self.drag_op {
            DragOperation::Pan {
                start_x,
                start_y,
                orig_scroll_x,
                orig_scroll_y,
            } => {
                let dx = screen_pos.x - *start_x;
                let dy = screen_pos.y - *start_y;
                let units = match self.vp.view_mode {
                    SequencerViewMode::Gmsu => dx / self.vp.pixels_per_tick.max(0.01),
                    SequencerViewMode::Gmsf => dx / self.vp.pixels_per_col.max(1.0),
                };
                self.vp.scroll_x_units = (*orig_scroll_x - units).max(0.0);
                self.vp.scroll_y_px = *orig_scroll_y - dy;
                self.vp.clamp_scroll_y(vp_height_pt);
            }
            DragOperation::DrawNote {
                event_idx,
                anchor_tick,
            } => {
                let end_t = if snap_div > 1 {
                    let step = snap_div as u32;
                    cur_snapped_tick
                        .saturating_add(step)
                        .max(anchor_tick.saturating_add(step))
                } else {
                    cur_snapped_tick.max(anchor_tick.saturating_add(1))
                };
                let new_dur = end_t.saturating_sub(*anchor_tick).max(1);
                if let Some(ev) = self.project.events.get_mut(*event_idx) {
                    ev.duration_ticks = new_dur;
                }
                self.mark_project_mutated();
            }
            DragOperation::MoveNotes {
                orig_positions,
                start_tick,
                start_row,
                moved,
            } => {
                let dt = cur_raw_tick - *start_tick;
                let dr = cur_row - *start_row;
                let snapped_dt = ((dt as f64 / snap_div as f64).round() as i64) * snap_div;
                if snapped_dt != 0 || dr != 0 {
                    *moved = true;
                }
                let positions = orig_positions.clone();
                for (idx, ot, orow, orig_gd) in positions {
                    let ny = (orow as i32 + dr).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
                    let actual_delta = ny as i32 - orow as i32;
                    let Some((cell_type, nid)) = self
                        .project
                        .events
                        .get(idx)
                        .map(|e| (e.cell_type, e.note_id))
                    else {
                        continue;
                    };
                    let is_gear = cell_type == 1 || nid == ID_AUDIO_GEAR;
                    let new_gd = if is_gear {
                        shift_gear_data_rows(&orig_gd, actual_delta)
                    } else {
                        orig_gd
                    };
                    let raw_midi = if is_gear {
                        compute_gear_raw_midi(&self.project, nid, ny, &new_gd)
                    } else {
                        self.project.compute_raw_midi_for_cell(nid, ny as usize)
                    };
                    if let Some(ev) = self.project.events.get_mut(idx) {
                        ev.tick = (ot as i64 + snapped_dt).max(0) as u32;
                        ev.row_y = ny;
                        ev.gear_data = new_gd;
                        ev.raw_midi = raw_midi;
                    }
                }
                self.mark_project_mutated();
            }
            DragOperation::ResizeNotes {
                orig_durs,
                start_tick,
                resized,
            } => {
                let dt = cur_raw_tick - *start_tick;
                if dt != 0 {
                    *resized = true;
                }
                let durs = orig_durs.clone();
                for (idx, od) in durs {
                    if let Some(ev) = self.project.events.get_mut(idx) {
                        ev.duration_ticks = (od as i64 + dt).max(1) as u32;
                    }
                }
                self.mark_project_mutated();
            }
            DragOperation::Marquee {
                origin_local,
                current_local,
            } => {
                *current_local = local;
                let r = [
                    origin_local.x,
                    origin_local.y,
                    current_local.x,
                    current_local.y,
                ];
                self.vp.marquee_rect = Some(r);
                let x0 = r[0].min(r[2]);
                let x1 = r[0].max(r[2]);
                let y0 = r[1].min(r[3]);
                let y1 = r[1].max(r[3]);

                let mut hits = Vec::new();
                for (idx, ev) in self.project.events.iter().enumerate() {
                    let ey0 = self.vp.row_to_y(ev.row_y);
                    let ey1 = ey0 + self.vp.row_height;
                    let (ex0, ex1) = match self.vp.view_mode {
                        SequencerViewMode::Gmsu => (
                            self.vp.tick_to_x(ev.tick as f32),
                            self.vp.tick_to_x(ev.tick.saturating_add(ev.duration_ticks) as f32),
                        ),
                        SequencerViewMode::Gmsf => {
                            let c = (ev.tick as f64 / st as f64).round() as f32;
                            let cx = self.vp.col_to_x(c);
                            (cx, cx + self.vp.pixels_per_col)
                        }
                    };
                    if ex1 >= x0 && ex0 <= x1 && ey1 >= y0 && ey0 <= y1 {
                        hits.push(idx);
                    }
                }
                self.multi_indices = hits;
                self.selected_idx = self.multi_indices.first().copied();
                self.render_cache = None;
            }
            DragOperation::RangeSelect { anchor_tick } => {
                let t = cur_snapped_tick;
                let (a, b) = if t >= *anchor_tick {
                    (*anchor_tick, t.max(anchor_tick.saturating_add(st)))
                } else {
                    (t, anchor_tick.saturating_add(st))
                };
                self.range_start_tick = a;
                self.range_end_tick = b;
                self.render_cache = None;
            }
            DragOperation::None
            | DragOperation::EraseNotes { .. }
            | DragOperation::DrawGmsfPaint { .. } => {}
        }
    }

    fn finish_drag_op(&mut self) {
        match std::mem::replace(&mut self.drag_op, DragOperation::None) {
            DragOperation::MoveNotes { moved: true, .. }
            | DragOperation::ResizeNotes { resized: true, .. }
            | DragOperation::EraseNotes { erased_any: true } => {
                if let Some(snap) = self.pending_drag_undo.take() {
                    self.undo_stack.push(snap);
                    let cap = self.max_undo_depth();
                    while self.undo_stack.len() > cap {
                        self.undo_stack.remove(0);
                    }
                    self.redo_stack.clear();
                }
                self.sync_selected_inspector();
            }
            _ => {
                self.pending_drag_undo = None;
            }
        }
        self.vp.marquee_rect = None;
        self.render_cache = None;
    }

    // ========================================================================
    // UI Panels
    // ========================================================================

    fn show_menu_bar(&mut self, ctx: &egui::Context) {
        let is_narrow = ctx.screen_rect().width() < 600.0;
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            if is_narrow {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = Vec2::new(5.0, 3.0);
                ui.horizontal_wrapped(|ui| self.show_menu_bar_items(ctx, ui, true));
            } else {
                egui::menu::bar(ui, |ui| self.show_menu_bar_items(ctx, ui, false));
            }
        });
    }

    fn show_menu_bar_items(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, is_narrow: bool) {
                ui.menu_button("File", |ui| {
                    if ui.button("New Song / Sheet... (Ctrl+N)").clicked() {
                        self.dialogs.new_song.open_with(&self.settings);
                        ui.close_menu();
                    }
                    if ui.button("Open (.gmsu / .gmsf / .mid)... (Ctrl+O)").clicked() {
                        self.trigger_open_file_dialog(ctx);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Save .gmsu (Ctrl+S)").clicked() {
                        self.action_save_gmsu();
                        ui.close_menu();
                    }
                    if ui.button("Export Quantized Sheet (.GMSF)").clicked() {
                        self.action_export_gmsf();
                        ui.close_menu();
                    }
                    if ui.button("Export Standard MIDI (.mid)").clicked() {
                        self.action_export_midi();
                        ui.close_menu();
                    }
                    if ui.button("Export Audio (.wav)").clicked() {
                        self.action_export_audio(false);
                        ui.close_menu();
                    }
                    if ui.button("Export Audio (.flac)").clicked() {
                        self.action_export_audio(true);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Load Sound Pack (notes.zip)...").clicked() {
                        self.trigger_open_sample_zip_dialog(ctx);
                        ui.close_menu();
                    }
                    if ui.button("Server Settings...").clicked() {
                        self.dialogs.api_config.base_url_input = self.api.base_url.clone();
                        self.dialogs.api_config.open = true;
                        ui.close_menu();
                    }
                });

                ui.menu_button("Edit", |ui| {
                    if ui.add_enabled(!self.undo_stack.is_empty(), egui::Button::new("Undo (Ctrl+Z)")).clicked() {
                        self.undo();
                        ui.close_menu();
                    }
                    if ui.add_enabled(!self.redo_stack.is_empty(), egui::Button::new("Redo (Ctrl+Y)")).clicked() {
                        self.redo();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Cut (Ctrl+X)").clicked() {
                        self.action_cut();
                        ui.close_menu();
                    }
                    if ui.button("Copy (Ctrl+C)").clicked() {
                        self.action_copy();
                        ui.close_menu();
                    }
                    if ui.button("Paste (Ctrl+V)").clicked() {
                        self.action_paste();
                        ui.close_menu();
                    }
                    if ui.button("Duplicate (Ctrl+D)").clicked() {
                        self.action_duplicate();
                        ui.close_menu();
                    }
                    if ui.button("Select All (Ctrl+A)").clicked() {
                        self.action_select_all();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Delete Selected (Del)").clicked() {
                        self.action_smart_delete();
                        ui.close_menu();
                    }
                    if ui.button("Clear Range (Shift+Del)").clicked() {
                        self.action_delete_range();
                        ui.close_menu();
                    }
                    if ui.button("Delete & Close Gap (Ctrl+Del)").clicked() {
                        self.action_ripple_delete_range();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Preferences... (Ctrl+,)").clicked() {
                        self.dialogs.prefs.open_with(&self.settings);
                        ui.close_menu();
                    }
                });

                ui.menu_button("View", |ui| {
                    if ui.button("Toggle GMSU <-> GMSF (Tab)").clicked() {
                        self.toggle_view_mode();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Tool: Select [1]").clicked() {
                        self.set_tool(StudioTool::Select);
                        ui.close_menu();
                    }
                    if ui.button("Tool: Draw [2]").clicked() {
                        self.set_tool(StudioTool::Draw);
                        ui.close_menu();
                    }
                    if ui.button("Tool: Range [3]").clicked() {
                        self.set_tool(StudioTool::Range);
                        ui.close_menu();
                    }
                    if ui.button("Tool: Erase [4]").clicked() {
                        self.set_tool(StudioTool::Erase);
                        ui.close_menu();
                    }
                    if ui.button("Tool: Pan [5]").clicked() {
                        self.set_tool(StudioTool::Pan);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.checkbox(&mut self.snap_to_grid, "Snap to Grid [G]").changed() {
                        self.sync_snap_division();
                    }
                    if ui.checkbox(&mut self.vp.square_grid, "Square Grid (1:1)").changed() {
                        self.vp.sync_square_grid();
                    }
                    ui.checkbox(&mut self.vp.page_mode_100, "100-Step World Pages");
                    ui.checkbox(&mut self.vp.show_gpu_hud, "GPU FPS / Latency HUD");
                    ui.separator();
                    if ui.button("Switch Theme (Dark / Light)").clicked() {
                        let next = match self.vp.theme {
                            ThemeMode::Dark => ThemeMode::Light,
                            ThemeMode::Light => ThemeMode::Dark,
                        };
                        self.vp.theme = next;
                        self.settings.ui.theme = match next {
                            ThemeMode::Dark => "dark",
                            ThemeMode::Light => "light",
                        }
                        .to_string();
                        if let Err(e) = save_settings(&self.settings) {
                            self.status_text = e;
                        }
                        apply_theme(ctx, next);
                        self.last_theme_applied = Some(next);
                        ui.close_menu();
                    }
                });

                ui.menu_button(if is_narrow { "Play" } else { "Playback" }, |ui| {
                    if ui.button("Play / Stop (Space)").clicked() {
                        self.toggle_playback();
                        ui.close_menu();
                    }
                    if ui.button("Play Selected Range").clicked() {
                        self.start_playback(true);
                        ui.close_menu();
                    }
                    if ui.button("Stop").clicked() {
                        self.stop_playback();
                        ui.close_menu();
                    }
                    ui.checkbox(&mut self.loop_playback, "Loop Playback [L]");
                    ui.checkbox(&mut self.auto_scroll_playback, "Auto-Scroll Playhead");
                    ui.checkbox(&mut self.audition_on_click, "Hear Clicks");
                });

                ui.menu_button("Help", |ui| {
                    if ui.button("Song Health Check...").clicked() {
                        self.dialogs.health_check_open = true;
                        ui.close_menu();
                    }
                    if ui.button("Shortcuts & Touch Guide (F1)").clicked() {
                        self.dialogs.shortcuts_open = true;
                        ui.close_menu();
                    }
                    if ui.button("Legal Notice, Credits & License...").clicked() {
                        self.legal.open_tab(LegalTab::Notice);
                        ui.close_menu();
                    }
                    if ui.button("About GMSU Web Studio").clicked() {
                        self.dialogs.about_open = true;
                        ui.close_menu();
                    }
                });

                if is_narrow {
                    if ui.button("Legal").clicked() {
                        self.legal.open_tab(LegalTab::Notice);
                    }
                } else {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("About / License").clicked() {
                            self.legal.open_tab(LegalTab::Notice);
                        }
                    });
                }
    }

    fn is_compact_layout(ctx: &egui::Context) -> bool {
        let screen = ctx.screen_rect();
        screen.width() < 900.0 || screen.height() < 540.0
    }

    fn show_toolbar(&mut self, ctx: &egui::Context) {
        let is_compact = Self::is_compact_layout(ctx);
        egui::TopBottomPanel::top("main_toolbar").show(ctx, |ui| {
            if is_compact {
                let is_very_narrow = ctx.screen_rect().width() < 460.0;
                if is_very_narrow {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().button_padding = Vec2::new(5.0, 4.0);
                    ui.spacing_mut().interact_size.y = 28.0;
                } else {
                    ui.spacing_mut().button_padding = Vec2::new(7.0, 5.0);
                    ui.spacing_mut().interact_size.y = 30.0;
                }
                ui.horizontal_wrapped(|ui| {
                    let playing = self.audio.borrow().is_playing();
                    if ui
                        .button(if playing { "|| Stop" } else { "|> Play" })
                        .clicked()
                    {
                        self.toggle_playback();
                    }
                    if ui
                        .add_enabled(!self.undo_stack.is_empty(), egui::Button::new("Undo"))
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(!self.redo_stack.is_empty(), egui::Button::new("Redo"))
                        .clicked()
                    {
                        self.redo();
                    }
                    ui.separator();

                    for (tool, label) in [
                        (StudioTool::Draw, "Draw"),
                        (StudioTool::Erase, "Erase"),
                        (StudioTool::Pan, "Pan"),
                        (StudioTool::Select, "Select"),
                        (StudioTool::Range, "Range"),
                    ] {
                        if ui.selectable_label(self.tool == tool, label).clicked() {
                            self.set_tool(tool);
                        }
                    }
                    ui.separator();

                    let is_gmsu = self.vp.view_mode == SequencerViewMode::Gmsu;
                    if ui
                        .button(if is_gmsu { "GMSU" } else { "GMSF" })
                        .on_hover_text("Switch between GMSU Piano Roll and GMSF 14-Row Sheet")
                        .clicked()
                    {
                        self.toggle_view_mode();
                    }
                    if ui.button("-").on_hover_text("Zoom Out").clicked() {
                        self.vp.zoom(0.80);
                        self.vp.clamp_scroll_y(self.last_viewport_height);
                        self.render_cache = None;
                    }
                    if ui.button("+").on_hover_text("Zoom In").clicked() {
                        self.vp.zoom(1.25);
                        self.vp.clamp_scroll_y(self.last_viewport_height);
                        self.render_cache = None;
                    }
                    ui.separator();

                    ui.toggle_value(&mut self.mobile_edit_bar_open, "Quick Edit")
                        .on_hover_text("Toggle quick edit, nudge & duration buttons");
                    ui.toggle_value(&mut self.mobile_inspector_open, "Inspector");
                });
                return;
            }

            ui.horizontal_wrapped(|ui| {
                if ui.button("New").clicked() {
                    self.dialogs.new_song.open_with(&self.settings);
                }
                if ui.button("Open").clicked() {
                    self.trigger_open_file_dialog(ctx);
                }
                if ui.button("Save").clicked() {
                    self.action_save_gmsu();
                }
                ui.menu_button("Export", |ui| {
                    if ui.button("Sheet (.GMSF)").clicked() {
                        self.action_export_gmsf();
                        ui.close_menu();
                    }
                    if ui.button("MIDI (.mid)").clicked() {
                        self.action_export_midi();
                        ui.close_menu();
                    }
                    if ui.button("Audio (.wav)").clicked() {
                        self.action_export_audio(false);
                        ui.close_menu();
                    }
                    if ui.button("Audio (.flac)").clicked() {
                        self.action_export_audio(true);
                        ui.close_menu();
                    }
                });
                ui.separator();

                if ui
                    .add_enabled(!self.undo_stack.is_empty(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(!self.redo_stack.is_empty(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();

                let is_gmsu = self.vp.view_mode == SequencerViewMode::Gmsu;
                if ui.selectable_label(is_gmsu, "GMSU").clicked() && !is_gmsu {
                    self.toggle_view_mode();
                }
                if ui.selectable_label(!is_gmsu, "GMSF").clicked() && is_gmsu {
                    self.toggle_view_mode();
                }
                ui.separator();

                if ui
                    .selectable_label(self.tool == StudioTool::Select, "Select [1]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Select);
                }
                if ui
                    .selectable_label(self.tool == StudioTool::Draw, "Draw [2]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Draw);
                }
                if ui
                    .selectable_label(self.tool == StudioTool::Range, "Range [3]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Range);
                }
                if ui
                    .selectable_label(self.tool == StudioTool::Erase, "Erase [4]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Erase);
                }
                if ui
                    .selectable_label(self.tool == StudioTool::Pan, "Pan [5]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Pan);
                }
                ui.separator();

                if ui.checkbox(&mut self.snap_to_grid, "Snap [G]").changed() {
                    self.sync_snap_division();
                }
                let prev_snap = self.snap_division.clone();
                egui::ComboBox::from_id_salt("tb_snap_div")
                    .selected_text(&self.snap_division)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for opt in [
                            "Free (Off-Grid)",
                            "1/64 (1/4 Col)",
                            "1/32 (1/2 Col)",
                            "1/24 (Triplet)",
                            "1/16 (1 Col)",
                            "1/8 (2 Cols)",
                            "1/4 (1 Beat)",
                        ] {
                            ui.selectable_value(&mut self.snap_division, opt.to_string(), opt);
                        }
                    });
                if prev_snap != self.snap_division {
                    self.sync_snap_division();
                }

                if ui.checkbox(&mut self.vp.square_grid, "Square Grid").changed() {
                    self.vp.sync_square_grid();
                }
                ui.checkbox(&mut self.audition_on_click, "Hear Clicks");
                ui.separator();

                let playing = self.audio.borrow().is_playing();
                if ui
                    .button(if playing { "|| Pause/Stop" } else { "|> Play" })
                    .clicked()
                {
                    self.toggle_playback();
                }
                if ui.button("|> Range").clicked() {
                    self.start_playback(true);
                }
                if ui.button("[] Stop").clicked() {
                    self.stop_playback();
                }
                ui.checkbox(&mut self.loop_playback, "Loop [L]");
                ui.checkbox(&mut self.auto_scroll_playback, "Auto-Scroll");

                ui.separator();
                if ui.button("Zoom -").clicked() {
                    self.vp.zoom(0.80);
                    self.vp.clamp_scroll_y(self.last_viewport_height);
                    self.render_cache = None;
                }
                if ui.button("Zoom +").clicked() {
                    self.vp.zoom(1.25);
                    self.vp.clamp_scroll_y(self.last_viewport_height);
                    self.render_cache = None;
                }
                if ui.button("Sounds...").clicked() {
                    self.trigger_open_sample_zip_dialog(ctx);
                }
                let theme_lbl = match self.vp.theme {
                    ThemeMode::Dark => "Theme: Dark",
                    ThemeMode::Light => "Theme: Light",
                };
                if ui.button(theme_lbl).clicked() {
                    let next = match self.vp.theme {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    self.vp.theme = next;
                    self.settings.ui.theme = match next {
                        ThemeMode::Dark => "dark",
                        ThemeMode::Light => "light",
                    }
                    .to_string();
                    if let Err(e) = save_settings(&self.settings) {
                        self.status_text = e;
                    }
                    apply_theme(ctx, next);
                    self.last_theme_applied = Some(next);
                }
                if ui.button("Settings...").clicked() {
                    self.dialogs.prefs.open_with(&self.settings);
                }
                if ui.button("Help [F1]").clicked() {
                    self.dialogs.shortcuts_open = true;
                }
            });
        });
    }

    fn show_status_bar(&mut self, ctx: &egui::Context) {
        let is_compact = Self::is_compact_layout(ctx);
        let (sample_badge, sample_has_error) = {
            let eng = self.audio.borrow();
            (
                eng.status.badge_text(),
                matches!(eng.status, SampleBankStatus::Error(_)),
            )
        };
        let short_adapter: String = if self.adapter_name.chars().count() > 26 {
            let mut s: String = self.adapter_name.chars().take(25).collect();
            s.push('…');
            s
        } else {
            self.adapter_name.clone()
        };

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            if is_compact {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if self.busy_api {
                        ui.spinner();
                    }
                    let cols = self.total_project_cols();
                    let fits = cols <= self.world_limit;
                    let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                    let ok_col = p.ok_fg;
                    let err_col = ui.visuals().error_fg_color;
                    ui.colored_label(
                        if fits { ok_col } else { err_col },
                        format!("{cols}/{} cols", self.world_limit),
                    );
                    ui.separator();
                    ui.colored_label(ui.visuals().hyperlink_color, &sample_badge);
                    if sample_has_error && ui.small_button("Retry Audio").clicked() {
                        spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                    }
                    ui.separator();
                    show_disclaimer_strip_inline(ui, &mut self.legal, true);
                });
                return;
            }

            if ui.available_width() < 1180.0 {
                ui.horizontal_wrapped(|ui| {
                    if self.busy_api {
                        ui.spinner();
                    }
                    ui.add(egui::Label::new(&self.status_text).truncate());
                    ui.separator();

                    let cols = self.total_project_cols();
                    let fits = cols <= self.world_limit;
                    let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                    let ok_col = p.ok_fg;
                    let err_col = ui.visuals().error_fg_color;
                    ui.colored_label(
                        if fits { ok_col } else { err_col },
                        if fits {
                            format!("Fits World ({cols}/{})", self.world_limit)
                        } else {
                            format!("Over Limit ({cols}/{})", self.world_limit)
                        },
                    );
                    ui.separator();

                    let accent = ui.visuals().hyperlink_color;
                    ui.colored_label(accent, &sample_badge);
                    if sample_has_error && ui.small_button("Retry Audio").clicked() {
                        spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                    }
                    ui.separator();

                    let fps_clamped = self.telemetry_fps.clamp(0.0, 999.0).round() as u32;
                    let hud_lbl =
                        egui::RichText::new(format!("GPU: {short_adapter} ({fps_clamped:>3} FPS)"))
                            .monospace();
                    if ui.small_button(hud_lbl).clicked() {
                        self.vp.show_gpu_hud = !self.vp.show_gpu_hud;
                        self.render_cache = None;
                    }
                    ui.separator();

                    if ui
                        .small_button("Server")
                        .on_hover_text("Configure server connection settings")
                        .clicked()
                    {
                        self.dialogs.api_config.base_url_input = self.api.base_url.clone();
                        self.dialogs.api_config.open = true;
                    }
                    ui.separator();
                    show_disclaimer_strip_inline(ui, &mut self.legal, true);
                });
                return;
            }

            let compact_disclaimer = ui.available_width() < 1360.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                show_disclaimer_strip_inline(ui, &mut self.legal, compact_disclaimer);
                ui.separator();

                if ui
                    .small_button("Server")
                    .on_hover_text("Configure server connection settings")
                    .clicked()
                {
                    self.dialogs.api_config.base_url_input = self.api.base_url.clone();
                    self.dialogs.api_config.open = true;
                }
                ui.separator();

                let fps_clamped = self.telemetry_fps.clamp(0.0, 999.0).round() as u32;
                let hud_lbl =
                    egui::RichText::new(format!("GPU: {short_adapter} ({fps_clamped:>3} FPS)"))
                        .monospace();
                if ui.small_button(hud_lbl).clicked() {
                    self.vp.show_gpu_hud = !self.vp.show_gpu_hud;
                    self.render_cache = None;
                }
                ui.separator();

                if sample_has_error && ui.small_button("Retry Audio").clicked() {
                    spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                }
                let accent = ui.visuals().hyperlink_color;
                ui.add(
                    egui::Label::new(egui::RichText::new(&sample_badge).color(accent)).truncate(),
                );
                ui.separator();

                let cols = self.total_project_cols();
                let fits = cols <= self.world_limit;
                let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                let ok_col = p.ok_fg;
                let err_col = ui.visuals().error_fg_color;
                ui.colored_label(
                    if fits { ok_col } else { err_col },
                    if fits {
                        format!("Fits World ({cols}/{})", self.world_limit)
                    } else {
                        format!("Over Limit ({cols}/{})", self.world_limit)
                    },
                );
                ui.separator();

                let left_w = ui.available_width().max(40.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, ui.available_height()),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if self.busy_api {
                            ui.spinner();
                        }
                        ui.add(egui::Label::new(&self.status_text).truncate());
                    },
                );
            });
        });
    }

    fn show_notebook_tabs_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.right_tab,
                RightTab::NoteAndSong,
                "Note & Song",
            );
            ui.selectable_value(
                &mut self.right_tab,
                RightTab::TransposeAndGear,
                "Transpose & Audio Gear",
            );
            ui.selectable_value(
                &mut self.right_tab,
                RightTab::TimingAndGrid,
                "Timing & Sheet Grid",
            );
            ui.selectable_value(
                &mut self.right_tab,
                RightTab::CompressSheet,
                "Compress Sheet",
            );
        });
        ui.separator();

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.right_tab {
                RightTab::NoteAndSong => self.show_tab_note_and_song(ui),
                RightTab::TransposeAndGear => self.show_tab_transpose_and_gear(ui),
                RightTab::TimingAndGrid => self.show_tab_timing_and_grid(ui),
                RightTab::CompressSheet => self.show_tab_compress_sheet(ui),
            });
    }

    fn show_right_notebook(&mut self, ctx: &egui::Context) {
        if Self::is_compact_layout(ctx) {
            if !self.mobile_inspector_open {
                return;
            }
            let screen = ctx.screen_rect();
            let max_w = (screen.width() - 16.0).max(1.0);
            let max_h = (screen.height() - 16.0).max(1.0);
            let win_w = max_w.min(460.0);
            let win_h = max_h.min(620.0);
            let mut open = self.mobile_inspector_open;
            let mut close_clicked = false;
            egui::Window::new("Studio Inspector")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .constrain(true)
                .default_size([win_w, win_h])
                .min_size([260.0_f32.min(max_w), 140.0_f32.min(max_h)])
                .max_size([max_w, max_h])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width((max_w - 16.0).max(1.0));
                    ui.set_max_height((max_h - 40.0).max(1.0));
                    let body_h = (ui.available_height() - 36.0).max(32.0);
                    ui.allocate_ui(Vec2::new(ui.available_width(), body_h), |ui| {
                        self.show_notebook_tabs_content(ui);
                    });
                    ui.separator();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close_clicked = true;
                        }
                    });
                });
            if !open || close_clicked {
                self.mobile_inspector_open = false;
            }
            return;
        }

        egui::SidePanel::right("right_notebook")
            .resizable(true)
            .default_width(420.0)
            .width_range(330.0..=580.0)
            .show(ctx, |ui| {
                self.show_notebook_tabs_content(ui);
            });
    }

    fn show_tab_note_and_song(&mut self, ui: &mut egui::Ui) {
        let narrow_inspector = ui.available_width() < 360.0;
        ui.group(|ui| {
            ui.label(RichText::new("Song Settings").strong());
            egui::Grid::new("song_settings_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Tempo (BPM):");
                    ui.add(egui::DragValue::new(&mut self.ui_bpm).range(1..=1000));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("PPQN:");
                    ui.add(egui::DragValue::new(&mut self.ui_ppqn).range(24..=1920));
                    ui.end_row();

                    ui.label("Vel Tol %:");
                    ui.add(egui::DragValue::new(&mut self.ui_vel_tol).range(0..=50));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Song Steps:");
                    ui.add(egui::DragValue::new(&mut self.ui_total_cols).range(1..=10000));
                    ui.end_row();
                });
            ui.checkbox(&mut self.ui_fold_oct, "Fit Notes to 2-Octave Range");
            ui.checkbox(
                &mut self.ui_legacy_drums,
                "Classic Inverted Drum Rows [13..7]",
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Apply Song Settings").clicked() {
                    self.push_undo();
                    let old_bpm = self.project.bpm;
                    let old_ppqn = self.project.ppqn.max(1);
                    let new_bpm = self.ui_bpm.clamp(1, 1000);
                    let new_ppqn = self.ui_ppqn.clamp(24, 1920);
                    if (new_bpm != old_bpm || new_ppqn != old_ppqn)
                        && (self.audio.borrow().is_playing() || self.vp.playhead_unit.is_some())
                    {
                        self.stop_playback();
                    }
                    apply_song_settings_to_project(
                        &mut self.project,
                        new_bpm,
                        new_ppqn,
                        self.ui_vel_tol,
                        self.ui_fold_oct,
                        self.ui_legacy_drums,
                        &mut self.range_start_tick,
                        &mut self.range_end_tick,
                        &mut self.c5_pinned_ranges,
                        &mut self.q_step_ticks,
                        &mut self.vp,
                    );
                    let st = self.active_step_ticks();
                    self.project.duration_ticks = self.ui_total_cols.max(1).saturating_mul(st);
                    self.project.remap_all_pitches("keep");
                    self.mark_project_mutated();
                    self.sync_snap_division();
                    self.sync_draw_duration_preset();
                    self.status_text = "Updated song settings & remapped notes.".to_string();
                }
                if ui.button("Song Health Check...").clicked() {
                    self.dialogs.health_check_open = true;
                }
            });
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Selected Note").strong());
            egui::Grid::new("sel_ev_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Start (Ticks):");
                    ui.add(egui::DragValue::new(&mut self.ev_tick).range(0..=9_999_999));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Length (Ticks):");
                    ui.add(egui::DragValue::new(&mut self.ev_dur).range(1..=999_999));
                    ui.end_row();

                    ui.label("Inst ID (1..34):");
                    ui.add(egui::DragValue::new(&mut self.ev_nid).range(1..=34));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Row (0..13):");
                    ui.add(egui::DragValue::new(&mut self.ev_row).range(0..=13));
                    ui.end_row();

                    ui.label("Volume %:");
                    ui.add(egui::DragValue::new(&mut self.ev_vol).range(1..=100));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("MIDI (derived):");
                    ui.add_enabled(false, egui::DragValue::new(&mut self.ev_midi).range(0..=127));
                    ui.end_row();
                });

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(self.selected_idx.is_some(), egui::Button::new("Apply to Selected"))
                    .clicked()
                {
                    if let Some(idx) = self.selected_idx {
                        self.push_undo();
                        let nid = self.ev_nid.clamp(1, 34);
                        let row = self.ev_row.min(13);
                        let raw_midi = self.project.compute_raw_midi_for_cell(nid, row as usize);
                        self.ev_midi = raw_midi;
                        if let Some(ev) = self.project.events.get_mut(idx) {
                            ev.tick = self.ev_tick;
                            ev.duration_ticks = self.ev_dur.max(1);
                            ev.note_id = nid;
                            ev.row_y = row;
                            ev.vol_pct = self.ev_vol.clamp(1, 100);
                            ev.raw_midi = raw_midi;
                            ev.cell_type = if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
                                2
                            } else if nid == ID_AUDIO_GEAR {
                                1
                            } else {
                                0
                            };
                            ev.key = note_id_to_instrument_key(nid)
                                .unwrap_or("other")
                                .to_string();
                        }
                        self.mark_project_mutated();
                        self.status_text = "Updated selected event.".to_string();
                    }
                }
                if ui
                    .add_enabled(self.selected_idx.is_some(), egui::Button::new("Delete Selected"))
                    .clicked()
                {
                    self.action_smart_delete();
                }
            });
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Audio Gear (5-Slot Combo)").strong());
            egui::Grid::new("gear_slots_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    for (s, slot) in self.gear_slots.iter_mut().enumerate().take(MAX_GEAR_SLOTS) {
                        ui.label(format!("Slot {} ID:", s + 1));
                        ui.add(egui::DragValue::new(&mut slot.0).range(0..=34));
                        if narrow_inspector {
                            ui.end_row();
                        }
                        ui.label("Row (0..13):");
                        ui.add(egui::DragValue::new(&mut slot.1).range(0..=13));
                        ui.end_row();
                    }
                });
            ui.horizontal(|ui| {
                ui.label("Gear Vol %:");
                ui.add(egui::DragValue::new(&mut self.gear_vol).range(1..=100));
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.selected_idx.is_some(),
                        egui::Button::new("Save Slots to Selected"),
                    )
                    .clicked()
                {
                    if let Some(idx) = self.selected_idx {
                        self.push_undo();
                        let mut gd = [0u8; 10];
                        for s in 0..MAX_GEAR_SLOTS {
                            gd[s * 2] = self.gear_slots[s].0;
                            gd[s * 2 + 1] = self.gear_slots[s].1.min(13);
                        }
                        if let Some(ev) = self.project.events.get_mut(idx) {
                            ev.cell_type = 1;
                            ev.note_id = ID_AUDIO_GEAR;
                            ev.key = "audio_gear".to_string();
                            ev.gear_data = gd;
                            ev.vol_pct = self.gear_vol.clamp(1, 100);
                        }
                        self.mark_project_mutated();
                        self.status_text = "Saved 5-slot AudioGear rack.".to_string();
                    }
                }
                if ui.button("Unpack Gears").clicked() {
                    self.dispatch_bundle(BundleAction::Unbundle, true);
                }
            });
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Song Notes / Metadata").strong());
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.project.metadata)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.is_dirty = true;
                self.autosave_pending = true;
            }
        });
    }

    fn show_tab_transpose_and_gear(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(RichText::new("Pitch Shift & Tuning").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label("Shift (Semitones):");
                ui.add(egui::DragValue::new(&mut self.transpose_semi).range(-48..=48));
                ui.label("Inst:");
                egui::ComboBox::from_id_salt("tr_inst_key")
                    .selected_text(&self.transpose_key)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.transpose_key, "ALL".to_string(), "ALL");
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(&mut self.transpose_key, k.to_string(), k);
                        }
                    });
            });
            ui.checkbox(
                &mut self.transpose_in_range,
                "Only Shift Notes Inside Selected Range",
            );
            if ui.button("Shift Pitch Now").clicked() {
                self.action_transpose();
            }
            ui.horizontal(|ui| {
                if ui.button("Reset Default Tuning").clicked() {
                    self.push_undo();
                    self.project.base_midi_by_key = default_base_midi_map();
                    let moved = self.project.remap_all_pitches("default");
                    self.mark_project_mutated();
                    self.status_text = format!("Reset default tuning ({moved} notes updated).");
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Root MIDI (0..127):");
                ui.add(egui::DragValue::new(&mut self.manual_base_midi).range(0..=127));
                if ui.button("Set Root Note").clicked() {
                    self.push_undo();
                    let target = self.manual_base_midi.clamp(0, 127);
                    for k in &INSTRUMENT_KEYS {
                        if self.transpose_key == "ALL" || *k == self.transpose_key {
                            self.project.base_midi_by_key.insert((*k).to_string(), target);
                        }
                    }
                    let moved = self.project.remap_all_pitches("keep");
                    self.mark_project_mutated();
                    self.status_text = format!("Set root MIDI to {target} ({moved} notes updated).");
                }
            });
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Swap Instrument").strong());
                ui.selectable_value(
                    &mut self.swap_inst_mode,
                    SwapInstrumentMode::ByNoteId,
                    "By Note ID",
                );
                ui.selectable_value(
                    &mut self.swap_inst_mode,
                    SwapInstrumentMode::ByInstrument,
                    "By Instrument",
                );
            });
            match self.swap_inst_mode {
                SwapInstrumentMode::ByNoteId => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("From ID:");
                        ui.add(egui::DragValue::new(&mut self.rep_from_id).range(1..=34));
                        ui.label("To ID:");
                        ui.add(egui::DragValue::new(&mut self.rep_to_id).range(1..=34));
                        if ui.button("Swap").clicked() {
                            self.action_replace_note_id();
                        }
                    });
                }
                SwapInstrumentMode::ByInstrument => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("From:");
                        egui::ComboBox::from_id_salt("rep_from_inst_cb")
                            .selected_text(&self.rep_from_key)
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.rep_from_key,
                                    "ALL".to_string(),
                                    "ALL",
                                );
                                for &k in &INSTRUMENT_KEYS {
                                    ui.selectable_value(
                                        &mut self.rep_from_key,
                                        k.to_string(),
                                        k,
                                    );
                                }
                            });
                        ui.label("To:");
                        egui::ComboBox::from_id_salt("rep_to_inst_cb")
                            .selected_text(&self.rep_to_key)
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for &k in &INSTRUMENT_KEYS {
                                    ui.selectable_value(
                                        &mut self.rep_to_key,
                                        k.to_string(),
                                        k,
                                    );
                                }
                            });
                        if ui.button("Reassign").clicked() {
                            self.action_reassign_instrument();
                        }
                    });
                    ui.checkbox(&mut self.rep_remap_pitch, "Remap Pitch to Target Range")
                        .on_hover_text(
                            "Re-solve row & accidental from MIDI pitch using the target instrument's root MIDI and Octave Fold setting (matches MIDI Import).",
                        );
                    ui.checkbox(&mut self.rep_include_gear, "Include AudioGear Slots");
                }
            }
            ui.checkbox(
                &mut self.replace_in_range,
                "Only Swap Notes Inside Selected Range",
            );
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Audio Gear Packing").strong());
            ui.horizontal(|ui| {
                ui.label("Chord Window (Ticks):");
                ui.add(egui::DragValue::new(&mut self.bundle_win_ticks).range(0..=240));
            });
            if ui.button("Pack into Audio Gear").clicked() {
                self.dispatch_bundle(BundleAction::Bundle, true);
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Unpack Mode:");
                egui::ComboBox::from_id_salt("unbundle_mode_cb")
                    .selected_text(&self.unbundle_mode)
                    .show_ui(ui, |ui| {
                        for m in ["safe", "unsafe", "strict_safe", "strict_unsafe"] {
                            ui.selectable_value(&mut self.unbundle_mode, m.to_string(), m);
                        }
                    });
            });
            ui.checkbox(
                &mut self.unbundle_lock_inst,
                "Keep Original Instruments When Unpacking",
            );
            if ui.button("Unpack Audio Gear into Single Notes").clicked() {
                self.dispatch_bundle(BundleAction::Unbundle, true);
            }

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Always Pack:");
                egui::ComboBox::from_id_salt("force_key_cb")
                    .selected_text(&self.force_gear_key)
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(&mut self.force_gear_key, k.to_string(), k);
                        }
                    });
                if ui.button("Toggle").clicked() {
                    if self.project.force_gear_keys.contains(&self.force_gear_key) {
                        self.project.force_gear_keys.remove(&self.force_gear_key);
                    } else {
                        self.project
                            .force_gear_keys
                            .insert(self.force_gear_key.clone());
                    }
                    self.mark_project_mutated();
                }
            });
            if !self.project.force_gear_keys.is_empty() {
                let list: Vec<&str> = self
                    .project
                    .force_gear_keys
                    .iter()
                    .map(String::as_str)
                    .collect();
                ui.small(format!("Force Gear: {}", list.join(", ")));
            }
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Trim & Clean Up").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label("Delete Inst:");
                egui::ComboBox::from_id_salt("del_inst_cb")
                    .selected_text(&self.delete_inst_key)
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(&mut self.delete_inst_key, k.to_string(), k);
                        }
                    });
                if ui.button("Delete All").clicked() {
                    self.push_undo();
                    let k = self.delete_inst_key.clone();
                    let before = self.project.events.len();
                    self.project.events.retain(|e| e.key != k);
                    let removed = before - self.project.events.len();
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.mark_project_mutated();
                    self.status_text = format!("Deleted {removed} '{k}' note(s).");
                }
            });
            if ui.button("Keep Selected Range (Trim Outside)").clicked()
                && self.range_end_tick > self.range_start_tick
            {
                let (r0, r1) = (self.range_start_tick, self.range_end_tick);
                self.push_undo();
                self.project.events.retain(|e| e.tick >= r0 && e.tick < r1);
                for ev in &mut self.project.events {
                    ev.tick -= r0;
                }
                self.project.duration_ticks = (r1 - r0).max(1);
                self.range_start_tick = 0;
                self.range_end_tick = self.project.duration_ticks;
                self.c5_pinned_ranges.clear();
                self.selected_idx = None;
                self.multi_indices.clear();
                self.mark_project_mutated();
                self.sync_ui_from_project();
                self.status_text = format!("Trimmed song to range [{r0}..{r1}].");
            }
        });
    }

    fn show_tab_timing_and_grid(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(RichText::new("Swing & Human Feel").strong());
            egui::Grid::new("groove_grid")
                .num_columns(2)
                .spacing([10.0, 5.0])
                .show(ui, |ui| {
                    ui.label("Grid Step (0 = Auto):");
                    if ui
                        .add(egui::DragValue::new(&mut self.q_step_ticks).range(0..=19200))
                        .changed()
                    {
                        self.gmsf_dirty = true;
                        self.render_cache = None;
                        self.sync_snap_division();
                    }
                    ui.end_row();

                    ui.label("Snap Tightness (0..1):");
                    ui.add(
                        egui::DragValue::new(&mut self.q_groove)
                            .speed(0.05)
                            .range(0.0..=1.0),
                    );
                    ui.end_row();

                    ui.label("Swing Feel (0.25..0.75):");
                    ui.add(
                        egui::DragValue::new(&mut self.q_swing)
                            .speed(0.01)
                            .range(0.25..=0.75),
                    );
                    ui.end_row();

                    ui.label("Humanize (+/- Ticks):");
                    ui.add(egui::DragValue::new(&mut self.q_humanize).range(0..=1920));
                    ui.end_row();

                    ui.label("Pattern Seed:");
                    ui.add(egui::DragValue::new(&mut self.q_seed).range(1..=999999));
                    ui.end_row();
                });

            if ui.button("Apply Timing & Human Feel (.GMSU)").clicked() {
                self.dispatch_groove();
            }
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("14-Row Sheet (GMSF) Settings").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label("Step:");
                for (lbl, div) in [("1/16", 4), ("1/8", 2), ("1/32", 8), ("1/12 Triplet", 3)] {
                    if ui.button(lbl).clicked() {
                        self.q_step_ticks = (self.project.ppqn as u32 / div).max(1);
                        self.gmsf_dirty = true;
                        self.render_cache = None;
                        self.sync_snap_division();
                    }
                }
            });

            egui::Grid::new("gmsf_grid_opts")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Snap Direction:");
                    let prev_qmode = self.q_mode.clone();
                    egui::ComboBox::from_id_salt("tab_qmode")
                        .selected_text(&self.q_mode)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.q_mode, "round".to_string(), "round");
                            ui.selectable_value(&mut self.q_mode, "floor".to_string(), "floor");
                        });
                    if prev_qmode != self.q_mode {
                        self.gmsf_dirty = true;
                        self.render_cache = None;
                    }
                    ui.end_row();

                    ui.label("Held Notes in Sheet:");
                    let prev_sustain = self.q_sustain_roll.clone();
                    egui::ComboBox::from_id_salt("tab_sustain_roll")
                        .selected_text(&self.q_sustain_roll)
                        .show_ui(ui, |ui| {
                            for opt in [
                                "Off (Onset Only)",
                                "Hold 1 (Flat Sustain)",
                                "Decay 1 (Fade Out)",
                                "Hold 2 (Slow Pulse)",
                            ] {
                                ui.selectable_value(&mut self.q_sustain_roll, opt.to_string(), opt);
                            }
                        });
                    if prev_sustain != self.q_sustain_roll {
                        self.gmsf_dirty = true;
                        self.render_cache = None;
                    }
                    ui.end_row();
                });

            if ui
                .checkbox(
                    &mut self.q_empty_repeats,
                    "Compress Long Rests Using Repeat Blocks",
                )
                .changed()
            {
                self.gmsf_dirty = true;
                self.render_cache = None;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Compress Rests").clicked() {
                    self.dispatch_bundle(BundleAction::CompressEmptyRepeats, true);
                }
                if ui.button("Refresh 14-Row Sheet Preview").clicked() {
                    self.gmsf_dirty = true;
                    self.render_cache = None;
                }
            });
        });
    }

    fn show_tab_compress_sheet(&mut self, ui: &mut egui::Ui) {
        let narrow_inspector = ui.available_width() < 360.0;
        ui.group(|ui| {
            ui.label(RichText::new("Compress Sheet to Fit World (Compact 5.1)").strong());
            egui::Grid::new("c5_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Target Steps:");
                    ui.add(egui::DragValue::new(&mut self.c5_target_cols).range(1..=100_000));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Passes:");
                    ui.add(egui::DragValue::new(&mut self.c5_max_passes).range(1..=50));
                    ui.end_row();

                    ui.label("Max Loops:");
                    ui.add(egui::DragValue::new(&mut self.c5_max_loops).range(0..=64));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Fine Passes:");
                    ui.add(egui::DragValue::new(&mut self.c5_max_subpasses).range(1..=16));
                    ui.end_row();

                    ui.label("Tempo Style:");
                    let prev_tm = self.c5_tempo_mode.clone();
                    egui::ComboBox::from_id_salt("c5_tm")
                        .selected_text(&self.c5_tempo_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for tm in ["uniform", "segmented", "elastic"] {
                                ui.selectable_value(&mut self.c5_tempo_mode, tm.to_string(), tm);
                            }
                        });
                    if prev_tm != self.c5_tempo_mode {
                        match self.c5_tempo_mode.as_str() {
                            "elastic" => {
                                self.c5_gap_mode = "sliding".to_string();
                                self.c5_recal_bpm = false;
                                self.c5_fallback = true;
                            }
                            "segmented" => {
                                self.c5_gap_mode = "rhythm_safe".to_string();
                                self.c5_recal_bpm = true;
                                self.c5_fallback = false;
                            }
                            _ => {
                                self.c5_gap_mode = "rhythm_safe".to_string();
                                self.c5_recal_bpm = false;
                                self.c5_fallback = false;
                            }
                        }
                    }

                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Rest Mode:");
                    egui::ComboBox::from_id_salt("c5_gm")
                        .selected_text(&self.c5_gap_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for gm in ["rhythm_safe", "sliding", "horizontal"] {
                                ui.selectable_value(&mut self.c5_gap_mode, gm.to_string(), gm);
                            }
                        });
                    ui.end_row();

                    ui.label("Priority:");
                    egui::ComboBox::from_id_salt("c5_bm")
                        .selected_text(&self.c5_balance_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for bm in ["dynamic", "manual"] {
                                ui.selectable_value(&mut self.c5_balance_mode, bm.to_string(), bm);
                            }
                        });
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Bias:");
                    ui.add(
                        egui::DragValue::new(&mut self.c5_balance_bias)
                            .speed(0.05)
                            .range(0.0..=1.0),
                    );
                    ui.end_row();

                    ui.label("World Limit:");
                    ui.add(egui::DragValue::new(&mut self.world_limit).range(1..=100_000));
                    if !narrow_inspector {
                        ui.label("");
                        ui.label("");
                    }
                    ui.end_row();
                });

            ui.checkbox(
                &mut self.c5_recal_bpm,
                "Adjust Song BPM to Match Compressed Length",
            );
            ui.checkbox(
                &mut self.c5_fallback,
                "Use Extra Rest Packing if Still Too Long",
            );
            ui.checkbox(
                &mut self.c5_strict_payoff,
                "Rank by Best Quality Score (Even if Over Limit)",
            );
            ui.checkbox(&mut self.c5_selected_range_only, "Selected Range Only")
                .on_hover_text(
                    "Compress only the selected timeline range(s); unselected parts of the song remain untouched.",
                );
            if self.c5_selected_range_only {
                let st = self.active_step_ticks().max(1);
                let range_summary = if !self.c5_pinned_ranges.is_empty() {
                    let total_cols: u32 = self
                        .c5_pinned_ranges
                        .iter()
                        .map(|&(a, b)| b.div_ceil(st).saturating_sub(a / st).max(1))
                        .sum();
                    let label = if self.c5_pinned_ranges.len() == 1 {
                        "range"
                    } else {
                        "ranges"
                    };
                    format!(
                        "Pinned: {} {label} ({total_cols} cols)",
                        self.c5_pinned_ranges.len()
                    )
                } else if self.range_end_tick > self.range_start_tick {
                    let s0 = (self.range_start_tick / st) + 1;
                    let s1 = self.range_end_tick.div_ceil(st).max(s0);
                    let ncols = s1 - s0 + 1;
                    format!("Cols {s0}..{s1} ({ncols} cols)")
                } else {
                    "No valid range selected (full song fallback)".to_string()
                };
                ui.indent("c5_range_strip", |ui| {
                    ui.small(&range_summary);
                    let has_sel = !self.explicit_selected_note_indices().is_empty();
                    let cur_pair = (self.range_start_tick, self.range_end_tick);
                    let can_pin = self.range_end_tick > self.range_start_tick
                        && self.c5_pinned_ranges.len() < 64
                        && !self.c5_pinned_ranges.contains(&cur_pair);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(has_sel, egui::Button::new("From Selection"))
                            .on_hover_text("Set range from currently selected notes")
                            .clicked()
                        {
                            self.set_range_from_selected_notes();
                        }
                        if ui
                            .add_enabled(can_pin, egui::Button::new("+ Pin"))
                            .on_hover_text(
                                "Pin current timeline range for multi-range compression (max 64)",
                            )
                            .clicked()
                        {
                            self.push_undo();
                            self.c5_pinned_ranges.push(cur_pair);
                        }
                        if !self.c5_pinned_ranges.is_empty()
                            && ui
                                .button("Clear")
                                .on_hover_text("Clear all pinned ranges")
                                .clicked()
                        {
                            self.push_undo();
                            self.c5_pinned_ranges.clear();
                        }
                    });
                });
            }

            ui.add_space(4.0);
            if ui
                .button(RichText::new("Compress Song (.GMSU)").strong())
                .clicked()
            {
                self.dispatch_compact("gmsu", false);
            }
            if ui.button("Compress & Export Sheet (.GMSF)...").clicked() {
                self.dispatch_compact("gmsf", true);
            }
            ui.separator();
            if ui
                .button(RichText::new(">> Auto-Fit Sheet (6-Combo Sweep)").strong())
                .clicked()
            {
                self.dispatch_auto_sweep("gmsu", false);
            }
            if ui.button(">> Auto-Fit & Export Sheet (.GMSF)...").clicked() {
                self.dispatch_auto_sweep("gmsf", true);
            }
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Compression Results").strong());
            ui.monospace(&self.c5_report_text);

            if !self.c5_leaderboard.is_empty() {
                ui.separator();
                ui.label(RichText::new("6-Combo Auto-Sweep Leaderboard").strong());
                egui::Grid::new("c5_leaderboard_grid")
                    .striped(true)
                    .spacing([8.0, 3.0])
                    .show(ui, |ui| {
                        ui.strong("#");
                        ui.strong("Tempo");
                        ui.strong("Gap");
                        ui.strong("Cols");
                        ui.strong("Loops");
                        ui.strong("Coll");
                        ui.strong("Payoff");
                        ui.end_row();
                        let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                        for (i, row) in self.c5_leaderboard.iter().enumerate() {
                            let col = if row.fits_target {
                                p.ok_fg
                            } else {
                                p.compact_fg
                            };
                            ui.label(format!("{}", i + 1));
                            ui.label(&row.tempo_mode);
                            ui.label(&row.gap_mode);
                            ui.colored_label(col, format!("{}", row.final_cols));
                            ui.label(format!("{}+{}", row.macro_loops, row.micro_loops));
                            ui.label(format!("{}", row.collisions));
                            ui.label(format!("{:.1}", row.payoff_score));
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn show_central_sequencer(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let target_format = frame
            .wgpu_render_state()
            .map(|rs| rs.target_format)
            .unwrap_or(egui_wgpu::wgpu::TextureFormat::Bgra8UnormSrgb);

        let screen = ctx.screen_rect();
        let is_compact = Self::is_compact_layout(ctx);
        let is_narrow = screen.width() < 600.0;
        self.vp.sidebar_width = if is_narrow {
            82.0
        } else {
            gms_renderer::sequencer::DEFAULT_SIDEBAR_WIDTH
        };
        self.vp.header_height = if screen.height() < 500.0 {
            26.0
        } else {
            gms_renderer::sequencer::DEFAULT_HEADER_HEIGHT
        };

        egui::CentralPanel::default().show(ctx, |ui| {
            if is_narrow {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = Vec2::new(5.0, 4.0);
            } else if is_compact {
                ui.spacing_mut().button_padding = Vec2::new(6.0, 4.0);
            }

            let total_cols = self.total_project_cols();
            let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
            let step_col = p.ok_fg;

            let show_quick_edit_buttons = |app: &mut Self, ui: &mut egui::Ui| {
                if ui.button("Del").on_hover_text("Delete selected [Del]").clicked() {
                    app.action_smart_delete();
                }
                if ui.button("Copy").on_hover_text("Copy [Ctrl+C]").clicked() {
                    app.action_copy();
                }
                if ui.button("Paste").on_hover_text("Paste [Ctrl+V]").clicked() {
                    app.action_paste();
                }
                if ui.button("Dup").on_hover_text("Duplicate [Ctrl+D]").clicked() {
                    app.action_duplicate();
                }
                ui.separator();
                if ui.button("< Step").clicked() {
                    app.action_nudge_horizontal(-1, false);
                }
                if ui.button("Step >").clicked() {
                    app.action_nudge_horizontal(1, false);
                }
                if ui.button("Row Up").clicked() {
                    app.action_nudge_vertical(-1);
                }
                if ui.button("Row Dn").clicked() {
                    app.action_nudge_vertical(1);
                }
                ui.separator();
                if ui.button("-Shorter").clicked() {
                    app.action_adjust_duration(-1, false);
                }
                if ui.button("+Longer").clicked() {
                    app.action_adjust_duration(1, false);
                }
            };

            // Compact Palette + Categorized Dropdowns + Spammed Quick Controls
            ui.horizontal_wrapped(|ui| {
                if !is_narrow {
                    ui.label("Instrument:");
                }
                let swatch_col = instrument_color(note_instrument_key(self.active_note_id));
                let (swatch_rect, _) =
                    ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                ui.painter().rect_filled(swatch_rect, CornerRadius::same(2), swatch_col);

                let cur_label = format_note_label(self.active_note_id);
                let inst_cb_w = if is_narrow {
                    (ui.available_width() * 0.36).clamp(92.0, 145.0)
                } else {
                    190.0
                };
                egui::ComboBox::from_id_salt("palette_nid")
                    .selected_text(cur_label)
                    .width(inst_cb_w)
                    .show_ui(ui, |ui| {
                        for nid in 1u8..=34u8 {
                            if nid == ID_EMPTY || nid == ID_BLANK {
                                continue;
                            }
                            ui.selectable_value(
                                &mut self.active_note_id,
                                nid,
                                format_note_label(nid),
                            );
                        }
                    });

                ui.separator();

                // 1. Note Draw Dropdown (Volume + Length + Presets)
                let short_dur = self
                    .draw_dur_preset
                    .split(" (")
                    .next()
                    .unwrap_or(&self.draw_dur_preset);
                let note_btn_lbl = if is_narrow {
                    format!("Note {}%", self.draw_vol_pct)
                } else {
                    format!("Note ({}% | {})", self.draw_vol_pct, short_dur)
                };
                dropdown_menu_button(ui, &note_btn_lbl, |ui| {
                    ui.label(RichText::new("Note Volume").strong());
                    ui.horizontal(|ui| {
                        ui.label("Vol%:");
                        ui.add(egui::DragValue::new(&mut self.draw_vol_pct).range(1..=100));
                        if ui
                            .button("Apply Vol")
                            .on_hover_text("Apply volume to selected notes")
                            .clicked()
                        {
                            let targets = self.active_selection_indices();
                            if !targets.is_empty() {
                                self.push_undo();
                                let v = self.draw_vol_pct.clamp(1, 100);
                                for i in targets {
                                    if let Some(ev) = self.project.events.get_mut(i) {
                                        ev.vol_pct = v;
                                    }
                                }
                                self.mark_project_mutated();
                                self.sync_selected_inspector();
                            }
                        }
                    });

                    ui.separator();
                    ui.label(RichText::new("Note Length").strong());
                    ui.horizontal(|ui| {
                        ui.label("Len:");
                        ui.add(
                            egui::DragValue::new(&mut self.vp.draw_duration_ticks).range(1..=99999),
                        );
                        if ui
                            .button("Apply Len")
                            .on_hover_text("Apply duration to selected notes")
                            .clicked()
                        {
                            let targets = self.active_selection_indices();
                            if !targets.is_empty() {
                                self.push_undo();
                                let d = self.vp.draw_duration_ticks.max(1);
                                for i in targets {
                                    if let Some(ev) = self.project.events.get_mut(i) {
                                        ev.duration_ticks = d;
                                    }
                                }
                                self.mark_project_mutated();
                                self.sync_selected_inspector();
                            }
                        }
                    });

                    let prev_dp = self.draw_dur_preset.clone();
                    egui::Grid::new("note_dur_presets_grid")
                        .num_columns(2)
                        .spacing([6.0, 4.0])
                        .show(ui, |ui| {
                            for (idx, opt) in [
                                "1/64 (Staccato)",
                                "1/32 (Short)",
                                "1/16 (1 Col)",
                                "1/8 (Half Beat)",
                                "1/4 (1 Beat)",
                                "1/2 (Half Bar)",
                                "1 Bar (16 Cols)",
                                "2 Bars (32 Cols)",
                            ]
                            .iter()
                            .enumerate()
                            {
                                ui.selectable_value(
                                    &mut self.draw_dur_preset,
                                    (*opt).to_string(),
                                    *opt,
                                );
                                if idx % 2 == 1 {
                                    ui.end_row();
                                }
                            }
                        });
                    if prev_dp != self.draw_dur_preset {
                        self.sync_draw_duration_preset();
                    }
                });

                // 2. Edit & Chords Dropdown
                let edit_btn_lbl = if is_narrow { "Edit" } else { "Edit & Chords" };
                dropdown_menu_button(ui, edit_btn_lbl, |ui| {
                    ui.label(RichText::new("Clipboard & Selection").strong());
                    ui.horizontal(|ui| {
                        if ui.button("Cut").clicked() {
                            self.action_cut();
                            ui.close_menu();
                        }
                        if ui.button("Copy").clicked() {
                            self.action_copy();
                            ui.close_menu();
                        }
                        if ui.button("Paste").clicked() {
                            self.action_paste();
                            ui.close_menu();
                        }
                        if ui.button("Dup [Ctrl+D]").clicked() {
                            self.action_duplicate();
                            ui.close_menu();
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Select All").clicked() {
                            self.action_select_all();
                            ui.close_menu();
                        }
                        if ui.button("Clear All").clicked() {
                            self.action_clear_all_notes();
                            ui.close_menu();
                        }
                    });

                    ui.separator();
                    ui.label(RichText::new("Delete & Space").strong());
                    if ui.button("Delete [Del]").clicked() {
                        self.action_smart_delete();
                        ui.close_menu();
                    }
                    if ui.button("Clear Range").clicked() {
                        self.action_delete_range();
                        ui.close_menu();
                    }
                    if ui.button("Delete & Close Gap").clicked() {
                        self.action_ripple_delete_range();
                        ui.close_menu();
                    }
                    if ui.button("+Insert Space").clicked() {
                        self.action_insert_silence_range();
                        ui.close_menu();
                    }

                    ui.separator();
                    ui.label(RichText::new("Grid & Chords").strong());
                    if ui.button("Slice to Grid").clicked() {
                        self.action_slice_long_notes_to_steps();
                        ui.close_menu();
                    }
                    ui.horizontal(|ui| {
                        if ui.button("+Octave").clicked() {
                            self.action_stack_chord("octave");
                            ui.close_menu();
                        }
                        if ui.button("+5th").clicked() {
                            self.action_stack_chord("fifth");
                            ui.close_menu();
                        }
                        if ui.button("+Chord").clicked() {
                            self.action_stack_chord("triad");
                            ui.close_menu();
                        }
                    });
                });

                // 3. Song Length & View/Pages Dropdown
                let song_btn_lbl = if is_narrow {
                    format!("Song ({})", total_cols)
                } else {
                    format!("Song & View ({})", total_cols)
                };
                dropdown_menu_button(ui, &song_btn_lbl, |ui| {
                    ui.label(RichText::new("Song Length").strong());
                    ui.horizontal(|ui| {
                        ui.label("Cols:");
                        ui.add(egui::DragValue::new(&mut self.ui_total_cols).range(1..=10000));
                        if ui.button("Apply").clicked() {
                            self.action_set_total_columns(self.ui_total_cols);
                        }
                    });
                    egui::Grid::new("song_len_append_grid")
                        .num_columns(2)
                        .spacing([6.0, 4.0])
                        .show(ui, |ui| {
                            if ui.button("+1 Step").clicked() {
                                self.action_append_columns(1);
                            }
                            if ui.button("+1 Beat (4)").clicked() {
                                self.action_append_columns(4);
                            }
                            ui.end_row();
                            if ui.button("+1 Bar (16)").clicked() {
                                self.action_append_columns(16);
                            }
                            if ui.button("+1 World (100)").clicked() {
                                self.action_append_columns(100);
                            }
                            ui.end_row();
                        });
                    ui.horizontal(|ui| {
                        if ui.button("+Insert Step").clicked() {
                            self.action_insert_col_at_cursor();
                        }
                        if ui.button("-Remove Step").clicked() {
                            self.action_remove_col_at_cursor();
                        }
                    });
                    if ui.button("Trim Empty End").clicked() {
                        self.action_trim_empty_end();
                        ui.close_menu();
                    }
                    ui.colored_label(
                        step_col,
                        format!(
                            "LEN: {} Cols ({:.2} Worlds)",
                            total_cols,
                            total_cols as f64 / 100.0
                        ),
                    );

                    ui.separator();
                    ui.label(RichText::new("Pages & View").strong());
                    ui.checkbox(&mut self.vp.page_mode_100, "100-Step Pages");
                    ui.horizontal(|ui| {
                        if ui.button("<<").clicked() {
                            self.action_switch_page(-1);
                        }
                        let (p0, p1) = self.vp.page_col_bounds();
                        ui.colored_label(step_col, format!("{}..{}", p0 + 1, p1));
                        if ui.button(">>").clicked() {
                            self.action_switch_page(1);
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .button("Fit 100")
                            .on_hover_text("Fit 100 steps to viewport width")
                            .clicked()
                        {
                            self.vp.square_grid = false;
                            self.vp.fit_100_page_width(self.last_viewport_width.max(200.0));
                            self.render_cache = None;
                            ui.close_menu();
                        }
                        if ui
                            .button("1:1")
                            .on_hover_text("Reset zoom to 1:1 square grid")
                            .clicked()
                        {
                            self.vp.row_height = 28.0;
                            self.vp.square_grid = true;
                            self.vp.sync_square_grid();
                            self.vp.clamp_scroll_y(self.last_viewport_height);
                            self.render_cache = None;
                            ui.close_menu();
                        }
                    });
                });

                // Inline page navigation when 100-Step Pages is enabled (desktop & mobile)
                if self.vp.page_mode_100 {
                    ui.separator();
                    if ui.button("<<").clicked() {
                        self.action_switch_page(-1);
                    }
                    let (p0, p1) = self.vp.page_col_bounds();
                    ui.colored_label(step_col, format!("{}..{}", p0 + 1, p1));
                    if ui.button(">>").clicked() {
                        self.action_switch_page(1);
                    }
                }

                // Inline spammed quick-edit / nudge / duration controls on desktop
                if !is_compact {
                    ui.separator();
                    show_quick_edit_buttons(self, ui);

                    let cursor_txt = match (self.vp.hover_row, self.vp.hover_col) {
                        (Some(r), Some(c)) => {
                            let note_l = GT_ROW_NOTE_LETTERS.get(r as usize).copied().unwrap_or("?");
                            let drum_l = if r >= 7 {
                                DRUM_NAMES[(r - 7) as usize]
                            } else {
                                "-"
                            };
                            format!("Cursor: Step {} | Row {r} ({note_l}/{drum_l})", c + 1)
                        }
                        _ => "Cursor: ---".to_string(),
                    };
                    let cursor_col = p.accent_fg;
                    let st = self.active_step_ticks();
                    let s0 = (self.range_start_tick / st) + 1;
                    let s1 = self.range_end_tick.div_ceil(st).max(s0);
                    let range_col = p.compact_fg;
                    let range_txt = format!(
                        "Range: [{}..{}]t (Steps {}..{})",
                        self.range_start_tick, self.range_end_tick, s0, s1
                    );
                    let len_txt = format!(
                        "LEN: {} Cols ({:.2} W)",
                        total_cols,
                        total_cols as f64 / 100.0
                    );

                    ui.separator();
                    ui.colored_label(step_col, &len_txt);
                    ui.separator();
                    ui.colored_label(range_col, &range_txt);
                    ui.separator();
                    ui.colored_label(cursor_col, &cursor_txt);
                }
            });

            // Collapsible Quick Edit bar on mobile / compact viewports
            if is_compact && self.mobile_edit_bar_open {
                ui.horizontal_wrapped(|ui| {
                    show_quick_edit_buttons(self, ui);
                });
            }

            ui.separator();

            // Sequencer WGPU Viewport + Horizontal Scrollbar
            let scrollbar_h = if is_compact { 26.0 } else { 22.0 };
            let avail_w = ui.available_width().max(1.0);
            let avail_h = (ui.available_height() - scrollbar_h - 4.0).max(1.0);

            let (vp_rect, vp_response) =
                ui.allocate_exact_size(Vec2::new(avail_w, avail_h), Sense::click_and_drag());
            self.last_viewport_width = vp_rect.width();
            self.last_viewport_height = vp_rect.height();
            self.vp.clamp_scroll_y(vp_rect.height());

            self.handle_viewport_input(vp_rect, &vp_response, ui);

            let render_data = self.build_render_data();
            let shape = SequencerWgpuCallback::paint_shape(
                vp_rect,
                target_format,
                self.vp.clone(),
                render_data,
            );
            ui.painter().add(shape);

            // Horizontal Scroll Scrub Bar
            let st = self.active_step_ticks().max(1);
            let max_units = match self.vp.view_mode {
                SequencerViewMode::Gmsu => {
                    (self.total_project_cols().saturating_add(16)) as f32 * st as f32
                }
                SequencerViewMode::Gmsf => (self.total_project_cols().saturating_add(16)) as f32,
            };
            ui.horizontal(|ui| {
                ui.label("Scroll:");
                let step_speed = match self.vp.view_mode {
                    SequencerViewMode::Gmsu => st as f32,
                    SequencerViewMode::Gmsf => 1.0,
                };
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
                ui.add(
                    egui::Slider::new(&mut self.vp.scroll_x_units, 0.0..=max_units)
                        .step_by(step_speed as f64)
                        .show_value(false),
                );
            });
        });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(bytes) = file.bytes {
                let name = if file.name.is_empty() {
                    "dropped_file".to_string()
                } else {
                    file.name
                };
                self.handle_opened_bytes(name, bytes.to_vec(), ctx);
            }
        }
    }
}

impl eframe::App for GmsWebStudioApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        if self.last_frame_time > 0.0 && now > self.last_frame_time {
            let dt = (now - self.last_frame_time).clamp(0.0001, 0.5);
            self.telemetry_frame_ms = (dt * 1000.0) as f32;
            self.telemetry_fps = (1.0 / dt) as f32;
        }
        self.last_frame_time = now;

        if self.last_theme_applied != Some(self.vp.theme) {
            apply_theme(ctx, self.vp.theme);
            self.last_theme_applied = Some(self.vp.theme);
        }

        self.process_inbox(ctx);
        self.handle_dropped_files(ctx);
        self.update_playhead(ctx);
        self.handle_keyboard_shortcuts(ctx);

        // Periodic IndexedDB autosave (~2s debounce)
        if self.autosave_pending && (now - self.last_autosave_check_sec) >= 2.0 {
            self.autosave_pending = false;
            self.last_autosave_check_sec = now;
            let bytes = serialize_gmsu_bytes(&self.project);
            let fname = self.current_path.clone();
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

        self.show_menu_bar(ctx);
        self.show_toolbar(ctx);
        self.show_status_bar(ctx);
        self.show_right_notebook(ctx);
        self.show_central_sequencer(ctx, frame);

        // Modals
        if let Some(ref mut imp_state) = self.midi_import {
            if let Some((fname, imported_proj)) =
                show_midi_import_dialog(ctx, imp_state, &self.api, &self.audio)
            {
                self.stop_playback();
                self.push_undo();
                self.q_step_ticks = 0;
                self.project = imported_proj;
                self.current_path = replace_ext(&fname, "gmsu");
                self.selected_idx = None;
                self.multi_indices.clear();
                self.c5_pinned_ranges.clear();
                self.mark_project_mutated();
                self.sync_ui_from_project();
                self.status_text = format!(
                    "Imported {} ({} events @ {} BPM).",
                    fname,
                    self.project.events.len(),
                    self.project.bpm
                );
            }
        }
        if self.midi_import.as_ref().is_some_and(|m| !m.open) {
            self.midi_import = None;
        }

        let (sample_status_text, sample_has_error) = {
            let eng = self.audio.borrow();
            (
                eng.status.badge_text(),
                matches!(eng.status, SampleBankStatus::Error(_)),
            )
        };
        let actions = show_dialogs(
            ctx,
            &mut self.dialogs,
            &self.project,
            self.project_epoch,
            &self.current_path,
            self.world_limit,
            &sample_status_text,
            sample_has_error,
            &self.adapter_name,
            &self.imported_settings_slot,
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
                        self.status_text =
                            "GPU preference saved. Restart the application to switch adapters."
                                .to_string();
                    }
                }
                DialogAction::CreateNewSong { cols, bpm, ppqn } => {
                    self.stop_playback();
                    self.user_initialized_project = true;
                    self.bump_project_epoch();
                    self.undo_stack.clear();
                    self.redo_stack.clear();
                    self.q_step_ticks = 0;
                    let st = (ppqn as u32 / 4).max(1);
                    let mut proj = GMSUProject::new(ppqn, bpm as f64);
                    proj.duration_ticks = cols.saturating_mul(st);
                    proj.fold_octave = self.ui_fold_oct;
                    proj.legacy_drums = self.ui_legacy_drums;
                    proj.vel_tolerance = self.ui_vel_tol;
                    proj.metadata = format!("Created in GMSU Web Studio ({cols} cols @ {bpm} BPM)");
                    self.project = proj;
                    self.current_path = "untitled.gmsu".to_string();
                    self.selected_idx = None;
                    self.multi_indices.clear();
                    self.selected_gmsf_cell = None;
                    self.multi_gmsf_cells.clear();
                    self.c5_leaderboard.clear();
                    self.c5_pinned_ranges.clear();
                    self.range_start_tick = 0;
                    self.range_end_tick = cols.saturating_mul(st).min(st.saturating_mul(16));
                    self.vp.current_page = 0;
                    self.vp.scroll_x_units = 0.0;
                    self.is_dirty = false;
                    self.gmsf_dirty = true;
                    self.render_cache = None;
                    self.sync_ui_from_project();
                    self.autosave_pending = true;
                    self.status_text = format!("New blank song ({cols} cols @ {bpm} BPM).");
                }
                DialogAction::SaveApiBaseUrl(url) => match ApiClient::try_new(url) {
                    Ok(client) => {
                        self.api = client;
                        if let Err(e) = save_api_base_url(&self.api.base_url) {
                            self.status_text = e;
                        } else {
                            self.status_text = "Server connection URL updated.".to_string();
                        }
                    }
                    Err(e) => {
                        self.status_text = format!("Invalid server URL: {e}");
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
            }
        }

        show_legal_modal(ctx, &mut self.legal);
    }
}

fn shift_gear_data_rows(orig_gd: &[u8; 10], delta_row: i32) -> [u8; 10] {
    let mut gd = *orig_gd;
    if delta_row != 0 {
        for s in 0..MAX_GEAR_SLOTS {
            if gd[s * 2] != 0 {
                gd[s * 2 + 1] =
                    (gd[s * 2 + 1] as i32 + delta_row).clamp(0, (STAFF_ROWS - 1) as i32) as u8;
            }
        }
    }
    gd
}

fn compute_gear_raw_midi(project: &GMSUProject, ev_nid: u8, ev_row: u8, gd: &[u8; 10]) -> u8 {
    for s in 0..MAX_GEAR_SLOTS {
        let sub_id = gd[s * 2];
        if sub_id != 0 && is_musical_note_id(sub_id) {
            return project.compute_raw_midi_for_cell(sub_id, gd[s * 2 + 1] as usize);
        }
    }
    project.compute_raw_midi_for_cell(ev_nid, ev_row as usize)
}

fn transpose_project_events(
    project: &mut GMSUProject,
    semi: i32,
    transpose_key: &str,
    in_range: bool,
    range_start_tick: u32,
    range_end_tick: u32,
) -> usize {
    if semi == 0 {
        return 0;
    }
    let lookup = instrument_pitch_lookup();
    let mut moved = 0usize;
    let base_map = project.base_midi_by_key.clone();
    let legacy_drums = project.legacy_drums;
    let rows = project.rows;

    let find_cand = |key: &str, cur_midi: u8| -> Option<(u8, u8, u8)> {
        let new_midi = (cur_midi as i32 + semi).clamp(0, 127) as u8;
        let lookup_key = if key == "other" { "piano" } else { key };
        let base = base_map
            .get(key)
            .or_else(|| base_map.get(lookup_key))
            .copied()
            .unwrap_or_else(|| default_base_midi_for_key(lookup_key));
        let rel = new_midi as i32 - base;
        lookup
            .get(lookup_key)
            .and_then(|m| m.get(&rel))
            .and_then(|cands| choose_pitch_candidate(cands, new_midi as i32))
            .map(|cand| (new_midi, cand.note_id, cand.row_y as u8))
    };

    // Snapshot cell MIDI lookup parameters without borrowing `project.events`
    let compute_slot_midi = |sub_id: u8, sub_row: u8| -> u8 {
        let mut tmp = GMSUProject::new(project.ppqn, project.bpm as f64);
        tmp.rows = rows;
        tmp.legacy_drums = legacy_drums;
        tmp.base_midi_by_key = base_map.clone();
        tmp.compute_raw_midi_for_cell(sub_id, sub_row as usize)
    };

    for ev in &mut project.events {
        if in_range && (ev.tick < range_start_tick || ev.tick >= range_end_tick) {
            continue;
        }
        if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            let mut slot0_midi: Option<u8> = None;
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = ev.gear_data[s * 2];
                let sub_row = ev.gear_data[s * 2 + 1];
                if sub_id == 0 || !is_musical_note_id(sub_id) {
                    continue;
                }
                let sub_key = note_id_to_instrument_key(sub_id).unwrap_or("other");
                if sub_key == "drum" {
                    continue;
                }
                if transpose_key != "ALL" && sub_key != transpose_key {
                    continue;
                }
                let cur_midi = compute_slot_midi(sub_id, sub_row);
                if let Some((new_midi, new_id, new_row)) = find_cand(sub_key, cur_midi) {
                    ev.gear_data[s * 2] = new_id;
                    ev.gear_data[s * 2 + 1] = new_row;
                    if s == 0 {
                        slot0_midi = Some(new_midi);
                    }
                    moved += 1;
                }
            }
            if let Some(m) = slot0_midi {
                ev.raw_midi = m;
            }
            continue;
        }
        if ev.cell_type != 0 || ev.key == "drum" || !is_musical_note_id(ev.note_id) {
            continue;
        }
        if transpose_key != "ALL" && ev.key != transpose_key {
            continue;
        }
        if let Some((new_midi, new_id, new_row)) = find_cand(&ev.key, ev.raw_midi) {
            ev.raw_midi = new_midi;
            ev.note_id = new_id;
            ev.row_y = new_row;
            moved += 1;
        }
    }
    moved
}

fn replace_project_note_id(
    project: &mut GMSUProject,
    from_id: u8,
    to_id: u8,
    in_range: bool,
    range_start_tick: u32,
    range_end_tick: u32,
) -> usize {
    let to_key = note_id_to_instrument_key(to_id).unwrap_or("other");
    let mut count = 0usize;
    for idx in 0..project.events.len() {
        let matches = {
            let ev = &project.events[idx];
            let within = !in_range
                || range_end_tick <= range_start_tick
                || (ev.tick >= range_start_tick && ev.tick < range_end_tick);
            within && ev.cell_type == 0 && ev.note_id == from_id
        };
        if matches {
            let row_y = project.events[idx].row_y as usize;
            let new_midi = project.compute_raw_midi_for_cell(to_id, row_y);
            let ev = &mut project.events[idx];
            ev.note_id = to_id;
            ev.key = to_key.to_string();
            ev.raw_midi = new_midi;
            count += 1;
        }
    }
    count
}

fn map_note_id_to_instrument(old_nid: u8, to_key: &str) -> u8 {
    match to_key {
        "drum" => 7,
        "spooky" => 14,
        "festive" => 19,
        _ => {
            let base_id = match to_key {
                "piano" | "other" => 1,
                "bass" => 4,
                "sax" => 9,
                "flute" => 16,
                "guitar" => 20,
                "violin" => 23,
                "lyre" => 26,
                "eguitar" => 29,
                "trumpet" => 32,
                _ => 1,
            };
            let offset = match get_note_info(old_nid).and_then(|info| info.accidental) {
                Some('#') => 1,
                Some('b') => 2,
                _ => 0,
            };
            base_id + offset
        }
    }
}

fn resolve_reassigned_note_and_row(
    project: &GMSUProject,
    to_key: &str,
    src_raw_midi: u8,
    src_row_y: u8,
) -> Option<(u8, u8)> {
    if to_key == "drum" {
        let d_idx = DRUM_MIDI_NOTES
            .iter()
            .position(|&d| d == src_raw_midi)
            .unwrap_or((src_row_y as usize) % DRUM_MIDI_NOTES.len());
        let row_y = if project.legacy_drums {
            DRUM_ROWS_LEGACY_BUGGY[d_idx]
        } else {
            DRUM_ROWS_FIXED[d_idx]
        };
        return Some((7, row_y as u8));
    }

    let lookup = instrument_pitch_lookup();
    let lookup_key = if to_key == "other" { "piano" } else { to_key };
    let pmap = lookup.get(lookup_key).or_else(|| lookup.get("piano"))?;
    let base_m = project
        .base_midi_by_key
        .get(to_key)
        .or_else(|| project.base_midi_by_key.get(lookup_key))
        .copied()
        .unwrap_or_else(|| default_base_midi_for_key(lookup_key));

    let mut rel = (src_raw_midi as i32).saturating_sub(base_m);
    if project.fold_octave && !pmap.contains_key(&rel) {
        if let (Some(&min_s), Some(&max_s)) = (pmap.keys().next(), pmap.keys().next_back()) {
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

    let cands = pmap.get(&rel)?;
    let chosen = choose_pitch_candidate(cands, src_raw_midi as i32)?;
    Some((chosen.note_id, chosen.row_y as u8))
}

#[allow(clippy::too_many_arguments)]
fn reassign_project_instrument(
    project: &mut GMSUProject,
    from_key: &str,
    to_key: &str,
    remap_pitch: bool,
    include_gear: bool,
    in_range: bool,
    range_start_tick: u32,
    range_end_tick: u32,
) -> (usize, usize) {
    let mut reassigned = 0usize;
    let mut skipped_oob = 0usize;

    for idx in 0..project.events.len() {
        let within = {
            let ev = &project.events[idx];
            !in_range
                || range_end_tick <= range_start_tick
                || (ev.tick >= range_start_tick && ev.tick < range_end_tick)
        };
        if !within {
            continue;
        }

        let (cell_type, note_id, row_y, raw_midi, ev_key_owned, gear_data) = {
            let ev = &project.events[idx];
            (
                ev.cell_type,
                ev.note_id,
                ev.row_y,
                ev.raw_midi,
                ev.key.clone(),
                ev.gear_data,
            )
        };

        if cell_type == 2 || note_id == ID_REPEAT_START || note_id == ID_REPEAT_END {
            continue;
        }

        if cell_type == 1 || note_id == ID_AUDIO_GEAR {
            if !include_gear {
                continue;
            }
            let mut new_gd = gear_data;
            let mut slot_mutated = false;
            for s in 0..MAX_GEAR_SLOTS {
                let sub_id = new_gd[s * 2];
                let sub_row = new_gd[s * 2 + 1];
                if sub_id == 0 || !is_musical_note_id(sub_id) {
                    continue;
                }
                let sub_key = note_id_to_instrument_key(sub_id).unwrap_or("other");
                if from_key != "ALL" && sub_key != from_key {
                    continue;
                }
                if remap_pitch {
                    let src_midi = project.compute_raw_midi_for_cell(sub_id, sub_row as usize);
                    if let Some((new_id, new_row)) =
                        resolve_reassigned_note_and_row(project, to_key, src_midi, sub_row)
                    {
                        if new_id != sub_id || new_row != sub_row {
                            new_gd[s * 2] = new_id;
                            new_gd[s * 2 + 1] = new_row;
                            slot_mutated = true;
                            reassigned += 1;
                        }
                    } else {
                        skipped_oob += 1;
                    }
                } else {
                    let new_id = map_note_id_to_instrument(sub_id, to_key);
                    if new_id != sub_id {
                        new_gd[s * 2] = new_id;
                        slot_mutated = true;
                        reassigned += 1;
                    }
                }
            }
            if slot_mutated {
                let new_gear_midi = compute_gear_raw_midi(project, note_id, row_y, &new_gd);
                let ev = &mut project.events[idx];
                ev.gear_data = new_gd;
                ev.raw_midi = new_gear_midi;
            }
            continue;
        }

        if cell_type != 0 || !is_musical_note_id(note_id) {
            continue;
        }

        let src_key = if ev_key_owned.is_empty() {
            note_id_to_instrument_key(note_id).unwrap_or("other")
        } else {
            ev_key_owned.as_str()
        };
        if from_key != "ALL" && src_key != from_key {
            continue;
        }

        if remap_pitch {
            if let Some((new_id, new_row)) =
                resolve_reassigned_note_and_row(project, to_key, raw_midi, row_y)
            {
                if new_id != note_id || new_row != row_y || ev_key_owned != to_key {
                    let ev = &mut project.events[idx];
                    ev.note_id = new_id;
                    ev.row_y = new_row;
                    ev.key = to_key.to_string();
                    reassigned += 1;
                }
            } else {
                skipped_oob += 1;
            }
        } else {
            let new_id = map_note_id_to_instrument(note_id, to_key);
            let new_midi = project.compute_raw_midi_for_cell(new_id, row_y as usize);
            if new_id != note_id || ev_key_owned != to_key || raw_midi != new_midi {
                let ev = &mut project.events[idx];
                ev.note_id = new_id;
                ev.key = to_key.to_string();
                ev.raw_midi = new_midi;
                reassigned += 1;
            }
        }
    }

    (reassigned, skipped_oob)
}

fn compact_scope_label(
    tick_range: Option<(u32, u32)>,
    tick_ranges: Option<&[(u32, u32)]>,
) -> String {
    match (tick_range, tick_ranges) {
        (_, Some(rs)) => format!(" ({} ranges)", rs.len()),
        (Some(_), None) => " (range)".to_string(),
        (None, None) => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_song_settings_to_project(
    project: &mut GMSUProject,
    new_bpm: u16,
    new_ppqn: u16,
    vel_tolerance: u8,
    fold_octave: bool,
    legacy_drums: bool,
    range_start_tick: &mut u32,
    range_end_tick: &mut u32,
    c5_pinned_ranges: &mut Vec<(u32, u32)>,
    q_step_ticks: &mut u32,
    vp: &mut SequencerViewportState,
) {
    let old_bpm = project.bpm;
    let old_ppqn = project.ppqn.max(1);
    let clamped_bpm = new_bpm.clamp(1, 1000);
    let clamped_ppqn = new_ppqn.clamp(24, 1920);

    if clamped_bpm != old_bpm {
        let new_default_us = (60_000_000.0 / clamped_bpm as f64)
            .round_ties_even()
            .max(1.0) as u32;
        if project.tempo_map.is_empty()
            || (project.tempo_map.len() == 1 && project.tempo_map[0].0 == 0)
        {
            project.tempo_map = vec![(0, new_default_us)];
        } else if old_bpm > 0 {
            let ratio = old_bpm as f64 / clamped_bpm as f64;
            for (_, us_qn) in &mut project.tempo_map {
                *us_qn = ((*us_qn as f64) * ratio).round_ties_even().max(1.0) as u32;
            }
        }
    }

    if clamped_ppqn != old_ppqn {
        let scale = clamped_ppqn as f64 / old_ppqn as f64;
        let rescale_tick = |t: u32| -> u32 {
            ((t as f64 * scale)
                .round_ties_even()
                .clamp(0.0, u32::MAX as f64)) as u32
        };
        for ev in &mut project.events {
            ev.tick = rescale_tick(ev.tick);
            ev.duration_ticks = rescale_tick(ev.duration_ticks).max(1);
        }
        for (t_tick, _) in &mut project.tempo_map {
            *t_tick = rescale_tick(*t_tick);
        }
        if let Some(ref mut imp) = project.import_quantize_params {
            if let Some(val) = imp.get_mut("step_ticks") {
                if let Some(old_st) = val.as_u64() {
                    let scaled_st = ((old_st as f64 * scale).round_ties_even().clamp(1.0, 19_200.0)) as u64;
                    *val = serde_json::json!(scaled_st);
                }
            }
        }
        *range_start_tick = rescale_tick(*range_start_tick);
        *range_end_tick = rescale_tick(*range_end_tick);
        for (p0, p1) in c5_pinned_ranges.iter_mut() {
            *p0 = rescale_tick(*p0);
            *p1 = rescale_tick(*p1);
        }
        c5_pinned_ranges.retain(|&(p0, p1)| p1 > p0);
        if *q_step_ticks > 0 {
            *q_step_ticks = rescale_tick(*q_step_ticks).max(1);
        }
        if vp.view_mode == SequencerViewMode::Gmsu {
            if let Some(ref mut unit) = vp.playhead_unit {
                *unit = (*unit as f64 * scale) as f32;
            }
            vp.scroll_x_units = (vp.scroll_x_units as f64 * scale) as f32;
        }
    }

    project.bpm = clamped_bpm;
    project.ppqn = clamped_ppqn;
    project.vel_tolerance = vel_tolerance.min(50);
    project.fold_octave = fold_octave;
    project.legacy_drums = legacy_drums;
}

fn build_unrolled_tempo_project(
    project: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
) -> GMSUProject {
    let mut u_proj = GMSUProject::new(project.ppqn, project.bpm as f64);
    if col_timeline.is_empty() {
        u_proj.tempo_map = project.tempo_map.clone();
        return u_proj;
    }
    let base_segs = project.build_tempo_segments();
    let default_us = (60_000_000.0 / project.bpm.max(1) as f64)
        .round_ties_even()
        .max(1.0) as u32;
    let origin_tick = (col_timeline[0] as u64)
        .saturating_mul(step_ticks.max(1) as u64)
        .min(u32::MAX as u64) as u32;
    let init_us = if origin_tick > 0 {
        let idx = base_segs
            .partition_point(|s| s.start_tick <= origin_tick)
            .saturating_sub(1);
        base_segs[idx].us_per_qn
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
    u_proj.tempo_map = unrolled_tmap;
    u_proj
}

fn compute_unrolled_gmsu_span_sec(
    unrolled_proj: &GMSUProject,
    col_timeline: &[usize],
    step_ticks: u32,
    start_tick: u32,
    rendered_duration_sec: f64,
    from_range: bool,
) -> (f64, f64) {
    let origin_tick = (col_timeline[0] as u64)
        .saturating_mul(step_ticks.max(1) as u64)
        .min(u32::MAX as u64) as u32;
    let eff_start_tick = start_tick.max(origin_tick);
    let origin_sec = unrolled_proj.tick_to_seconds(eff_start_tick as f64);
    let unrolled_end_tick = (origin_tick as u64)
        .saturating_add((col_timeline.len() as u64).saturating_mul(step_ticks.max(1) as u64))
        .min(u32::MAX as u64) as u32;
    let musical_span = (unrolled_proj.tick_to_seconds(unrolled_end_tick as f64) - origin_sec).max(0.0);
    let min_span = if from_range { 0.05 } else { 0.25 };
    let span_sec = musical_span
        .max(min_span)
        .min(rendered_duration_sec.max(min_span));
    (origin_sec, span_sec)
}

fn resolve_gmsu_playhead_tick(
    project: &GMSUProject,
    unrolled_tempo_proj: Option<&GMSUProject>,
    playback_timeline_cols: &[usize],
    playback_step_ticks: u32,
    sec: f64,
) -> f32 {
    if !playback_timeline_cols.is_empty() {
        if let Some(u_proj) = unrolled_tempo_proj {
            let unrolled_tick = u_proj.seconds_to_tick(sec);
            let st = playback_step_ticks.max(1) as f64;
            let origin_tick = playback_timeline_cols[0] as f64 * st;
            let rel_tick = (unrolled_tick - origin_tick).max(0.0);
            let step_pos = rel_tick / st;
            let raw_step = step_pos.floor() as usize;
            let last_idx = playback_timeline_cols.len() - 1;
            let (col, frac) = if raw_step >= playback_timeline_cols.len() {
                (playback_timeline_cols[last_idx], 1.0)
            } else {
                (
                    playback_timeline_cols[raw_step],
                    (step_pos - raw_step as f64).clamp(0.0, 1.0),
                )
            };
            return ((col as f64 + frac) * st) as f32;
        }
    }
    project.seconds_to_tick(sec) as f32
}

fn normalize_sustain_roll_mode(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("hold 1") || lower == "hold_1" {
        "hold_1"
    } else if lower.starts_with("decay 1") || lower == "decay_1" {
        "decay_1"
    } else if lower.starts_with("hold 2") || lower == "hold_2" {
        "hold_2"
    } else {
        "off"
    }
}

fn is_repeat_cell(cell: Cell) -> bool {
    matches!(cell, Cell::Note(ID_REPEAT_START) | Cell::Note(ID_REPEAT_END))
}

fn place_note_into_grid_column(
    grid: &mut [Vec<Cell>],
    audio_gear_id: u8,
    col: usize,
    row: usize,
    note_id: u8,
    vol_pct: u8,
    force_gear: bool,
) {
    if is_repeat_cell(grid[row][col]) {
        // Never overwrite or pack repeat markers into AudioGear; place into an available row's AudioGear.
        for alt_r in 0..STAFF_ROWS {
            if is_repeat_cell(grid[alt_r][col]) {
                continue;
            }
            match grid[alt_r][col] {
                Cell::Note(0) => {
                    let mut gd = [0u8; 10];
                    gd[0] = note_id;
                    gd[1] = row as u8;
                    grid[alt_r][col] = Cell::AudioGear(AudioGearCell::new(
                        audio_gear_id,
                        &gd,
                        vol_pct as i32,
                    ));
                    return;
                }
                Cell::AudioGear(mut g) => {
                    for slot in 0..MAX_GEAR_SLOTS {
                        if g.gear_data[slot * 2] == 0 {
                            g.gear_data[slot * 2] = note_id;
                            g.gear_data[slot * 2 + 1] = row as u8;
                            grid[alt_r][col] = Cell::AudioGear(AudioGearCell::new(
                                audio_gear_id,
                                &g.gear_data,
                                g.volume.max(vol_pct) as i32,
                            ));
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
        return;
    }

    if let Cell::Note(0) = grid[row][col] {
        if vol_pct < 100 || force_gear {
            let mut gd = [0u8; 10];
            gd[0] = note_id;
            gd[1] = row as u8;
            grid[row][col] = Cell::AudioGear(AudioGearCell::new(
                audio_gear_id,
                &gd,
                vol_pct as i32,
            ));
        } else {
            grid[row][col] = Cell::Note(note_id);
        }
    } else {
        let mut existing_gd = match grid[row][col] {
            Cell::AudioGear(g) => g.gear_data,
            Cell::Note(prev_id) => {
                if !is_musical_note_id(prev_id) {
                    return;
                }
                let mut gd = [0u8; 10];
                gd[0] = prev_id;
                gd[1] = row as u8;
                gd
            }
        };
        for slot in 0..MAX_GEAR_SLOTS {
            if existing_gd[slot * 2] == 0 {
                existing_gd[slot * 2] = note_id;
                existing_gd[slot * 2 + 1] = row as u8;
                break;
            }
        }
        grid[row][col] = Cell::AudioGear(AudioGearCell::new(
            audio_gear_id,
            &existing_gd,
            vol_pct as i32,
        ));
    }
}

fn compress_grid_empty_repeats(grid: Vec<Vec<Cell>>) -> (Vec<Vec<Cell>>, usize) {
    let width = grid.first().map(|r| r.len()).unwrap_or(0);
    if width == 0 {
        return (grid, 0);
    }
    let mut occupied_repeat_rows = BTreeSet::new();
    for (r, row_cells) in grid.iter().enumerate().take(STAFF_ROWS) {
        for cell in row_cells.iter().take(width) {
            if is_repeat_cell(*cell) {
                occupied_repeat_rows.insert(r);
            }
        }
    }
    let avail_rows: Vec<usize> = (0..STAFF_ROWS)
        .rev()
        .filter(|r| !occupied_repeat_rows.contains(r))
        .collect();
    let max_chunk_cols = 2 * (avail_rows.len() + 1);
    let is_col_empty = |c: usize| -> bool { (0..STAFF_ROWS).all(|r| grid[r][c].id() == 0) };

    let mut out_cols: Vec<Vec<Cell>> = Vec::with_capacity(width);
    let mut x = 0usize;
    while x < width {
        if !is_col_empty(x) {
            out_cols.push((0..STAFF_ROWS).map(|r| grid[r][x]).collect());
            x += 1;
            continue;
        }
        let run_start = x;
        while x < width && is_col_empty(x) {
            x += 1;
        }
        let mut rem = x - run_start;
        if x < width && !avail_rows.is_empty() {
            while rem >= 4 {
                let mut chunk = rem.min(max_chunk_cols);
                if chunk % 2 == 1 {
                    chunk -= 1;
                }
                if chunk < 4 {
                    break;
                }
                let stack_height = avail_rows.len().min((chunk / 2) - 1);
                if stack_height == 0 {
                    break;
                }
                let mut col_start = vec![Cell::Note(0); STAFF_ROWS];
                let mut col_end = vec![Cell::Note(0); STAFF_ROWS];
                for &r_idx in avail_rows.iter().take(stack_height) {
                    col_start[r_idx] = Cell::Note(ID_REPEAT_START);
                    col_end[r_idx] = Cell::Note(ID_REPEAT_END);
                }
                out_cols.push(col_start);
                out_cols.push(col_end);
                rem -= chunk;
            }
        }
        for _ in 0..rem {
            out_cols.push(vec![Cell::Note(0); STAFF_ROWS]);
        }
    }
    let new_width = out_cols.len().max(1);
    let new_grid = (0..STAFF_ROWS)
        .map(|r| (0..new_width).map(|c| out_cols[c][r]).collect())
        .collect();
    (new_grid, new_width)
}

/// Renders an `egui` menu button with a painted downward triangle indicator on the right,
/// matching `egui::ComboBox` and the active theme visuals (Dark CRT / Light Win98).
fn dropdown_menu_button<R>(
    ui: &mut egui::Ui,
    label: &str,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let icon_w = 7.0_f32;
    let icon_h = 4.5_f32;
    let icon_gap = 5.0_f32;

    let space_w = ui
        .fonts(|f| f.glyph_width(&egui::TextStyle::Button.resolve(ui.style()), ' '))
        .max(3.0);
    let n_spaces = (((icon_gap + icon_w) / space_w).ceil() as usize).clamp(2, 6);

    let mut padded = String::with_capacity(label.len() + n_spaces);
    padded.push_str(label);
    for _ in 0..n_spaces {
        padded.push(' ');
    }

    let inner = ui.menu_button(padded, add_contents);
    let is_open = inner.inner.is_some();
    let visuals = if is_open {
        &ui.visuals().widgets.open
    } else {
        ui.style().interact(&inner.response)
    };

    let rect = inner.response.rect;
    let pad_x = ui.spacing().button_padding.x;
    let icon_center = Pos2::new(rect.right() - pad_x - icon_w * 0.5, rect.center().y + 0.5);
    let icon_rect = Rect::from_center_size(icon_center, Vec2::new(icon_w, icon_h));

    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            icon_rect.left_top(),
            icon_rect.right_top(),
            icon_rect.center_bottom(),
        ],
        visuals.fg_stroke.color,
        egui::Stroke::NONE,
    ));

    inner
}

#[cfg(test)]
fn build_gmsf_grid_from_project(
    project: &GMSUProject,
    step_ticks: u32,
    cols_u32: u32,
) -> Result<GMSFProject, String> {
    build_gmsf_grid_from_project_with_opts(
        project,
        step_ticks,
        cols_u32,
        "round",
        "off",
        false,
    )
}

fn build_gmsf_grid_from_project_with_opts(
    project: &GMSUProject,
    step_ticks: u32,
    cols_u32: u32,
    quant_mode: &str,
    sustain_roll: &str,
    compress_empty_repeats: bool,
) -> Result<GMSFProject, String> {
    let st = step_ticks.max(1);
    let cols = cols_u32 as usize;
    if cols > MAX_GMSF_CACHE_COLS {
        return Err(format!(
            "Project has {cols} step columns, exceeding maximum {MAX_GMSF_CACHE_COLS} columns for 14-row GMSF grid"
        ));
    }
    let mut grid = vec![vec![Cell::Note(0); cols]; STAFF_ROWS];
    let use_floor = quant_mode.trim().eq_ignore_ascii_case("floor");
    let quantize_col = |tick: u32| -> usize {
        if use_floor {
            (tick as usize / st as usize).min(cols.saturating_sub(1))
        } else {
            (round_half_up_clamped(tick as f64 / st as f64).max(0) as usize)
                .min(cols.saturating_sub(1))
        }
    };

    // Pass 1: Place repeat markers first so musical notes never overwrite or pack them into AudioGear.
    for ev in &project.events {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            let c = quantize_col(ev.tick);
            let r = (ev.row_y as usize).min(STAFF_ROWS - 1);
            grid[r][c] = Cell::Note(ev.note_id);
        }
    }

    // Pass 2: Place pre-bundled AudioGear and musical note onsets, tracking onset cells for sustain rolls.
    let mut onset_cells: HashSet<(usize, u8, u8)> = HashSet::new();
    let mut sustain_candidates: Vec<(usize, &GMSUEvent)> = Vec::new();
    for ev in &project.events {
        if ev.cell_type == 2 || ev.note_id == ID_REPEAT_START || ev.note_id == ID_REPEAT_END {
            continue;
        }
        let c = quantize_col(ev.tick);
        let r = (ev.row_y as usize).min(STAFF_ROWS - 1);
        if ev.cell_type == 1 || ev.note_id == ID_AUDIO_GEAR {
            if !is_repeat_cell(grid[r][c]) {
                grid[r][c] = Cell::AudioGear(AudioGearCell::new(
                    project.audio_gear_id,
                    &ev.gear_data,
                    ev.vol_pct as i32,
                ));
            } else {
                for slot in 0..MAX_GEAR_SLOTS {
                    let sub_id = ev.gear_data[slot * 2];
                    let sub_r = (ev.gear_data[slot * 2 + 1] as usize).min(STAFF_ROWS - 1);
                    if sub_id != 0 && is_musical_note_id(sub_id) {
                        place_note_into_grid_column(
                            &mut grid,
                            project.audio_gear_id,
                            c,
                            sub_r,
                            sub_id,
                            ev.vol_pct,
                            true,
                        );
                    }
                }
            }
        } else if is_musical_note_id(ev.note_id) {
            onset_cells.insert((c, ev.note_id, r as u8));
            let force_gear = project.force_gear_keys.contains(&ev.key);
            place_note_into_grid_column(
                &mut grid,
                project.audio_gear_id,
                c,
                r,
                ev.note_id,
                ev.vol_pct,
                force_gear,
            );
            if ev.cell_type == 0 && ev.key != "drum" {
                sustain_candidates.push((c, ev));
            }
        }
    }

    // Pass 3: Expand sustain rolls if enabled.
    let roll_mode = normalize_sustain_roll_mode(sustain_roll);
    if roll_mode != "off" {
        let stride: usize = if roll_mode == "hold_2" { 2 } else { 1 };
        let st_f = st as f64;
        for (onset_col, ev) in sustain_candidates {
            let span_steps = (ev.duration_ticks as f64 / st_f).round_ties_even() as i64;
            if span_steps < 2 {
                continue;
            }
            let span_u = span_steps as usize;
            let r = (ev.row_y as usize).min(STAFF_ROWS - 1);
            let force_gear = project.force_gear_keys.contains(&ev.key);
            let mut offset_s = stride;
            while offset_s < span_u {
                let roll_col = onset_col + offset_s;
                if roll_col >= cols {
                    break;
                }
                if !onset_cells.contains(&(roll_col, ev.note_id, r as u8)) {
                    onset_cells.insert((roll_col, ev.note_id, r as u8));
                    let roll_vol = if roll_mode == "decay_1" {
                        let progress = offset_s as f64 / (span_u.max(2) as f64);
                        let raw_decay = ev.vol_pct as f64 * (1.0 - 0.55 * progress);
                        let min_floor = (ev.vol_pct as i64).min(20);
                        (round_half_up_clamped(raw_decay / 10.0) * 10).clamp(min_floor, 100) as u8
                    } else {
                        ev.vol_pct
                    };
                    place_note_into_grid_column(
                        &mut grid,
                        project.audio_gear_id,
                        roll_col,
                        r,
                        ev.note_id,
                        roll_vol,
                        force_gear,
                    );
                }
                offset_s += stride;
            }
        }
    }

    let (final_grid, final_cols) = if compress_empty_repeats {
        compress_grid_empty_repeats(grid)
    } else {
        (grid, cols)
    };

    Ok(GMSFProject {
        ver: 1,
        magic: 0x0500,
        audio_gear_id: project.audio_gear_id,
        bpm: project.bpm,
        columns: final_cols,
        rows: STAFF_ROWS,
        grid: final_grid,
        metadata: project.metadata.clone(),
    })
}

fn format_note_label(nid: u8) -> String {
    if let Some(info) = get_note_info(nid) {
        match (info.letter, info.accidental) {
            (Some(l), Some(a)) => format!("[{nid:02}] {} ({l}{a})", info.name),
            (Some(l), None) => format!("[{nid:02}] {} ({l})", info.name),
            _ => format!("[{nid:02}] {}", info.name),
        }
    } else {
        format!("[{nid:02}] Note {nid}")
    }
}

fn replace_ext(path: &str, new_ext: &str) -> String {
    let base = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("untitled");
    let stem = base
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(base);
    format!("{stem}.{new_ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gmsf_cache_rejects_oversized_column_count_without_oom() {
        let mut proj = GMSUProject::new(4, 120.0);
        proj.duration_ticks = u32::MAX;
        let err = build_gmsf_grid_from_project(&proj, 1, u32::MAX).unwrap_err();
        assert!(err.contains("exceeding maximum"));

        let ok = build_gmsf_grid_from_project(&proj, 1, 16).unwrap();
        assert_eq!(ok.columns, 16);
        assert_eq!(ok.grid.len(), STAFF_ROWS);
    }

    #[test]
    fn gmsu_repeat_playback_span_and_playhead_jump() {
        let mut proj = GMSUProject::new(480, 120.0);
        let st = 120u32;
        proj.events.push(GMSUEvent::new(120, 120, 2, ID_REPEAT_START as i32, 0, 100, 60, 127, Some("other"), None));
        proj.events.push(GMSUEvent::new(240, 120, 0, 1, 6, 100, 60, 127, Some("piano"), None));
        proj.events.push(GMSUEvent::new(360, 120, 2, ID_REPEAT_END as i32, 0, 100, 60, 127, Some("other"), None));
        proj.duration_ticks = 480; // 4 cols -> 0, 1, 2, 3, 1, 2, 3 = 7 unrolled cols

        let (_, col_timeline, _) = try_unroll_gmsu_events(&proj, 0, None, Some(st)).unwrap();
        assert_eq!(col_timeline, vec![0, 1, 2, 3, 1, 2, 3]);
        let u_proj = build_unrolled_tempo_project(&proj, &col_timeline, st);
        // 7 steps * 0.125s = 0.875s (vs un-unrolled 4 * 0.125 = 0.5s)
        let (origin_sec, span_sec) = compute_unrolled_gmsu_span_sec(&u_proj, &col_timeline, st, 0, 3.0, false);
        assert!((origin_sec - 0.0).abs() < 1e-6);
        assert!((span_sec - 0.875).abs() < 1e-6);

        // At step 4 (0.5s), playhead should jump back to col 1 (tick 120), not tick 480!
        let tick_at_pass2 = resolve_gmsu_playhead_tick(&proj, Some(&u_proj), &col_timeline, st, 0.50);
        assert!((tick_at_pass2 - 120.0).abs() < 1.0);
    }

    #[test]
    fn ppqn_change_rescales_ticks_and_bpm_updates_tempo_map() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.events.push(GMSUEvent::new(480, 240, 0, 1, 6, 100, 60, 127, Some("piano"), None));
        let mut r0 = 480u32;
        let mut r1 = 960u32;
        let mut pinned = vec![(120u32, 360u32), (960u32, 1440u32)];
        let mut q_st = 120u32;
        let mut vp = SequencerViewportState::default();
        apply_song_settings_to_project(&mut proj, 240, 960, 5, false, false, &mut r0, &mut r1, &mut pinned, &mut q_st, &mut vp);

        assert_eq!(proj.ppqn, 960);
        assert_eq!(proj.bpm, 240);
        assert_eq!(proj.events[0].tick, 960);
        assert_eq!(proj.events[0].duration_ticks, 480);
        assert_eq!(r0, 960);
        assert_eq!(r1, 1920);
        assert_eq!(pinned, vec![(240u32, 720u32), (1920u32, 2880u32)]);
        assert_eq!(q_st, 240);
        // 960 ticks @ 960 PPQN & 240 BPM = 0.25s (half of 120 BPM's 0.5s)
        assert!((proj.tick_to_seconds(960.0) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn build_gmsf_grid_respects_floor_sustain_empty_repeats_and_repeat_protection() {
        let mut proj = GMSUProject::new(480, 120.0);
        let st = 120u32;
        // Note at tick 119: floor => col 0, round => col 1
        // Plus long note at col 0 dur=360 (3 steps), and repeat marker at (row 6, col 0)
        proj.events.push(GMSUEvent::new(0, 120, 2, ID_REPEAT_START as i32, 6, 100, 60, 127, Some("other"), None));
        proj.events.push(GMSUEvent::new(119, 360, 0, 1, 6, 100, 60, 127, Some("piano"), None));
        proj.events.push(GMSUEvent::new(1080, 120, 0, 1, 6, 100, 60, 127, Some("piano"), None));

        let gmsf_floor = build_gmsf_grid_from_project_with_opts(&proj, st, 10, "floor", "Hold 1 (Flat Sustain)", true).unwrap();
        // Repeat marker at (row 6, col 0) must stay Cell::Note(12), NOT packed into AudioGear!
        assert_eq!(gmsf_floor.grid[6][0], Cell::Note(ID_REPEAT_START));
        // Colliding musical note at (6, 0) was safely relocated to an AudioGear on another row in col 0 with slot=(1, 6)
        assert!(matches!(gmsf_floor.grid[0][0], Cell::AudioGear(g) if g.gear_data[0] == 1 && g.gear_data[1] == 6));
        // Hold 1 sustain expanded to col 1 & col 2
        assert_eq!(gmsf_floor.grid[6][1], Cell::Note(1));
        assert_eq!(gmsf_floor.grid[6][2], Cell::Note(1));
        // Empty columns 3..9 (6 cols) compressed into 2 repeat columns, so total cols = 6 < 10
        assert!(gmsf_floor.columns < 10);
    }

    #[test]
    fn replace_transpose_and_gear_nudge_keep_raw_midi_and_slots_consistent() {
        let mut proj = GMSUProject::new(480, 120.0);
        // Piano C4 (note_id=1, row=6 => MIDI 50+13=63)
        let piano_midi = proj.compute_raw_midi_for_cell(1, 6);
        proj.events.push(GMSUEvent::new(0, 120, 0, 1, 6, 100, piano_midi as i32, 127, Some("piano"), None));
        // AudioGear with slot 0 = (1, 6)
        let mut gd = [0u8; 10];
        gd[0] = 1;
        gd[1] = 6;
        proj.events.push(GMSUEvent::new(120, 120, 1, ID_AUDIO_GEAR as i32, 6, 100, 63, 127, Some("other"), Some(&gd)));

        // Replace piano (1) -> bass (4): raw_midi must update to bass's MIDI (28 + 13 = 41)
        let swapped = replace_project_note_id(&mut proj, 1, 4, false, 0, 0);
        assert_eq!(swapped, 1);
        assert_eq!(proj.events[0].note_id, 4);
        assert_eq!(proj.events[0].raw_midi, proj.compute_raw_midi_for_cell(4, 6));

        // Out-of-range transpose (+48 semitones) must NOT corrupt raw_midi!
        let before_midi = proj.events[0].raw_midi;
        let moved_oob = transpose_project_events(&mut proj, 48, "ALL", false, 0, 0);
        assert_eq!(moved_oob, 0);
        assert_eq!(proj.events[0].raw_midi, before_midi);

        // In-range transpose (+2 semitones) updates both plain note and AudioGear slot
        let moved_ok = transpose_project_events(&mut proj, 2, "ALL", false, 0, 0);
        assert_eq!(moved_ok, 2);
        assert_eq!(proj.events[0].raw_midi, before_midi + 2);
        assert_eq!(proj.events[1].gear_data[1], 5); // row 6 -> row 5 (+2 semitones)

        // Vertical gear slot shift
        let shifted = shift_gear_data_rows(&proj.events[1].gear_data, -1);
        assert_eq!(shifted[1], 4);
    }

    #[test]
    fn set_range_from_selected_notes_aligns_bounding_span_to_step_ticks() {
        let mut app = GmsWebStudioApp::new_for_test();
        app.project = GMSUProject::new(480, 120.0);
        app.q_step_ticks = 0; // active_step_ticks == 120
        app.project.events.push(GMSUEvent::new(
            150, 60, 0, 1, 6, 100, 60, 127, Some("piano"), None,
        ));
        app.project.events.push(GMSUEvent::new(
            300, 200, 0, 1, 7, 100, 62, 127, Some("piano"), None,
        ));
        app.project.events.push(GMSUEvent::new(
            960, 120, 0, 1, 8, 100, 64, 127, Some("piano"), None,
        ));

        // No explicit selection: keeps existing range intact
        app.range_start_tick = 120;
        app.range_end_tick = 240;
        app.set_range_from_selected_notes();
        assert_eq!((app.range_start_tick, app.range_end_tick), (120, 240));

        // Single note selection: tick 150..210 -> step-aligned 120..240
        app.selected_idx = Some(0);
        app.set_range_from_selected_notes();
        assert_eq!((app.range_start_tick, app.range_end_tick), (120, 240));

        // Multi-note selection: 150..(300+200=500) -> step-aligned 120..600
        app.multi_indices = vec![0, 1];
        app.set_range_from_selected_notes();
        assert_eq!((app.range_start_tick, app.range_end_tick), (120, 600));
    }

    #[test]
    fn active_compact_tick_ranges_resolves_full_single_and_pinned_modes() {
        let mut app = GmsWebStudioApp::new_for_test();
        app.range_start_tick = 240;
        app.range_end_tick = 720;

        // 1. Disabled -> full song
        app.c5_selected_range_only = false;
        assert_eq!(app.active_compact_tick_ranges(), (None, None));

        // 2. Enabled with no pins and valid range -> single range
        app.c5_selected_range_only = true;
        assert_eq!(app.active_compact_tick_ranges(), (Some((240, 720)), None));

        // 3. Enabled with pinned ranges -> multi-range takes precedence
        app.c5_pinned_ranges = vec![(0, 240), (960, 1440)];
        assert_eq!(
            app.active_compact_tick_ranges(),
            (None, Some(vec![(0, 240), (960, 1440)]))
        );

        // 4. Undo/redo restores pinned ranges
        app.push_undo();
        app.c5_pinned_ranges.clear();
        assert_eq!(app.active_compact_tick_ranges(), (Some((240, 720)), None));
        app.undo();
        assert_eq!(app.c5_pinned_ranges, vec![(0, 240), (960, 1440)]);
        app.redo();
        assert!(app.c5_pinned_ranges.is_empty());

        // 5. Inverted/empty single range without pins -> full song fallback
        app.range_end_tick = app.range_start_tick;
        assert_eq!(app.active_compact_tick_ranges(), (None, None));
    }

    #[test]
    fn compact_and_auto_sweep_requests_serialize_with_and_without_tick_ranges() {
        let base_compact = CompactRequest {
            gmsu_base64: "AAAA".to_string(),
            target: 100,
            max_passes: 5,
            max_loops: Some(4),
            max_subpasses: 2,
            balance_bias: 0.5,
            balance_mode: "dynamic".to_string(),
            tempo_mode: "uniform".to_string(),
            gap_mode: "rhythm_safe".to_string(),
            recalibrate_bpm: false,
            fallback_compaction: false,
            step_ticks: Some(120),
            output_format: "gmsu".to_string(),
            groove_strength: 0.0,
            swing: 0.5,
            humanize_ticks: 0,
            tick_range: None,
            tick_ranges: None,
        };
        let json_full = serde_json::to_value(&base_compact).unwrap();
        assert!(json_full.get("tick_range").is_none());
        assert!(json_full.get("tick_ranges").is_none());
        let roundtrip_full: CompactRequest = serde_json::from_value(json_full).unwrap();
        assert_eq!(roundtrip_full, base_compact);

        let mut single_compact = base_compact.clone();
        single_compact.tick_range = Some((240, 960));
        let json_single = serde_json::to_value(&single_compact).unwrap();
        assert_eq!(json_single["tick_range"], serde_json::json!([240, 960]));
        assert!(json_single.get("tick_ranges").is_none());
        let roundtrip_single: CompactRequest = serde_json::from_value(json_single).unwrap();
        assert_eq!(roundtrip_single, single_compact);

        let mut multi_compact = base_compact;
        multi_compact.tick_ranges = Some(vec![(0, 240), (720, 1200)]);
        let json_multi = serde_json::to_value(&multi_compact).unwrap();
        assert!(json_multi.get("tick_range").is_none());
        assert_eq!(
            json_multi["tick_ranges"],
            serde_json::json!([[0, 240], [720, 1200]])
        );
        let roundtrip_multi: CompactRequest = serde_json::from_value(json_multi).unwrap();
        assert_eq!(roundtrip_multi, multi_compact);

        let base_sweep = AutoSweepRequest {
            gmsu_base64: "AAAA".to_string(),
            target: 100,
            max_passes: 5,
            max_loops: 4,
            max_subpasses: 2,
            balance_bias: 0.5,
            balance_mode: None,
            step_ticks: Some(120),
            output_format: "gmsf".to_string(),
            groove_strength: 0.0,
            swing: 0.5,
            humanize_ticks: 0,
            strict_payoff_only: false,
            combo_configs: None,
            tick_range: None,
            tick_ranges: None,
        };
        let sweep_full = serde_json::to_value(&base_sweep).unwrap();
        assert!(sweep_full.get("balance_mode").is_none());
        assert!(sweep_full.get("tick_range").is_none());
        assert!(sweep_full.get("tick_ranges").is_none());
        let rt_sweep_full: AutoSweepRequest = serde_json::from_value(sweep_full).unwrap();
        assert_eq!(rt_sweep_full, base_sweep);

        let mut partial_sweep = base_sweep;
        partial_sweep.balance_mode = Some("manual".to_string());
        partial_sweep.tick_range = Some((480, 960));
        partial_sweep.tick_ranges = Some(vec![(480, 960), (1440, 1920)]);
        let sweep_partial = serde_json::to_value(&partial_sweep).unwrap();
        assert_eq!(sweep_partial["balance_mode"], serde_json::json!("manual"));
        assert_eq!(sweep_partial["tick_range"], serde_json::json!([480, 960]));
        assert_eq!(
            sweep_partial["tick_ranges"],
            serde_json::json!([[480, 960], [1440, 1920]])
        );
        let rt_sweep_partial: AutoSweepRequest = serde_json::from_value(sweep_partial).unwrap();
        assert_eq!(rt_sweep_partial, partial_sweep);
    }

    #[test]
    fn reassign_instrument_preserves_triads_and_recomputes_raw_midi_without_pitch_remap() {
        let mut proj = GMSUProject::new(480, 120.0);
        // Natural (1), Sharp (2), Flat (3) piano + repeat marker
        let m_nat = proj.compute_raw_midi_for_cell(1, 6);
        let m_shp = proj.compute_raw_midi_for_cell(2, 7);
        let m_flt = proj.compute_raw_midi_for_cell(3, 5);
        proj.events.push(GMSUEvent::new(
            0, 120, 0, 1, 6, 100, m_nat as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            120, 120, 0, 2, 7, 100, m_shp as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            240, 120, 0, 3, 5, 100, m_flt as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            360, 120, 2, ID_REPEAT_START as i32, 0, 100, 60, 127, Some("other"), None,
        ));

        let (reassigned, skipped) =
            reassign_project_instrument(&mut proj, "piano", "bass", false, true, false, 0, 0);
        assert_eq!((reassigned, skipped), (3, 0));
        assert_eq!(proj.events[0].note_id, 4);
        assert_eq!(proj.events[0].row_y, 6);
        assert_eq!(proj.events[0].key, "bass");
        assert_eq!(proj.events[0].raw_midi, proj.compute_raw_midi_for_cell(4, 6));

        assert_eq!(proj.events[1].note_id, 5);
        assert_eq!(proj.events[1].row_y, 7);
        assert_eq!(proj.events[1].key, "bass");
        assert_eq!(proj.events[1].raw_midi, proj.compute_raw_midi_for_cell(5, 7));

        assert_eq!(proj.events[2].note_id, 6);
        assert_eq!(proj.events[2].row_y, 5);
        assert_eq!(proj.events[2].key, "bass");
        assert_eq!(proj.events[2].raw_midi, proj.compute_raw_midi_for_cell(6, 5));

        // Repeat marker untouched
        assert_eq!(proj.events[3].note_id, ID_REPEAT_START);
        assert_eq!(proj.events[3].cell_type, 2);
    }

    #[test]
    fn reassign_instrument_with_pitch_remap_handles_oob_and_fold_octave() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.fold_octave = false;
        // Piano row 7 => semi=12 => raw_midi=62 (D4, white key).
        // Bass base=28 => range 28..=53, so MIDI 62 (rel=34) is OOB when !fold_octave.
        let m_oob = proj.compute_raw_midi_for_cell(1, 7); // 62
        assert_eq!(m_oob, 62);
        // Piano row 13 => semi=1 => raw_midi=51 (rel=23 in bass => Sharp Bass row 1).
        let m_in = proj.compute_raw_midi_for_cell(1, 13); // 51
        assert_eq!(m_in, 51);

        proj.events.push(GMSUEvent::new(
            0, 120, 0, 1, 7, 100, m_oob as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            120, 120, 0, 1, 13, 100, m_in as i32, 127, Some("piano"), None,
        ));

        let (reassigned, skipped) =
            reassign_project_instrument(&mut proj, "piano", "bass", true, true, false, 0, 0);
        assert_eq!((reassigned, skipped), (1, 1));
        // OOB event left completely untouched
        assert_eq!(proj.events[0].note_id, 1);
        assert_eq!(proj.events[0].row_y, 7);
        assert_eq!(proj.events[0].key, "piano");
        assert_eq!(proj.events[0].raw_midi, 62);
        // In-range event remapped to bass (rel=23 -> Sharp Bass id=5, row=1)
        assert_eq!(proj.events[1].note_id, 5);
        assert_eq!(proj.events[1].row_y, 1);
        assert_eq!(proj.events[1].key, "bass");

        // Now enable fold_octave: the remaining piano note (MIDI 62) folds into bass range (rel=34 -> 22 -> Natural Bass id=4, row=1).
        proj.fold_octave = true;
        let (reassigned2, skipped2) =
            reassign_project_instrument(&mut proj, "piano", "bass", true, true, false, 0, 0);
        assert_eq!((reassigned2, skipped2), (1, 0));
        assert_eq!(proj.events[0].note_id, 4);
        assert_eq!(proj.events[0].row_y, 1);
        assert_eq!(proj.events[0].key, "bass");
        assert_eq!(proj.events[0].raw_midi, 62);
    }

    #[test]
    fn reassign_instrument_respects_selected_range_and_audio_gear_flag() {
        let mut proj = GMSUProject::new(480, 120.0);
        let p_midi = proj.compute_raw_midi_for_cell(1, 7); // 62
        proj.events.push(GMSUEvent::new(
            0, 120, 0, 1, 7, 100, p_midi as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            240, 120, 0, 1, 7, 100, p_midi as i32, 127, Some("piano"), None,
        ));
        // AudioGear at tick 240 with slot 0 = piano (1, 7), slot 1 = bass (4, 8)
        let mut gd = [0u8; 10];
        gd[0] = 1;
        gd[1] = 7;
        gd[2] = 4;
        gd[3] = 8;
        proj.events.push(GMSUEvent::new(
            240,
            120,
            1,
            ID_AUDIO_GEAR as i32,
            7,
            100,
            p_midi as i32,
            127,
            Some("audio_gear"),
            Some(&gd),
        ));

        // 1. Range [240..480) with include_gear = false: only plain note at tick 240 changes
        let (reassigned1, skipped1) =
            reassign_project_instrument(&mut proj, "piano", "guitar", false, false, true, 240, 480);
        assert_eq!((reassigned1, skipped1), (1, 0));
        assert_eq!(proj.events[0].key, "piano");
        assert_eq!(proj.events[1].key, "guitar");
        assert_eq!(proj.events[1].note_id, 20);
        assert_eq!(proj.events[2].gear_data[0], 1); // Gear slot untouched

        // 2. Include gear = true for "ALL" -> "violin" inside [240..480): updates plain guitar + both gear slots
        let (reassigned2, skipped2) =
            reassign_project_instrument(&mut proj, "ALL", "violin", false, true, true, 240, 480);
        assert_eq!((reassigned2, skipped2), (3, 0));
        assert_eq!(proj.events[0].key, "piano"); // outside range
        assert_eq!(proj.events[1].note_id, 23);
        assert_eq!(proj.events[1].key, "violin");
        assert_eq!(proj.events[2].gear_data[0], 23); // slot 0 -> Natural Violin
        assert_eq!(proj.events[2].gear_data[1], 7);
        assert_eq!(proj.events[2].gear_data[2], 23); // slot 1 -> Natural Violin
        assert_eq!(proj.events[2].gear_data[3], 8);
        assert_eq!(
            proj.events[2].raw_midi,
            proj.compute_raw_midi_for_cell(23, 7)
        );
    }

    #[test]
    fn reassign_instrument_supports_single_id_targets_spooky_festive_and_drum() {
        let mut proj = GMSUProject::new(480, 120.0);
        proj.legacy_drums = false;
        let nat_midi = proj.compute_raw_midi_for_cell(1, 7); // 62 (rel=12 -> Natural row 7)
        let sharp_midi = proj.compute_raw_midi_for_cell(2, 13); // 52 (rel=2 -> Sharp only, not in spooky/festive)
        let kick_midi = 36i32; // DRUM_MIDI_NOTES[0] -> row 7 when !legacy_drums

        proj.events.push(GMSUEvent::new(
            0, 120, 0, 1, 7, 100, nat_midi as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            120, 120, 0, 2, 13, 100, sharp_midi as i32, 127, Some("piano"), None,
        ));
        proj.events.push(GMSUEvent::new(
            240, 120, 0, 4, 3, 100, kick_midi, 127, Some("bass"), None,
        ));

        // 1. Reassign piano -> spooky with remap_pitch = true: natural note succeeds, sharp-only pitch is skipped_oob
        let (r_spooky, s_spooky) =
            reassign_project_instrument(&mut proj, "piano", "spooky", true, true, false, 0, 0);
        assert_eq!((r_spooky, s_spooky), (1, 1));
        assert_eq!(proj.events[0].note_id, 14);
        assert_eq!(proj.events[0].key, "spooky");
        assert_eq!(proj.events[1].note_id, 2); // skipped OOB, untouched

        // 2. Reassign piano -> festive with remap_pitch = false: maps sharp piano (2) -> festive (19) preserving row_y
        let (r_fest, s_fest) =
            reassign_project_instrument(&mut proj, "piano", "festive", false, true, false, 0, 0);
        assert_eq!((r_fest, s_fest), (1, 0));
        assert_eq!(proj.events[1].note_id, 19);
        assert_eq!(proj.events[1].row_y, 13);
        assert_eq!(proj.events[1].key, "festive");
        assert_eq!(proj.events[1].raw_midi, proj.compute_raw_midi_for_cell(19, 13));

        // 3. Reassign bass (MIDI 36) -> drum with remap_pitch = true (DRUM_MIDI_NOTES[0] -> DRUM_ROWS_FIXED[0] = 7)
        let (r_drum, s_drum) =
            reassign_project_instrument(&mut proj, "bass", "drum", true, true, false, 0, 0);
        assert_eq!((r_drum, s_drum), (1, 0));
        assert_eq!(proj.events[2].note_id, 7);
        assert_eq!(proj.events[2].row_y, DRUM_ROWS_FIXED[0] as u8);
        assert_eq!(proj.events[2].key, "drum");

        // 4. Reassign ALL -> drum with remap_pitch = true & legacy_drums = true (non-drum MIDI falls back to row_y % 7)
        proj.legacy_drums = true;
        let (r_drum2, s_drum2) =
            reassign_project_instrument(&mut proj, "spooky", "drum", true, true, false, 0, 0);
        assert_eq!((r_drum2, s_drum2), (1, 0));
        assert_eq!(proj.events[0].note_id, 7);
        assert_eq!(proj.events[0].row_y, DRUM_ROWS_LEGACY_BUGGY[7 % 7] as u8);
        assert_eq!(proj.events[0].key, "drum");
    }

    #[test]
    fn action_reassign_instrument_pushes_undo_only_when_mutating() {
        let mut app = GmsWebStudioApp::new_for_test();
        app.project = GMSUProject::new(480, 120.0);
        let p_midi = app.project.compute_raw_midi_for_cell(1, 7);
        app.project.events.push(GMSUEvent::new(
            0, 120, 0, 1, 7, 100, p_midi as i32, 127, Some("piano"), None,
        ));
        assert_eq!(app.undo_stack.len(), 0);

        // No matching "sax" notes -> no undo pushed
        app.rep_from_key = "sax".to_string();
        app.rep_to_key = "guitar".to_string();
        app.action_reassign_instrument();
        assert_eq!(app.undo_stack.len(), 0);
        assert!(app.status_text.contains("No matching"));

        // Matching "piano" -> "guitar" -> pushes undo and updates status
        app.rep_from_key = "piano".to_string();
        app.rep_to_key = "guitar".to_string();
        app.action_reassign_instrument();
        assert_eq!(app.undo_stack.len(), 1);
        assert_eq!(app.project.events[0].note_id, 20);
        assert_eq!(app.project.events[0].key, "guitar");
        assert!(app.status_text.contains("Reassigned 1 note(s)"));
    }
}
