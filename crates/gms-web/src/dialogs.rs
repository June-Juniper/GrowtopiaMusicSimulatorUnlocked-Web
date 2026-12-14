//! Studio modal dialogs: 6-tab Preferences, New Song / Sheet, Song Health Check,
//! Shortcuts Guide, and Server Connection Settings.

use std::collections::BTreeMap;

use egui::{RichText, Ui};
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    default_base_midi_for_key, GT_REGISTRY, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS,
};
use gms_core_public::settings::{AppSettings, BaseMidiSetting};
use gms_renderer::theme::ThemeMode;

use crate::api::{validate_api_base_url, DEFAULT_API_BASE_URL};
use crate::storage::{open_file_picker, trigger_file_download};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefsTab {
    Ui,
    Gpu,
    Audio,
    ProjectDefaults,
    Quantizer,
    Compact5,
}

pub struct PreferencesDialogState {
    pub open: bool,
    pub active_tab: PrefsTab,
    pub draft: AppSettings,
    pub base_midi_auto: bool,
    pub base_midi_num: i32,
    pub status_msg: Option<String>,
}

impl Default for PreferencesDialogState {
    fn default() -> Self {
        Self::from_settings(&AppSettings::default())
    }
}

impl PreferencesDialogState {
    pub fn from_settings(s: &AppSettings) -> Self {
        let (base_midi_auto, base_midi_num) = match &s.project_defaults.base_midi {
            BaseMidiSetting::Fixed(n) => (false, *n),
            BaseMidiSetting::Mode(m) if m.eq_ignore_ascii_case("auto") => (true, 50),
            BaseMidiSetting::Mode(m) => (false, m.parse::<i32>().unwrap_or(50)),
        };
        Self {
            open: false,
            active_tab: PrefsTab::Ui,
            draft: s.clone(),
            base_midi_auto,
            base_midi_num,
            status_msg: None,
        }
    }

    pub fn open_with(&mut self, current: &AppSettings) {
        *self = Self::from_settings(current);
        self.open = true;
    }
}

pub struct NewSongDialogState {
    pub open: bool,
    pub cols: u32,
    pub bpm: u16,
    pub ppqn: u16,
}

impl Default for NewSongDialogState {
    fn default() -> Self {
        Self::from_settings(&AppSettings::default())
    }
}

impl NewSongDialogState {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            open: false,
            cols: s.project_defaults.new_cols.clamp(1, 10000),
            bpm: s.project_defaults.bpm.clamp(1, 1000) as u16,
            ppqn: s.project_defaults.ppqn.clamp(24, 1920) as u16,
        }
    }

    pub fn open_with(&mut self, s: &AppSettings) {
        *self = Self::from_settings(s);
        self.open = true;
    }
}

#[derive(Default)]
pub struct ApiConfigDialogState {
    pub open: bool,
    pub base_url_input: String,
    pub info_msg: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct HealthCheckCache {
    pub epoch: u64,
    pub path: String,
    pub world_limit: u32,
    pub plain_count: usize,
    pub gear_count: usize,
    pub rep_count: usize,
    pub sub100: usize,
    pub mins: u64,
    pub secs: u64,
    pub est_cols: u32,
    pub fits_world: bool,
    pub report: String,
}

#[derive(Default)]
pub struct StudioDialogs {
    pub prefs: PreferencesDialogState,
    pub new_song: NewSongDialogState,
    pub health_check_open: bool,
    pub health_cache: Option<HealthCheckCache>,
    pub shortcuts_open: bool,
    pub api_config: ApiConfigDialogState,
    pub about_open: bool,
}

/// Actions emitted by dialogs to `GmsWebStudioApp`.
pub enum DialogAction {
    ApplySettings(AppSettings),
    ApplySettingsAndReload(AppSettings),
    ImportSettingsJson(AppSettings),
    CreateNewSong { cols: u32, bpm: u16, ppqn: u16 },
    SaveApiBaseUrl(String),
    TriggerLoadSampleZip,
    RetryLoadDefaultSamples,
    OpenLegalModal,
}

fn clamp_window_size(ctx: &egui::Context, ideal_w: f32, ideal_h: f32) -> (f32, f32, f32, f32) {
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 16.0).max(1.0);
    let max_h = (screen.height() - 16.0).max(1.0);
    (ideal_w.min(max_w), ideal_h.min(max_h), max_w, max_h)
}

