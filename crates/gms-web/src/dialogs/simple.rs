//! Simple studio modal dialogs: New Song / Sheet, Shortcuts Guide, Server Connection, and About.

use egui::{RichText, Ui};
use gms_core_public::settings::AppSettings;

use super::DialogAction;
use crate::api::{validate_api_base_url, DEFAULT_API_BASE_URL};
use crate::ui_widgets::{clamp_window_size, truncate_window_title};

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

pub(super) fn show_new_song_dialog(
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
                if ui
                    .button(RichText::new("Create New Song").strong())
                    .clicked()
                {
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

pub(super) fn show_shortcuts_dialog(ctx: &egui::Context, open_flag: &mut bool) {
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

pub(super) fn show_api_config_dialog(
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

pub(super) fn show_about_dialog(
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
