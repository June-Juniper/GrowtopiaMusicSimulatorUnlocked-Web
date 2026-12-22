//! Top-level MIDI Import Studio modal shell (header, split body, footer).

use std::cell::RefCell;
use std::rc::Rc;

use egui::{RichText, Ui, Vec2};
use gms_audio::render::SliceRenderOptions;
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::gmsu::GMSUProject;
use gms_renderer::theme::hex;

use super::audition::resolve_slice_audition_start_tick;
use super::ui_inspector::show_import_inspector_column;
use super::ui_preview::show_import_viewport_column;
use super::MidiImportState;
use crate::api::ApiClient;
use crate::import_presets::{is_builtin_import_preset_name, MIDI_IMPORT_PRESETS};
use crate::ui_widgets::{clamp_window_size, truncate_window_title};
use crate::web_audio::WebAudioEngine;

/// Renders the `MidiImportDialog` modal and returns `Some((filename, GMSUProject))` when imported.
pub fn show_midi_import_dialog(
    ctx: &egui::Context,
    state: &mut MidiImportState,
    api: &ApiClient,
    audio: &Rc<RefCell<WebAudioEngine>>,
) -> Option<(String, GMSUProject)> {
    if !state.open {
        return None;
    }

    state.process_inbox(api, ctx);

    let mut imported: Option<(String, GMSUProject)> = None;
    let mut should_close = false;
    let mut trigger_stage = false;
    let mut immediate_stage = false;

    let screen = ctx.screen_rect();
    let stacked_mobile = screen.width() < 740.0 || screen.height() < 500.0;
    let ideal_w = if stacked_mobile {
        screen.width()
    } else {
        (screen.width() * 0.78).min(1020.0)
    };
    let ideal_h = if stacked_mobile {
        screen.height()
    } else {
        (screen.height() * 0.78).min(640.0)
    };
    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, ideal_w, ideal_h);

    let mut open_flag = state.open;
    let raw_title = if stacked_mobile {
        format!("MIDI Import — {}", state.filename)
    } else {
        format!("MIDI Import Studio — {}", state.filename)
    };
    let window_title = truncate_window_title(&raw_title, max_w);
    egui::Window::new(window_title)
        .id(egui::Id::new("gmsu_midi_import_studio_modal"))
        .open(&mut open_flag)
        .collapsible(false)
        .resizable(true)
        .constrain(true)
        .default_size([win_w, win_h])
        .min_size([260.0_f32.min(max_w), 160.0_f32.min(max_h)])
        .max_size([max_w, max_h])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width((max_w - 16.0).max(1.0));
            ui.set_max_height((max_h - 36.0).max(1.0));

            show_modal_header(ctx, ui, state, stacked_mobile, &mut trigger_stage);
            ui.separator();
            show_modal_body(ui, state, audio, stacked_mobile, win_w, &mut trigger_stage);
            ui.separator();
            show_modal_footer(
                ui,
                state,
                audio,
                stacked_mobile,
                &mut imported,
                &mut should_close,
                &mut immediate_stage,
            );
        });

    if !open_flag || should_close {
        state.bump_stage_generation();
        audio.borrow_mut().stop();
        state.runtime.auditioning_slice = false;
        state.open = false;
    } else if immediate_stage {
        state.trigger_immediate_stage(api, ctx);
    } else if trigger_stage {
        state.trigger_debounced_stage(api, ctx);
    }

    imported
}