pub(crate) fn truncate_window_title(title: &str, max_w: f32) -> String {
    // Reserve space for window title bar padding + close button, and estimate
    // ~9.5px per glyph at heading size so the title bar never forces Window > max_w.
    let max_chars = (((max_w - 56.0).max(80.0)) / 9.5).floor() as usize;
    let char_count = title.chars().count();
    if char_count <= max_chars || max_chars < 4 {
        return title.to_string();
    }
    let mut out: String = title.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[allow(clippy::too_many_arguments)]
pub fn show_dialogs(
    ctx: &egui::Context,
    dialogs: &mut StudioDialogs,
    project: &GMSUProject,
    project_epoch: u64,
    current_path: &str,
    world_limit: u32,
    sample_status_text: &str,
    sample_has_error: bool,
    active_adapter: &str,
    imported_settings_slot: &std::rc::Rc<std::cell::RefCell<Option<Result<AppSettings, String>>>>,
) -> Vec<DialogAction> {
    let mut actions = Vec::new();

    if let Some(res) = imported_settings_slot.borrow_mut().take() {
        match res {
            Ok(s) => {
                dialogs.prefs.open_with(&s);
                dialogs.prefs.status_msg = Some("Imported settings JSON into draft.".to_string());
                actions.push(DialogAction::ImportSettingsJson(s));
            }
            Err(e) => {
                dialogs.prefs.status_msg = Some(e);
            }
        }
    }

    show_preferences_dialog(
        ctx,
        &mut dialogs.prefs,
        sample_status_text,
        sample_has_error,
        active_adapter,
        imported_settings_slot,
        &mut actions,
    );
    show_new_song_dialog(ctx, &mut dialogs.new_song, &mut actions);
    show_health_check_dialog(
        ctx,
        &mut dialogs.health_check_open,
        &mut dialogs.health_cache,
        project,
        project_epoch,
        current_path,
        world_limit,
    );
    show_shortcuts_dialog(ctx, &mut dialogs.shortcuts_open);
    show_api_config_dialog(ctx, &mut dialogs.api_config, &mut actions);
    show_about_dialog(ctx, &mut dialogs.about_open, &mut actions);

    actions
}

fn show_preferences_dialog(
    ctx: &egui::Context,
    st: &mut PreferencesDialogState,
    sample_status_text: &str,
    sample_has_error: bool,
    active_adapter: &str,
    imported_settings_slot: &std::rc::Rc<std::cell::RefCell<Option<Result<AppSettings, String>>>>,
    actions: &mut Vec<DialogAction>,
) {
    if !st.open {
        return;
    }

    let mut open = st.open;
    let mut close_clicked = false;

    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 680.0, 520.0);

    let title = if max_w < 430.0 {
        truncate_window_title("Studio Preferences", max_w)
    } else {
        truncate_window_title("Studio Preferences (6-Tab Configuration)", max_w)
    };

    egui::Window::new(title)
        .id(egui::Id::new("gmsu_studio_preferences_modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .constrain(true)
        .default_size([win_w, win_h])
        .min_size([260.0_f32.min(max_w), 140.0_f32.min(max_h)])
        .max_size([max_w, max_h])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let inner_max_w = (max_w - 16.0).max(1.0);
            ui.set_max_width(inner_max_w);
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut st.active_tab, PrefsTab::Ui, "1. UI & Theme");
                ui.selectable_value(&mut st.active_tab, PrefsTab::Gpu, "2. GPU & Viewport");
                ui.selectable_value(&mut st.active_tab, PrefsTab::Audio, "3. Audio & Samples");
                ui.selectable_value(
                    &mut st.active_tab,
                    PrefsTab::ProjectDefaults,
                    "4. Project Defaults",
                );
                ui.selectable_value(&mut st.active_tab, PrefsTab::Quantizer, "5. Timing & Grid");
                ui.selectable_value(&mut st.active_tab, PrefsTab::Compact5, "6. Compact 5.1");
            });
            ui.separator();

            let body_h = (ui.available_height() - 56.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.set_max_width((inner_max_w - 12.0).max(1.0));
                    match st.active_tab {
                        PrefsTab::Ui => show_prefs_ui(ui, &mut st.draft),
                        PrefsTab::Gpu => show_prefs_gpu(ui, &mut st.draft, active_adapter, actions),
                        PrefsTab::Audio => show_prefs_audio(
                            ui,
                            &mut st.draft,
                            sample_status_text,
                            sample_has_error,
                            actions,
                        ),
                        PrefsTab::ProjectDefaults => show_prefs_project_defaults(ui, st),
                        PrefsTab::Quantizer => show_prefs_quantizer(ui, &mut st.draft),
                        PrefsTab::Compact5 => show_prefs_compact5(ui, &mut st.draft),
                    }
                });

            if let Some(ref msg) = st.status_msg {
                ui.colored_label(ui.visuals().hyperlink_color, msg);
            }
            ui.separator();

            let render_left_actions = |ui: &mut Ui, st: &mut PreferencesDialogState| {
                if ui.button("Import JSON...").clicked() {
                    let slot = imported_settings_slot.clone();
                    let ctx_c = ctx.clone();
                    open_file_picker(".json", move |_name, bytes| {
                        let parsed = std::str::from_utf8(&bytes)
                            .map_err(|e| format!("Invalid UTF-8: {e}"))
                            .and_then(|s| {
                                AppSettings::from_json_str(s)
                                    .map_err(|e| format!("Invalid settings JSON: {e}"))
                            })
                            .map(|mut s| {
                                s.validate();
                                s
                            });
                        *slot.borrow_mut() = Some(parsed);
                        ctx_c.request_repaint();
                    });
                }
                if ui.button("Export JSON...").clicked() {
                    let mut clean = st.draft.clone();
                    clean.project_defaults.base_midi = if st.base_midi_auto {
                        BaseMidiSetting::Mode("auto".to_string())
                    } else {
                        BaseMidiSetting::Fixed(st.base_midi_num.clamp(0, 127))
                    };
                    clean.validate();
                    match clean.to_json_string_pretty() {
                        Ok(json) => {
                            if let Err(e) = trigger_file_download(
                                "gms_settings.json",
                                json.as_bytes(),
                                "application/json",
                            ) {
                                st.status_msg = Some(e);
                            } else {
                                st.status_msg = Some("Exported gms_settings.json".to_string());
                            }
                        }
                        Err(e) => st.status_msg = Some(format!("Serialize failed: {e}")),
                    }
                }
                if ui.button("Reset Defaults").clicked() {
                    let def = AppSettings::default();
                    st.draft = def;
                    st.base_midi_auto = true;
                    st.base_midi_num = 50;
                    st.status_msg =
                        Some("Defaults loaded — click Save & Apply to persist.".to_string());
                }
            };

            let render_right_actions =
                |ui: &mut Ui,
                 st: &mut PreferencesDialogState,
                 actions: &mut Vec<DialogAction>,
                 close_clicked: &mut bool| {
                    if ui
                        .button(RichText::new("Save & Apply").strong())
                        .clicked()
                    {
                        st.draft.project_defaults.base_midi = if st.base_midi_auto {
                            BaseMidiSetting::Mode("auto".to_string())
                        } else {
                            BaseMidiSetting::Fixed(st.base_midi_num.clamp(0, 127))
                        };
                        st.draft.validate();
                        actions.push(DialogAction::ApplySettings(st.draft.clone()));
                        *close_clicked = true;
                    }
                    if ui.button("Cancel").clicked() {
                        *close_clicked = true;
                    }
                };

            if ui.available_width() < 520.0 {
                ui.horizontal_wrapped(|ui| render_left_actions(ui, st));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_right_actions(ui, st, actions, &mut close_clicked);
                });
            } else {
                ui.horizontal(|ui| {
                    render_left_actions(ui, st);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        render_right_actions(ui, st, actions, &mut close_clicked);
                    });
                });
            }
        });

    if !open || close_clicked {
        st.open = false;
    }
}

