//! Adaptive 5-step Quickstart Tutorial coach card for PC and Phone/Mobile.

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use gms_renderer::sequencer::SequencerViewMode;
use gms_renderer::theme::{ThemeMode, ThemePalette};

use super::DialogAction;
use crate::ui_widgets::truncate_window_title;

const TOTAL_STEPS: usize = 5;
const STEP1_TARGET_NOTES: usize = 3;

#[derive(Clone, Copy, Debug)]
pub struct TutorialLiveState {
    pub event_count: usize,
    pub is_playing: bool,
    pub view_mode: SequencerViewMode,
    pub midi_import_open: bool,
    pub compress_tab_visible: bool,
    pub health_check_open: bool,
}

#[derive(Default)]
pub struct TutorialDialogState {
    pub open: bool,
    pub step: usize,
    /// `None` = Auto based on `is_compact`, `Some(true)` = Mobile, `Some(false)` = PC.
    pub platform_override: Option<bool>,
    pub show_on_startup: bool,
    pub initial_event_count: usize,
    pub step1_drawn_done: bool,
    pub step2_played_done: bool,
    pub step3_toggled_view_done: bool,
    pub step4_open_done: bool,
    pub step4_compress_done: bool,
    pub step5_health_done: bool,
    pub step5_export_done: bool,
    pub initial_view_mode: Option<SequencerViewMode>,
}

impl TutorialDialogState {
    /// Opens or restarts the tutorial cleanly at Step 1 (index 0).
    pub fn open_fresh(
        &mut self,
        event_count: usize,
        view_mode: SequencerViewMode,
        show_on_startup: bool,
    ) {
        self.open = true;
        self.step = 0;
        self.show_on_startup = show_on_startup;
        self.initial_event_count = event_count;
        self.step1_drawn_done = false;
        self.step2_played_done = false;
        self.step3_toggled_view_done = false;
        self.step4_open_done = false;
        self.step4_compress_done = false;
        self.step5_health_done = false;
        self.step5_export_done = false;
        self.initial_view_mode = Some(view_mode);
    }

    /// Returns the active tutorial step index (`0..=4`) while open.
    pub fn active_step(&self) -> Option<usize> {
        self.open.then_some(self.step.min(TOTAL_STEPS - 1))
    }

    /// Resolves whether the Mobile (`true`) or PC (`false`) guide copy should be displayed.
    pub fn is_mobile(&self, is_compact: bool) -> bool {
        self.platform_override.unwrap_or(is_compact)
    }

    /// Marks Step 4's Open/Import sub-task complete when File -> Open is invoked during Step 4.
    pub fn mark_open_file_used(&mut self) {
        if self.open && self.step >= 3 {
            self.step4_open_done = true;
        }
    }

    /// Marks Step 5's Save/Export sub-task complete when a Save or Export action is invoked during Step 5.
    pub fn mark_export_or_save_used(&mut self) {
        if self.open && self.step >= 4 {
            self.step5_export_done = true;
        }
    }

    /// Updates live completion badges from current project/editor state.
    pub fn update_live_progress(&mut self, live: TutorialLiveState) {
        if !self.step1_drawn_done {
            if live.event_count < self.initial_event_count {
                self.initial_event_count = live.event_count;
            } else if live.event_count
                >= self.initial_event_count.saturating_add(STEP1_TARGET_NOTES)
            {
                self.step1_drawn_done = true;
            }
        }
        if self.step >= 1 && live.is_playing {
            self.step2_played_done = true;
        }
        match self.initial_view_mode {
            Some(init) if init != live.view_mode => {
                self.step3_toggled_view_done = true;
            }
            None => {
                self.initial_view_mode = Some(live.view_mode);
            }
            _ => {}
        }
        if self.step >= 3 {
            if live.midi_import_open {
                self.step4_open_done = true;
            }
            if live.compress_tab_visible {
                self.step4_compress_done = true;
            }
        }
        if self.step >= 4 && live.health_check_open {
            self.step5_health_done = true;
        }
    }

    /// Returns the number of drawn notes counted toward Step 1 (`0..=3`).
    pub fn drawn_notes_count(&self, event_count: usize) -> usize {
        if self.step1_drawn_done {
            STEP1_TARGET_NOTES
        } else {
            event_count
                .saturating_sub(self.initial_event_count)
                .min(STEP1_TARGET_NOTES)
        }
    }
}

