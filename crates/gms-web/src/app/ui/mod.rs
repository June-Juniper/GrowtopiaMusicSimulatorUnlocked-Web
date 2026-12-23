//! Top-level UI chrome: menu bar, toolbar, status bar, and compact layout detection.

mod inspector;
mod sequencer_panel;

use egui::Vec2;
use gms_renderer::sequencer::SequencerViewMode;
use gms_renderer::theme::{apply_theme, ThemeMode};

use crate::legal::{show_disclaimer_strip_inline, LegalTab};
use crate::storage::{load_tutorial_seen, save_settings};
use crate::web_audio::spawn_load_default_sample_bank;

use super::{GmsWebStudioApp, StudioTool};

pub(super) fn paint_tutorial_highlight(ui: &egui::Ui, rect: egui::Rect, active: bool) {
    if !active {
        return;
    }
    let palette = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
    ui.painter().rect_stroke(
        rect.expand(2.0),
        egui::CornerRadius::ZERO,
        egui::Stroke::new(2.0_f32, palette.compact_fg),
        egui::StrokeKind::Inside,
    );
}

impl GmsWebStudioApp {
    pub(super) fn is_compact_layout(ctx: &egui::Context) -> bool {
        let screen = ctx.screen_rect();
        screen.width() < 900.0 || screen.height() < 540.0
    }