fn show_prefs_ui(ui: &mut Ui, s: &mut AppSettings) {
    egui::Grid::new("prefs_ui_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Theme:");
            egui::ComboBox::from_id_salt("pref_theme")
                .selected_text(&s.ui.theme)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.ui.theme, "dark".to_string(), "dark (Retro CRT)");
                    ui.selectable_value(&mut s.ui.theme, "light".to_string(), "light (Win98)");
                });
            ui.end_row();

            ui.label("Default View Mode:");
            egui::ComboBox::from_id_salt("pref_view")
                .selected_text(&s.ui.default_view_mode)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.ui.default_view_mode, "gmsu".to_string(), "gmsu");
                    ui.selectable_value(&mut s.ui.default_view_mode, "gmsf".to_string(), "gmsf");
                });
            ui.end_row();

            ui.label("Default Tool:");
            egui::ComboBox::from_id_salt("pref_tool")
                .selected_text(&s.ui.default_tool_mode)
                .show_ui(ui, |ui| {
                    for t in ["select", "draw", "range"] {
                        ui.selectable_value(&mut s.ui.default_tool_mode, t.to_string(), t);
                    }
                });
            ui.end_row();

            ui.label("Row Height (8..128):");
            ui.add(egui::DragValue::new(&mut s.ui.row_height).range(8..=128));
            ui.end_row();

            ui.label("Pixels per Column (4..256):");
            ui.add(egui::DragValue::new(&mut s.ui.pixels_per_col).range(4.0..=256.0));
            ui.end_row();

            ui.label("Default Note ID (1..34):");
            ui.add(egui::DragValue::new(&mut s.ui.default_active_note_id).range(1..=34));
            ui.end_row();

            ui.label("Default Draw Volume %:");
            ui.add(egui::DragValue::new(&mut s.ui.default_draw_vol_pct).range(1..=100));
            ui.end_row();

            ui.label("Snap Division:");
            egui::ComboBox::from_id_salt("pref_snap_div")
                .selected_text(&s.ui.snap_division)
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
                        ui.selectable_value(&mut s.ui.snap_division, opt.to_string(), opt);
                    }
                });
            ui.end_row();

            ui.label("Default Length Preset:");
            egui::ComboBox::from_id_salt("pref_dur_preset")
                .selected_text(&s.ui.draw_dur_preset)
                .show_ui(ui, |ui| {
                    for opt in [
                        "1/64 (Staccato)",
                        "1/32 (Short)",
                        "1/16 (1 Col)",
                        "1/8 (Half Beat)",
                        "1/4 (1 Beat)",
                        "1/2 (Half Bar)",
                        "1 Bar (16 Cols)",
                        "2 Bars (32 Cols)",
                    ] {
                        ui.selectable_value(&mut s.ui.draw_dur_preset, opt.to_string(), opt);
                    }
                });
            ui.end_row();
        });

    ui.checkbox(&mut s.ui.square_grid, "Square Grid (1:1 Aspect)");
    ui.checkbox(&mut s.ui.snap_to_grid, "Snap to Grid");
    ui.checkbox(&mut s.ui.page_mode_100, "100-Step World Pages");
    ui.checkbox(&mut s.ui.audition_on_click, "Hear Clicks (Audition Notes)");
    ui.checkbox(&mut s.ui.loop_playback, "Loop Playback");
}

const GPU_PREF_OPTIONS: [(&str, &str); 7] = [
    ("auto", "Auto (Browser Default — WebGPU / WebGL2)"),
    ("high_performance", "High Performance (Discrete GPU — Auto Backend)"),
    ("low_power", "Low Power (Integrated GPU — Auto Backend)"),
    ("webgpu:high_performance", "WebGPU — High Performance (Discrete GPU)"),
    ("webgpu:low_power", "WebGPU — Low Power (Integrated GPU)"),
    ("webgl:high_performance", "WebGL2 — High Performance (Discrete GPU)"),
    ("webgl:low_power", "WebGL2 — Low Power (Integrated GPU)"),
];

fn gpu_pref_label(value: &str) -> &str {
    GPU_PREF_OPTIONS
        .iter()
        .find(|(k, _)| *k == value)
        .map(|(_, label)| *label)
        .unwrap_or("Auto (Browser Default — WebGPU / WebGL2)")
}