fn show_modal_header(
    ctx: &egui::Context,
    ui: &mut Ui,
    state: &mut MidiImportState,
    stacked_mobile: bool,
    trigger_stage: &mut bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Import Preset:").strong());
        let is_modified = state.is_preset_modified();
        let effective_default = state
            .presets
            .custom_presets
            .effective_default_name()
            .to_string();
        let selected_label = if is_modified {
            format!("{} *", state.presets.preset_name)
        } else {
            state.presets.preset_name.clone()
        };
        let preset_cb_w = if stacked_mobile {
            ui.available_width().clamp(110.0, 220.0)
        } else {
            ui.available_width().clamp(140.0, 270.0)
        };
        egui::ComboBox::from_id_salt("midi_import_preset")
            .selected_text(selected_label)
            .width(preset_cb_w)
            .truncate()
            .show_ui(ui, |ui| {
                for p in &MIDI_IMPORT_PRESETS {
                    let label = if effective_default.eq_ignore_ascii_case(p.name) {
                        format!("{} [Default]", p.name)
                    } else {
                        p.name.to_string()
                    };
                    let is_selected = state.presets.preset_name == p.name;
                    if ui.selectable_label(is_selected, label).clicked()
                        && (!is_selected || is_modified)
                    {
                        state.apply_preset(p, false);
                        state.presets.preset_feedback = None;
                        *trigger_stage = true;
                    }
                }
                if !state.presets.custom_presets.presets.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Custom Presets").small().weak());
                    let custom_list = state.presets.custom_presets.presets.clone();
                    for cp in &custom_list {
                        let label = if effective_default.eq_ignore_ascii_case(&cp.name) {
                            format!("{} [Default]", cp.name)
                        } else {
                            cp.name.clone()
                        };
                        let is_selected = state.presets.preset_name.eq_ignore_ascii_case(&cp.name);
                        if ui.selectable_label(is_selected, label).clicked()
                            && (!is_selected || is_modified)
                        {
                            state.apply_custom_preset(cp, false);
                            state.presets.preset_feedback = None;
                            *trigger_stage = true;
                        }
                    }
                }
            });

        let is_custom_selected = !is_builtin_import_preset_name(&state.presets.preset_name)
            && state
                .presets
                .custom_presets
                .find(&state.presets.preset_name)
                .is_some();
        let is_already_default = effective_default.eq_ignore_ascii_case(&state.presets.preset_name);
        let can_export = !state.presets.custom_presets.presets.is_empty()
            || state.presets.custom_presets.default_preset.is_some();

        if stacked_mobile {
            ui.menu_button("Presets...", |ui| {
                if ui.button("Save Current...").clicked() {
                    state.presets.save_preset_open = true;
                    state.presets.save_preset_name = if is_custom_selected {
                        state.presets.preset_name.clone()
                    } else {
                        String::new()
                    };
                    ui.close_menu();
                }
                if ui
                    .add_enabled(!is_already_default, egui::Button::new("Set as Default"))
                    .clicked()
                {
                    if let Err(err) = state.pin_selected_as_default() {
                        state.presets.preset_feedback = Some((true, err));
                    }
                    ui.close_menu();
                }
                if ui
                    .add_enabled(is_custom_selected, egui::Button::new("Delete Selected"))
                    .clicked()
                {
                    if state.delete_selected_custom_preset() {
                        *trigger_stage = true;
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Import JSON...").clicked() {
                    state.open_import_presets_picker(ctx);
                    ui.close_menu();
                }
                if ui
                    .add_enabled(can_export, egui::Button::new("Export JSON..."))
                    .clicked()
                {
                    state.export_custom_presets_json();
                    ui.close_menu();
                }
            });
        } else {
            if ui
                .button("Save...")
                .on_hover_text("Save current import settings as a custom preset")
                .clicked()
            {
                state.presets.save_preset_open = !state.presets.save_preset_open;
                if state.presets.save_preset_open {
                    state.presets.save_preset_name = if is_custom_selected {
                        state.presets.preset_name.clone()
                    } else {
                        String::new()
                    };
                }
            }
            if ui
                .add_enabled(is_custom_selected, egui::Button::new("Delete"))
                .on_hover_text("Delete the currently selected custom preset")
                .clicked()
                && state.delete_selected_custom_preset()
            {
                *trigger_stage = true;
            }
            if ui
                .add_enabled(!is_already_default, egui::Button::new("Set Default"))
                .on_hover_text(
                    "Use the selected preset automatically when opening MIDI Import Studio",
                )
                .clicked()
            {
                if let Err(err) = state.pin_selected_as_default() {
                    state.presets.preset_feedback = Some((true, err));
                }
            }
            if ui
                .button("Import JSON")
                .on_hover_text("Import custom presets from a JSON file")
                .clicked()
            {
                state.open_import_presets_picker(ctx);
            }
            if ui
                .add_enabled(can_export, egui::Button::new("Export JSON"))
                .on_hover_text("Export custom presets and default choice to a JSON file")
                .clicked()
            {
                state.export_custom_presets_json();
            }
        }

        if ui
            .checkbox(&mut state.routing.prefer_sideband, "GMSF Sideband")
            .changed()
        {
            *trigger_stage = true;
        }
        if ui
            .checkbox(&mut state.routing.fold_octave, "2-Octave Fold")
            .changed()
        {
            *trigger_stage = true;
        }
        if ui
            .checkbox(&mut state.routing.legacy_drums, "Legacy Drums")
            .changed()
        {
            *trigger_stage = true;
        }
        if ui
            .checkbox(&mut state.routing.smart_synths, "Smart Synths")
            .changed()
        {
            *trigger_stage = true;
        }
        if ui
            .checkbox(&mut state.routing.smart_drums, "Smart Drums")
            .changed()
        {
            *trigger_stage = true;
        }
        if ui
            .checkbox(&mut state.routing.global_base_midi_auto, "Auto BaseMIDI")
            .changed()
        {
            *trigger_stage = true;
        }
        if !state.routing.global_base_midi_auto
            && ui
                .add(
                    egui::DragValue::new(&mut state.routing.global_base_midi_val)
                        .range(0..=127)
                        .prefix("Root "),
                )
                .changed()
        {
            *trigger_stage = true;
        }
    });

    if state.presets.save_preset_open {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Save Preset As:").small().strong());
            let name_w = if stacked_mobile {
                (ui.available_width() - 120.0).clamp(110.0, 190.0)
            } else {
                190.0
            };
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.presets.save_preset_name)
                    .desired_width(name_w)
                    .hint_text("My Custom Preset"),
            );
            let submitted = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if submitted || ui.button("Save").clicked() {
                let name = state.presets.save_preset_name.clone();
                if let Err(err) = state.save_current_as_custom_preset(name) {
                    state.presets.preset_feedback = Some((true, err));
                }
            }
            if ui.button("Cancel").clicked() {
                state.presets.save_preset_open = false;
            }
        });
    }

    if let Some((is_err, msg)) = state.presets.preset_feedback.clone() {
        ui.horizontal_wrapped(|ui| {
            let color = if is_err {
                hex("#f87171")
            } else {
                hex("#4ade80")
            };
            ui.label(RichText::new(msg).small().color(color));
            if ui.small_button("x").clicked() {
                state.presets.preset_feedback = None;
            }
        });
    }
}

