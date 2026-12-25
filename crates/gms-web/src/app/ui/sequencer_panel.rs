//! Central GPU sequencer panel: palette strip, quick-edit bar, WGPU canvas, and scrub slider.

use egui::{Color32, CornerRadius, RichText, Sense, Vec2};
use gms_core_public::registry::{DRUM_NAMES, GT_ROW_NOTE_LETTERS, ID_BLANK, ID_EMPTY};
use gms_core_public::vol_pct_to_midi_vel;
use gms_renderer::sequencer::{note_instrument_key, SequencerViewMode, SequencerWgpuCallback};
use gms_renderer::theme::{instrument_color, ThemeMode};

use crate::ui_widgets::dropdown_menu_button;

use super::super::transforms::format_note_label;
use super::super::GmsWebStudioApp;

impl GmsWebStudioApp {
    fn show_palette_strip(&mut self, ui: &mut egui::Ui, is_narrow: bool) {
        if !is_narrow {
            ui.label("Instrument:");
        }
        let swatch_col = instrument_color(note_instrument_key(self.tools.active_note_id));
        let (swatch_rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
        ui.painter()
            .rect_filled(swatch_rect, CornerRadius::same(2), swatch_col);

        let cur_label = format_note_label(self.tools.active_note_id);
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
                        &mut self.tools.active_note_id,
                        nid,
                        format_note_label(nid),
                    );
                }
            });
    }

    fn show_draw_dropdown(&mut self, ui: &mut egui::Ui, is_narrow: bool) {
        let short_dur = self
            .tools
            .draw_dur_preset
            .split(" (")
            .next()
            .unwrap_or(&self.tools.draw_dur_preset);
        let note_btn_lbl = if is_narrow {
            format!("Note {}%", self.tools.draw_vol_pct)
        } else {
            format!("Note ({}% | {})", self.tools.draw_vol_pct, short_dur)
        };
        dropdown_menu_button(ui, &note_btn_lbl, |ui| {
            ui.label(RichText::new("Note Volume").strong());
            ui.horizontal(|ui| {
                ui.label("Vol%:");
                ui.add(egui::DragValue::new(&mut self.tools.draw_vol_pct).range(1..=100));
                if ui
                    .button("Apply Vol")
                    .on_hover_text("Apply volume to selected notes")
                    .clicked()
                {
                    let targets = self.active_selection_indices();
                    if !targets.is_empty() {
                        self.push_undo();
                        let v = self.tools.draw_vol_pct.clamp(1, 100);
                        let raw_vel = vol_pct_to_midi_vel(v);
                        for i in targets {
                            if let Some(ev) = self.doc.project.events.get_mut(i) {
                                ev.vol_pct = v;
                                ev.raw_eff_vel = raw_vel;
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
                    egui::DragValue::new(&mut self.tools.vp.draw_duration_ticks).range(1..=99999),
                );
                if ui
                    .button("Apply Len")
                    .on_hover_text("Apply duration to selected notes")
                    .clicked()
                {
                    let targets = self.active_selection_indices();
                    if !targets.is_empty() {
                        self.push_undo();
                        let d = self.tools.vp.draw_duration_ticks.max(1);
                        for i in targets {
                            if let Some(ev) = self.doc.project.events.get_mut(i) {
                                ev.duration_ticks = d;
                            }
                        }
                        self.mark_project_mutated();
                        self.sync_selected_inspector();
                    }
                }
            });

            let prev_dp = self.tools.draw_dur_preset.clone();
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
                            &mut self.tools.draw_dur_preset,
                            (*opt).to_string(),
                            *opt,
                        );
                        if idx % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
            if prev_dp != self.tools.draw_dur_preset {
                self.sync_draw_duration_preset();
            }
        });
    }

    fn show_edit_chords_dropdown(&mut self, ui: &mut egui::Ui, is_narrow: bool) {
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
    }

    fn show_length_pages_dropdown(
        &mut self,
        ui: &mut egui::Ui,
        is_narrow: bool,
        total_cols: u32,
        step_col: Color32,
    ) {
        let song_btn_lbl = if is_narrow {
            format!("Song ({})", total_cols)
        } else {
            format!("Song & View ({})", total_cols)
        };
        dropdown_menu_button(ui, &song_btn_lbl, |ui| {
            ui.label(RichText::new("Song Length").strong());
            ui.horizontal(|ui| {
                ui.label("Cols:");
                ui.add(egui::DragValue::new(&mut self.note_panel.ui_total_cols).range(1..=10000));
                if ui.button("Apply").clicked() {
                    self.action_set_total_columns(self.note_panel.ui_total_cols);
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
            ui.checkbox(&mut self.tools.vp.page_mode_100, "100-Step Pages");
            ui.horizontal(|ui| {
                if ui.button("<<").clicked() {
                    self.action_switch_page(-1);
                }
                let (p0, p1) = self.tools.vp.page_col_bounds();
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
                    self.tools.vp.square_grid = false;
                    self.tools
                        .vp
                        .fit_100_page_width(self.ui.last_viewport_width.max(200.0));
                    ui.close_menu();
                }
                if ui
                    .button("1:1")
                    .on_hover_text("Reset zoom to 1:1 square grid")
                    .clicked()
                {
                    self.tools.vp.row_height = 28.0;
                    self.tools.vp.square_grid = true;
                    self.tools.vp.sync_square_grid();
                    self.tools.vp.clamp_scroll_y(self.ui.last_viewport_height);
                    ui.close_menu();
                }
            });
        });
    }

    fn show_quick_edit_bar(&mut self, ui: &mut egui::Ui) {
        if ui
            .button("Del")
            .on_hover_text("Delete selected [Del]")
            .clicked()
        {
            self.action_smart_delete();
        }
        if ui.button("Copy").on_hover_text("Copy [Ctrl+C]").clicked() {
            self.action_copy();
        }
        if ui.button("Paste").on_hover_text("Paste [Ctrl+V]").clicked() {
            self.action_paste();
        }
        if ui
            .button("Dup")
            .on_hover_text("Duplicate [Ctrl+D]")
            .clicked()
        {
            self.action_duplicate();
        }
        ui.separator();
        if ui.button("< Step").clicked() {
            self.action_nudge_horizontal(-1, false);
        }
        if ui.button("Step >").clicked() {
            self.action_nudge_horizontal(1, false);
        }
        if ui.button("Row Up").clicked() {
            self.action_nudge_vertical(-1);
        }
        if ui.button("Row Dn").clicked() {
            self.action_nudge_vertical(1);
        }
        ui.separator();
        if ui.button("-Shorter").clicked() {
            self.action_adjust_duration(-1, false);
        }
        if ui.button("+Longer").clicked() {
            self.action_adjust_duration(1, false);
        }
    }

    fn show_sequencer_canvas_and_scrub(
        &mut self,
        ui: &mut egui::Ui,
        is_compact: bool,
        target_format: egui_wgpu::wgpu::TextureFormat,
    ) {
        let scrollbar_h = if is_compact { 26.0 } else { 22.0 };
        let avail_w = ui.available_width().max(1.0);
        let avail_h = (ui.available_height() - scrollbar_h - 4.0).max(1.0);

        let (vp_rect, vp_response) =
            ui.allocate_exact_size(Vec2::new(avail_w, avail_h), Sense::click_and_drag());
        self.ui.last_viewport_width = vp_rect.width();
        self.ui.last_viewport_height = vp_rect.height();
        self.tools.vp.clamp_scroll_y(vp_rect.height());

        self.handle_viewport_input(vp_rect, &vp_response, ui);

        let render_data = self.build_render_data();
        let shape = SequencerWgpuCallback::paint_shape(
            vp_rect,
            target_format,
            self.tools.vp.clone(),
            render_data,
        );
        ui.painter().add(shape);

        // Horizontal Scroll Scrub Bar
        let st = self.active_step_ticks().max(1);
        let total_cols = self.total_project_cols();
        let max_units = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => (total_cols.saturating_add(16)) as f32 * st as f32,
            SequencerViewMode::Gmsf => (total_cols.saturating_add(16)) as f32,
        };
        ui.horizontal(|ui| {
            ui.label("Scroll:");
            let step_speed = match self.tools.vp.view_mode {
                SequencerViewMode::Gmsu => st as f32,
                SequencerViewMode::Gmsf => 1.0,
            };
            ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
            ui.add(
                egui::Slider::new(&mut self.tools.vp.scroll_x_units, 0.0..=max_units)
                    .step_by(step_speed as f64)
                    .show_value(false),
            );
        });
    }

    pub(in super::super) fn show_central_sequencer(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
    ) {
        let target_format = frame
            .wgpu_render_state()
            .map(|rs| rs.target_format)
            .unwrap_or(egui_wgpu::wgpu::TextureFormat::Bgra8UnormSrgb);

        let screen = ctx.screen_rect();
        let is_compact = Self::is_compact_layout(ctx);
        let is_narrow = screen.width() < 600.0;
        self.tools.vp.sidebar_width = if is_narrow {
            82.0
        } else {
            gms_renderer::sequencer::DEFAULT_SIDEBAR_WIDTH
        };
        self.tools.vp.header_height = if screen.height() < 500.0 {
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

            // Compact Palette + Categorized Dropdowns + Spammed Quick Controls
            ui.horizontal_wrapped(|ui| {
                self.show_palette_strip(ui, is_narrow);
                ui.separator();
                self.show_draw_dropdown(ui, is_narrow);
                self.show_edit_chords_dropdown(ui, is_narrow);
                self.show_length_pages_dropdown(ui, is_narrow, total_cols, step_col);

                // Inline page navigation when 100-Step Pages is enabled (desktop & mobile)
                if self.tools.vp.page_mode_100 {
                    ui.separator();
                    if ui.button("<<").clicked() {
                        self.action_switch_page(-1);
                    }
                    let (p0, p1) = self.tools.vp.page_col_bounds();
                    ui.colored_label(step_col, format!("{}..{}", p0 + 1, p1));
                    if ui.button(">>").clicked() {
                        self.action_switch_page(1);
                    }
                }

                // Inline spammed quick-edit / nudge / duration controls on desktop
                if !is_compact {
                    ui.separator();
                    self.show_quick_edit_bar(ui);

                    let cursor_txt = match (self.tools.vp.hover_row, self.tools.vp.hover_col) {
                        (Some(r), Some(c)) => {
                            let note_l =
                                GT_ROW_NOTE_LETTERS.get(r as usize).copied().unwrap_or("?");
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
                    let s0 = (self.sel.range_start_tick / st) + 1;
                    let s1 = self.sel.range_end_tick.div_ceil(st).max(s0);
                    let range_col = p.compact_fg;
                    let range_txt = format!(
                        "Range: [{}..{}]t (Steps {}..{})",
                        self.sel.range_start_tick, self.sel.range_end_tick, s0, s1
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
            if is_compact && self.ui.mobile_edit_bar_open {
                ui.horizontal_wrapped(|ui| {
                    self.show_quick_edit_bar(ui);
                });
            }

            ui.separator();

            self.show_sequencer_canvas_and_scrub(ui, is_compact, target_format);
        });
    }
}
