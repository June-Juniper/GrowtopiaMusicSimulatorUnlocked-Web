//! Lightweight `egui::Painter` widgets for the 3 MIDI Import Studio diagnostic strips
//! (`canvas_mini` 76px overview + `#00ffff` lens, `canvas_pitch` 12xN matrix,
//! and `canvas_heatmap` 36px green/yellow/red collision strip), ported from
//! `gms_studio/ui/midi_import_dialog.py`.

use std::collections::HashMap;

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::theme::{hex, instrument_color};

/// Canonical 12 pitch-class names (`C`..`B`).
pub const PITCH_CLASS_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Default height of the song overview strip (`canvas_mini`).
pub const MINI_ROLL_HEIGHT: f32 = 76.0;
/// Default height of the collision density strip (`canvas_heatmap`).
pub const HEATMAP_HEIGHT: f32 = 36.0;
/// Default left header width for `canvas_pitch` and `canvas_heatmap`.
pub const IMPORT_HEADER_WIDTH: f32 = 92.0;
/// Default column width in `canvas_heatmap` matching the 14-row sheet preview.
pub const IMPORT_COL_WIDTH: f32 = 28.0;

/// Metadata for a single MIDI track lane in `canvas_mini`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MiniRollLane {
    pub track_idx: usize,
    pub instrument_key: String,
    pub enabled: bool,
}

/// Micro-note entry for `canvas_mini` and `canvas_pitch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MiniRollNote {
    pub tick: u32,
    pub source_track_idx: Option<usize>,
    pub instrument_key: String,
    pub raw_midi: u8,
}

/// Data snapshot for [`show_mini_roll`].
#[derive(Clone, Debug, Default)]
pub struct MiniRollData<'a> {
    pub lanes: &'a [MiniRollLane],
    pub notes: &'a [MiniRollNote],
    pub duration_ticks: u32,
    pub total_cols: u32,
    pub viewport_col_start: u32,
    pub viewport_col_span: u32,
    pub is_staging: bool,
    pub staging_error: Option<&'a str>,
}

/// Result of interacting with [`show_mini_roll`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MiniRollResponse {
    /// New `viewport_col_start` when clicked or dragged.
    pub seek_col: Option<u32>,
}