fn show_prefs_gpu(
    ui: &mut Ui,
    s: &mut AppSettings,
    active_adapter: &str,
    actions: &mut Vec<DialogAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Active GPU Adapter:");
        ui.add(
            egui::Label::new(
                RichText::new(active_adapter).color(ui.visuals().hyperlink_color),
            )
            .wrap(),
        );
    });
    ui.add_space(4.0);

    ui.checkbox(&mut s.gpu.enabled, "Enable Hardware GPU Sequencer (wgpu)");
    ui.checkbox(&mut s.gpu.overlay, "Show Top-Right GPU FPS/Latency HUD Overlay");
    ui.checkbox(&mut s.gpu.vsync, "VSync Enabled");
    ui.horizontal(|ui| {
        ui.label("Target FPS:");
        ui.add(egui::DragValue::new(&mut s.gpu.target_fps).range(15..=1000));
    });
    ui.add_space(4.0);

    let avail_w = ui.available_width();
    if avail_w < 460.0 {
        ui.label("Preferred GPU / Backend:");
        let cb_w = (avail_w - 8.0).clamp(160.0, 340.0);
        egui::ComboBox::from_id_salt("pref_gpu_picker")
            .width(cb_w)
            .truncate()
            .selected_text(gpu_pref_label(&s.gpu.preferred_gpu))
            .show_ui(ui, |ui| {
                for (key, label) in GPU_PREF_OPTIONS {
                    ui.selectable_value(&mut s.gpu.preferred_gpu, key.to_string(), label);
                }
            });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label("Preferred GPU / Backend:");
            let cb_w = (ui.available_width() - 8.0).clamp(160.0, 340.0);
            egui::ComboBox::from_id_salt("pref_gpu_picker")
                .width(cb_w)
                .truncate()
                .selected_text(gpu_pref_label(&s.gpu.preferred_gpu))
                .show_ui(ui, |ui| {
                    for (key, label) in GPU_PREF_OPTIONS {
                        ui.selectable_value(&mut s.gpu.preferred_gpu, key.to_string(), label);
                    }
                });
        });
    }

    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new(
                "Browser security sandboxes raw PCIe GPU lists; selecting High Performance requests your discrete GPU (NVIDIA/AMD) and Low Power requests your integrated GPU. Switching GPU/Backend requires reloading the page.",
            )
            .small(),
        )
        .wrap(),
    );
    ui.add_space(6.0);
    if ui.button("Apply GPU Preference & Reload Page").clicked() {
        actions.push(DialogAction::ApplySettingsAndReload(s.clone()));
    }
}

fn show_prefs_audio(
    ui: &mut Ui,
    s: &mut AppSettings,
    sample_status_text: &str,
    sample_has_error: bool,
    actions: &mut Vec<DialogAction>,
) {
    ui.horizontal(|ui| {
        ui.label("Sample Rate (Hz):");
        egui::ComboBox::from_id_salt("pref_sr")
            .selected_text(format!("{} Hz", s.audio.sample_rate))
            .show_ui(ui, |ui| {
                for sr in [22050, 44100, 48000, 96000] {
                    ui.selectable_value(&mut s.audio.sample_rate, sr, format!("{sr} Hz"));
                }
            });
    });
    ui.add_space(6.0);
    ui.label(format!("Current Sample Bank: {sample_status_text}"));
    ui.horizontal_wrapped(|ui| {
        if ui.button("Load Custom notes.zip...").clicked() {
            actions.push(DialogAction::TriggerLoadSampleZip);
        }
        if sample_has_error && ui.button("Retry Default notes.zip").clicked() {
            actions.push(DialogAction::RetryLoadDefaultSamples);
        }
    });
}

fn show_prefs_project_defaults(ui: &mut Ui, st: &mut PreferencesDialogState) {
    let s = &mut st.draft;
    egui::Grid::new("prefs_proj_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Default BPM:");
            ui.add(egui::DragValue::new(&mut s.project_defaults.bpm).range(1..=1000));
            ui.end_row();
            ui.label("Default PPQN:");
            ui.add(egui::DragValue::new(&mut s.project_defaults.ppqn).range(24..=1920));
            ui.end_row();
            ui.label("New Song Columns:");
            ui.add(egui::DragValue::new(&mut s.project_defaults.new_cols).range(1..=100000));
            ui.end_row();
            ui.label("Velocity Tolerance %:");
            ui.add(egui::DragValue::new(&mut s.project_defaults.vel_tolerance).range(0..=50));
            ui.end_row();
            ui.label("World Step Limit:");
            ui.add(egui::DragValue::new(&mut s.project_defaults.world_limit).range(1..=100000));
            ui.end_row();
            ui.label("Default Sustain Roll:");
            egui::ComboBox::from_id_salt("pref_sustain")
                .selected_text(&s.project_defaults.sustain_roll)
                .show_ui(ui, |ui| {
                    for opt in [
                        "Off (Onset Only)",
                        "Hold 1 (Flat Sustain)",
                        "Decay 1 (Fade Out)",
                        "Hold 2 (Slow Pulse)",
                    ] {
                        ui.selectable_value(
                            &mut s.project_defaults.sustain_roll,
                            opt.to_string(),
                            opt,
                        );
                    }
                });
            ui.end_row();
        });

    ui.horizontal(|ui| {
        ui.checkbox(&mut st.base_midi_auto, "Auto BaseMIDI Solver");
        if !st.base_midi_auto {
            ui.add(egui::DragValue::new(&mut st.base_midi_num).range(0..=127));
        }
    });
    ui.checkbox(&mut s.project_defaults.fold_octave, "2-Octave Melody Fold");
    ui.checkbox(
        &mut s.project_defaults.legacy_drums,
        "Legacy Inverted Drum Rows [13..7]",
    );
}

