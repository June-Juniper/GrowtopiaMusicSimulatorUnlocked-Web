//! 6-tab Studio Preferences modal.

use egui::{RichText, Ui};
use gms_core_public::settings::{AppSettings, BaseMidiSetting};

use super::DialogAction;
use crate::storage::{open_file_picker, trigger_file_download, MAX_SETTINGS_JSON_BYTES};
use crate::ui_widgets::{clamp_window_size, truncate_window_title};

pub(crate) fn parse_settings_json_bytes(bytes: &[u8]) -> Result<AppSettings, String> {
    if bytes.len() > MAX_SETTINGS_JSON_BYTES {
        return Err(format!(
            "Settings JSON exceeds maximum allowed size ({} KiB).",
            MAX_SETTINGS_JSON_BYTES / 1024
        ));
    }
    let raw = std::str::from_utf8(bytes).map_err(|e| format!("Invalid UTF-8: {e}"))?;
    let mut settings =
        AppSettings::from_json_str(raw).map_err(|e| format!("Invalid settings JSON: {e}"))?;
    settings.validate();
    Ok(settings)
}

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

pub(super) fn show_preferences_dialog(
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
                    open_file_picker(".json", MAX_SETTINGS_JSON_BYTES, move |_name, res| {
                        let parsed = res.and_then(|bytes| parse_settings_json_bytes(&bytes));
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
                    if ui.button(RichText::new("Save & Apply").strong()).clicked() {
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
    (
        "high_performance",
        "High Performance (Discrete GPU — Auto Backend)",
    ),
    ("low_power", "Low Power (Integrated GPU — Auto Backend)"),
    (
        "webgpu:high_performance",
        "WebGPU — High Performance (Discrete GPU)",
    ),
    ("webgpu:low_power", "WebGPU — Low Power (Integrated GPU)"),
    (
        "webgl:high_performance",
        "WebGL2 — High Performance (Discrete GPU)",
    ),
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
            egui::Label::new(RichText::new(active_adapter).color(ui.visuals().hyperlink_color))
                .wrap(),
        );
    });
    ui.add_space(4.0);

    ui.checkbox(&mut s.gpu.enabled, "Enable Hardware GPU Sequencer (wgpu)");
    ui.checkbox(
        &mut s.gpu.overlay,
        "Show Top-Right GPU FPS/Latency HUD Overlay",
    );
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
    ui.checkbox(
        &mut s.compact5.fallback_compaction,
        "Fallback Rest Compaction",
    );
    ui.checkbox(&mut s.compact5.strict_payoff, "Strict Payoff Ranking");
}
