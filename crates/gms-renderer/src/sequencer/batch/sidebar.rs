//! Sticky 152px 3D row sidebar, top-left corner header, and optional GPU telemetry HUD pill.

use std::fmt::Write as _;

use gms_core_public::registry::{
    DRUM_NAMES, DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS, NATURAL_PITCHES,
    STAFF_ROWS,
};

use crate::atlas::{GlyphAtlas, TextAnchor, TextStyle};
use crate::theme::{color32_to_rgba, hex};

use super::super::gpu_types::SequencerBatch;
use super::super::model::SequencerRenderData;
use super::super::viewport::SequencerViewportState;
use super::SequencerBatchScratch;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_sidebar_and_hud(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();
    let sidebar_bg = color32_to_rgba(p.sidebar_bg, 1.0);
    let sidebar_hover = color32_to_rgba(p.sidebar_hover, 1.0);
    let bevel_light = color32_to_rgba(p.bevel_light, 1.0);
    let bevel_mid = color32_to_rgba(p.bevel_mid, 1.0);
    let bevel_dark = color32_to_rgba(p.bevel_dark, 1.0);
    let sidebar_text = color32_to_rgba(p.sidebar_text, 1.0);
    let sidebar_hover_text = color32_to_rgba(p.sidebar_hover_text, 1.0);

    out.push_quad(
        3,
        0.0,
        0.0,
        lw,
        grid_bottom.max(hh),
        sidebar_bg,
        bevel_mid,
        1.0,
        0.0,
        0,
    );

    let drum_order = if data.legacy_drums {
        DRUM_ROWS_LEGACY_BUGGY
    } else {
        DRUM_ROWS_FIXED
    };
    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let compact_sidebar = lw < 120.0;
    const SHORT_DRUMS: [&str; 7] = ["Kck", "Snr", "CHt", "OHt", "LTm", "HTm", "Crs"];

    for r in 0..STAFF_ROWS {
        let ry0 = vp.row_to_y(r as u8);
        let ry1 = ry0 + rh;
        if ry1 <= hh {
            continue;
        }
        let cy0 = ry0.max(hh);
        let y_mid = ry0 + rh * 0.5;
        let semi = NATURAL_PITCHES[r];
        let note_ltr = GT_ROW_NOTE_LETTERS[r];
        let is_upper_oct = r < 7;
        let is_hover_r = vp.hover_row == Some(r as u8);

        let drum_idx = drum_order.iter().position(|&dr| dr == r);

        let row_bg = if is_hover_r {
            sidebar_hover
        } else {
            sidebar_bg
        };
        out.push_quad(3, 1.0, cy0, lw - 1.0, ry1, row_bg, [0.0; 4], 0.0, 0.0, 0);
        if ry0 >= hh {
            out.push_line(
                3,
                1.0,
                ry0 + 0.5,
                lw - 2.0,
                ry0 + 0.5,
                bevel_light,
                1.0,
                None,
            );
        }
        out.push_line(3, 1.5, cy0, 1.5, ry1 - 1.0, bevel_light, 1.0, None);
        out.push_line(
            3,
            1.0,
            ry1 - 0.5,
            lw - 1.0,
            ry1 - 0.5,
            if r == 6 { bevel_dark } else { bevel_mid },
            if r == 6 { 2.0 } else { 1.0 },
            None,
        );
        out.push_line(3, lw - 0.5, cy0, lw - 0.5, ry1, bevel_mid, 1.0, None);

        if y_mid >= hh + 4.0 && ry1 - cy0 >= 10.0 {
            let badge_x0 = if compact_sidebar { 3.0 } else { 6.0 };
            let badge_x1 = if compact_sidebar { 19.0 } else { 25.0 };
            let badge_h = (rh * 0.5 - 2.0).clamp(5.0, 9.0);
            let badge_bg = if is_upper_oct {
                if is_hover_r {
                    hex("#0033aa")
                } else {
                    hex("#001f66")
                }
            } else if is_hover_r {
                hex("#007777")
            } else {
                hex("#004d4d")
            };
            out.push_quad(
                3,
                badge_x0,
                (y_mid - badge_h).max(hh + 1.0),
                badge_x1,
                y_mid + badge_h,
                color32_to_rgba(badge_bg, 1.0),
                black,
                1.0,
                0.0,
                0,
            );
            atlas.layout_text(
                (badge_x0 + badge_x1) * 0.5,
                y_mid,
                note_ltr,
                TextStyle::mono_bold(if compact_sidebar { 7 } else { 8 }),
                TextAnchor::Center,
                white,
                &mut out.layers[3].texts,
            );

            scratch.label_buf.clear();
            if compact_sidebar {
                let _ = write!(scratch.label_buf, "R{r:02}");
                if let Some(idx) = drum_idx {
                    let _ = write!(scratch.label_buf, " {}", SHORT_DRUMS[idx]);
                }
            } else {
                let _ = write!(scratch.label_buf, "R{r:02}(+{semi:2}st)");
                if let Some(idx) = drum_idx {
                    let _ = write!(scratch.label_buf, " /{}", DRUM_NAMES[idx]);
                }
            }
            atlas.layout_text(
                if compact_sidebar { 22.0 } else { 30.0 },
                y_mid,
                &scratch.label_buf,
                if is_hover_r {
                    TextStyle::mono_bold(if compact_sidebar { 7 } else { 8 })
                } else {
                    TextStyle::mono(if compact_sidebar { 7 } else { 8 })
                },
                TextAnchor::W,
                if is_hover_r {
                    sidebar_hover_text
                } else {
                    sidebar_text
                },
                &mut out.layers[3].texts,
            );
        }
    }

    // Sticky top-left corner header drawn last so scrolled rows never overlap it.
    out.push_quad(3, 0.0, 0.0, lw, hh, sidebar_bg, bevel_mid, 1.0, 0.0, 0);
    out.push_line(3, 0.0, 0.5, lw - 1.0, 0.5, bevel_light, 1.0, None);
    out.push_line(3, 0.5, 0.0, 0.5, hh - 1.0, bevel_light, 1.0, None);
    out.push_line(3, 0.0, hh - 0.5, lw, hh - 0.5, bevel_dark, 1.0, None);
    let header_lbl = if lw < 76.0 {
        "Key"
    } else if compact_sidebar {
        "Pitch / Drum"
    } else {
        "Pitch / Drum [Click]"
    };
    atlas.layout_text(
        lw * 0.5,
        hh * 0.5,
        header_lbl,
        TextStyle::sans_bold(8),
        TextAnchor::Center,
        sidebar_text,
        &mut out.layers[3].texts,
    );

    // Optional GPU Telemetry HUD Pill (Layer 3)
    if vp.show_gpu_hud {
        scratch.label_buf.clear();
        let _ = write!(
            scratch.label_buf,
            "GPU: {:4.0} FPS | {:4.2}ms | ",
            data.telemetry_fps, data.telemetry_frame_ms,
        );
        for ch in data.adapter_name.chars().take(24) {
            scratch.label_buf.push(ch);
        }
        let hud_style = TextStyle::mono(8);
        let (mut tw, _) = atlas.measure_text(&scratch.label_buf, hud_style);
        let max_pill_w = (w - lw - 16.0).max(40.0);
        let max_text_w = (max_pill_w - 16.0).max(20.0);
        if tw > max_text_w {
            while scratch.label_buf.chars().count() > 4 {
                scratch.label_buf.pop();
                scratch.label_buf2.clear();
                scratch.label_buf2.push_str(&scratch.label_buf);
                scratch.label_buf2.push_str("...");
                let (cw, _) = atlas.measure_text(&scratch.label_buf2, hud_style);
                if cw <= max_text_w {
                    std::mem::swap(&mut scratch.label_buf, &mut scratch.label_buf2);
                    tw = cw;
                    break;
                }
            }
        }
        let hud_w = (tw + 16.0).min(max_pill_w);
        let hud_h = 22.0;
        let x0 = (w - hud_w - 12.0).max(lw + 4.0);
        let y0 = 8.0;
        let x1 = (w - 12.0).max(x0 + 20.0);
        let y1 = y0 + hud_h;
        let hud_fg = color32_to_rgba(p.accent_fg, 1.0);
        out.push_quad(
            3,
            x0,
            y0,
            x1,
            y1,
            [0.05, 0.08, 0.12, 0.88],
            hud_fg,
            1.0,
            0.0,
            0,
        );
        atlas.layout_text(
            x0 + 8.0,
            y0 + hud_h * 0.5,
            &scratch.label_buf,
            hud_style,
            TextAnchor::W,
            hud_fg,
            &mut out.layers[3].texts,
        );
    }
}