/// Renders the 76px Song Overview (`canvas_mini`) with track lanes, colored note micro-ticks,
/// and the interactive `#00ffff` viewport lens.
pub fn show_mini_roll(ui: &mut Ui, data: &MiniRollData<'_>) -> MiniRollResponse {
    let desired_w = ui.available_width().max(240.0);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(desired_w, MINI_ROLL_HEIGHT),
        Sense::click_and_drag(),
    );

    let painter = ui.painter_at(rect);
    let w = rect.width();
    let bg_canvas = hex("#080b0e");
    painter.rect_filled(rect, 0.0, bg_canvas);

    let num_lanes = data.lanes.len().max(1);
    let inner_top = rect.top() + 4.0;
    let inner_bottom = (rect.bottom() - 4.0).max(inner_top + 1.0);
    let inner_h = inner_bottom - inner_top;
    let lane_h = inner_h / num_lanes as f32;

    let mut trk_to_lane = HashMap::with_capacity(data.lanes.len());
    let mut inst_to_lane = HashMap::with_capacity(data.lanes.len());
    for (idx, lane) in data.lanes.iter().enumerate() {
        trk_to_lane.insert(lane.track_idx, idx);
        inst_to_lane
            .entry(lane.instrument_key.as_str())
            .or_insert(idx);

        let y0 = inner_top + idx as f32 * lane_h;
        let y1 = (inner_top + (idx + 1) as f32 * lane_h).min(inner_bottom);
        if y1 <= y0 {
            continue;
        }
        let lane_rect = Rect::from_min_max(Pos2::new(rect.left(), y0), Pos2::new(rect.right(), y1));
        let bg_lane = if !lane.enabled {
            hex("#05070a")
        } else if idx % 2 == 0 {
            hex("#0b0f14")
        } else {
            hex("#10161d")
        };
        painter.rect_filled(lane_rect, 0.0, bg_lane);
        if lane_h >= 2.5 {
            painter.rect_stroke(
                lane_rect,
                0.0,
                Stroke::new(1.0_f32, hex("#16202a")),
                StrokeKind::Inside,
            );
        }
    }

    if data.is_staging && data.notes.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ LOADING SONG OVERVIEW... ]",
            FontId::monospace(10.0),
            hex("#80b0e0"),
        );
        return MiniRollResponse::default();
    }

    if let Some(err) = data.staging_error {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            format!("[ PREVIEW ERROR: {err} ]"),
            FontId::monospace(10.0),
            hex("#d47070"),
        );
        return MiniRollResponse::default();
    }

    if data.notes.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ NO ACTIVE NOTES SELECTED ]",
            FontId::monospace(10.0),
            hex("#888888"),
        );
        return MiniRollResponse::default();
    }

    let max_tick = data.duration_ticks.max(1) as f32;
    let span_x = (w - 12.0).max(1.0);
    for note in data.notes {
        let x = rect.left() + 6.0 + (note.tick as f32 / max_tick) * span_x;
        let lane_idx = note
            .source_track_idx
            .and_then(|t| trk_to_lane.get(&t).copied())
            .or_else(|| inst_to_lane.get(note.instrument_key.as_str()).copied())
            .unwrap_or(0);
        let ny = inner_top + lane_idx as f32 * lane_h;
        let note_y0 = if lane_h >= 2.5 { ny + 1.0 } else { ny }.min(inner_bottom - 1.0);
        let note_y1 = (if lane_h >= 2.5 {
            ny + lane_h - 1.0
        } else {
            ny + lane_h
        })
        .max(note_y0 + 1.0)
        .min(inner_bottom);
        let col = instrument_color(&note.instrument_key);
        let note_rect = Rect::from_min_max(
            Pos2::new(x, note_y0),
            Pos2::new(x + 2.0, note_y1),
        );
        painter.rect_filled(note_rect, 0.0, col);
    }

    // Draggable #00ffff viewport lens
    let total_cols = data.total_cols.max(1) as f32;
    let clamped_start = (data.viewport_col_start as f32).min(total_cols);
    let lens_w = ((data.viewport_col_span as f32 / total_cols) * span_x).max(16.0);
    let lens_x0 = (rect.left() + 6.0 + (clamped_start / total_cols) * span_x)
        .min((rect.right() - 18.0).max(rect.left() + 6.0))
        .max(rect.left() + 6.0);
    let lens_x1 = (lens_x0 + lens_w)
        .min(rect.right() - 2.0)
        .max(lens_x0 + 2.0);
    let lens_rect = Rect::from_min_max(
        Pos2::new(lens_x0, rect.top() + 2.0),
        Pos2::new(lens_x1, rect.bottom() - 2.0),
    );
    let cyan = hex("#00ffff");
    painter.rect_stroke(lens_rect, 0.0, Stroke::new(2.0_f32, cyan), StrokeKind::Inside);
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(lens_x0, rect.top() + 2.0),
            Pos2::new(lens_x1, rect.top() + 5.0),
        ),
        0.0,
        cyan,
    );
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(lens_x0, rect.bottom() - 5.0),
            Pos2::new(lens_x1, rect.bottom() - 2.0),
        ),
        0.0,
        cyan,
    );
    painter.text(
        lens_rect.center(),
        Align2::CENTER_CENTER,
        "VIEW",
        FontId::monospace(9.0),
        Color32::WHITE,
    );

    let mut out = MiniRollResponse::default();
    if (response.clicked() || response.dragged()) && response.interact_pointer_pos().is_some() {
        if let Some(pos) = response.interact_pointer_pos() {
            let frac = ((pos.x - (rect.left() + 6.0)) / span_x).clamp(0.0, 1.0);
            let max_start = data.total_cols.saturating_sub(10);
            out.seek_col = Some(((frac * data.total_cols as f32) as u32).min(max_start));
        }
    }
    out
}

/// Data snapshot for [`show_pitch_matrix`].
#[derive(Clone, Debug)]
pub struct PitchMatrixData<'a> {
    pub active_instruments: &'a [String],
    /// Counts keyed by `(pitch_class 0..11, instrument_key)`.
    pub pitch_counts: &'a HashMap<(u8, String), u32>,
    pub is_staging: bool,
    pub has_project: bool,
}

/// Hit result when clicking a cell in [`show_pitch_matrix`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PitchMatrixHit {
    pub pitch_class: u8,
    pub instrument_key: String,
    pub secondary_click: bool,
}