struct TutorialTypography {
    heading_size: f32,
    body_size: f32,
    status_size: f32,
    where_size: f32,
}

impl TutorialTypography {
    fn for_layout(is_compact: bool) -> Self {
        if is_compact {
            Self {
                heading_size: 14.5,
                body_size: 13.0,
                status_size: 12.5,
                where_size: 14.5,
            }
        } else {
            Self {
                heading_size: 16.0,
                body_size: 14.5,
                status_size: 13.5,
                where_size: 15.5,
            }
        }
    }
}

fn show_where_to_go(ui: &mut egui::Ui, palette: &ThemePalette, where_size: f32, path_text: &str) {
    egui::Frame::NONE
        .fill(palette.bg_raised)
        .stroke(Stroke::new(1.0_f32, palette.accent_fg))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.colored_label(
                palette.compact_fg,
                RichText::new("Where to go:").size(where_size).strong(),
            );
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(path_text)
                        .color(palette.fg)
                        .size(where_size)
                        .strong()
                        .monospace(),
                )
                .wrap(),
            );
        });
}

struct StepBodyContent<'a> {
    heading: &'a str,
    desc: &'a str,
    subtasks: &'a [(&'a str, bool)],
    status: Option<(egui::Color32, String, bool)>,
    where_path: &'a str,
}

fn show_step_body(
    ui: &mut egui::Ui,
    palette: &ThemePalette,
    typo: &TutorialTypography,
    content: StepBodyContent<'_>,
) {
    ui.colored_label(
        palette.accent_fg,
        RichText::new(content.heading)
            .size(typo.heading_size)
            .strong(),
    );
    ui.add_space(3.0);
    ui.add(
        egui::Label::new(
            RichText::new(content.desc)
                .size(typo.body_size)
                .color(palette.fg),
        )
        .wrap(),
    );
    if !content.subtasks.is_empty() {
        ui.add_space(5.0);
        for (label, done) in content.subtasks {
            let (tag, col) = if *done {
                ("[OK]", palette.ok_fg)
            } else {
                ("[ ]", palette.ruler_sub_fg)
            };
            let mut rt = RichText::new(format!("{tag} {label}"))
                .size(typo.status_size)
                .color(col);
            if *done {
                rt = rt.strong();
            }
            ui.add(egui::Label::new(rt).wrap());
        }
    }
    if let Some((col, text, strong)) = content.status {
        ui.add_space(5.0);
        let mut rt = RichText::new(text).size(typo.status_size);
        if strong {
            rt = rt.strong();
        }
        ui.colored_label(col, rt);
    }
    ui.add_space(6.0);
    show_where_to_go(ui, palette, typo.where_size, content.where_path);
}