fn show_prefs_quantizer(ui: &mut Ui, s: &mut AppSettings) {
    egui::Grid::new("prefs_quant_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Step Ticks (0 = Auto):");
            ui.add(egui::DragValue::new(&mut s.quantizer.step_ticks).range(0..=19200));
            ui.end_row();
            ui.label("Snap Tightness (0..1):");
            ui.add(
                egui::DragValue::new(&mut s.quantizer.groove_q)
                    .speed(0.05)
                    .range(0.0..=1.0),
            );
            ui.end_row();
            ui.label("Swing (0.25..0.75):");
            ui.add(
                egui::DragValue::new(&mut s.quantizer.swing)
                    .speed(0.01)
                    .range(0.25..=0.75),
            );
            ui.end_row();
            ui.label("Humanize (+/- Ticks):");
            ui.add(egui::DragValue::new(&mut s.quantizer.humanize_ticks).range(0..=1920));
            ui.end_row();
            ui.label("Seed:");
            ui.add(egui::DragValue::new(&mut s.quantizer.seed).range(1..=999999));
            ui.end_row();
            ui.label("Quant Mode:");
            egui::ComboBox::from_id_salt("pref_qmode")
                .selected_text(&s.quantizer.quant_mode)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.quantizer.quant_mode, "round".to_string(), "round");
                    ui.selectable_value(&mut s.quantizer.quant_mode, "floor".to_string(), "floor");
                });
            ui.end_row();
        });
    ui.checkbox(
        &mut s.quantizer.compress_empty_repeats,
        "Compress Long Rests with Repeat Blocks",
    );
    ui.checkbox(
        &mut s.quantizer.unbundle_lock_instrument,
        "Keep Original Instruments When Unpacking Gears",
    );
}

fn show_prefs_compact5(ui: &mut Ui, s: &mut AppSettings) {
    egui::Grid::new("prefs_c5_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Target Columns:");
            ui.add(egui::DragValue::new(&mut s.compact5.target_cols).range(1..=100000));
            ui.end_row();
            ui.label("Max Passes:");
            ui.add(egui::DragValue::new(&mut s.compact5.max_passes).range(1..=50));
            ui.end_row();
            ui.label("Max Repeat Loops (0..64):");
            ui.add(egui::DragValue::new(&mut s.compact5.max_loops).range(0..=64));
            ui.end_row();
            ui.label("Fine Subpasses:");
            ui.add(egui::DragValue::new(&mut s.compact5.max_subpasses).range(1..=16));
            ui.end_row();
            ui.label("Tempo Mode:");
            egui::ComboBox::from_id_salt("pref_c5_tm")
                .selected_text(&s.compact5.tempo_mode)
                .show_ui(ui, |ui| {
                    for tm in ["uniform", "segmented", "elastic"] {
                        ui.selectable_value(&mut s.compact5.tempo_mode, tm.to_string(), tm);
                    }
                });
            ui.end_row();
            ui.label("Gap Mode:");
            egui::ComboBox::from_id_salt("pref_c5_gm")
                .selected_text(&s.compact5.gap_mode)
                .show_ui(ui, |ui| {
                    for gm in ["rhythm_safe", "sliding", "horizontal"] {
                        ui.selectable_value(&mut s.compact5.gap_mode, gm.to_string(), gm);
                    }
                });
            ui.end_row();
            ui.label("Balance Mode:");
            egui::ComboBox::from_id_salt("pref_c5_bm")
                .selected_text(&s.compact5.balance_mode)
                .show_ui(ui, |ui| {
                    for bm in ["dynamic", "manual"] {
                        ui.selectable_value(&mut s.compact5.balance_mode, bm.to_string(), bm);
                    }
                });
            ui.end_row();
            ui.label("Balance Bias (0..1):");
            ui.add(
                egui::DragValue::new(&mut s.compact5.balance_bias)
                    .speed(0.05)
                    .range(0.0..=1.0),
            );
            ui.end_row();
        });
    ui.checkbox(&mut s.compact5.recalibrate_bpm, "Recalibrate BPM");
    ui.checkbox(&mut s.compact5.fallback_compaction, "Fallback Rest Compaction");
    ui.checkbox(&mut s.compact5.strict_payoff, "Strict Payoff Ranking");
}

fn show_new_song_dialog(
    ctx: &egui::Context,
    st: &mut NewSongDialogState,
    actions: &mut Vec<DialogAction>,
) {
    if !st.open {
        return;
    }
    let mut open = st.open;
    let mut should_close = false;

    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 440.0, 290.0);

    egui::Window::new("New Song / Sheet")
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
            let body_h = (ui.available_height() - 44.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.label(RichText::new("Create a New Blank Song / Sheet").strong());
                    ui.separator();

                    egui::Grid::new("new_song_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Starting Length (Cols, 1..10000):");
                            ui.add(egui::DragValue::new(&mut st.cols).range(1..=10000));
                            ui.end_row();

                            ui.label("Tempo (BPM, 1..1000):");
                            ui.add(egui::DragValue::new(&mut st.bpm).range(1..=1000));
                            ui.end_row();

                            ui.label("Timing Precision (PPQN, 24..1920):");
                            ui.add(egui::DragValue::new(&mut st.ppqn).range(24..=1920));
                            ui.end_row();
                        });

                    ui.add_space(6.0);
                    ui.label("Quick Growtopia World Length Presets:");
                    ui.horizontal_wrapped(|ui| {
                        for (label, cols) in [
                            ("64 Cols (4 Bars)", 64),
                            ("100 Cols (1 World)", 100),
                            ("300 Cols (Compact Fit)", 300),
                            ("400 Cols (4 Worlds)", 400),
                        ] {
                            if ui.button(label).clicked() {
                                st.cols = cols;
                            }
                        }
                    });
                });

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(RichText::new("Create New Song").strong()).clicked() {
                    actions.push(DialogAction::CreateNewSong {
                        cols: st.cols.clamp(1, 10000),
                        bpm: st.bpm.clamp(1, 1000),
                        ppqn: st.ppqn.clamp(24, 1920),
                    });
                    should_close = true;
                }
                if ui.button("Cancel").clicked() {
                    should_close = true;
                }
            });
        });

    if !open || should_close {
        st.open = false;
    }
}