    pub(super) fn show_menu_bar(&mut self, ctx: &egui::Context) {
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

    pub(super) fn show_menu_bar_items(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        is_narrow: bool,
    ) {
        let is_compact = Self::is_compact_layout(ctx);
        let tutorial_step = self.dialogs.tutorial.active_step();
        let file_resp = ui.menu_button("File", |ui| {
            if ui.button("New Song / Sheet... (Ctrl+N)").clicked() {
                self.dialogs.new_song.open_with(&self.settings);
                ui.close_menu();
            }
            if ui
                .button("Open (.gmsu / .gmsf / .mid)... (Ctrl+O)")
                .clicked()
            {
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
        paint_tutorial_highlight(
            ui,
            file_resp.response.rect,
            is_compact
                && ((tutorial_step == Some(3) && !self.dialogs.tutorial.step4_open_done)
                    || (tutorial_step == Some(4) && !self.dialogs.tutorial.step5_export_done)),
        );

        ui.menu_button("Edit", |ui| {
            if ui
                .add_enabled(
                    !self.sel.undo_stack.is_empty(),
                    egui::Button::new("Undo (Ctrl+Z)"),
                )
                .clicked()
            {
                self.undo();
                ui.close_menu();
            }
            if ui
                .add_enabled(
                    !self.sel.redo_stack.is_empty(),
                    egui::Button::new("Redo (Ctrl+Y)"),
                )
                .clicked()
            {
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
            if ui
                .checkbox(&mut self.tools.snap_to_grid, "Snap to Grid [G]")
                .changed()
            {
                self.sync_snap_division();
            }
            if ui
                .checkbox(&mut self.tools.vp.square_grid, "Square Grid (1:1)")
                .changed()
            {
                self.tools.vp.sync_square_grid();
            }
            ui.checkbox(&mut self.tools.vp.page_mode_100, "100-Step World Pages");
            ui.checkbox(&mut self.tools.vp.show_gpu_hud, "GPU FPS / Latency HUD");
            ui.separator();
            if ui.button("Switch Theme (Dark / Light)").clicked() {
                let next = match self.tools.vp.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.tools.vp.theme = next;
                self.settings.ui.theme = match next {
                    ThemeMode::Dark => "dark",
                    ThemeMode::Light => "light",
                }
                .to_string();
                if let Err(e) = save_settings(&self.settings) {
                    self.ui.status_text = e;
                }
                apply_theme(ctx, next);
                self.ui.last_theme_applied = Some(next);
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
            ui.checkbox(&mut self.playback.loop_playback, "Loop Playback [L]");
            ui.checkbox(
                &mut self.playback.auto_scroll_playback,
                "Auto-Scroll Playhead",
            );
            ui.checkbox(&mut self.tools.audition_on_click, "Hear Clicks");
        });

        let help_resp = ui.menu_button("Help", |ui| {
            if ui.button("Quick Tutorial...").clicked() {
                self.open_quickstart_tutorial();
                ui.close_menu();
            }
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
        paint_tutorial_highlight(
            ui,
            help_resp.response.rect,
            tutorial_step == Some(4) && !self.dialogs.tutorial.step5_health_done,
        );

        if is_narrow {
            if ui.button("Legal").clicked() {
                self.legal.open_tab(LegalTab::Notice);
            }
            if ui.button("Tutorial").clicked() {
                self.open_quickstart_tutorial();
            }
        } else {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("About / License").clicked() {
                    self.legal.open_tab(LegalTab::Notice);
                }
                if ui.button("Tutorial").clicked() {
                    self.open_quickstart_tutorial();
                }
            });
        }
    }

    fn open_quickstart_tutorial(&mut self) {
        self.dialogs.tutorial.open_fresh(
            self.doc.project.events.len(),
            self.tools.vp.view_mode,
            !load_tutorial_seen(),
        );
    }

    pub(super) fn show_toolbar(&mut self, ctx: &egui::Context) {
        let is_compact = Self::is_compact_layout(ctx);
        let tutorial_step = self.dialogs.tutorial.active_step();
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
                    let play_resp = ui.button(if playing { "|| Stop" } else { "|> Play" });
                    paint_tutorial_highlight(ui, play_resp.rect, tutorial_step == Some(1));
                    if play_resp.clicked() {
                        self.toggle_playback();
                    }
                    if ui
                        .add_enabled(!self.sel.undo_stack.is_empty(), egui::Button::new("Undo"))
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(!self.sel.redo_stack.is_empty(), egui::Button::new("Redo"))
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
                        let resp = ui.selectable_label(self.tools.tool == tool, label);
                        if tool == StudioTool::Draw {
                            paint_tutorial_highlight(ui, resp.rect, tutorial_step == Some(0));
                        }
                        if resp.clicked() {
                            self.set_tool(tool);
                        }
                    }
                    ui.separator();

                    let is_gmsu = self.tools.vp.view_mode == SequencerViewMode::Gmsu;
                    let view_resp = ui
                        .button(if is_gmsu { "GMSU" } else { "GMSF" })
                        .on_hover_text("Switch between GMSU Piano Roll and GMSF 14-Row Sheet");
                    paint_tutorial_highlight(ui, view_resp.rect, tutorial_step == Some(2));
                    if view_resp.clicked() {
                        self.toggle_view_mode();
                    }
                    if ui.button("-").on_hover_text("Zoom Out").clicked() {
                        self.tools.vp.zoom(0.80);
                        self.tools.vp.clamp_scroll_y(self.ui.last_viewport_height);
                    }
                    if ui.button("+").on_hover_text("Zoom In").clicked() {
                        self.tools.vp.zoom(1.25);
                        self.tools.vp.clamp_scroll_y(self.ui.last_viewport_height);
                    }
                    ui.separator();

                    ui.toggle_value(&mut self.ui.mobile_edit_bar_open, "Quick Edit")
                        .on_hover_text("Toggle quick edit, nudge & duration buttons");
                    let insp_resp =
                        ui.toggle_value(&mut self.ui.mobile_inspector_open, "Inspector");
                    paint_tutorial_highlight(
                        ui,
                        insp_resp.rect,
                        tutorial_step == Some(3) && !self.dialogs.tutorial.step4_compress_done,
                    );
                });
                return;
            }

            ui.horizontal_wrapped(|ui| {
                if ui.button("New").clicked() {
                    self.dialogs.new_song.open_with(&self.settings);
                }
                let open_resp = ui.button("Open");
                paint_tutorial_highlight(
                    ui,
                    open_resp.rect,
                    tutorial_step == Some(3) && !self.dialogs.tutorial.step4_open_done,
                );
                if open_resp.clicked() {
                    self.trigger_open_file_dialog(ctx);
                }
                if ui.button("Save").clicked() {
                    self.action_save_gmsu();
                }
                let export_resp = ui.menu_button("Export", |ui| {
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
                paint_tutorial_highlight(
                    ui,
                    export_resp.response.rect,
                    tutorial_step == Some(4) && !self.dialogs.tutorial.step5_export_done,
                );
                ui.separator();

                if ui
                    .add_enabled(!self.sel.undo_stack.is_empty(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(!self.sel.redo_stack.is_empty(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();

                let is_gmsu = self.tools.vp.view_mode == SequencerViewMode::Gmsu;
                let gmsu_resp = ui.selectable_label(is_gmsu, "GMSU");
                paint_tutorial_highlight(ui, gmsu_resp.rect, tutorial_step == Some(2));
                if gmsu_resp.clicked() && !is_gmsu {
                    self.toggle_view_mode();
                }
                let gmsf_resp = ui.selectable_label(!is_gmsu, "GMSF");
                paint_tutorial_highlight(ui, gmsf_resp.rect, tutorial_step == Some(2));
                if gmsf_resp.clicked() && is_gmsu {
                    self.toggle_view_mode();
                }
                ui.separator();

                if ui
                    .selectable_label(self.tools.tool == StudioTool::Select, "Select [1]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Select);
                }
                let draw_resp =
                    ui.selectable_label(self.tools.tool == StudioTool::Draw, "Draw [2]");
                paint_tutorial_highlight(ui, draw_resp.rect, tutorial_step == Some(0));
                if draw_resp.clicked() {
                    self.set_tool(StudioTool::Draw);
                }
                if ui
                    .selectable_label(self.tools.tool == StudioTool::Range, "Range [3]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Range);
                }
                if ui
                    .selectable_label(self.tools.tool == StudioTool::Erase, "Erase [4]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Erase);
                }
                if ui
                    .selectable_label(self.tools.tool == StudioTool::Pan, "Pan [5]")
                    .clicked()
                {
                    self.set_tool(StudioTool::Pan);
                }
                ui.separator();

                if ui
                    .checkbox(&mut self.tools.snap_to_grid, "Snap [G]")
                    .changed()
                {
                    self.sync_snap_division();
                }
                let prev_snap = self.tools.snap_division.clone();
                egui::ComboBox::from_id_salt("tb_snap_div")
                    .selected_text(&self.tools.snap_division)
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
                            ui.selectable_value(
                                &mut self.tools.snap_division,
                                opt.to_string(),
                                opt,
                            );
                        }
                    });
                if prev_snap != self.tools.snap_division {
                    self.sync_snap_division();
                }

                if ui
                    .checkbox(&mut self.tools.vp.square_grid, "Square Grid")
                    .changed()
                {
                    self.tools.vp.sync_square_grid();
                }
                ui.checkbox(&mut self.tools.audition_on_click, "Hear Clicks");
                ui.separator();

                let playing = self.audio.borrow().is_playing();
                let play_resp = ui.button(if playing { "|| Pause/Stop" } else { "|> Play" });
                paint_tutorial_highlight(ui, play_resp.rect, tutorial_step == Some(1));
                if play_resp.clicked() {
                    self.toggle_playback();
                }
                if ui.button("|> Range").clicked() {
                    self.start_playback(true);
                }
                if ui.button("[] Stop").clicked() {
                    self.stop_playback();
                }
                ui.checkbox(&mut self.playback.loop_playback, "Loop [L]");
                ui.checkbox(&mut self.playback.auto_scroll_playback, "Auto-Scroll");

                ui.separator();
                if ui.button("Zoom -").clicked() {
                    self.tools.vp.zoom(0.80);
                    self.tools.vp.clamp_scroll_y(self.ui.last_viewport_height);
                }
                if ui.button("Zoom +").clicked() {
                    self.tools.vp.zoom(1.25);
                    self.tools.vp.clamp_scroll_y(self.ui.last_viewport_height);
                }
                if ui.button("Sounds...").clicked() {
                    self.trigger_open_sample_zip_dialog(ctx);
                }
                let theme_lbl = match self.tools.vp.theme {
                    ThemeMode::Dark => "Theme: Dark",
                    ThemeMode::Light => "Theme: Light",
                };
                if ui.button(theme_lbl).clicked() {
                    let next = match self.tools.vp.theme {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    self.tools.vp.theme = next;
                    self.settings.ui.theme = match next {
                        ThemeMode::Dark => "dark",
                        ThemeMode::Light => "light",
                    }
                    .to_string();
                    if let Err(e) = save_settings(&self.settings) {
                        self.ui.status_text = e;
                    }
                    apply_theme(ctx, next);
                    self.ui.last_theme_applied = Some(next);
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

    pub(super) fn show_status_bar(
        &mut self,
        ctx: &egui::Context,
        sample_badge: &str,
        sample_has_error: bool,
    ) {
        let is_compact = Self::is_compact_layout(ctx);
        let cols = self.total_project_cols();

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            if is_compact {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if self.ui.busy_api {
                        ui.spinner();
                    }
                    let fits = cols <= self.doc.world_limit;
                    let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                    let ok_col = p.ok_fg;
                    let err_col = ui.visuals().error_fg_color;
                    ui.colored_label(
                        if fits { ok_col } else { err_col },
                        format!("{cols}/{} cols", self.doc.world_limit),
                    );
                    ui.separator();
                    ui.colored_label(ui.visuals().hyperlink_color, sample_badge);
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
                    if self.ui.busy_api {
                        ui.spinner();
                    }
                    ui.add(egui::Label::new(&self.ui.status_text).truncate());
                    ui.separator();

                    let fits = cols <= self.doc.world_limit;
                    let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                    let ok_col = p.ok_fg;
                    let err_col = ui.visuals().error_fg_color;
                    ui.colored_label(
                        if fits { ok_col } else { err_col },
                        if fits {
                            format!("Fits World ({cols}/{})", self.doc.world_limit)
                        } else {
                            format!("Over Limit ({cols}/{})", self.doc.world_limit)
                        },
                    );
                    ui.separator();

                    let accent = ui.visuals().hyperlink_color;
                    ui.colored_label(accent, sample_badge);
                    if sample_has_error && ui.small_button("Retry Audio").clicked() {
                        spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                    }
                    ui.separator();

                    let fps_clamped = self.ui.telemetry_fps.clamp(0.0, 999.0).round() as u32;
                    let hud_lbl = egui::RichText::new(format!(
                        "GPU: {} ({fps_clamped:>3} FPS)",
                        self.ui.short_adapter
                    ))
                    .monospace();
                    if ui.small_button(hud_lbl).clicked() {
                        self.tools.vp.show_gpu_hud = !self.tools.vp.show_gpu_hud;
                        self.tools.render_cache = None;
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

                let fps_clamped = self.ui.telemetry_fps.clamp(0.0, 999.0).round() as u32;
                let hud_lbl = egui::RichText::new(format!(
                    "GPU: {} ({fps_clamped:>3} FPS)",
                    self.ui.short_adapter
                ))
                .monospace();
                if ui.small_button(hud_lbl).clicked() {
                    self.tools.vp.show_gpu_hud = !self.tools.vp.show_gpu_hud;
                    self.tools.render_cache = None;
                }
                ui.separator();

                if sample_has_error && ui.small_button("Retry Audio").clicked() {
                    spawn_load_default_sample_bank(self.audio.clone(), Some(ctx.clone()));
                }
                let accent = ui.visuals().hyperlink_color;
                ui.add(
                    egui::Label::new(egui::RichText::new(sample_badge).color(accent)).truncate(),
                );
                ui.separator();

                let fits = cols <= self.doc.world_limit;
                let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
                let ok_col = p.ok_fg;
                let err_col = ui.visuals().error_fg_color;
                ui.colored_label(
                    if fits { ok_col } else { err_col },
                    if fits {
                        format!("Fits World ({cols}/{})", self.doc.world_limit)
                    } else {
                        format!("Over Limit ({cols}/{})", self.doc.world_limit)
                    },
                );
                ui.separator();

                let left_w = ui.available_width().max(40.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, ui.available_height()),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if self.ui.busy_api {
                            ui.spinner();
                        }
                        ui.add(egui::Label::new(&self.ui.status_text).truncate());
                    },
                );
            });
        });
    }
}
