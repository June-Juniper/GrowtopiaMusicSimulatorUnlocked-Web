//! Left viewport column: mini-roll, 14-row sheet preview, pitch matrix, collision hotspots, and heatmap.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use gms_core_public::models::cells::Cell;
use gms_core_public::registry::{
    note_letter_and_accidental, DRUM_NAMES, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY,
    GT_ROW_NOTE_LETTERS, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS,
};
use gms_renderer::import_canvases::{
    show_collision_heatmap, show_mini_roll, show_pitch_matrix, HeatmapData, MiniRollData,
    MiniRollLane, PitchMatrixData, IMPORT_COL_WIDTH, IMPORT_HEADER_WIDTH,
};
use gms_renderer::sequencer::note_instrument_key;
use gms_renderer::theme::{hex, instrument_color, ThemeMode};

use super::audition::resolve_pitch_matrix_audition;
use super::{ImportPreviewTab, MidiImportState};
use crate::web_audio::WebAudioEngine;

const GEAR_LABELS: [&str; 6] = ["G0", "G1", "G2", "G3", "G4", "G5"];

thread_local! {
    static MINI_ROLL_LANES_CACHE: RefCell<Vec<MiniRollLane>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn show_import_viewport_column(
    ui: &mut Ui,
    state: &mut MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
    vp_w: f32,
    body_h: f32,
) {
    let total_cols = state
        .preview
        .diagnostic
        .as_ref()
        .map(|d| d.total_columns as u32)
        .or_else(|| state.preview.staged_gmsf.as_ref().map(|g| g.columns as u32))
        .unwrap_or(100)
        .max(1);
    state.runtime.viewport_col_start = state
        .runtime
        .viewport_col_start
        .min(total_cols.saturating_sub(1));
    let visible_cols = ((vp_w - IMPORT_HEADER_WIDTH).max(120.0) / IMPORT_COL_WIDTH).floor() as u32;
    let duration_ticks = state
        .preview
        .staged_project
        .as_ref()
        .map(|p| p.duration_ticks)
        .unwrap_or(state.preview.duration_ticks)
        .max(1);
    let is_staging = state.runtime.is_staging || state.runtime.is_analyzing;
    let staging_error = state.runtime.error_text.as_deref();
    let mini_res = MINI_ROLL_LANES_CACHE.with(|cell| {
        let mut lanes = cell.borrow_mut();
        if lanes.len() > state.tracks.len() {
            lanes.truncate(state.tracks.len());
        }
        let any_solo = state.tracks.iter().any(|t| t.solo);
        for (idx, t) in state.tracks.iter().enumerate() {
            let enabled = t.is_effectively_enabled(any_solo);
            if let Some(slot) = lanes.get_mut(idx) {
                slot.track_idx = t.analysis.track_idx;
                slot.enabled = enabled;
                if slot.instrument_key != t.config.gt_instrument {
                    slot.instrument_key.clone_from(&t.config.gt_instrument);
                }
            } else {
                lanes.push(MiniRollLane {
                    track_idx: t.analysis.track_idx,
                    instrument_key: t.config.gt_instrument.clone(),
                    enabled,
                });
            }
        }
        show_mini_roll(
            ui,
            &MiniRollData {
                lanes: &lanes,
                notes: &state.preview.mini_notes,
                duration_ticks,
                total_cols,
                viewport_col_start: state.runtime.viewport_col_start,
                viewport_col_span: visible_cols.max(8),
                is_staging,
                staging_error,
            },
        )
    });
    if let Some(seek_col) = mini_res.seek_col {
        state.runtime.viewport_col_start = seek_col;
    }

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(
            &mut state.runtime.preview_tab,
            ImportPreviewTab::SheetMatrix,
            "14-Row Sheet Preview",
        );
        ui.selectable_value(
            &mut state.runtime.preview_tab,
            ImportPreviewTab::PitchMatrix,
            "Pitch & Instrument Map",
        );
        ui.selectable_value(
            &mut state.runtime.preview_tab,
            ImportPreviewTab::Hotspots,
            "Collision Hotspots",
        );
        if ui.button("<< Start").clicked() {
            state.runtime.viewport_col_start = 0;
        }
        if ui.button("< Prev -16").clicked() {
            state.runtime.viewport_col_start = state.runtime.viewport_col_start.saturating_sub(16);
        }
        if ui.button("Next +16 >").clicked() {
            state.runtime.viewport_col_start =
                (state.runtime.viewport_col_start + 16).min(total_cols.saturating_sub(1));
        }
        if ui.button("End >>").clicked() {
            state.runtime.viewport_col_start = total_cols.saturating_sub(visible_cols.max(8));
        }
    });

    let middle_h = (body_h - 148.0).clamp(140.0, 280.0);
    ui.allocate_ui(Vec2::new(vp_w, middle_h), |ui| {
        match state.runtime.preview_tab {
            ImportPreviewTab::SheetMatrix => {
                show_import_sheet_preview(ui, state, audio);
            }
            ImportPreviewTab::PitchMatrix => {
                let hit = egui::ScrollArea::horizontal()
                    .id_salt("midi_import_pitch_matrix_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        show_pitch_matrix(
                            ui,
                            &PitchMatrixData {
                                active_instruments: &state.preview.active_instruments,
                                pitch_counts: &state.preview.pitch_counts,
                                is_staging: state.runtime.is_staging,
                                has_project: state.preview.staged_project.is_some(),
                            },
                        )
                    })
                    .inner;
                if let Some(hit) = hit {
                    let (nid, row_y) = resolve_pitch_matrix_audition(
                        state.preview.staged_project.as_ref(),
                        &state.preview.mini_notes,
                        &hit.instrument_key,
                        hit.pitch_class,
                    );
                    let mut eng = audio.borrow_mut();
                    eng.resume_on_gesture();
                    eng.audition_cell(nid, row_y, 100, None, None, None, None);
                }
            }
            ImportPreviewTab::Hotspots => {
                show_import_hotspots_tab(ui, state);
            }
        }
    });

    ui.add_space(4.0);
    let empty_heat: [u32; 0] = [];
    let heat_slice = state
        .preview
        .diagnostic
        .as_ref()
        .map(|d| d.collision_heatmap.as_slice())
        .unwrap_or(&empty_heat);
    let heat_res = show_collision_heatmap(
        ui,
        &HeatmapData {
            collision_heatmap: heat_slice,
            viewport_col_start: state.runtime.viewport_col_start,
            is_staging: state.runtime.is_staging,
            staging_error: state.runtime.error_text.as_deref(),
        },
    );
    if let Some(col) = heat_res.clicked_col {
        state.runtime.viewport_col_start = col;
    }
    if let Some((col, density)) = heat_res.hovered_col_density {
        state.runtime.status_text = format!(
            "Step {}: {} notes stacked (max 14 rows without AudioGear)",
            col + 1,
            density
        );
    }
}