fn show_health_check_dialog(
    ctx: &egui::Context,
    open_flag: &mut bool,
    cache_slot: &mut Option<HealthCheckCache>,
    proj: &GMSUProject,
    project_epoch: u64,
    current_path: &str,
    world_limit: u32,
) {
    if !*open_flag {
        return;
    }

    let cache_valid = cache_slot.as_ref().is_some_and(|c| {
        c.epoch == project_epoch && c.world_limit == world_limit && c.path == current_path
    });
    if !cache_valid {
        let plain_count = proj.events.iter().filter(|e| e.cell_type == 0).count();
        let gear_count = proj.events.iter().filter(|e| e.cell_type == 1).count();
        let rep_count = proj
            .events
            .iter()
            .filter(|e| e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END)
            .count();
        let sub100 = proj.events.iter().filter(|e| e.vol_pct < 100).count();

        let mut inst_counts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut nid_counts: BTreeMap<u8, usize> = BTreeMap::new();
        for e in &proj.events {
            *inst_counts.entry(e.key.as_str()).or_insert(0) += 1;
            *nid_counts.entry(e.note_id).or_insert(0) += 1;
        }

        let dur_sec = proj.duration_seconds();
        let mins = (dur_sec as u64) / 60;
        let secs = (dur_sec as u64) % 60;
        let st_ticks = resolve_project_step_ticks(proj, None).max(1);
        let max_ev_t = proj
            .events
            .iter()
            .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
            .max()
            .unwrap_or(0);
        let total_t = if proj.events.is_empty() {
            proj.duration_ticks
        } else {
            proj.duration_ticks.max(max_ev_t)
        };
        let est_cols = total_t.div_ceil(st_ticks).max(1);
        let fits_world = est_cols <= world_limit;

        let mut lines = vec![
            format!("Song: {current_path}"),
            format!(
                "Tempo & Timing: {} BPM ({} PPQN) | Length: ~{}m {:02}s ({} ticks)",
                proj.bpm, proj.ppqn, mins, secs, proj.duration_ticks
            ),
            format!(
                "Sheet Size: ~{} cols ({} ticks/col) | World Limit: {} cols",
                est_cols, st_ticks, world_limit
            ),
            String::new(),
            "=== INSTRUMENT BREAKDOWN & BASE MIDI ===".to_string(),
            format!("{:<14} {:<8} {:<10} {}", "Instrument", "Notes", "Share", "Base MIDI"),
        ];
        let tot = proj.events.len().max(1) as f64;
        let mut sorted_inst: Vec<(&&str, &usize)> = inst_counts.iter().collect();
        sorted_inst.sort_by(|a, b| b.1.cmp(a.1));
        for (k, cnt) in sorted_inst {
            let pct = (*cnt as f64 / tot) * 100.0;
            let bm = proj
                .base_midi_by_key
                .get(*k)
                .copied()
                .unwrap_or_else(|| default_base_midi_for_key(k));
            lines.push(format!("{:<14} {:<8} {:6.2}%    {}", k, cnt, pct, bm));
        }
        lines.push(String::new());
        lines.push("=== GROWTOPIA NOTE BLOCK USAGE ===".to_string());
        for (nid, cnt) in &nid_counts {
            let info = GT_REGISTRY.notes.get(*nid as usize);
            let name = info.map(|i| i.name).unwrap_or("Unknown");
            let letter = info.and_then(|i| i.letter).unwrap_or('-');
            lines.push(format!("[{:02}] {:<24} ({}) : {}", nid, name, letter, cnt));
        }
        if !proj.metadata.trim().is_empty() {
            lines.push(String::new());
            lines.push("=== SONG METADATA ===".to_string());
            lines.push(proj.metadata.trim().to_string());
        }
        *cache_slot = Some(HealthCheckCache {
            epoch: project_epoch,
            path: current_path.to_string(),
            world_limit,
            plain_count,
            gear_count,
            rep_count,
            sub100,
            mins,
            secs,
            est_cols,
            fits_world,
            report: lines.join("\n"),
        });
    }
    let cached = cache_slot.as_ref().unwrap();
    let plain_count = cached.plain_count;
    let gear_count = cached.gear_count;
    let rep_count = cached.rep_count;
    let sub100 = cached.sub100;
    let mins = cached.mins;
    let secs = cached.secs;
    let est_cols = cached.est_cols;
    let fits_world = cached.fits_world;
    let report = cached.report.clone();

    let mut open = *open_flag;
    let mut should_close = false;
    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 620.0, 520.0);
    let health_title = if max_w < 430.0 {
        truncate_window_title("Song Health Check", max_w)
    } else {
        truncate_window_title("Song Health Check — Project Diagnostics", max_w)
    };
    egui::Window::new(health_title)
        .id(egui::Id::new("gmsu_song_health_check_modal"))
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
            let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Song: {current_path}"))
                        .color(p.accent_fg)
                        .strong(),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(format!(
                    "{} BPM | {} PPQN | ~{}m {:02}s | {} / {} cols",
                    proj.bpm, proj.ppqn, mins, secs, est_cols, world_limit
                ))
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(if fits_world {
                        format!("[OK] Fits in 1 Growtopia World ({est_cols}/{world_limit} cols)")
                    } else {
                        format!(
                            "[!] Exceeds World Limit ({est_cols}/{world_limit} cols — consider Compact 5.1)"
                        )
                    })
                    .color(if fits_world { p.ok_fg } else { p.danger_fg }),
                )
                .wrap(),
            );
            ui.separator();

            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Total Events: {}", proj.events.len()));
                ui.separator();
                ui.label(format!("Plain Notes: {plain_count}"));
                ui.separator();
                ui.label(format!("AudioGears: {gear_count}"));
                ui.separator();
                ui.label(format!("Repeats: {rep_count}"));
                ui.separator();
                ui.label(format!("Sub-100% Vol: {sub100}"));
                ui.separator();
                ui.label(format!("Rows: {STAFF_ROWS}"));
            });
            ui.separator();

            let body_h = (ui.available_height() - 44.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut report.as_str())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });

            ui.separator();
            if ui.available_width() < 340.0 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copy Summary to Clipboard").clicked() {
                        ctx.copy_text(report.clone());
                    }
                    if ui.button("Close").clicked() {
                        should_close = true;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    if ui.button("Copy Summary to Clipboard").clicked() {
                        ctx.copy_text(report.clone());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            should_close = true;
                        }
                    });
                });
            }
        });

    if !open || should_close {
        *open_flag = false;
    }
}