/// Renders the 12xN Pitch-Class x Instrument diagnostic matrix (`canvas_pitch`).
pub fn show_pitch_matrix(ui: &mut Ui, data: &PitchMatrixData<'_>) -> Option<PitchMatrixHit> {
    let avail = ui.available_size();
    let header_w = IMPORT_HEADER_WIDTH;
    let header_h = 22.0;

    let fallback_insts = ["piano".to_string()];
    let insts: &[String] = if data.active_instruments.is_empty() {
        &fallback_insts
    } else {
        data.active_instruments
    };

    let min_w = avail.x.max(240.0);
    let col_w = ((min_w - header_w) / insts.len().max(1) as f32).max(65.0);
    let w = (header_w + insts.len().max(1) as f32 * col_w).max(min_w);
    let h = avail.y.max(160.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, 0.0, hex("#080b0e"));

    let row_h = ((h - 24.0) / 12.0).max(11.0);

    // Top-left header
    let tl_rect = Rect::from_min_max(rect.min, Pos2::new(rect.left() + header_w, rect.top() + header_h));
    painter.rect_filled(tl_rect, 0.0, hex("#1c242c"));
    painter.rect_stroke(tl_rect, 0.0, Stroke::new(1.0_f32, hex("#2c3a46")), StrokeKind::Inside);
    painter.text(
        tl_rect.center(),
        Align2::CENTER_CENTER,
        "NOTE",
        FontId::monospace(9.5),
        hex("#80b0e0"),
    );

    // Instrument column headers
    for (idx, inst) in insts.iter().enumerate() {
        let x0 = rect.left() + header_w + idx as f32 * col_w;
        let hdr_rect = Rect::from_min_max(
            Pos2::new(x0, rect.top()),
            Pos2::new(x0 + col_w, rect.top() + header_h),
        );
        painter.rect_filled(hdr_rect, 0.0, hex("#222830"));
        painter.rect_stroke(
            hdr_rect,
            0.0,
            Stroke::new(1.0_f32, hex("#343e4a")),
            StrokeKind::Inside,
        );
        let disp = format_instrument_header(inst, col_w);
        painter.text(
            hdr_rect.center(),
            Align2::CENTER_CENTER,
            disp,
            FontId::monospace(10.0),
            instrument_color(inst),
        );
    }

    // 12 pitch-class rows
    for (p_idx, p_name) in PITCH_CLASS_NAMES.iter().enumerate() {
        let y0 = rect.top() + 24.0 + p_idx as f32 * row_h;
        let y1 = y0 + row_h;
        let lbl_rect = Rect::from_min_max(
            Pos2::new(rect.left(), y0),
            Pos2::new(rect.left() + header_w - 2.0, y1),
        );
        painter.rect_filled(lbl_rect, 0.0, hex("#182028"));
        painter.rect_stroke(
            lbl_rect,
            0.0,
            Stroke::new(1.0_f32, hex("#2c3a46")),
            StrokeKind::Inside,
        );
        painter.text(
            lbl_rect.center(),
            Align2::CENTER_CENTER,
            *p_name,
            FontId::monospace(10.0),
            if p_name.contains('#') {
                hex("#a6caf0")
            } else {
                Color32::WHITE
            },
        );

        for (i_idx, inst) in insts.iter().enumerate() {
            let x0 = rect.left() + header_w + i_idx as f32 * col_w;
            let cell_rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + col_w, y1));
            let cnt = data
                .pitch_counts
                .get(&(p_idx as u8, inst.clone()))
                .copied()
                .unwrap_or(0);
            let bg = if cnt == 0 {
                hex("#080b0e")
            } else {
                hex("#003366")
            };
            painter.rect_filled(cell_rect, 0.0, bg);
            painter.rect_stroke(
                cell_rect,
                0.0,
                Stroke::new(1.0_f32, hex("#1a242d")),
                StrokeKind::Inside,
            );
            if cnt > 0 {
                painter.text(
                    cell_rect.center(),
                    Align2::CENTER_CENTER,
                    cnt.to_string(),
                    FontId::monospace(9.5),
                    hex("#a6caf0"),
                );
            }
        }
    }

    if data.is_staging && !data.has_project {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ BUILDING NOTE & INSTRUMENT MAP... ]",
            FontId::monospace(11.0),
            hex("#80b0e0"),
        );
    }

    let primary = response.clicked();
    let secondary = response.secondary_clicked();
    if (primary || secondary) && response.interact_pointer_pos().is_some() {
        let pos = response.interact_pointer_pos().unwrap();
        let lx = pos.x - (rect.left() + header_w);
        let ly = pos.y - (rect.top() + 24.0);
        if lx >= 0.0 && ly >= 0.0 {
            let col_idx = (lx / col_w) as usize;
            let row_idx = (ly / row_h) as usize;
            if row_idx < 12 && col_idx < insts.len() {
                return Some(PitchMatrixHit {
                    pitch_class: row_idx as u8,
                    instrument_key: insts[col_idx].clone(),
                    secondary_click: secondary,
                });
            }
        }
    }
    None
}

