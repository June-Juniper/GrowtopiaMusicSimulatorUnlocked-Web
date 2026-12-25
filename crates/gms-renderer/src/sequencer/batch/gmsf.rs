//! GMSF quantized 14xW Step Matrix Grid batch generation (ruler, cells, overlays).

use std::fmt::Write as _;

use crate::atlas::{GlyphAtlas, TextAnchor, TextStyle};
use crate::theme::{color32_to_rgba, hex, instrument_rgba};

use super::super::gpu_types::{quad_flags, SequencerBatch};
use super::super::model::{RenderEventKind, SequencerRenderData};
use super::super::viewport::SequencerViewportState;
use super::{
    draw_hovered_popout_pill, draw_page_100_curtain, draw_range_highlight, draw_ruler_background,
    draw_song_end_line, PopoutPillParams, SequencerBatchScratch,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_gmsf_layers(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    _dark_mode: bool,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    let (page_start_col, page_end_col) = vp.page_col_bounds();
    let page_sz = vp.page_size_cols.max(1);
    let start_c_raw = vp.x_to_col(lw);
    let vis_end_c = vp.x_to_col(w).saturating_add(1);
    let start_c = if vp.page_mode_100 {
        start_c_raw.max(page_start_col)
    } else {
        start_c_raw
    };
    let end_c = if vp.page_mode_100 {
        vis_end_c.min(page_end_col.saturating_sub(1))
    } else {
        vis_end_c.min(data.gmsf_total_cols.saturating_sub(1))
    };

    draw_gmsf_ruler(
        w,
        lw,
        hh,
        grid_bottom,
        page_sz,
        start_c,
        end_c,
        vp,
        data,
        atlas,
        &mut scratch.label_buf,
        &mut scratch.label_buf2,
        out,
    );

    draw_gmsf_cells(
        w,
        lw,
        hh,
        rh,
        start_c,
        end_c,
        vp,
        data,
        atlas,
        &mut scratch.label_buf,
        out,
    );

    draw_gmsf_overlays(
        w,
        lw,
        hh,
        grid_bottom,
        page_start_col,
        page_end_col,
        vp,
        data,
        atlas,
        &mut scratch.label_buf,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsf_ruler(
    w: f32,
    lw: f32,
    hh: f32,
    grid_bottom: f32,
    page_sz: u32,
    start_c: u32,
    end_c: u32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    label_buf2: &mut String,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();

    // Range Highlight
    let (st_c, en_c) = if data.range_start_col <= data.range_end_col {
        (data.range_start_col, data.range_end_col)
    } else {
        (data.range_end_col, data.range_start_col)
    };
    let raw_rx0 = vp.col_to_x(st_c as f32);
    let raw_rx1 = vp.col_to_x(en_c as f32);
    draw_range_highlight(raw_rx0, raw_rx1, lw, w, hh, grid_bottom, out);

    draw_ruler_background(w, lw, hh, p, out);

    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);
    let ruler_tick = color32_to_rgba(p.ruler_tick, 1.0);
    let mut last_gmsf_lbl_x = -9999.0f32;

    if data.gmsf_total_cols > 0 && start_c <= end_c {
        for col_idx in start_c..=end_c {
            let x0 = vp.col_to_x(col_idx as f32);
            let is_beat = col_idx % 4 == 0;
            let is_bar = col_idx % 16 == 0;
            let is_100_boundary = col_idx > 0 && col_idx % page_sz == 0;

            let line_col = if is_100_boundary {
                amber
            } else if is_bar {
                color32_to_rgba(p.grid_bar, 1.0)
            } else if is_beat {
                color32_to_rgba(p.grid_beat, 1.0)
            } else {
                color32_to_rgba(p.grid_cell, 1.0)
            };
            out.push_line(
                0,
                x0,
                hh,
                x0,
                grid_bottom,
                line_col,
                if is_100_boundary { 2.0 } else { 1.0 },
                None,
            );
            let tick_h = if is_bar {
                10.0
            } else if is_beat {
                7.0
            } else {
                4.0
            };
            out.push_line(
                0,
                x0,
                hh - tick_h,
                x0,
                hh - 1.0,
                ruler_tick,
                if is_bar { 2.0 } else { 1.0 },
                None,
            );

            let note_num_1 = (col_idx as u64).saturating_add(1);
            let local_num_1 = (col_idx % page_sz) + 1;
            if vp.pixels_per_col >= 24.0 {
                label_buf.clear();
                if is_beat || vp.pixels_per_col >= 32.0 {
                    let _ = write!(label_buf, "C{note_num_1}");
                } else {
                    let _ = write!(label_buf, "{note_num_1}");
                }
                let style = TextStyle::mono(8);
                let (est_w, _) = atlas.measure_text(label_buf, style);
                let lbl_col = if is_bar {
                    color32_to_rgba(p.ruler_bar_fg, 1.0)
                } else if is_beat {
                    color32_to_rgba(p.ruler_beat_fg, 1.0)
                } else {
                    color32_to_rgba(p.ruler_sub_fg, 1.0)
                };
                if x0 + 2.0 >= last_gmsf_lbl_x && (is_bar || est_w + 2.0 <= vp.pixels_per_col) {
                    if vp.page_mode_100 && vp.current_page > 0 {
                        atlas.layout_text(
                            x0 + 2.0,
                            9.0,
                            label_buf,
                            if is_beat {
                                TextStyle::mono_bold(7)
                            } else {
                                TextStyle::mono(7)
                            },
                            TextAnchor::W,
                            lbl_col,
                            &mut out.layers[0].texts,
                        );
                        label_buf2.clear();
                        let _ = write!(label_buf2, "#{local_num_1}");
                        atlas.layout_text(
                            x0 + 2.0,
                            21.0,
                            label_buf2,
                            TextStyle::mono(7),
                            TextAnchor::W,
                            if is_beat {
                                amber
                            } else {
                                color32_to_rgba(p.ruler_sub_fg, 1.0)
                            },
                            &mut out.layers[0].texts,
                        );
                    } else {
                        atlas.layout_text(
                            x0 + 2.0,
                            hh * 0.5 - 2.0,
                            label_buf,
                            if is_bar {
                                TextStyle::mono_bold(8)
                            } else {
                                TextStyle::mono(8)
                            },
                            TextAnchor::W,
                            lbl_col,
                            &mut out.layers[0].texts,
                        );
                    }
                    last_gmsf_lbl_x = x0 + 2.0 + est_w + 3.0;
                }
            } else if is_bar || (is_beat && vp.pixels_per_col >= 18.0) {
                label_buf.clear();
                let _ = write!(label_buf, "C{note_num_1}");
                let style = TextStyle::mono(8);
                let (est_w, _) = atlas.measure_text(label_buf, style);
                if x0 + 2.0 >= last_gmsf_lbl_x {
                    atlas.layout_text(
                        x0 + 2.0,
                        hh * 0.5 - 2.0,
                        label_buf,
                        style,
                        TextAnchor::W,
                        color32_to_rgba(p.ruler_beat_fg, 1.0),
                        &mut out.layers[0].texts,
                    );
                    last_gmsf_lbl_x = x0 + 2.0 + est_w + 4.0;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsf_cells(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    start_c: u32,
    end_c: u32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let cyan = [0.0, 1.0, 1.0, 1.0];
    let gold = color32_to_rgba(hex("#ffcc00"), 1.0);

    if let Some((er, ec)) = data.selected_empty_gmsf_cell {
        if data.gmsf_total_cols > 0 && ec >= start_c && ec <= end_c && ec < data.gmsf_total_cols {
            let x0 = vp.col_to_x(ec as f32) + 1.0;
            let x1 = x0 + vp.pixels_per_col - 2.0;
            let raw_y0 = vp.row_to_y(er) + 1.0;
            let y1 = raw_y0 + rh - 2.0;
            if y1 > hh + 1.0 {
                out.push_quad(1, x0, raw_y0.max(hh), x1, y1, [0.0; 4], cyan, 2.0, 0.0, 0);
            }
        }
    }

    if data.gmsf_total_cols == 0 || start_c > end_c {
        return;
    }

    let min_char_w = atlas.measure_text("C", TextStyle::mono_bold(7)).0 + 2.0;
    let max_col = end_c.min(data.gmsf_total_cols.saturating_sub(1));
    let start_idx = data.gmsf_cells.partition_point(|c| c.col < start_c);

    for cell in &data.gmsf_cells[start_idx..] {
        if cell.col > max_col {
            break;
        }
        let x0 = vp.col_to_x(cell.col as f32) + 1.0;
        let x1 = x0 + vp.pixels_per_col - 2.0;
        let raw_y0 = vp.row_to_y(cell.row_y) + 1.0;
        let y1 = raw_y0 + rh - 2.0;
        if y1 <= hh + 1.0 {
            continue;
        }
        let y0 = raw_y0.max(hh);
        let show_row_text = (raw_y0 + y1) * 0.5 >= hh + 7.0;
        let cell_w = x1 - x0;
        let is_sel = cell.is_primary_selected || cell.is_multi_selected;
        let out_col = if cell.is_primary_selected {
            white
        } else if cell.is_multi_selected {
            cyan
        } else {
            black
        };
        let out_w = if is_sel { 2.0 } else { 1.0 };

        let mut flags = 0u32;
        if cell_w >= 8.0 {
            flags |= quad_flags::TOP_BEVEL;
        }
        if is_sel && cell_w >= 10.0 {
            flags |= quad_flags::RESIZE_HANDLE;
            if cell.is_primary_selected {
                flags |= quad_flags::RESIZE_PRIMARY_SEL;
            } else {
                flags |= quad_flags::RESIZE_MULTI_SEL;
            }
        }

        let is_hovered = vp.hover_local_pos.is_some_and(|[hx, hy]| {
            hx >= lw && hx <= w && hy >= hh && hx >= x0 && hx <= x1 && hy >= y0 && hy <= y1
        });

        match cell.kind {
            RenderEventKind::AudioGear { slot_count } => {
                flags |= quad_flags::GEAR_GOLD_BEVEL;
                out.push_quad(1, x0, y0, x1, y1, gold, out_col, out_w, 0.0, flags);
                if show_row_text
                    && (x0 + x1) * 0.5 >= lw + 4.0
                    && (is_hovered || cell_w >= min_char_w)
                {
                    label_buf.clear();
                    let _ = write!(label_buf, "@{slot_count}");
                    let style = TextStyle::mono_bold(7);
                    let (tw, _) = atlas.measure_text(label_buf, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text_with_width(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            label_buf,
                            style,
                            TextAnchor::Center,
                            black,
                            Some(tw),
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        draw_hovered_popout_pill(
                            PopoutPillParams {
                                anchor_x0: x0,
                                y0,
                                y1,
                                min_w: cell_w,
                                pad: 4.0,
                                text_w: tw,
                                lw,
                                w,
                                fill_color: gold,
                                vel_frac: 0.0,
                                flags,
                                label: label_buf,
                                style,
                                anchor: TextAnchor::Center,
                                text_y: (y0 + y1) * 0.5,
                                text_color: black,
                            },
                            atlas,
                            out,
                        );
                    }
                }
            }
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                let is_start = matches!(cell.kind, RenderEventKind::RepeatStart);
                let r_col = color32_to_rgba(
                    if is_start {
                        hex("#00c000")
                    } else {
                        hex("#e00040")
                    },
                    1.0,
                );
                let sym = if is_start { "|:" } else { ":|" };
                out.push_quad(1, x0, y0, x1, y1, r_col, out_col, out_w, 0.0, flags);
                if show_row_text
                    && (x0 + x1) * 0.5 >= lw + 4.0
                    && (is_hovered || cell_w >= min_char_w)
                {
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(sym, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text_with_width(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            sym,
                            style,
                            TextAnchor::Center,
                            black,
                            Some(tw),
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        draw_hovered_popout_pill(
                            PopoutPillParams {
                                anchor_x0: x0,
                                y0,
                                y1,
                                min_w: cell_w,
                                pad: 4.0,
                                text_w: tw,
                                lw,
                                w,
                                fill_color: r_col,
                                vel_frac: 0.0,
                                flags,
                                label: sym,
                                style,
                                anchor: TextAnchor::Center,
                                text_y: (y0 + y1) * 0.5,
                                text_color: black,
                            },
                            atlas,
                            out,
                        );
                    }
                }
            }
            RenderEventKind::Note {
                letter,
                accidental,
                instrument_key,
                ..
            } => {
                let fill_col = instrument_rgba(instrument_key, 1.0);
                out.push_quad(1, x0, y0, x1, y1, fill_col, out_col, out_w, 0.0, flags);
                if show_row_text
                    && (x0 + x1) * 0.5 >= lw + 4.0
                    && (is_hovered || cell_w >= min_char_w)
                {
                    label_buf.clear();
                    label_buf.push_str(letter);
                    label_buf.push_str(accidental);
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(label_buf, style);
                    if tw + 3.0 <= cell_w {
                        atlas.layout_text_with_width(
                            (x0 + x1) * 0.5,
                            (y0 + y1) * 0.5,
                            label_buf,
                            style,
                            TextAnchor::Center,
                            white,
                            Some(tw),
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        draw_hovered_popout_pill(
                            PopoutPillParams {
                                anchor_x0: x0,
                                y0,
                                y1,
                                min_w: cell_w,
                                pad: 4.0,
                                text_w: tw,
                                lw,
                                w,
                                fill_color: fill_col,
                                vel_frac: 0.0,
                                flags,
                                label: label_buf,
                                style,
                                anchor: TextAnchor::Center,
                                text_y: (y0 + y1) * 0.5,
                                text_color: white,
                            },
                            atlas,
                            out,
                        );
                    } else {
                        let style_sm = TextStyle::mono_bold(7);
                        let (lw_txt, _) = atlas.measure_text(letter, style_sm);
                        if lw_txt + 2.0 <= cell_w {
                            atlas.layout_text_with_width(
                                (x0 + x1) * 0.5,
                                (y0 + y1) * 0.5,
                                letter,
                                style_sm,
                                TextAnchor::Center,
                                white,
                                Some(lw_txt),
                                &mut out.layers[1].texts,
                            );
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsf_overlays(
    w: f32,
    lw: f32,
    hh: f32,
    grid_bottom: f32,
    page_start_col: u32,
    page_end_col: u32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();
    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);

    if vp.page_mode_100 {
        let px_end = vp.col_to_x(page_end_col as f32);
        draw_page_100_curtain(
            px_end,
            w,
            lw,
            hh,
            grid_bottom,
            vp,
            page_start_col,
            page_end_col,
            amber,
            p,
            atlas,
            label_buf,
            out,
        );
    }

    let tot_cols = data.total_project_cols;
    let ex = vp.col_to_x(tot_cols as f32);
    draw_song_end_line(
        ex,
        lw,
        w,
        hh,
        grid_bottom,
        tot_cols,
        p,
        atlas,
        label_buf,
        out,
    );

    let target_c = data.target_cols.max(1);
    let w_lim_c = data.world_limit_cols.max(1);
    for (lim_col, col_hex, is_target) in [(target_c, "#00ffff", true), (w_lim_c, "#ff3333", false)]
    {
        let lx = vp.col_to_x(lim_col as f32);
        if lx >= lw && lx <= w {
            let line_c = color32_to_rgba(hex(col_hex), 1.0);
            out.push_line(2, lx, 0.0, lx, grid_bottom, line_c, 2.0, Some((6.0, 3.0)));
            let fg = if is_target {
                color32_to_rgba(p.accent_fg, 1.0)
            } else {
                color32_to_rgba(p.danger_fg, 1.0)
            };
            label_buf.clear();
            if is_target {
                let _ = write!(label_buf, "Target ({lim_col})");
            } else {
                let _ = write!(label_buf, "World Limit ({lim_col})");
            }
            atlas.layout_text(
                lx + 4.0,
                10.0,
                label_buf,
                TextStyle::sans_bold(8),
                TextAnchor::W,
                fg,
                &mut out.layers[2].texts,
            );
        }
    }
}