fn show_import_sheet_preview(
    ui: &mut Ui,
    state: &MidiImportState,
    audio: &Rc<RefCell<WebAudioEngine>>,
) {
    let avail = ui.available_size();
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(avail.x.max(240.0), avail.y.max(180.0)),
        Sense::click(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, hex("#080b0e"));

    let header_w = IMPORT_HEADER_WIDTH;
    let header_h = 22.0;
    let col_w = IMPORT_COL_WIDTH;
    let row_h = ((rect.height() - header_h - 4.0) / STAFF_ROWS as f32).clamp(12.0, 26.0);

    // Row labels
    let drum_order = if state.routing.legacy_drums {
        DRUM_ROWS_LEGACY_BUGGY
    } else {
        DRUM_ROWS_FIXED
    };
    for (r, &note_letter) in GT_ROW_NOTE_LETTERS.iter().enumerate().take(STAFF_ROWS) {
        let y0 = rect.top() + header_h + r as f32 * row_h;
        let lbl_rect = Rect::from_min_max(
            Pos2::new(rect.left(), y0),
            Pos2::new(rect.left() + header_w, y0 + row_h),
        );
        let bg = if r % 2 == 0 {
            hex("#0d1217")
        } else {
            hex("#141c24")
        };
        painter.rect_filled(lbl_rect, 0.0, bg);
        painter.rect_stroke(
            lbl_rect,
            0.0,
            Stroke::new(1.0_f32, hex("#1a242d")),
            StrokeKind::Inside,
        );
        let label: Cow<'static, str> =
            if let Some(d_idx) = drum_order.iter().position(|&dr| dr == r) {
                Cow::Owned(format!("{} / {}", note_letter, DRUM_NAMES[d_idx]))
            } else {
                Cow::Borrowed(note_letter)
            };
        painter.text(
            lbl_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::monospace(9.0),
            hex("#d0e0e0"),
        );
    }

    let Some(ref gmsf) = state.preview.staged_gmsf else {
        let msg = if state.runtime.is_analyzing {
            "[ ANALYZING MIDI TRACKS... ]"
        } else if state.runtime.is_staging {
            "[ STAGING 14-ROW SHEET PREVIEW... ]"
        } else {
            "[ NO STAGED SHEET PREVIEW ]"
        };
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            msg,
            FontId::monospace(11.0),
            hex("#80b0e0"),
        );
        return;
    };

    let visible_cols = ((rect.width() - header_w).max(0.0) / col_w) as u32 + 1;
    let col_start = state.runtime.viewport_col_start as usize;
    let col_end = gmsf.columns.min(col_start + visible_cols as usize);
    let drawn_cols = col_end.saturating_sub(col_start);
    let row_count = STAFF_ROWS.min(gmsf.rows);

    if drawn_cols > 0 && row_count > 0 {
        let grid_left = rect.left() + header_w;
        let grid_top = rect.top() + header_h;
        let grid_right = grid_left + drawn_cols as f32 * col_w;
        let grid_bottom = grid_top + row_count as f32 * row_h;
        let grid_stroke = Stroke::new(1.0_f32, hex("#15202a"));
        for r in 0..=row_count {
            let y = grid_top + r as f32 * row_h;
            painter.line_segment(
                [Pos2::new(grid_left, y), Pos2::new(grid_right, y)],
                grid_stroke,
            );
        }
        for c in 0..=drawn_cols {
            let x = grid_left + c as f32 * col_w;
            painter.line_segment(
                [Pos2::new(x, grid_top), Pos2::new(x, grid_bottom)],
                grid_stroke,
            );
        }
    }

    let mut note_lbl_buf = String::with_capacity(4);
    for c in col_start..col_end {
        let x0 = rect.left() + header_w + (c - col_start) as f32 * col_w;
        let x1 = x0 + col_w;

        // Column header
        let hdr_rect = Rect::from_min_max(
            Pos2::new(x0, rect.top()),
            Pos2::new(x1, rect.top() + header_h),
        );
        painter.rect_filled(
            hdr_rect,
            0.0,
            if c % 4 == 0 {
                hex("#1b2530")
            } else {
                hex("#121820")
            },
        );
        if c % 4 == 0 {
            painter.text(
                hdr_rect.center(),
                Align2::CENTER_CENTER,
                format!("{}", c + 1),
                FontId::monospace(9.0),
                hex("#80b0e0"),
            );
        }

        for (r, row_slice) in gmsf.grid.iter().enumerate().take(row_count) {
            let y0 = rect.top() + header_h + r as f32 * row_h;
            let cell_rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y0 + row_h));
            let cell = row_slice.get(c).copied().unwrap_or(Cell::Note(0));
            match cell {
                Cell::Note(0) => {}
                Cell::Note(nid) => {
                    let (fill, text, text_col): (Color32, &str, Color32) =
                        if nid == ID_REPEAT_START || nid == ID_REPEAT_END {
                            (
                                hex("#ffcc00"),
                                if nid == ID_REPEAT_START { "|:" } else { ":|" },
                                Color32::BLACK,
                            )
                        } else {
                            let (l, a) = note_letter_and_accidental(nid);
                            let ikey = note_instrument_key(nid);
                            let lbl: &str = if a.is_empty() {
                                l
                            } else {
                                note_lbl_buf.clear();
                                note_lbl_buf.push_str(l);
                                note_lbl_buf.push_str(a);
                                &note_lbl_buf
                            };
                            (instrument_color(ikey), lbl, Color32::WHITE)
                        };
                    painter.rect_filled(cell_rect.shrink(1.0), 1.0, fill);
                    painter.text(
                        cell_rect.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::monospace(9.0),
                        text_col,
                    );
                }
                Cell::AudioGear(gear) => {
                    let slots = (0..5).filter(|&s| gear.gear_data[s * 2] != 0).count();
                    painter.rect_filled(cell_rect.shrink(1.0), 1.0, hex("#d4a017"));
                    painter.text(
                        cell_rect.center(),
                        Align2::CENTER_CENTER,
                        GEAR_LABELS[slots.min(5)],
                        FontId::monospace(8.5),
                        Color32::BLACK,
                    );
                }
            }
        }
    }

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let lx = pos.x - (rect.left() + header_w);
            let ly = pos.y - (rect.top() + header_h);
            if lx >= 0.0 && ly >= 0.0 {
                let c = col_start + (lx / col_w) as usize;
                let r = (ly / row_h) as usize;
                if c < gmsf.columns && r < gmsf.rows {
                    if let Some(cell) = gmsf.grid.get(r).and_then(|row| row.get(c)).copied() {
                        match cell {
                            Cell::Note(nid) if nid > 0 => {
                                let mut eng = audio.borrow_mut();
                                eng.resume_on_gesture();
                                eng.audition_cell(nid, r as u8, 100, None, None, None, None);
                            }
                            Cell::AudioGear(gear) => {
                                let mut eng = audio.borrow_mut();
                                eng.resume_on_gesture();
                                eng.audition_cell(
                                    15,
                                    r as u8,
                                    gear.volume,
                                    Some(&gear.gear_data),
                                    None,
                                    None,
                                    None,
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

fn show_import_hotspots_tab(ui: &mut Ui, state: &mut MidiImportState) {
    let Some(ref diag) = state.preview.diagnostic else {
        ui.label("Run staging to inspect collision hotspots and world fit metrics.");
        return;
    };

    ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Total Notes: {}", diag.total_notes));
            ui.separator();
            ui.label(format!("Plain Notes: {}", diag.mapped_plain_notes));
            ui.separator();
            ui.label(format!("AudioGear Notes: {}", diag.mapped_gear_notes));
            ui.separator();
            ui.label(format!("AudioGear Cells: {}", diag.gear_cells_required));
            ui.separator();
            ui.label(format!(
                "Sheet Width: {} cols ({} worlds)",
                diag.total_columns, diag.worlds_required
            ));
            ui.separator();
            let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
            ui.colored_label(
                if diag.dropped_out_of_range > 0 || diag.dropped_polyphony_overflow > 0 {
                    p.compact_fg
                } else {
                    p.ok_fg
                },
                format!(
                    "Dropped: {} range / {} polyphony",
                    diag.dropped_out_of_range, diag.dropped_polyphony_overflow
                ),
            );
        });
    });

    ui.add_space(6.0);
    ui.label(
        RichText::new("Polyphony & Collision Hotspots (>14 notes on a single step):").strong(),
    );
    if diag.hotspots.is_empty() {
        let ok_col = ThemeMode::from_dark(ui.visuals().dark_mode).palette().ok_fg;
        ui.colored_label(ok_col, "No polyphony hotspots detected.");
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for hs in &diag.hotspots {
                if ui
                    .button(format!(
                        "Step {} (tick {}) — {} notes ({} cells needed)",
                        hs.col + 1,
                        hs.tick,
                        hs.notes,
                        hs.cells_needed
                    ))
                    .clicked()
                {
                    state.runtime.viewport_col_start = hs.col as u32;
                }
            }
        });
    }
}
