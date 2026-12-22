//! Right inspector column: per-track routing/override controls and grid & sustain settings.

use egui::{RichText, Ui};
use gms_core_public::registry::INSTRUMENT_KEYS;

use super::{ImportInspectorTab, MidiImportState};

pub(super) fn show_import_inspector_column(
    ui: &mut Ui,
    state: &mut MidiImportState,
    trigger_stage: &mut bool,
    use_scroll: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(
            &mut state.runtime.inspector_tab,
            ImportInspectorTab::Tracks,
            "Tracks & Instruments",
        );
        ui.selectable_value(
            &mut state.runtime.inspector_tab,
            ImportInspectorTab::GridAndSustain,
            "Grid & Sustain",
        );
    });
    ui.separator();

    let mut render_inner = |ui: &mut Ui| match state.runtime.inspector_tab {
        ImportInspectorTab::Tracks => {
            if show_tracks_inspector(ui, state) {
                *trigger_stage = true;
            }
        }
        ImportInspectorTab::GridAndSustain => {
            if show_grid_inspector(ui, state) {
                *trigger_stage = true;
            }
        }
    };

    if use_scroll {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| render_inner(ui));
    } else {
        render_inner(ui);
    }
}

fn show_tracks_inspector(ui: &mut Ui, state: &mut MidiImportState) -> bool {
    let mut changed = false;

    ui.label(RichText::new("Detected MIDI Tracks").strong());
    if state.tracks.is_empty() {
        ui.label(if state.runtime.is_analyzing {
            "Analyzing MIDI file..."
        } else {
            "No tracks found."
        });
        return false;
    }

    for idx in 0..state.tracks.len() {
        let is_sel = state.selected_track_row == Some(idx);
        let row = &mut state.tracks[idx];
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut row.config.enabled, "").changed() {
                    changed = true;
                }
                if ui.toggle_value(&mut row.muted, "M").changed() {
                    changed = true;
                }
                if ui.toggle_value(&mut row.solo, "S").changed() {
                    changed = true;
                }
                let title = format!(
                    "#{} {} ({} notes, {})",
                    row.analysis.track_idx,
                    row.analysis.track_name,
                    row.analysis.note_count,
                    row.analysis.suggested_role
                );
                if ui.selectable_label(is_sel, title).clicked() {
                    state.selected_track_row = Some(idx);
                }
            });

            if is_sel {
                ui.indent(format!("trk_detail_{idx}"), |ui| {
                    egui::Grid::new(format!("trk_grid_{idx}"))
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label("Instrument:");
                            egui::ComboBox::from_id_salt(format!("trk_inst_{idx}"))
                                .selected_text(&row.config.gt_instrument)
                                .show_ui(ui, |ui| {
                                    for &ikey in &INSTRUMENT_KEYS {
                                        if ui
                                            .selectable_value(
                                                &mut row.config.gt_instrument,
                                                ikey.to_string(),
                                                ikey,
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Octave Shift:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.octave_shift)
                                        .range(-4..=4),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("Semitone Shift:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.semitone_shift)
                                        .range(-12..=12),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("Volume Scale:");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut row.config.volume_scale)
                                        .speed(0.05)
                                        .range(0.1..=2.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("BaseMIDI:");
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut row.use_auto_base_midi, "Auto").changed() {
                                    changed = true;
                                }
                                if !row.use_auto_base_midi
                                    && ui
                                        .add(
                                            egui::DragValue::new(&mut row.fixed_base_midi)
                                                .range(0..=127),
                                        )
                                        .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.end_row();
                        });

                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(&mut row.config.force_gear, "Force AudioGear")
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(&mut row.config.normalize_velocity, "Normalize Vol")
                            .changed()
                        {
                            changed = true;
                        }
                    });
                });
            }
        });
    }

    changed
}

fn show_grid_inspector(ui: &mut Ui, state: &mut MidiImportState) -> bool {
    let mut changed = false;

    egui::Grid::new("import_grid_settings")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("Step Subdivision:");
            egui::ComboBox::from_id_salt("imp_subdiv")
                .selected_text(&state.routing.quantize.subdivision)
                .show_ui(ui, |ui| {
                    for s in ["1/16", "1/8", "1/32", "1/12", "1/24", "1/64"] {
                        if ui
                            .selectable_value(
                                &mut state.routing.quantize.subdivision,
                                s.to_string(),
                                s,
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Time Scale:");
            if ui
                .add(
                    egui::DragValue::new(&mut state.routing.quantize.time_scale)
                        .speed(0.05)
                        .range(0.25..=4.0)
                        .suffix("x"),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();

            ui.label("Quantize Mode:");
            egui::ComboBox::from_id_salt("imp_qmode")
                .selected_text(&state.routing.quantize.quantize_mode)
                .show_ui(ui, |ui| {
                    for m in ["round", "floor"] {
                        if ui
                            .selectable_value(
                                &mut state.routing.quantize.quantize_mode,
                                m.to_string(),
                                m,
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Vel Cluster Step:");
            if ui
                .add(
                    egui::DragValue::new(&mut state.routing.quantize.velocity_cluster_step)
                        .range(0..=25)
                        .suffix("%"),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();

            ui.label("Sustain Roll Mode:");
            egui::ComboBox::from_id_salt("imp_sustain")
                .selected_text(&state.routing.quantize.sustain_roll_mode)
                .show_ui(ui, |ui| {
                    for m in ["off", "hold_1", "decay_1", "hold_2"] {
                        if ui
                            .selectable_value(
                                &mut state.routing.quantize.sustain_roll_mode,
                                m.to_string(),
                                m,
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Max World Cols:");
            if ui
                .add(
                    egui::DragValue::new(&mut state.routing.quantize.max_world_cols)
                        .range(16..=10000),
                )
                .changed()
            {
                changed = true;
            }
            ui.end_row();
        });

    if ui
        .checkbox(
            &mut state.routing.quantize.normalize_lead_velocity,
            "Promote Lead Velocities (>=75% -> 100%)",
        )
        .changed()
    {
        changed = true;
    }
    if ui
        .checkbox(
            &mut state.routing.quantize.compress_empty_repeats,
            "Compress Empty Rests with Repeat Blocks",
        )
        .changed()
    {
        changed = true;
    }

    changed
}