fn show_shortcuts_dialog(ctx: &egui::Context, open_flag: &mut bool) {
    if !*open_flag {
        return;
    }
    let mut open = *open_flag;
    let mut should_close = false;
    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 560.0, 460.0);
    let shortcuts_title = if max_w < 360.0 {
        truncate_window_title("Shortcuts & Touch Guide", max_w)
    } else {
        truncate_window_title("Keyboard, Mouse & Touch Guide", max_w)
    };
    egui::Window::new(shortcuts_title)
        .id(egui::Id::new("gmsu_shortcuts_guide_modal"))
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
            let body_h = (ui.available_height() - 40.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    let entries = [
                        ("Touch: Draw / Erase / Pan", "Use top mode buttons to tap/drag notes, erase, or pan"),
                        ("Touch: 2-Finger Gesture", "Pinch to zoom smoothly; 2-finger drag to pan H/V"),
                        ("Tab", "Toggle view: Unquantized GMSU Piano Roll <-> Quantized 14xW GMSF Sheet"),
                        ("1 / 2 / 3 / 4", "Switch tool: Select [1], Draw [2], Range [3], Erase [4]"),
                        ("Space", "Play / Stop song playback"),
                        ("L", "Toggle Loop playback"),
                        ("G", "Toggle Grid Snap"),
                        ("[ / ] or PgUp / PgDn", "Previous / Next 100-Step World Page"),
                        ("Left / Right", "Nudge selected notes by 1 step (Shift = fine 1 tick)"),
                        ("Up / Down", "Move selected notes up/down 1 staff row"),
                        ("Alt + Left / Right", "Shorten / lengthen selected notes (Shift+Alt = fine 1 tick)"),
                        ("Ctrl + Z / Ctrl + Y", "Undo / Redo (25-deep history)"),
                        ("Ctrl + X / C / V / D", "Cut / Copy / Paste / Duplicate"),
                        ("Ctrl + A", "Select all notes in song"),
                        ("Del / Backspace", "Delete selected notes or notes in range"),
                        ("Shift + Del", "Clear notes inside selected range"),
                        ("Middle-Drag / Shift+Wheel", "Pan sequencer horizontally"),
                        ("Ctrl + Wheel / + / -", "Zoom sequencer"),
                        ("Alt + Wheel", "Adjust volume of hovered/selected notes"),
                        ("Shift + Wheel (over note)", "Adjust duration of hovered/selected notes"),
                        ("F1 / ?", "Open this Shortcuts Guide"),
                    ];
                    if ui.available_width() < 420.0 {
                        for (idx, (key, desc)) in entries.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(4.0);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(*key)
                                        .color(ui.visuals().hyperlink_color)
                                        .monospace()
                                        .strong(),
                                )
                                .wrap(),
                            );
                            ui.add(egui::Label::new(*desc).wrap());
                        }
                    } else {
                        egui::Grid::new("shortcuts_table")
                            .num_columns(2)
                            .striped(true)
                            .spacing([10.0, 5.0])
                            .show(ui, |ui| {
                                for (key, desc) in entries {
                                    ui.colored_label(
                                        ui.visuals().hyperlink_color,
                                        RichText::new(key).monospace().strong(),
                                    );
                                    ui.add(egui::Label::new(desc).wrap());
                                    ui.end_row();
                                }
                            });
                    }
                });
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    should_close = true;
                }
            });
        });

    if !open || should_close {
        *open_flag = false;
    }
}