fn show_modal_body(
    ui: &mut Ui,
    state: &mut MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
    stacked_mobile: bool,
    win_w: f32,
    trigger_stage: &mut bool,
) {
    let footer_reserve = if stacked_mobile { 78.0 } else { 46.0 };
    let body_h = (ui.available_height() - footer_reserve).max(40.0);
    let total_w = ui.available_width().min(win_w - 16.0).max(1.0);

    if stacked_mobile {
        egui::ScrollArea::vertical()
            .max_height(body_h)
            .show(ui, |ui| {
                let vp_w = ui.available_width().max(1.0);
                show_import_viewport_column(ui, state, audio, vp_w, 340.0);
                ui.separator();
                show_import_inspector_column(ui, state, trigger_stage, false);
            });
    } else {
        let insp_w = (total_w * 0.34)
            .clamp(220.0, 360.0)
            .min((total_w * 0.42).max(160.0));
        let vp_w = (total_w - insp_w - 14.0).max(200.0);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(vp_w, body_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    show_import_viewport_column(ui, state, audio, vp_w, body_h);
                },
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(insp_w, body_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    show_import_inspector_column(ui, state, trigger_stage, true);
                },
            );
        });
    }
}

fn show_modal_footer(
    ui: &mut Ui,
    state: &mut MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
    stacked_mobile: bool,
    imported: &mut Option<(String, GMSUProject)>,
    should_close: &mut bool,
    immediate_stage: &mut bool,
) {
    let render_status = |ui: &mut Ui, state: &MidiImportState| {
        if let Some(err) = &state.runtime.error_text {
            ui.add(egui::Label::new(RichText::new(err).color(ui.visuals().error_fg_color)).wrap());
        } else {
            ui.add(
                egui::Label::new(
                    RichText::new(&state.runtime.status_text).color(ui.visuals().hyperlink_color),
                )
                .wrap(),
            );
        }
    };

    let render_audition_btn = |ui: &mut Ui, state: &mut MidiImportState| {
        if state.runtime.auditioning_slice && !audio.borrow().is_playing() {
            state.runtime.auditioning_slice = false;
        }
        let is_playing = audio.borrow().is_playing() && state.runtime.auditioning_slice;
        if is_playing {
            if ui.button("[] Stop Slice").clicked() {
                audio.borrow_mut().stop();
                state.runtime.auditioning_slice = false;
            }
        } else if ui
            .add_enabled(
                state.preview.staged_project.is_some(),
                egui::Button::new("|> Audition 4-Bar Slice"),
            )
            .clicked()
        {
            if let Some(ref proj) = state.preview.staged_project {
                let st = resolve_project_step_ticks(proj, None).max(1);
                let start_tick =
                    resolve_slice_audition_start_tick(proj, state.runtime.viewport_col_start, st);
                let ppqn = (proj.ppqn as u32).max(24);
                let four_bars_ticks = ppqn.saturating_mul(16);
                let bpm = (proj.bpm as f64).clamp(1.0, 1000.0);
                let ticks_per_sec = (bpm / 60.0) * ppqn as f64;
                let max_20s_ticks = (ticks_per_sec * 20.0).floor().max(1.0) as u32;
                let capped_ticks = four_bars_ticks.min(max_20s_ticks).max(1);
                let opts = SliceRenderOptions {
                    start_tick,
                    duration_ticks: Some(capped_ticks),
                    step_ticks: Some(st),
                    ..Default::default()
                };
                let mut eng = audio.borrow_mut();
                eng.resume_on_gesture();
                match eng.audition_gmsu_slice(proj, opts, true) {
                    Ok(slice) => {
                        state.runtime.auditioning_slice = true;
                        state.runtime.status_text = format!(
                            "Auditioning 4-bar slice from step {} ({:.2}s, {} notes)",
                            state.runtime.viewport_col_start + 1,
                            slice.duration_seconds,
                            slice.events_count
                        );
                    }
                    Err(e) => {
                        state.runtime.status_text = format!("Slice audition: {e}");
                    }
                }
            }
        }
    };

    let can_stage = state.runtime.analyze_succeeded && !state.runtime.is_analyzing;
    if stacked_mobile || ui.available_width() < 760.0 {
        render_status(ui, state);
        ui.horizontal_wrapped(|ui| {
            render_audition_btn(ui, state);
            if ui
                .add_enabled(can_stage, egui::Button::new("Stage Now"))
                .clicked()
            {
                *immediate_stage = true;
            }
            if ui.button("Cancel").clicked() {
                *should_close = true;
            }
            let can_import = state.preview.staged_project.is_some() && !state.runtime.is_analyzing;
            if ui
                .add_enabled(
                    can_import,
                    egui::Button::new(RichText::new("Import Into Studio").strong()),
                )
                .clicked()
            {
                if let Some(proj) = state.preview.staged_project.clone() {
                    *imported = Some((state.filename.clone(), proj));
                    *should_close = true;
                }
            }
        });
    } else {
        ui.horizontal(|ui| {
            render_status(ui, state);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_import =
                    state.preview.staged_project.is_some() && !state.runtime.is_analyzing;
                if ui
                    .add_enabled(
                        can_import,
                        egui::Button::new(RichText::new("Import Into Studio").strong()),
                    )
                    .clicked()
                {
                    if let Some(proj) = state.preview.staged_project.clone() {
                        *imported = Some((state.filename.clone(), proj));
                        *should_close = true;
                    }
                }

                if ui.button("Cancel").clicked() {
                    *should_close = true;
                }

                if ui
                    .add_enabled(can_stage, egui::Button::new("Stage Now"))
                    .clicked()
                {
                    *immediate_stage = true;
                }

                render_audition_btn(ui, state);
            });
        });
    }
}