fn format_instrument_header(inst: &str, col_w: f32) -> String {
    if inst == "electric guitar" || inst == "eguitar" {
        return "E.Guitar".to_string();
    }
    if inst.chars().count() > 9 && col_w < 85.0 {
        let trunc: String = inst.chars().take(8).collect();
        return format!("{trunc}.");
    }
    let mut chars = inst.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Data snapshot for [`show_collision_heatmap`].
#[derive(Clone, Debug, Default)]
pub struct HeatmapData<'a> {
    pub collision_heatmap: &'a [u32],
    pub viewport_col_start: u32,
    pub is_staging: bool,
    pub staging_error: Option<&'a str>,
}

/// Interaction output from [`show_collision_heatmap`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeatmapResponse {
    pub clicked_col: Option<u32>,
    pub hovered_col_density: Option<(u32, u32)>,
}

/// Classifies column note density into Green (`<=14`), Yellow (`15..=30`), or Red (`>30`).
#[inline]
pub fn heatmap_density_color(density: u32) -> Color32 {
    if density <= 14 {
        hex("#00cc66")
    } else if density <= 30 {
        hex("#ffcc00")
    } else {
        hex("#ff3333")
    }
}

/// Renders the 36px Crowded Notes Map (`canvas_heatmap`) green/yellow/red collision strip.
pub fn show_collision_heatmap(ui: &mut Ui, data: &HeatmapData<'_>) -> HeatmapResponse {
    let desired_w = ui.available_width().max(240.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(desired_w, HEATMAP_HEIGHT), Sense::click());
    let painter = ui.painter_at(rect);

    let w = rect.width();
    let h = rect.height();
    let header_w = IMPORT_HEADER_WIDTH;
    let col_w = IMPORT_COL_WIDTH;

    painter.rect_filled(rect, 0.0, hex("#080b0e"));

    // Left header box
    let hdr_rect = Rect::from_min_max(rect.min, Pos2::new(rect.left() + header_w, rect.bottom()));
    painter.rect_filled(hdr_rect, 0.0, hex("#182028"));
    painter.rect_stroke(
        hdr_rect,
        0.0,
        Stroke::new(1.0_f32, hex("#2c3a46")),
        StrokeKind::Inside,
    );
    painter.text(
        hdr_rect.center(),
        Align2::CENTER_CENTER,
        "NOTES / COL",
        FontId::monospace(9.5),
        hex("#80b0e0"),
    );

    if data.is_staging && data.collision_heatmap.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ BUILDING CROWDED NOTES MAP... ]",
            FontId::monospace(10.0),
            hex("#80b0e0"),
        );
        return HeatmapResponse::default();
    }
    if data.staging_error.is_some() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ CROWDED NOTES MAP UNAVAILABLE ]",
            FontId::monospace(10.0),
            hex("#d47070"),
        );
        return HeatmapResponse::default();
    }
    if data.collision_heatmap.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "[ NO NOTE DENSITY DATA ]",
            FontId::monospace(10.0),
            hex("#888888"),
        );
        return HeatmapResponse::default();
    }

    let total_cols = u32::try_from(data.collision_heatmap.len()).unwrap_or(u32::MAX);
    let col_start = data.viewport_col_start.min(total_cols.saturating_sub(1));
    let visible_cols = ((w - header_w).max(0.0) / col_w) as u32 + 1;
    let col_end = total_cols.min(col_start.saturating_add(visible_cols));

    for col_idx in col_start..col_end {
        let x0 = rect.left() + header_w + (col_idx - col_start) as f32 * col_w;
        let x1 = x0 + col_w;
        let cell_rect = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        painter.rect_filled(cell_rect, 0.0, hex("#080b0e"));
        painter.rect_stroke(
            cell_rect,
            0.0,
            Stroke::new(1.0_f32, hex("#1a242d")),
            StrokeKind::Inside,
        );

        let density = data.collision_heatmap[col_idx as usize];
        if density == 0 {
            continue;
        }
        let col_fill = heatmap_density_color(density);
        let bar_h = ((density as f32 / 30.0) * (h - 4.0))
            .round()
            .clamp(4.0, h - 4.0);
        let bar_rect = Rect::from_min_max(
            Pos2::new(x0 + 1.0, rect.bottom() - 2.0 - bar_h),
            Pos2::new(x1 - 1.0, rect.bottom() - 2.0),
        );
        painter.rect_filled(bar_rect, 0.0, col_fill);
        painter.text(
            cell_rect.center(),
            Align2::CENTER_CENTER,
            density.to_string(),
            FontId::monospace(9.5),
            if density > 14 {
                Color32::WHITE
            } else {
                Color32::BLACK
            },
        );
    }

    let mut out = HeatmapResponse::default();
    let col_from_pos = |pos: Pos2| -> Option<u32> {
        let lx = pos.x - (rect.left() + header_w);
        if lx >= 0.0 {
            let offset = (lx / col_w).floor();
            if offset.is_finite() && offset >= 0.0 && offset < total_cols as f32 {
                if let Some(col) = col_start.checked_add(offset as u32) {
                    if col < total_cols {
                        return Some(col);
                    }
                }
            }
        }
        None
    };

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            out.clicked_col = col_from_pos(pos);
        }
    }
    if let Some(pos) = response.hover_pos() {
        if let Some(col) = col_from_pos(pos) {
            out.hovered_col_density = Some((col, data.collision_heatmap[col as usize]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heatmap_thresholds_match_midi_import_dialog() {
        assert_eq!(heatmap_density_color(1), hex("#00cc66"));
        assert_eq!(heatmap_density_color(14), hex("#00cc66"));
        assert_eq!(heatmap_density_color(15), hex("#ffcc00"));
        assert_eq!(heatmap_density_color(30), hex("#ffcc00"));
        assert_eq!(heatmap_density_color(31), hex("#ff3333"));
    }

    #[test]
    fn import_canvases_render_headless_via_egui() {
        let ctx = egui::Context::default();
        let mut counts = HashMap::new();
        counts.insert((0u8, "piano".to_string()), 42u32);
        let lanes = vec![MiniRollLane {
            track_idx: 0,
            instrument_key: "piano".to_string(),
            enabled: true,
        }];
        let notes = vec![MiniRollNote {
            tick: 120,
            source_track_idx: Some(0),
            instrument_key: "piano".to_string(),
            raw_midi: 60,
        }];
        let insts = vec!["piano".to_string()];
        let heatmap = vec![2, 16, 35];

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mini_res = show_mini_roll(
                    ui,
                    &MiniRollData {
                        lanes: &lanes,
                        notes: &notes,
                        duration_ticks: 480,
                        total_cols: 32,
                        viewport_col_start: 0,
                        viewport_col_span: 16,
                        is_staging: false,
                        staging_error: None,
                    },
                );
                assert_eq!(mini_res.seek_col, None);

                let pitch_hit = show_pitch_matrix(
                    ui,
                    &PitchMatrixData {
                        active_instruments: &insts,
                        pitch_counts: &counts,
                        is_staging: false,
                        has_project: true,
                    },
                );
                assert!(pitch_hit.is_none());

                let heat_res = show_collision_heatmap(
                    ui,
                    &HeatmapData {
                        collision_heatmap: &heatmap,
                        viewport_col_start: 0,
                        is_staging: false,
                        staging_error: None,
                    },
                );
                assert_eq!(heat_res.clicked_col, None);
            });
        });
    }

    #[test]
    fn utf8_instrument_header_many_lanes_and_clamped_heatmap_do_not_panic() {
        assert_eq!(format_instrument_header("pianoforte🎹", 60.0), "pianofor.");
        assert_eq!(format_instrument_header("αβγδεζηθικλμ", 60.0), "αβγδεζηθ.");

        let ctx = egui::Context::default();
        let lanes: Vec<MiniRollLane> = (0..36)
            .map(|i| MiniRollLane {
                track_idx: i,
                instrument_key: "piano".to_string(),
                enabled: true,
            })
            .collect();
        let notes: Vec<MiniRollNote> = (0..36)
            .map(|i| MiniRollNote {
                tick: i as u32 * 60,
                source_track_idx: Some(i),
                instrument_key: "piano".to_string(),
                raw_midi: 60,
            })
            .collect();
        let heatmap = vec![5, 20, 40];

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mini_res = show_mini_roll(
                    ui,
                    &MiniRollData {
                        lanes: &lanes,
                        notes: &notes,
                        duration_ticks: 2400,
                        total_cols: 16,
                        viewport_col_start: 999,
                        viewport_col_span: 16,
                        is_staging: false,
                        staging_error: None,
                    },
                );
                assert_eq!(mini_res.seek_col, None);

                let heat_res = show_collision_heatmap(
                    ui,
                    &HeatmapData {
                        collision_heatmap: &heatmap,
                        viewport_col_start: u32::MAX,
                        is_staging: false,
                        staging_error: None,
                    },
                );
                assert_eq!(heat_res.clicked_col, None);
            });
        });
    }
}