fn show_api_config_dialog(
    ctx: &egui::Context,
    st: &mut ApiConfigDialogState,
    actions: &mut Vec<DialogAction>,
) {
    if !st.open {
        return;
    }
    let mut open = st.open;
    let mut should_close = false;

    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 480.0, 290.0);

    egui::Window::new("Server Connection Settings")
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
            let body_h = (ui.available_height() - 44.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.label("Configure the server URL (for advanced or self-hosted setups):");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Server URL:");
                        ui.add(
                            egui::TextEdit::singleline(&mut st.base_url_input)
                                .desired_width(ui.available_width().clamp(140.0, 280.0)),
                        );
                    });
                    ui.add_space(4.0);
                    ui.small("Leave at default to use the built-in same-origin server connection.");
                    ui.add_space(6.0);
                    ui.group(|ui| {
                        ui.label(RichText::new("Server-Assisted Features:").strong());
                        for feat in [
                            "MIDI Import Analysis & Staging",
                            "Audio Gear Packing & Unpacking",
                            "Swing, Groove & Humanize",
                            "Compact 5.1 & Auto-Sweep Optimization",
                        ] {
                            ui.label(format!("• {feat}"));
                        }
                    });

                    if let Some(ref msg) = st.info_msg {
                        let col = if msg.starts_with("Invalid") {
                            ui.visuals().error_fg_color
                        } else {
                            ui.visuals().hyperlink_color
                        };
                        ui.colored_label(col, msg);
                    }
                });

            ui.separator();
            let render_save_cancel =
                |ui: &mut Ui,
                 st: &mut ApiConfigDialogState,
                 actions: &mut Vec<DialogAction>,
                 should_close: &mut bool| {
                    if ui.button(RichText::new("Save").strong()).clicked() {
                        match validate_api_base_url(&st.base_url_input) {
                            Ok(normalized) => {
                                st.base_url_input = normalized.clone();
                                st.info_msg = None;
                                actions.push(DialogAction::SaveApiBaseUrl(normalized));
                                *should_close = true;
                            }
                            Err(e) => {
                                st.info_msg = Some(format!("Invalid URL: {e}"));
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        st.info_msg = None;
                        *should_close = true;
                    }
                };
            if ui.available_width() < 360.0 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Reset Default").clicked() {
                        st.base_url_input = DEFAULT_API_BASE_URL.to_string();
                        st.info_msg = None;
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_save_cancel(ui, st, actions, &mut should_close);
                });
            } else {
                ui.horizontal(|ui| {
                    if ui.button("Reset Default").clicked() {
                        st.base_url_input = DEFAULT_API_BASE_URL.to_string();
                        st.info_msg = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        render_save_cancel(ui, st, actions, &mut should_close);
                    });
                });
            }
        });

    if !open || should_close {
        st.open = false;
    }
}

fn show_about_dialog(
    ctx: &egui::Context,
    open_flag: &mut bool,
    actions: &mut Vec<DialogAction>,
) {
    if !*open_flag {
        return;
    }
    let mut open = *open_flag;
    let mut should_close = false;
    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 440.0, 230.0);
    egui::Window::new("About GMSU Studio Web")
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
            let body_h = (ui.available_height() - 40.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.colored_label(
                        ui.visuals().hyperlink_color,
                        RichText::new("GMSU Studio — Compact 5.1 Web").strong().size(15.0),
                    );
                    ui.label("100% Rust WebAssembly studio with GPU-accelerated rendering & Web Audio synthesis.");
                    ui.separator();
                    ui.label("Dual-Projection Unquantized Piano Roll (.GMSU) & 14xW Quantized Sheet (.GMSF)");
                    ui.label("Built for desktop and mobile browsers.");
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Open-Source Client (GPL-3.0-or-later):");
                        ui.hyperlink_to(
                            "GitHub — GrowtopiaMusicSimulatorUnlocked-Web",
                            crate::legal::PROJECT_REPO_URL,
                        );
                    });
                });
            ui.separator();
            if ui.available_width() < 380.0 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Legal Notice, Credits & License...").clicked() {
                        actions.push(DialogAction::OpenLegalModal);
                        should_close = true;
                    }
                    if ui.button("Close").clicked() {
                        should_close = true;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    if ui.button("Legal Notice, Credits & License...").clicked() {
                        actions.push(DialogAction::OpenLegalModal);
                        should_close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            should_close = true;
                        }
                    });
                });
            }
        });
    if !open || should_close {
        *open_flag = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{truncate_window_title, NewSongDialogState};
    use gms_core_public::settings::AppSettings;

    #[test]
    fn new_song_dialog_initializes_from_settings() {
        let mut s = AppSettings::default();
        s.project_defaults.new_cols = 256;
        s.project_defaults.bpm = 148;
        s.project_defaults.ppqn = 960;
        let st = NewSongDialogState::from_settings(&s);
        assert_eq!(st.cols, 256);
        assert_eq!(st.bpm, 148);
        assert_eq!(st.ppqn, 960);
    }

    #[test]
    fn truncate_window_title_preserves_short_titles() {
        assert_eq!(truncate_window_title("Studio Preferences", 380.0), "Studio Preferences");
        assert_eq!(truncate_window_title("Short", 260.0), "Short");
    }

    #[test]
    fn truncate_window_title_clamps_long_midi_filenames_for_mobile() {
        let long = "MIDI Import — Faith_is_for_the_Transient_People_-_ZUN_Full_Arrange.mid";
        let out = truncate_window_title(long, 344.0);
        assert!(out.ends_with('…'));
        assert!(out.chars().count() <= 30, "got {} chars: {out}", out.chars().count());
    }

    #[test]
    fn truncate_window_title_handles_unicode_safely() {
        let title = "MIDI Import — 東方風神録_信仰は儚き人間の為に_Full.mid";
        let out = truncate_window_title(title, 300.0);
        assert!(out.ends_with('…'));
        assert!(out.chars().count() < title.chars().count());
    }
}
