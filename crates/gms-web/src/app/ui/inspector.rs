//! Right-hand 4-tab workstation notebook (and mobile floating Inspector drawer).

use egui::{RichText, Vec2};
use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::registry::{
    default_base_midi_map, note_id_to_instrument_key, GT_REGISTRY, ID_AUDIO_GEAR, ID_REPEAT_END,
    ID_REPEAT_START, INSTRUMENT_KEYS, MAX_GEAR_SLOTS, STAFF_ROWS,
};
use gms_core_public::vol_pct_to_midi_vel;
use gms_renderer::theme::ThemeMode;

use crate::api::BundleAction;

use super::super::transforms::{
    apply_song_settings_to_project, format_gear_row_label, format_gear_slot_label,
};
use super::super::{GmsWebStudioApp, RightTab};

impl GmsWebStudioApp {
    pub(super) fn show_notebook_tabs_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.ui.right_tab, RightTab::NoteAndSong, "Note & Song");
            ui.selectable_value(
                &mut self.ui.right_tab,
                RightTab::TransposeAndGear,
                "Transpose & Audio Gear",
            );
            ui.selectable_value(
                &mut self.ui.right_tab,
                RightTab::TimingAndGrid,
                "Timing & Sheet Grid",
            );
            let compress_resp = ui.selectable_value(
                &mut self.ui.right_tab,
                RightTab::CompressSheet,
                "Compress Sheet",
            );
            super::paint_tutorial_highlight(
                ui,
                compress_resp.rect,
                self.dialogs.tutorial.active_step() == Some(3)
                    && !self.dialogs.tutorial.step4_compress_done,
            );
        });
        ui.separator();

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.ui.right_tab {
                RightTab::NoteAndSong => self.show_tab_note_and_song(ui),
                RightTab::TransposeAndGear => self.show_tab_transpose_and_gear(ui),
                RightTab::TimingAndGrid => self.show_tab_timing_and_grid(ui),
                RightTab::CompressSheet => self.show_tab_compress_sheet(ui),
            });
    }

    pub(in super::super) fn show_right_notebook(&mut self, ctx: &egui::Context) {
        if Self::is_compact_layout(ctx) {
            if !self.ui.mobile_inspector_open {
                return;
            }
            let screen = ctx.screen_rect();
            let max_w = (screen.width() - 16.0).max(1.0);
            let max_h = (screen.height() - 16.0).max(1.0);
            let win_w = max_w.min(460.0);
            let win_h = max_h.min(620.0);
            let mut open = self.ui.mobile_inspector_open;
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
                self.ui.mobile_inspector_open = false;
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

    pub(super) fn show_tab_note_and_song(&mut self, ui: &mut egui::Ui) {
        let narrow_inspector = ui.available_width() < 360.0;
        ui.group(|ui| {
            ui.label(RichText::new("Song Settings").strong());
            egui::Grid::new("song_settings_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Tempo (BPM):");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ui_bpm).range(1..=1000));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("PPQN:");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ui_ppqn).range(24..=1920));
                    ui.end_row();

                    ui.label("Vel Tol %:");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ui_vel_tol).range(0..=50));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Song Steps:");
                    ui.add(
                        egui::DragValue::new(&mut self.note_panel.ui_total_cols).range(1..=10000),
                    );
                    ui.end_row();
                });
            ui.checkbox(
                &mut self.note_panel.ui_fold_oct,
                "Fit Notes to 2-Octave Range",
            );
            ui.checkbox(
                &mut self.note_panel.ui_legacy_drums,
                "Classic Inverted Drum Rows [13..7]",
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Apply Song Settings").clicked() {
                    self.push_undo();
                    let old_bpm = self.doc.project.bpm;
                    let old_ppqn = self.doc.project.ppqn.max(1);
                    let new_bpm = self.note_panel.ui_bpm.clamp(1, 1000);
                    let new_ppqn = self.note_panel.ui_ppqn.clamp(24, 1920);
                    if (new_bpm != old_bpm || new_ppqn != old_ppqn)
                        && (self.audio.borrow().is_playing()
                            || self.tools.vp.playhead_unit.is_some())
                    {
                        self.stop_playback();
                    }
                    apply_song_settings_to_project(
                        &mut self.doc.project,
                        new_bpm,
                        new_ppqn,
                        self.note_panel.ui_vel_tol,
                        self.note_panel.ui_fold_oct,
                        self.note_panel.ui_legacy_drums,
                        &mut self.sel.range_start_tick,
                        &mut self.sel.range_end_tick,
                        &mut self.compact5.c5_pinned_ranges,
                        &mut self.timing_panel.q_step_ticks,
                        &mut self.tools.vp,
                    );
                    let st = self.active_step_ticks();
                    self.doc.project.duration_ticks =
                        self.note_panel.ui_total_cols.max(1).saturating_mul(st);
                    let dropped = self.doc.project.remap_all_pitches("keep");
                    if dropped > 0 {
                        self.sel.selected_idx = None;
                        self.sel.multi_indices.clear();
                    }
                    self.mark_project_mutated();
                    self.sync_selected_inspector();
                    self.sync_snap_division();
                    self.sync_draw_duration_preset();
                    self.ui.status_text = if dropped > 0 {
                        format!(
                            "Updated song settings & remapped notes ({dropped} out-of-range note(s) dropped)."
                        )
                    } else {
                        "Updated song settings & remapped notes.".to_string()
                    };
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
                    ui.add(egui::DragValue::new(&mut self.note_panel.ev_tick).range(0..=9_999_999));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Length (Ticks):");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ev_dur).range(1..=999_999));
                    ui.end_row();

                    ui.label("Inst ID (1..34):");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ev_nid).range(1..=34));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Row (0..13):");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ev_row).range(0..=13));
                    ui.end_row();

                    ui.label("Volume %:");
                    ui.add(egui::DragValue::new(&mut self.note_panel.ev_vol).range(1..=100));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("MIDI (derived):");
                    ui.add_enabled(
                        false,
                        egui::DragValue::new(&mut self.note_panel.ev_midi).range(0..=127),
                    );
                    ui.end_row();
                });

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.sel.selected_idx.is_some(),
                        egui::Button::new("Apply to Selected"),
                    )
                    .clicked()
                {
                    if let Some(idx) = self.sel.selected_idx {
                        self.push_undo();
                        let nid = self.note_panel.ev_nid.clamp(1, 34);
                        let row = self.note_panel.ev_row.min(13);
                        let raw_midi = self
                            .doc
                            .project
                            .compute_raw_midi_for_cell(nid, row as usize);
                        self.note_panel.ev_midi = raw_midi;
                        if let Some(ev) = self.doc.project.events.get_mut(idx) {
                            ev.tick = self.note_panel.ev_tick;
                            ev.duration_ticks = self.note_panel.ev_dur.max(1);
                            ev.note_id = nid;
                            ev.row_y = row;
                            ev.vol_pct = self.note_panel.ev_vol.clamp(1, 100);
                            ev.raw_eff_vel = vol_pct_to_midi_vel(ev.vol_pct);
                            ev.raw_midi = raw_midi;
                            ev.cell_type = if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
                                2
                            } else if nid == ID_AUDIO_GEAR {
                                1
                            } else {
                                0
                            };
                            ev.key = std::borrow::Cow::Borrowed(
                                note_id_to_instrument_key(nid).unwrap_or("other"),
                            );
                        }
                        self.mark_project_mutated();
                        self.ui.status_text = "Updated selected event.".to_string();
                    }
                }
                if ui
                    .add_enabled(
                        self.sel.selected_idx.is_some(),
                        egui::Button::new("Delete Selected"),
                    )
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
                .num_columns(if narrow_inspector { 2 } else { 3 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    for (s, slot) in self
                        .note_panel
                        .gear_slots
                        .iter_mut()
                        .enumerate()
                        .take(MAX_GEAR_SLOTS)
                    {
                        ui.label(format!("Slot {}:", s + 1));
                        let inst_w = if narrow_inspector { 148.0 } else { 130.0 };
                        egui::ComboBox::from_id_salt(format!("gear_slot_inst_cb_{s}"))
                            .selected_text(format_gear_slot_label(slot.0))
                            .width(inst_w)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut slot.0, 0u8, "Empty");
                                for &nid in &GT_REGISTRY.ui_order {
                                    if is_musical_note_id(nid) {
                                        ui.selectable_value(
                                            &mut slot.0,
                                            nid,
                                            format_gear_slot_label(nid),
                                        );
                                    }
                                }
                            });
                        if narrow_inspector {
                            ui.end_row();
                            ui.label("Pitch:");
                        }
                        let slot_active = slot.0 != 0 && is_musical_note_id(slot.0);
                        ui.add_enabled_ui(slot_active, |ui| {
                            egui::ComboBox::from_id_salt(format!("gear_slot_row_cb_{s}"))
                                .selected_text(format_gear_row_label(slot.0, slot.1))
                                .width(82.0)
                                .show_ui(ui, |ui| {
                                    for r in 0u8..(STAFF_ROWS as u8) {
                                        ui.selectable_value(
                                            &mut slot.1,
                                            r,
                                            format_gear_row_label(slot.0, r),
                                        );
                                    }
                                });
                        });
                        ui.end_row();
                    }
                });
            ui.horizontal(|ui| {
                ui.label("Gear Vol %:");
                ui.add(egui::DragValue::new(&mut self.note_panel.gear_vol).range(1..=100));
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.sel.selected_idx.is_some(),
                        egui::Button::new("Save Slots to Selected"),
                    )
                    .clicked()
                {
                    self.action_save_gear_slots();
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
                    egui::TextEdit::multiline(&mut self.doc.project.metadata)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.doc.project_epoch = self.doc.project_epoch.wrapping_add(1);
                self.ui.busy_api = false;
                self.doc.is_dirty = true;
                self.ui.autosave_pending = true;
            }
        });
    }

    pub(super) fn show_tab_transpose_and_gear(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(RichText::new("Pitch Shift & Tuning").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label("Shift (Semitones):");
                ui.add(
                    egui::DragValue::new(&mut self.transpose_panel.transpose_semi).range(-48..=48),
                );
                ui.label("Inst:");
                egui::ComboBox::from_id_salt("tr_inst_key")
                    .selected_text(&self.transpose_panel.transpose_key)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.transpose_panel.transpose_key,
                            "ALL".to_string(),
                            "ALL",
                        );
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(
                                &mut self.transpose_panel.transpose_key,
                                k.to_string(),
                                k,
                            );
                        }
                    });
            });
            ui.checkbox(
                &mut self.transpose_panel.transpose_in_range,
                "Only Shift Notes Inside Selected Range",
            );
            if ui.button("Shift Pitch Now").clicked() {
                self.action_transpose();
            }
            ui.horizontal(|ui| {
                if ui.button("Reset Default Tuning").clicked() {
                    self.push_undo();
                    self.doc.project.base_midi_by_key = default_base_midi_map();
                    let dropped = self.doc.project.remap_all_pitches("default");
                    if dropped > 0 {
                        self.sel.selected_idx = None;
                        self.sel.multi_indices.clear();
                    }
                    self.mark_project_mutated();
                    self.sync_selected_inspector();
                    self.ui.status_text = if dropped > 0 {
                        format!("Reset default tuning ({dropped} out-of-range note(s) dropped).")
                    } else {
                        "Reset default tuning.".to_string()
                    };
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Root MIDI (0..127):");
                ui.add(
                    egui::DragValue::new(&mut self.transpose_panel.manual_base_midi).range(0..=127),
                );
                if ui.button("Set Root Note").clicked() {
                    self.push_undo();
                    let target = self.transpose_panel.manual_base_midi.clamp(0, 127);
                    for k in &INSTRUMENT_KEYS {
                        if self.transpose_panel.transpose_key == "ALL"
                            || *k == self.transpose_panel.transpose_key
                        {
                            self.doc
                                .project
                                .base_midi_by_key
                                .insert((*k).to_string(), target);
                        }
                    }
                    let dropped = self.doc.project.remap_all_pitches("keep");
                    if dropped > 0 {
                        self.sel.selected_idx = None;
                        self.sel.multi_indices.clear();
                    }
                    self.mark_project_mutated();
                    self.sync_selected_inspector();
                    self.ui.status_text = if dropped > 0 {
                        format!(
                            "Set root MIDI to {target} ({dropped} out-of-range note(s) dropped)."
                        )
                    } else {
                        format!("Set root MIDI to {target}.")
                    };
                }
            });
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Swap Instrument").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label("From:");
                egui::ComboBox::from_id_salt("rep_from_inst_cb")
                    .selected_text(&self.transpose_panel.rep_from_key)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.transpose_panel.rep_from_key,
                            "ALL".to_string(),
                            "ALL",
                        );
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(
                                &mut self.transpose_panel.rep_from_key,
                                k.to_string(),
                                k,
                            );
                        }
                    });
                ui.label("To:");
                egui::ComboBox::from_id_salt("rep_to_inst_cb")
                    .selected_text(&self.transpose_panel.rep_to_key)
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(
                                &mut self.transpose_panel.rep_to_key,
                                k.to_string(),
                                k,
                            );
                        }
                    });
                if ui.button("Reassign").clicked() {
                    self.action_reassign_instrument();
                }
            });
            ui.checkbox(&mut self.transpose_panel.rep_remap_pitch, "Remap Pitch to Target Range")
                .on_hover_text(
                    "Re-solve row & accidental from MIDI pitch using the target instrument's root MIDI and Octave Fold setting (matches MIDI Import).",
                );
            ui.checkbox(
                &mut self.transpose_panel.rep_include_gear,
                "Include AudioGear Slots",
            );
            ui.checkbox(
                &mut self.transpose_panel.replace_in_range,
                "Only Swap Notes Inside Selected Range",
            );
        });

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.label(RichText::new("Audio Gear Packing").strong());
            ui.horizontal(|ui| {
                ui.label("Chord Window (Ticks):");
                ui.add(
                    egui::DragValue::new(&mut self.transpose_panel.bundle_win_ticks).range(0..=240),
                );
            });
            if ui.button("Pack into Audio Gear").clicked() {
                self.dispatch_bundle(BundleAction::Bundle, true);
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Unpack Mode:");
                egui::ComboBox::from_id_salt("unbundle_mode_cb")
                    .selected_text(&self.transpose_panel.unbundle_mode)
                    .show_ui(ui, |ui| {
                        for m in ["safe", "unsafe", "strict_safe", "strict_unsafe"] {
                            ui.selectable_value(
                                &mut self.transpose_panel.unbundle_mode,
                                m.to_string(),
                                m,
                            );
                        }
                    });
            });
            ui.checkbox(
                &mut self.transpose_panel.unbundle_lock_inst,
                "Keep Original Instruments When Unpacking",
            );
            if ui.button("Unpack Audio Gear into Single Notes").clicked() {
                self.dispatch_bundle(BundleAction::Unbundle, true);
            }

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Always Pack:");
                egui::ComboBox::from_id_salt("force_key_cb")
                    .selected_text(&self.transpose_panel.force_gear_key)
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(
                                &mut self.transpose_panel.force_gear_key,
                                k.to_string(),
                                k,
                            );
                        }
                    });
                if ui.button("Toggle").clicked() {
                    self.push_undo();
                    if self
                        .doc
                        .project
                        .force_gear_keys
                        .contains(&self.transpose_panel.force_gear_key)
                    {
                        self.doc
                            .project
                            .force_gear_keys
                            .remove(&self.transpose_panel.force_gear_key);
                    } else {
                        self.doc
                            .project
                            .force_gear_keys
                            .insert(self.transpose_panel.force_gear_key.clone());
                    }
                    self.mark_project_mutated();
                }
            });
            if !self.doc.project.force_gear_keys.is_empty() {
                let list: Vec<&str> = self
                    .doc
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
                    .selected_text(&self.transpose_panel.delete_inst_key)
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for &k in &INSTRUMENT_KEYS {
                            ui.selectable_value(
                                &mut self.transpose_panel.delete_inst_key,
                                k.to_string(),
                                k,
                            );
                        }
                    });
                if ui.button("Delete All").clicked() {
                    self.push_undo();
                    let k = self.transpose_panel.delete_inst_key.clone();
                    let before = self.doc.project.events.len();
                    self.doc.project.events.retain(|e| e.key != k);
                    let removed = before - self.doc.project.events.len();
                    self.sel.selected_idx = None;
                    self.sel.multi_indices.clear();
                    self.mark_project_mutated();
                    self.ui.status_text = format!("Deleted {removed} '{k}' note(s).");
                }
            });
            if ui.button("Keep Selected Range (Trim Outside)").clicked()
                && self.sel.range_end_tick > self.sel.range_start_tick
            {
                let (r0, r1) = (self.sel.range_start_tick, self.sel.range_end_tick);
                self.push_undo();
                self.doc
                    .project
                    .events
                    .retain(|e| e.tick >= r0 && e.tick < r1);
                for ev in &mut self.doc.project.events {
                    ev.tick -= r0;
                }
                self.doc.project.duration_ticks = (r1 - r0).max(1);
                self.sel.range_start_tick = 0;
                self.sel.range_end_tick = self.doc.project.duration_ticks;
                self.compact5.c5_pinned_ranges.clear();
                self.sel.selected_idx = None;
                self.sel.multi_indices.clear();
                self.mark_project_mutated();
                self.sync_ui_from_project();
                self.ui.status_text = format!("Trimmed song to range [{r0}..{r1}].");
            }
        });
    }

    pub(super) fn show_tab_timing_and_grid(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(RichText::new("Swing & Human Feel").strong());
            egui::Grid::new("groove_grid")
                .num_columns(2)
                .spacing([10.0, 5.0])
                .show(ui, |ui| {
                    ui.label("Grid Step (0 = Auto):");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.timing_panel.q_step_ticks)
                                .range(0..=19200),
                        )
                        .changed()
                    {
                        self.doc.gmsf_dirty = true;
                        self.tools.render_cache = None;
                        self.sync_snap_division();
                    }
                    ui.end_row();

                    ui.label("Snap Tightness (0..1):");
                    ui.add(
                        egui::DragValue::new(&mut self.timing_panel.q_groove)
                            .speed(0.05)
                            .range(0.0..=1.0),
                    );
                    ui.end_row();

                    ui.label("Swing Feel (0.25..0.75):");
                    ui.add(
                        egui::DragValue::new(&mut self.timing_panel.q_swing)
                            .speed(0.01)
                            .range(0.25..=0.75),
                    );
                    ui.end_row();

                    ui.label("Humanize (+/- Ticks):");
                    ui.add(egui::DragValue::new(&mut self.timing_panel.q_humanize).range(0..=1920));
                    ui.end_row();

                    ui.label("Pattern Seed:");
                    ui.add(egui::DragValue::new(&mut self.timing_panel.q_seed).range(1..=999999));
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
                        self.timing_panel.q_step_ticks =
                            (self.doc.project.ppqn as u32 / div).max(1);
                        self.doc.gmsf_dirty = true;
                        self.tools.render_cache = None;
                        self.sync_snap_division();
                    }
                }
            });

            egui::Grid::new("gmsf_grid_opts")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Snap Direction:");
                    let prev_qmode = self.timing_panel.q_mode.clone();
                    egui::ComboBox::from_id_salt("tab_qmode")
                        .selected_text(&self.timing_panel.q_mode)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.timing_panel.q_mode,
                                "round".to_string(),
                                "round",
                            );
                            ui.selectable_value(
                                &mut self.timing_panel.q_mode,
                                "floor".to_string(),
                                "floor",
                            );
                        });
                    if prev_qmode != self.timing_panel.q_mode {
                        self.doc.gmsf_dirty = true;
                        self.tools.render_cache = None;
                    }
                    ui.end_row();

                    ui.label("Held Notes in Sheet:");
                    let prev_sustain = self.timing_panel.q_sustain_roll.clone();
                    egui::ComboBox::from_id_salt("tab_sustain_roll")
                        .selected_text(&self.timing_panel.q_sustain_roll)
                        .show_ui(ui, |ui| {
                            for opt in [
                                "Off (Onset Only)",
                                "Hold 1 (Flat Sustain)",
                                "Decay 1 (Fade Out)",
                                "Hold 2 (Slow Pulse)",
                            ] {
                                ui.selectable_value(
                                    &mut self.timing_panel.q_sustain_roll,
                                    opt.to_string(),
                                    opt,
                                );
                            }
                        });
                    if prev_sustain != self.timing_panel.q_sustain_roll {
                        self.doc.gmsf_dirty = true;
                        self.tools.render_cache = None;
                    }
                    ui.end_row();
                });

            if ui
                .checkbox(
                    &mut self.timing_panel.q_empty_repeats,
                    "Compress Long Rests Using Repeat Blocks",
                )
                .changed()
            {
                self.doc.gmsf_dirty = true;
                self.tools.render_cache = None;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Compress Rests").clicked() {
                    self.dispatch_bundle(BundleAction::CompressEmptyRepeats, true);
                }
                if ui.button("Refresh 14-Row Sheet Preview").clicked() {
                    self.doc.gmsf_dirty = true;
                    self.tools.render_cache = None;
                }
            });
        });
    }

    pub(super) fn show_tab_compress_sheet(&mut self, ui: &mut egui::Ui) {
        let narrow_inspector = ui.available_width() < 360.0;
        ui.group(|ui| {
            ui.label(RichText::new("Compress Sheet to Fit World (Compact 5.1)").strong());
            egui::Grid::new("c5_grid")
                .num_columns(if narrow_inspector { 2 } else { 4 })
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Target Steps:");
                    ui.add(
                        egui::DragValue::new(&mut self.compact5.c5_target_cols).range(1..=100_000),
                    );
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Passes:");
                    ui.add(egui::DragValue::new(&mut self.compact5.c5_max_passes).range(1..=50));
                    ui.end_row();

                    ui.label("Max Loops:");
                    ui.add(egui::DragValue::new(&mut self.compact5.c5_max_loops).range(0..=64));
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Fine Passes:");
                    ui.add(
                        egui::DragValue::new(&mut self.compact5.c5_max_subpasses).range(1..=16),
                    );
                    ui.end_row();

                    ui.label("Tempo Style:");
                    let prev_tm = self.compact5.c5_tempo_mode.clone();
                    egui::ComboBox::from_id_salt("c5_tm")
                        .selected_text(&self.compact5.c5_tempo_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for tm in ["uniform", "segmented", "elastic"] {
                                ui.selectable_value(
                                    &mut self.compact5.c5_tempo_mode,
                                    tm.to_string(),
                                    tm,
                                );
                            }
                        });
                    if prev_tm != self.compact5.c5_tempo_mode {
                        match self.compact5.c5_tempo_mode.as_str() {
                            "elastic" => {
                                self.compact5.c5_gap_mode = "sliding".to_string();
                                self.compact5.c5_recal_bpm = false;
                                self.compact5.c5_fallback = true;
                            }
                            "segmented" => {
                                self.compact5.c5_gap_mode = "rhythm_safe".to_string();
                                self.compact5.c5_recal_bpm = true;
                                self.compact5.c5_fallback = false;
                            }
                            _ => {
                                self.compact5.c5_gap_mode = "rhythm_safe".to_string();
                                self.compact5.c5_recal_bpm = false;
                                self.compact5.c5_fallback = false;
                            }
                        }
                    }

                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Rest Mode:");
                    egui::ComboBox::from_id_salt("c5_gm")
                        .selected_text(&self.compact5.c5_gap_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for gm in ["rhythm_safe", "sliding", "horizontal"] {
                                ui.selectable_value(
                                    &mut self.compact5.c5_gap_mode,
                                    gm.to_string(),
                                    gm,
                                );
                            }
                        });
                    ui.end_row();

                    ui.label("Priority:");
                    egui::ComboBox::from_id_salt("c5_bm")
                        .selected_text(&self.compact5.c5_balance_mode)
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for bm in ["dynamic", "manual"] {
                                ui.selectable_value(
                                    &mut self.compact5.c5_balance_mode,
                                    bm.to_string(),
                                    bm,
                                );
                            }
                        });
                    if narrow_inspector {
                        ui.end_row();
                    }
                    ui.label("Bias:");
                    ui.add(
                        egui::DragValue::new(&mut self.compact5.c5_balance_bias)
                            .speed(0.05)
                            .range(0.0..=1.0),
                    );
                    ui.end_row();

                    ui.label("World Limit:");
                    ui.add(egui::DragValue::new(&mut self.doc.world_limit).range(1..=100_000));
                    if !narrow_inspector {
                        ui.label("");
                        ui.label("");
                    }
                    ui.end_row();
                });

            ui.checkbox(
                &mut self.compact5.c5_recal_bpm,
                "Adjust Song BPM to Match Compressed Length",
            );
            ui.checkbox(
                &mut self.compact5.c5_fallback,
                "Use Extra Rest Packing if Still Too Long",
            );
            ui.checkbox(
                &mut self.compact5.c5_strict_payoff,
                "Rank by Best Quality Score (Even if Over Limit)",
            );
            ui.checkbox(&mut self.compact5.c5_selected_range_only, "Selected Range Only")
                .on_hover_text(
                    "Compress only the selected timeline range(s); unselected parts of the song remain untouched.",
                );
            if self.compact5.c5_selected_range_only {
                let st = self.active_step_ticks().max(1);
                let range_summary = if !self.compact5.c5_pinned_ranges.is_empty() {
                    let total_cols: u32 = self
                        .compact5
                        .c5_pinned_ranges
                        .iter()
                        .map(|&(a, b)| b.div_ceil(st).saturating_sub(a / st).max(1))
                        .sum();
                    let label = if self.compact5.c5_pinned_ranges.len() == 1 {
                        "range"
                    } else {
                        "ranges"
                    };
                    format!(
                        "Pinned: {} {label} ({total_cols} cols)",
                        self.compact5.c5_pinned_ranges.len()
                    )
                } else if self.sel.range_end_tick > self.sel.range_start_tick {
                    let s0 = (self.sel.range_start_tick / st) + 1;
                    let s1 = self.sel.range_end_tick.div_ceil(st).max(s0);
                    let ncols = s1 - s0 + 1;
                    format!("Cols {s0}..{s1} ({ncols} cols)")
                } else {
                    "No valid range selected (full song fallback)".to_string()
                };
                ui.indent("c5_range_strip", |ui| {
                    ui.small(&range_summary);
                    let has_sel =
                        self.sel.selected_idx.is_some() || !self.sel.multi_indices.is_empty();
                    let cur_pair = (self.sel.range_start_tick, self.sel.range_end_tick);
                    let can_pin = self.sel.range_end_tick > self.sel.range_start_tick
                        && self.compact5.c5_pinned_ranges.len() < 64
                        && !self.compact5.c5_pinned_ranges.contains(&cur_pair);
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
                            self.compact5.c5_pinned_ranges.push(cur_pair);
                        }
                        if !self.compact5.c5_pinned_ranges.is_empty()
                            && ui
                                .button("Clear")
                                .on_hover_text("Clear all pinned ranges")
                                .clicked()
                        {
                            self.push_undo();
                            self.compact5.c5_pinned_ranges.clear();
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
            ui.monospace(&self.compact5.c5_report_text);

            if !self.compact5.c5_leaderboard.is_empty() {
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
                        for (i, row) in self.compact5.c5_leaderboard.iter().enumerate() {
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
}