pub(super) fn show_tutorial_dialog(
    ctx: &egui::Context,
    st: &mut TutorialDialogState,
    live: TutorialLiveState,
    is_compact: bool,
    actions: &mut Vec<DialogAction>,
) {
    if !st.open {
        return;
    }

    st.step = st.step.min(TOTAL_STEPS - 1);
    st.update_live_progress(live);
    let event_count = live.event_count;

    let screen = ctx.screen_rect();
    let (win_w, max_h, raw_pos) = if is_compact {
        let w = (screen.width() - 16.0).clamp(180.0, 430.0);
        let h = (screen.height() * 0.46)
            .clamp(150.0, 270.0)
            .min((screen.height() - 36.0).max(120.0));
        (
            w,
            h,
            egui::pos2(screen.center().x - w * 0.5, screen.bottom() - h - 28.0),
        )
    } else {
        let w = (screen.width() - 32.0).clamp(280.0, 440.0);
        let h = (screen.height() - 48.0).clamp(210.0, 340.0);
        (
            w,
            h,
            egui::pos2(screen.right() - w - 16.0, screen.bottom() - h - 34.0),
        )
    };
    let max_x = (screen.right() - win_w).max(screen.left());
    let max_y = (screen.bottom() - max_h).max(screen.top());
    let default_pos = egui::pos2(
        raw_pos.x.clamp(screen.left(), max_x),
        raw_pos.y.clamp(screen.top(), max_y),
    );

    let typo = TutorialTypography::for_layout(is_compact);
    let is_mobile = st.is_mobile(is_compact);
    let mut open = st.open;
    let mut close_and_mark = false;

    let palette = ThemeMode::from_dark(ctx.style().visuals.dark_mode).palette();
    let window_frame = egui::Frame::window(ctx.style().as_ref())
        .fill(palette.bg)
        .stroke(Stroke::new(1.5_f32, palette.accent_fg))
        .corner_radius(CornerRadius::ZERO);

    let raw_title = if is_compact {
        "Tutorial [Drag]"
    } else {
        "Quickstart Tutorial [Drag]"
    };
    let title = truncate_window_title(raw_title, win_w);
    egui::Window::new(title)
        .id(egui::Id::new("gmsu_quickstart_tutorial_card"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .movable(true)
        .constrain(true)
        .frame(window_frame)
        .default_pos(default_pos)
        .default_width(win_w)
        .max_width(win_w)
        .max_height(max_h)
        .show(ctx, |ui| {
            let content_w = (win_w - 16.0).max(120.0);
            ui.set_width(content_w);
            ui.set_max_width(content_w);

            let palette = ThemeMode::from_dark(ui.visuals().dark_mode).palette();

            // Header bar: Step X of 5 + subtle progress bar + Auto / PC / Phone pills
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(format!("Step {} of {TOTAL_STEPS}", st.step + 1))
                        .size(typo.status_size)
                        .color(palette.fg)
                        .strong(),
                );
                let frac = (st.step + 1) as f32 / TOTAL_STEPS as f32;
                let bar_w = if is_compact { 54.0 } else { 72.0 };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .fill(palette.accent_fg)
                        .corner_radius(CornerRadius::ZERO)
                        .desired_width(bar_w)
                        .desired_height(10.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.spacing_mut().button_padding = Vec2::new(5.0, 1.5);
                    if ui
                        .selectable_label(st.platform_override == Some(true), "Phone")
                        .clicked()
                    {
                        st.platform_override = Some(true);
                    }
                    if ui
                        .selectable_label(st.platform_override == Some(false), "PC")
                        .clicked()
                    {
                        st.platform_override = Some(false);
                    }
                    if ui
                        .selectable_label(st.platform_override.is_none(), "Auto")
                        .clicked()
                    {
                        st.platform_override = None;
                    }
                });
            });
            ui.separator();

            let body_max_h = (max_h - 118.0).max(56.0);
            egui::ScrollArea::vertical()
                .id_salt("tutorial_body_scroll")
                .max_height(body_max_h)
                .show(ui, |ui| match st.step {
                    0 => {
                        let desc = if is_mobile {
                            "Tap Draw in the top toolbar, then tap or drag on the grid above to place 3 notes. Use 2 fingers to pinch-zoom or pan."
                        } else {
                            "Pick Draw [2] in the top toolbar, then click or drag on the grid to place 3 notes on the 14-row Growtopia staff."
                        };
                        let drawn = st.drawn_notes_count(event_count);
                        let status = if st.step1_drawn_done {
                            (
                                palette.ok_fg,
                                format!("[OK] Great! Notes placed. ({drawn} / {STEP1_TARGET_NOTES})"),
                                true,
                            )
                        } else {
                            (
                                palette.compact_fg,
                                format!("Progress: {drawn} / {STEP1_TARGET_NOTES} notes drawn"),
                                false,
                            )
                        };
                        let path = if is_mobile {
                            "Top toolbar -> Draw"
                        } else {
                            "Top toolbar -> Draw [2]  (or press 2)"
                        };
                        show_step_body(
                            ui,
                            palette,
                            &typo,
                            StepBodyContent {
                                heading: "1. Draw Notes on the Staff",
                                desc,
                                subtasks: &[],
                                status: Some(status),
                                where_path: path,
                            },
                        );
                    }
                    1 => {
                        let desc = if is_mobile {
                            "Tap |> Play in the top bar to listen. Use Erase to remove notes and Undo if you slip."
                        } else {
                            "Press Space or click |> Play to hear your notes. Use Erase [4] to remove notes and Ctrl+Z to undo."
                        };
                        let status = if st.step2_played_done {
                            (palette.ok_fg, "[OK] Playback tested!".to_string(), true)
                        } else {
                            (
                                palette.ruler_sub_fg,
                                "Press Play to test audio playback.".to_string(),
                                false,
                            )
                        };
                        let path = if is_mobile {
                            "Top toolbar -> |> Play"
                        } else {
                            "Top toolbar -> |> Play  (or press Space)"
                        };
                        show_step_body(
                            ui,
                            palette,
                            &typo,
                            StepBodyContent {
                                heading: "2. Play & Edit Your Melody",
                                desc,
                                subtasks: &[],
                                status: Some(status),
                                where_path: path,
                            },
                        );
                    }
                    2 => {
                        let desc = if is_mobile {
                            "GMSU is free editing; GMSF previews the quantized Growtopia sheet. Tap GMSU / GMSF in the toolbar to switch."
                        } else {
                            "GMSU gives free tick-level editing; GMSF previews the quantized 14xW Growtopia sheet. Press Tab or click GMSU / GMSF to switch views."
                        };
                        let status = if st.step3_toggled_view_done {
                            (palette.ok_fg, "[OK] View switched!".to_string(), true)
                        } else {
                            (
                                palette.ruler_sub_fg,
                                "Switch between GMSU and GMSF to preview the Growtopia grid."
                                    .to_string(),
                                false,
                            )
                        };
                        let path = if is_mobile {
                            "Top toolbar -> GMSU / GMSF"
                        } else {
                            "Top toolbar -> GMSU / GMSF  (or press Tab)"
                        };
                        show_step_body(
                            ui,
                            palette,
                            &typo,
                            StepBodyContent {
                                heading: "3. Piano Roll (GMSU) vs World Sheet (GMSF)",
                                desc,
                                subtasks: &[],
                                status: Some(status),
                                where_path: path,
                            },
                        );
                    }
                    3 => {
                        let desc = if is_mobile {
                            "Open .mid, .gmsu, or .gmsf via File -> Open for Smart MIDI Import. Tap Inspector in the toolbar for instruments, Audio Gear, timing, and Compress Sheet (fit under 300 cols).\n\nTip: Compress Sheet sounds best when your song isn't wildly longer than your goal (e.g. ~400-500 cols down to 300) -- smaller shrink ratios keep more of the original melody intact."
                        } else {
                            "Open any .mid, .gmsu, or .gmsf via File -> Open (or drag-and-drop) for Smart MIDI Import. Use the right-hand tabs for instruments, Audio Gear bundling, groove, and Compress Sheet (Compact 5.1 to fit under 300 cols).\n\nTip: Compress Sheet sounds best when your song isn't wildly longer than your goal (e.g. ~400-500 cols down to 300) -- smaller shrink ratios keep more of the original melody intact."
                        };
                        let subtasks = [
                            ("Open / Import (File -> Open)", st.step4_open_done),
                            ("Open Compress Sheet tab", st.step4_compress_done),
                        ];
                        let status = (st.step4_open_done && st.step4_compress_done).then(|| {
                            (
                                palette.ok_fg,
                                "[OK] Step 4 complete!".to_string(),
                                true,
                            )
                        });
                        let path = if is_mobile {
                            "Top menu -> File -> Open & Top toolbar -> Inspector -> Compress Sheet"
                        } else {
                            "Top toolbar -> Open (or File -> Open) & Right panel -> Compress Sheet"
                        };
                        show_step_body(
                            ui,
                            palette,
                            &typo,
                            StepBodyContent {
                                heading: "4. Import MIDI & Studio Inspector",
                                desc,
                                subtasks: &subtasks,
                                status,
                                where_path: path,
                            },
                        );
                    }
                    _ => {
                        let desc = if is_mobile {
                            "Your song autosaves locally in your browser. Run Help -> Song Health Check to verify Growtopia world limits, then use File -> Export for .GMSF, .GMSU, .mid, .wav, or .flac. Open Help -> Shortcuts & Touch Guide anytime."
                        } else {
                            "Your song autosaves locally in your browser. Run Help -> Song Health Check to verify Growtopia world limits, then use File -> Export for .GMSF, .GMSU, .mid, .wav, or .flac. (Press F1 / open Help -> Shortcuts & Touch Guide anytime.)"
                        };
                        let subtasks = [
                            (
                                "Run Song Health Check (Help -> Song Health Check)",
                                st.step5_health_done,
                            ),
                            (
                                "Save or Export (File -> Save / Export)",
                                st.step5_export_done,
                            ),
                        ];
                        let status = (st.step5_health_done && st.step5_export_done).then(|| {
                            (
                                palette.ok_fg,
                                "[OK] All done! Ready to compose.".to_string(),
                                true,
                            )
                        });
                        let path = if is_mobile {
                            "Top menu -> Help -> Song Health Check & File -> Export"
                        } else {
                            "Top menu -> Help -> Song Health Check & Top toolbar -> Export"
                        };
                        show_step_body(
                            ui,
                            palette,
                            &typo,
                            StepBodyContent {
                                heading: "5. Health Check, Autosave & Export",
                                desc,
                                subtasks: &subtasks,
                                status,
                                where_path: path,
                            },
                        );
                    }
                });

            ui.separator();
            if ui
                .checkbox(&mut st.show_on_startup, "Show again on next visit")
                .changed()
            {
                actions.push(DialogAction::SetTutorialSeen(!st.show_on_startup));
            }
            ui.horizontal(|ui| {
                if st.step + 1 < TOTAL_STEPS && ui.button("Skip").clicked() {
                    close_and_mark = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if st.step + 1 >= TOTAL_STEPS {
                        if ui.button(RichText::new("Finish").strong()).clicked() {
                            close_and_mark = true;
                        }
                    } else if ui.button(RichText::new("Next ->").strong()).clicked() {
                        st.step += 1;
                    }
                    if ui
                        .add_enabled(st.step > 0, egui::Button::new("Back"))
                        .clicked()
                    {
                        st.step = st.step.saturating_sub(1);
                    }
                });
            });
        });

    if !open || close_and_mark {
        st.open = false;
        actions.push(DialogAction::SetTutorialSeen(!st.show_on_startup));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_state(
        event_count: usize,
        is_playing: bool,
        view_mode: SequencerViewMode,
    ) -> TutorialLiveState {
        TutorialLiveState {
            event_count,
            is_playing,
            view_mode,
            midi_import_open: false,
            compress_tab_visible: false,
            health_check_open: false,
        }
    }

    #[test]
    fn open_fresh_initializes_step_zero_and_baselines() {
        let mut st = TutorialDialogState {
            open: false,
            step: 3,
            platform_override: Some(false),
            show_on_startup: true,
            initial_event_count: 1,
            step1_drawn_done: true,
            step2_played_done: true,
            step3_toggled_view_done: true,
            step4_open_done: true,
            step4_compress_done: true,
            step5_health_done: true,
            step5_export_done: true,
            initial_view_mode: Some(SequencerViewMode::Gmsf),
        };

        st.open_fresh(5, SequencerViewMode::Gmsu, false);
        assert!(st.open);
        assert_eq!(st.step, 0);
        assert_eq!(st.active_step(), Some(0));
        assert!(!st.show_on_startup);
        assert_eq!(st.initial_event_count, 5);
        assert_eq!(st.initial_view_mode, Some(SequencerViewMode::Gmsu));
        assert!(!st.step1_drawn_done);
        assert!(!st.step2_played_done);
        assert!(!st.step3_toggled_view_done);
        assert!(!st.step4_open_done);
        assert!(!st.step4_compress_done);
        assert!(!st.step5_health_done);
        assert!(!st.step5_export_done);
    }

    #[test]
    fn active_step_tracks_open_and_clamps_bounds() {
        let mut st = TutorialDialogState::default();
        assert_eq!(st.active_step(), None);

        st.open = true;
        st.step = 2;
        assert_eq!(st.active_step(), Some(2));

        st.step = 99;
        assert_eq!(st.active_step(), Some(TOTAL_STEPS - 1));
    }

    #[test]
    fn update_live_progress_tracks_all_steps() {
        let mut st = TutorialDialogState::default();
        st.open_fresh(2, SequencerViewMode::Gmsu, false);

        // Step 1: requires 3 drawn notes beyond initial_event_count (2 -> 5)
        st.update_live_progress(live_state(4, false, SequencerViewMode::Gmsu));
        assert!(!st.step1_drawn_done);
        assert_eq!(st.drawn_notes_count(4), 2);

        st.update_live_progress(live_state(5, true, SequencerViewMode::Gmsu));
        assert!(st.step1_drawn_done);
        assert_eq!(st.drawn_notes_count(5), 3);
        // Step 2 shouldn't trigger while still on step 0
        assert!(!st.step2_played_done);

        // Step 2: playback observed while on step >= 1
        st.step = 1;
        st.update_live_progress(live_state(5, false, SequencerViewMode::Gmsu));
        assert!(!st.step2_played_done);
        st.update_live_progress(live_state(5, true, SequencerViewMode::Gmsu));
        assert!(st.step2_played_done);

        // Step 3: view_mode differs from initial_view_mode
        st.step = 2;
        assert!(!st.step3_toggled_view_done);
        st.update_live_progress(TutorialLiveState {
            midi_import_open: true,
            compress_tab_visible: true,
            health_check_open: true,
            ..live_state(5, false, SequencerViewMode::Gmsf)
        });
        assert!(st.step3_toggled_view_done);
        // Steps 4 & 5 should not trigger before reaching their steps
        assert!(!st.step4_open_done);
        assert!(!st.step4_compress_done);
        assert!(!st.step5_health_done);
        assert!(!st.step5_export_done);

        // Step 4: sub-tasks tracked independently when step >= 3
        st.step = 3;
        st.update_live_progress(TutorialLiveState {
            midi_import_open: false,
            compress_tab_visible: false,
            health_check_open: true,
            ..live_state(5, false, SequencerViewMode::Gmsf)
        });
        assert!(!st.step4_open_done);
        assert!(!st.step4_compress_done);
        assert!(!st.step5_health_done);

        // Only MIDI import open -> step4_open_done true, step4_compress_done still false
        st.update_live_progress(TutorialLiveState {
            midi_import_open: true,
            compress_tab_visible: false,
            ..live_state(5, false, SequencerViewMode::Gmsf)
        });
        assert!(st.step4_open_done);
        assert!(!st.step4_compress_done);

        // Now compress tab visible -> both Step 4 sub-tasks complete
        st.update_live_progress(TutorialLiveState {
            midi_import_open: false,
            compress_tab_visible: true,
            ..live_state(5, false, SequencerViewMode::Gmsf)
        });
        assert!(st.step4_open_done);
        assert!(st.step4_compress_done);

        // Step 5: Health Check open when step >= 4 only completes health sub-task
        st.step = 4;
        st.update_live_progress(live_state(5, false, SequencerViewMode::Gmsf));
        assert!(!st.step5_health_done);
        assert!(!st.step5_export_done);

        st.update_live_progress(TutorialLiveState {
            health_check_open: true,
            ..live_state(5, false, SequencerViewMode::Gmsf)
        });
        assert!(st.step5_health_done);
        assert!(!st.step5_export_done);

        st.mark_export_or_save_used();
        assert!(st.step5_health_done);
        assert!(st.step5_export_done);
    }

    #[test]
    fn step4_subtasks_are_tracked_separately() {
        let mut st = TutorialDialogState::default();
        st.open_fresh(0, SequencerViewMode::Gmsu, false);

        // Ignored before Step 4
        st.mark_open_file_used();
        assert!(!st.step4_open_done);

        // Only compress tab visible on Step 4 -> open still false
        st.step = 3;
        st.update_live_progress(TutorialLiveState {
            compress_tab_visible: true,
            ..live_state(0, false, SequencerViewMode::Gmsu)
        });
        assert!(!st.step4_open_done);
        assert!(st.step4_compress_done);

        // Triggering Open completes the open sub-task as well
        st.mark_open_file_used();
        assert!(st.step4_open_done);
        assert!(st.step4_compress_done);
    }

    #[test]
    fn mark_export_or_save_used_requires_open_step_5() {
        let mut st = TutorialDialogState::default();
        st.open_fresh(0, SequencerViewMode::Gmsu, false);

        // Still on step 0 -> ignored
        st.mark_export_or_save_used();
        assert!(!st.step5_export_done);

        // On step 3 -> still ignored
        st.step = 3;
        st.mark_export_or_save_used();
        assert!(!st.step5_export_done);

        // Closed while on step 4 -> ignored
        st.step = 4;
        st.open = false;
        st.mark_export_or_save_used();
        assert!(!st.step5_export_done);

        // Open and on step 4 -> marks export done, health still false
        st.open = true;
        st.mark_export_or_save_used();
        assert!(st.step5_export_done);
        assert!(!st.step5_health_done);
    }

    #[test]
    fn platform_detection_respects_auto_and_explicit_overrides() {
        let mut st = TutorialDialogState::default();
        assert_eq!(st.platform_override, None);
        assert!(!st.is_mobile(false));
        assert!(st.is_mobile(true));

        st.platform_override = Some(true);
        assert!(st.is_mobile(false));
        assert!(st.is_mobile(true));

        st.platform_override = Some(false);
        assert!(!st.is_mobile(false));
        assert!(!st.is_mobile(true));
    }
}
