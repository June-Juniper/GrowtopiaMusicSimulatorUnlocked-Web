//! GMSU unquantized tick-resolution Piano Roll batch generation (ruler, occlusion sweep, events).

use std::fmt::Write as _;

use gms_core_public::registry::STAFF_ROWS;

use crate::atlas::{GlyphAtlas, TextAnchor, TextStyle};
use crate::theme::{color32_to_rgba, hex, instrument_rgba};

use super::super::gpu_types::{quad_flags, SequencerBatch};
use super::super::model::{RenderEventKind, SequencerEventItem, SequencerRenderData};
use super::super::viewport::SequencerViewportState;
use super::{
    draw_hovered_popout_pill, draw_page_100_curtain, draw_range_highlight, draw_ruler_background,
    draw_song_end_line, PopoutPillParams, SequencerBatchScratch, VisibleGmsuItem,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_gmsu_layers(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    dark_mode: bool,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    let st = vp.step_ticks.max(1);
    let start_t = vp.x_to_tick(lw).clamp(0, u32::MAX as i64) as u32;
    let end_t = vp.x_to_tick(w).clamp(0, u32::MAX as i64) as u32;
    let (page_start_col, page_end_col) = vp.page_col_bounds();
    let page_start_t = page_start_col.saturating_mul(st);
    let page_end_t = page_end_col.saturating_mul(st);
    let render_start_t = if vp.page_mode_100 {
        start_t.max(page_start_t)
    } else {
        start_t
    };
    let render_end_t = if vp.page_mode_100 {
        end_t.min(page_end_t)
    } else {
        end_t
    };
    let end_limit = (render_end_t as u64).saturating_add(st as u64);

    draw_gmsu_ruler_and_grid(
        w,
        lw,
        hh,
        grid_bottom,
        st,
        render_start_t,
        render_end_t,
        end_limit,
        vp,
        data,
        dark_mode,
        atlas,
        &mut scratch.label_buf,
        out,
    );

    draw_gmsu_overlays(
        w,
        lw,
        hh,
        grid_bottom,
        st,
        page_start_col,
        page_end_col,
        page_end_t,
        render_start_t,
        render_end_t,
        end_limit,
        vp,
        data,
        atlas,
        &mut scratch.label_buf,
        out,
    );

    draw_gmsu_events(
        w,
        lw,
        hh,
        rh,
        st,
        page_start_t,
        page_end_t,
        render_start_t,
        render_end_t,
        end_t,
        vp,
        data,
        atlas,
        scratch,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsu_ruler_and_grid(
    w: f32,
    lw: f32,
    hh: f32,
    grid_bottom: f32,
    st: u32,
    render_start_t: u32,
    render_end_t: u32,
    end_limit: u64,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    dark_mode: bool,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();

    // Range Highlight
    let (st_t, en_t) = if data.range_start_tick <= data.range_end_tick {
        (data.range_start_tick, data.range_end_tick)
    } else {
        (data.range_end_tick, data.range_start_tick)
    };
    let raw_rx0 = vp.tick_to_x(st_t as f32);
    let raw_rx1 = vp.tick_to_x(en_t as f32);
    draw_range_highlight(raw_rx0, raw_rx1, lw, w, hh, grid_bottom, out);

    // Sub-step snap division lines
    let snap_q = vp.snap_step_ticks;
    if snap_q > 1 && snap_q < st && (snap_q as f32 * vp.pixels_per_tick) >= 6.0 {
        let mut sub_t = ((render_start_t / snap_q) as u64) * (snap_q as u64);
        let st_u64 = st as u64;
        let snap_u64 = snap_q as u64;
        let sub_col = color32_to_rgba(
            if dark_mode {
                hex("#182436")
            } else {
                hex("#d4d0c8")
            },
            1.0,
        );
        while sub_t <= end_limit {
            if !sub_t.is_multiple_of(st_u64) {
                let sx = vp.tick_to_x(sub_t as f32);
                if sx > lw && sx < w {
                    out.push_line(0, sx, hh, sx, grid_bottom, sub_col, 1.0, Some((1.0, 3.0)));
                }
            }
            sub_t = sub_t.saturating_add(snap_u64);
        }
    }

    draw_ruler_background(w, lw, hh, p, out);

    let st_u64 = st as u64;
    let first_step = ((render_start_t / st) as u64) * st_u64;
    let px_per_step = st as f32 * vp.pixels_per_tick;
    let stride: u64 = if px_per_step >= 5.0 {
        1
    } else if px_per_step >= 2.0 {
        4
    } else {
        16
    };

    let page_sz_u64 = vp.page_size_cols.max(1) as u64;
    let mut step_idx = first_step / st_u64;
    let mut curr_t = first_step;
    let mut last_col_right_x = -9999.0f32;
    let mut last_tick_right_x = -9999.0f32;
    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);
    let ruler_tick = color32_to_rgba(p.ruler_tick, 1.0);

    while curr_t <= end_limit {
        if step_idx.is_multiple_of(stride) {
            let x = vp.tick_to_x(curr_t as f32);
            let is_beat = step_idx.is_multiple_of(4);
            let is_bar = step_idx.is_multiple_of(16);
            let is_100_boundary = step_idx > 0 && step_idx.is_multiple_of(page_sz_u64);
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
                x,
                hh,
                x,
                grid_bottom,
                line_col,
                if is_100_boundary { 2.0 } else { 1.0 },
                None,
            );
            let tick_h = if is_bar {
                8.0
            } else if is_beat {
                5.0
            } else {
                3.0
            };
            out.push_line(
                0,
                x,
                hh - tick_h,
                x,
                hh - 1.0,
                ruler_tick,
                if is_bar { 2.0 } else { 1.0 },
                None,
            );

            let note_num_1 = step_idx.saturating_add(1);
            if is_bar || (is_beat && px_per_step >= 16.0) {
                label_buf.clear();
                let _ = write!(label_buf, "C{note_num_1}");
                let style = if is_bar {
                    TextStyle::mono_bold(8)
                } else {
                    TextStyle::mono(8)
                };
                let (est_w, _) = atlas.measure_text(label_buf, style);
                if x + 2.0 >= last_col_right_x
                    && (x + 2.0 + est_w <= x + px_per_step - 1.0 || is_bar)
                {
                    let fg = if is_100_boundary {
                        color32_to_rgba(p.compact_fg, 1.0)
                    } else if is_bar {
                        color32_to_rgba(p.ruler_bar_fg, 1.0)
                    } else {
                        color32_to_rgba(p.ruler_beat_fg, 1.0)
                    };
                    atlas.layout_text(
                        x + 2.0,
                        8.0,
                        label_buf,
                        style,
                        TextAnchor::W,
                        fg,
                        &mut out.layers[0].texts,
                    );
                    last_col_right_x = x + 2.0 + est_w + 4.0;
                }
            } else if px_per_step >= 24.0 && curr_t < (render_end_t as u64) {
                label_buf.clear();
                let _ = write!(label_buf, "{note_num_1}");
                let style = TextStyle::mono(7);
                let (est_w, _) = atlas.measure_text(label_buf, style);
                if x + 2.0 >= last_col_right_x && (x + 2.0 + est_w <= x + px_per_step - 1.0) {
                    atlas.layout_text(
                        x + 2.0,
                        8.0,
                        label_buf,
                        style,
                        TextAnchor::W,
                        color32_to_rgba(p.ruler_sub_fg, 1.0),
                        &mut out.layers[0].texts,
                    );
                    last_col_right_x = x + 2.0 + est_w + 3.0;
                }
            }

            if is_bar || (is_beat && px_per_step >= 20.0) {
                label_buf.clear();
                let _ = write!(label_buf, "t={curr_t}");
                let style = TextStyle::mono(7);
                let (est_tw, _) = atlas.measure_text(label_buf, style);
                let beat_span_px = (if is_beat { 4.0 } else { 16.0 }) * px_per_step;
                if x + 2.0 >= last_tick_right_x && (is_bar || est_tw + 6.0 <= beat_span_px) {
                    let fg = if is_100_boundary {
                        amber
                    } else {
                        color32_to_rgba(p.ruler_sub_fg, 1.0)
                    };
                    atlas.layout_text(
                        x + 2.0,
                        20.0,
                        label_buf,
                        style,
                        TextAnchor::W,
                        fg,
                        &mut out.layers[0].texts,
                    );
                    last_tick_right_x = x + 2.0 + est_tw + 6.0;
                }
            }
        }
        curr_t = curr_t.saturating_add(st_u64);
        step_idx = step_idx.saturating_add(1);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsu_overlays(
    w: f32,
    lw: f32,
    hh: f32,
    grid_bottom: f32,
    st: u32,
    page_start_col: u32,
    page_end_col: u32,
    page_end_t: u32,
    render_start_t: u32,
    render_end_t: u32,
    end_limit: u64,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    let p = vp.theme.palette();
    let st_u64 = st as u64;
    let amber = color32_to_rgba(hex("#ffcc00"), 1.0);

    if vp.page_mode_100 {
        let px_end = vp.tick_to_x(page_end_t as f32);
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
    let track_end_tick = (tot_cols as u64).saturating_mul(st_u64);
    if track_end_tick >= (render_start_t as u64) && track_end_tick <= end_limit {
        let ex = vp.tick_to_x(track_end_tick as f32);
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
    }

    let w_lim_cols = data.world_limit_cols.max(1);
    let limit_tick = (w_lim_cols as u64).saturating_mul(st_u64);
    if limit_tick >= (render_start_t as u64) && limit_tick <= (render_end_t as u64) {
        let lx = vp.tick_to_x(limit_tick as f32);
        if lx >= lw && lx <= w {
            out.push_line(
                2,
                lx,
                0.0,
                lx,
                grid_bottom,
                color32_to_rgba(hex("#ff3333"), 1.0),
                2.0,
                Some((6.0, 3.0)),
            );
            let fg = color32_to_rgba(p.danger_fg, 1.0);
            label_buf.clear();
            let _ = write!(label_buf, "{w_lim_cols}-Step World Limit");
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

/// O(N) per-row backward sweep to compute unoccluded horizontal spans against later notes,
/// reusing hoisted scratch buffers.
fn compute_visible_spans(
    ev_list: &[SequencerEventItem],
    visible: &[VisibleGmsuItem],
    row_stacks: &mut [Vec<(f32, f32)>; STAFF_ROWS],
    stack_merge_tmp: &mut Vec<(f32, f32)>,
    vis_spans: &mut Vec<(f32, f32)>,
) {
    for stack in row_stacks.iter_mut() {
        stack.clear();
    }
    vis_spans.clear();
    vis_spans.resize(visible.len(), (0.0f32, 0.0f32));

    for (idx, item) in visible.iter().enumerate().rev() {
        let r = ev_list[item.ev_idx].row_y as usize;
        if r >= STAFF_ROWS {
            vis_spans[idx] = (item.x0, item.x1);
            continue;
        }
        let stack = &mut row_stacks[r];
        let mut vis_x0 = item.x0;
        let mut vis_x1 = item.x1;

        if stack.last().is_none_or(|&(s, _)| item.x0 <= s) {
            if let Some(&(s0, e0)) = stack.last() {
                if s0 <= item.x0 {
                    vis_x0 = vis_x0.max(e0);
                    if stack.len() >= 2 {
                        let (s1, _) = stack[stack.len() - 2];
                        vis_x1 = vis_x1.min(s1);
                    }
                } else {
                    vis_x1 = vis_x1.min(s0);
                }
            }
            let mut merged_end = item.x1;
            while let Some(&(ts, te)) = stack.last() {
                if ts <= merged_end {
                    merged_end = merged_end.max(te);
                    stack.pop();
                } else {
                    break;
                }
            }
            stack.push((item.x0, merged_end));
        } else {
            for &(s, e) in stack.iter().rev() {
                if e <= vis_x0 {
                    continue;
                }
                if s <= vis_x0 {
                    vis_x0 = vis_x0.max(e);
                } else {
                    vis_x1 = vis_x1.min(s);
                    break;
                }
            }
            let mut ns = item.x0;
            let mut ne = item.x1;
            stack_merge_tmp.clear();
            let mut inserted = false;
            for &(s, e) in stack.iter() {
                if e < ns {
                    if !inserted {
                        stack_merge_tmp.push((ns, ne));
                        inserted = true;
                    }
                    stack_merge_tmp.push((s, e));
                } else if s > ne {
                    stack_merge_tmp.push((s, e));
                } else {
                    ns = ns.min(s);
                    ne = ne.max(e);
                }
            }
            if !inserted {
                stack_merge_tmp.push((ns, ne));
            }
            std::mem::swap(stack, stack_merge_tmp);
        }
        vis_spans[idx] = (vis_x0, vis_x1);
    }
}

#[inline]
fn append_duration_suffix(buf: &mut String, tmp: &mut String, duration_ticks: u32, st: u32) {
    if duration_ticks != st {
        let col_len = duration_ticks as f32 / st as f32;
        if col_len >= 0.25 {
            tmp.clear();
            let _ = write!(tmp, "{col_len:.2}");
            let trimmed = tmp.trim_end_matches('0').trim_end_matches('.');
            buf.push(' ');
            buf.push_str(trimmed);
            buf.push('c');
        } else {
            let _ = write!(buf, " {duration_ticks}t");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gmsu_events(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    st: u32,
    page_start_t: u32,
    page_end_t: u32,
    render_start_t: u32,
    render_end_t: u32,
    end_t: u32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    if vp.page_mode_100 && end_t < page_start_t {
        scratch.visible_gmsu.clear();
        return;
    }
    let ev_list = &data.gmsu_events;
    let cutoff_t: u64 = if vp.page_mode_100 {
        (render_end_t as u64)
            .saturating_add(1)
            .min(page_end_t as u64)
    } else {
        (render_end_t as u64).saturating_add(1)
    };
    let max_dur = if data.project_max_dur > 0 {
        data.project_max_dur
    } else {
        ev_list.iter().map(|e| e.duration_ticks).max().unwrap_or(0)
    };
    // Pad lookback for minimum visual quad widths (up to 16pt for RepeatStart/RepeatEnd + 1pt x0 offset).
    let min_vis_ticks = (17.0 / vp.pixels_per_tick.max(1e-6)).ceil() as u32;
    let start_search_t = render_start_t.saturating_sub(max_dur.max(min_vis_ticks));
    let start_idx = if data.is_dragging_move {
        0
    } else {
        ev_list.partition_point(|e| e.tick < start_search_t)
    };
    let min_vis_x = if vp.page_mode_100 {
        lw.max(vp.tick_to_x(page_start_t as f32))
    } else {
        lw
    };

    let white = [1.0, 1.0, 1.0, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let cyan = [0.0, 1.0, 1.0, 1.0];
    let yellow = [1.0, 1.0, 0.0, 1.0];
    let gold = color32_to_rgba(hex("#ffcc00"), 1.0);

    scratch.visible_gmsu.clear();
    for (offset, ev) in ev_list[start_idx..].iter().enumerate() {
        if (ev.tick as u64) >= cutoff_t {
            if data.is_dragging_move {
                continue;
            } else {
                break;
            }
        }
        let ev_end_t = ev.tick.saturating_add(ev.duration_ticks.max(1));
        let x0 = vp.tick_to_x(ev.tick as f32) + 1.0;
        let x1 = match ev.kind {
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                (vp.tick_to_x(ev_end_t as f32) - 1.0).max(x0 + 16.0)
            }
            _ => (vp.tick_to_x(ev_end_t as f32) - 1.0).max(x0 + 5.0),
        };
        if x1 <= min_vis_x {
            continue;
        }
        let raw_y0 = vp.row_to_y(ev.row_y) + 1.0;
        let y1 = raw_y0 + rh - 2.0;
        if y1 <= hh + 1.0 {
            continue;
        }
        let y0 = raw_y0.max(hh);
        scratch.visible_gmsu.push(VisibleGmsuItem {
            ev_idx: start_idx + offset,
            x0,
            x1,
            y0,
            y1,
            raw_y0,
        });
    }

    let hovered_idx = vp.hover_local_pos.and_then(|[hx, hy]| {
        if hx < lw || hx > w || hy < hh {
            return None;
        }
        scratch
            .visible_gmsu
            .iter()
            .enumerate()
            .rev()
            .find(|(_, item)| hx >= item.x0 && hx <= item.x1 && hy >= item.y0 && hy <= item.y1)
            .map(|(i, _)| i)
    });

    compute_visible_spans(
        ev_list,
        &scratch.visible_gmsu,
        &mut scratch.row_stacks,
        &mut scratch.stack_merge_tmp,
        &mut scratch.vis_spans,
    );

    let min_char_w = atlas.measure_text("C", TextStyle::mono_bold(7)).0 + 3.0;
    let label_buf = &mut scratch.label_buf;
    let label_buf2 = &mut scratch.label_buf2;

    for (idx, item) in scratch.visible_gmsu.iter().enumerate() {
        let ev = &ev_list[item.ev_idx];
        let x0 = item.x0;
        let x1 = item.x1;
        let y0 = item.y0;
        let y1 = item.y1;
        let raw_y0 = item.raw_y0;
        let cell_w = x1 - x0;
        let show_row_text = (raw_y0 + y1) * 0.5 >= hh + 7.0;

        let (raw_vis_x0, raw_vis_x1) = scratch.vis_spans[idx];
        let vis_x0 = raw_vis_x0.max(lw);
        let vis_x1 = raw_vis_x1.min(w);
        let vis_w = (vis_x1 - vis_x0).max(0.0);
        let is_hovered = hovered_idx == Some(idx);

        let is_sel = ev.is_primary_selected || ev.is_multi_selected;
        let outline_col = if ev.is_primary_selected {
            white
        } else if ev.is_multi_selected {
            cyan
        } else {
            black
        };
        let outline_w = if is_sel { 2.0 } else { 1.0 };

        // Yellow delta_tick tether from nearest step grid
        let nearest_grid_t = ((ev.tick as f64 / st as f64).round() as i64) * st as i64;
        let dt = ev.tick as i64 - nearest_grid_t;
        if dt != 0 && dt.unsigned_abs() < st as u64 && cell_w >= 10.0 {
            let gx = vp.tick_to_x(nearest_grid_t as f32);
            let ym = (y0 + y1) * 0.5;
            out.push_line(1, gx, ym, x0, ym, yellow, 1.0, Some((2.0, 2.0)));
        }

        match ev.kind {
            RenderEventKind::RepeatStart | RenderEventKind::RepeatEnd => {
                let is_start = matches!(ev.kind, RenderEventKind::RepeatStart);
                let rep_col = color32_to_rgba(
                    if is_start {
                        hex("#00c000")
                    } else {
                        hex("#e00040")
                    },
                    1.0,
                );
                let sym = if is_start { "|:" } else { ":|" };
                let flags = if cell_w >= 8.0 {
                    quad_flags::TOP_BEVEL
                } else {
                    0
                };
                out.push_quad(
                    1,
                    x0,
                    y0,
                    x1,
                    y1,
                    rep_col,
                    outline_col,
                    outline_w,
                    0.0,
                    flags,
                );
                if show_row_text && vis_w > 0.0 && (is_hovered || vis_w >= min_char_w) {
                    let style = TextStyle::mono_bold(8);
                    let (tw, _) = atlas.measure_text(sym, style);
                    if tw + 3.0 <= vis_w {
                        atlas.layout_text_with_width(
                            (vis_x0 + vis_x1) * 0.5,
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
                                anchor_x0: vis_x0,
                                y0,
                                y1,
                                min_w: vis_w,
                                pad: 4.0,
                                text_w: tw,
                                lw,
                                w,
                                fill_color: rep_col,
                                vel_frac: 0.0,
                                flags: quad_flags::TOP_BEVEL,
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
            RenderEventKind::AudioGear { slot_count } => {
                let mut flags = quad_flags::GEAR_GOLD_BEVEL;
                if cell_w >= 8.0 {
                    flags |= quad_flags::TOP_BEVEL;
                }
                out.push_quad(1, x0, y0, x1, y1, gold, outline_col, outline_w, 0.0, flags);
                if show_row_text && vis_w > 0.0 && (is_hovered || vis_w >= min_char_w) {
                    label_buf.clear();
                    let _ = write!(label_buf, "@Gear({slot_count}) {}%", ev.vol_pct);
                    let style = TextStyle::mono_bold(7);
                    let (full_w, _) = atlas.measure_text(label_buf, style);

                    if full_w + 6.0 <= vis_w {
                        atlas.layout_text(
                            vis_x0 + 3.0,
                            (y0 + y1) * 0.5,
                            label_buf,
                            style,
                            TextAnchor::W,
                            black,
                            &mut out.layers[1].texts,
                        );
                    } else if is_hovered {
                        draw_hovered_popout_pill(
                            PopoutPillParams {
                                anchor_x0: vis_x0,
                                y0,
                                y1,
                                min_w: vis_w,
                                pad: 5.0,
                                text_w: full_w,
                                lw,
                                w,
                                fill_color: gold,
                                vel_frac: 0.0,
                                flags,
                                label: label_buf,
                                style,
                                anchor: TextAnchor::W,
                                text_y: (y0 + y1) * 0.5,
                                text_color: black,
                            },
                            atlas,
                            out,
                        );
                    } else {
                        label_buf.clear();
                        let _ = write!(label_buf, "@{slot_count}");
                        let (short_w, _) = atlas.measure_text(label_buf, style);
                        if short_w + 4.0 <= vis_w {
                            atlas.layout_text_with_width(
                                (vis_x0 + vis_x1) * 0.5,
                                (y0 + y1) * 0.5,
                                label_buf,
                                style,
                                TextAnchor::Center,
                                black,
                                Some(short_w),
                                &mut out.layers[1].texts,
                            );
                        }
                    }
                }
            }
            RenderEventKind::Note {
                note_id,
                letter,
                accidental,
                instrument_key,
            } => {
                let fill_col = instrument_rgba(instrument_key, 1.0);
                let mut flags = 0u32;
                if cell_w >= 8.0 {
                    flags |= quad_flags::TOP_BEVEL;
                }
                if cell_w >= 12.0 {
                    flags |= quad_flags::VELOCITY_BAR;
                }
                if cell_w >= 14.0 {
                    flags |= quad_flags::RESIZE_HANDLE;
                    if ev.is_primary_selected {
                        flags |= quad_flags::RESIZE_PRIMARY_SEL;
                    } else if ev.is_multi_selected {
                        flags |= quad_flags::RESIZE_MULTI_SEL;
                    }
                }
                let vel_frac = (ev.vol_pct as f32 / 100.0).clamp(0.0, 1.0);
                out.push_quad(
                    1,
                    x0,
                    y0,
                    x1,
                    y1,
                    fill_col,
                    outline_col,
                    outline_w,
                    vel_frac,
                    flags,
                );
                if show_row_text && vis_w > 0.0 && (is_hovered || vis_w >= min_char_w) {
                    label_buf.clear();
                    let _ = write!(label_buf, "{letter}{accidental}[{note_id}]");
                    if dt != 0 {
                        let _ = write!(label_buf, "{dt:+}t");
                    }
                    append_duration_suffix(label_buf, label_buf2, ev.duration_ticks, st);

                    let style_lg = TextStyle::mono_bold(8);
                    let style_sm = TextStyle::mono_bold(7);
                    let (full_w, _) = atlas.measure_text(label_buf, style_lg);

                    let full_fits = full_w + 6.0 <= vis_w;
                    let needs_popout = is_hovered && !full_fits;

                    if needs_popout {
                        draw_hovered_popout_pill(
                            PopoutPillParams {
                                anchor_x0: vis_x0,
                                y0,
                                y1,
                                min_w: vis_w,
                                pad: 5.0,
                                text_w: full_w,
                                lw,
                                w,
                                fill_color: fill_col,
                                vel_frac,
                                flags: quad_flags::TOP_BEVEL | quad_flags::VELOCITY_BAR,
                                label: label_buf,
                                style: style_lg,
                                anchor: TextAnchor::W,
                                text_y: (y0 + y1) * 0.5 - 1.0,
                                text_color: white,
                            },
                            atlas,
                            out,
                        );
                    } else {
                        // Pick the longest label variant that strictly fits inside the unoccluded box.
                        let chosen: Option<(TextStyle, f32, bool)> = if full_fits {
                            Some((style_lg, full_w, false))
                        } else {
                            let mut picked = None;
                            if ev.duration_ticks != st {
                                label_buf.clear();
                                label_buf.push_str(letter);
                                label_buf.push_str(accidental);
                                append_duration_suffix(
                                    label_buf,
                                    label_buf2,
                                    ev.duration_ticks,
                                    st,
                                );
                                let (mw, _) = atlas.measure_text(label_buf, style_lg);
                                if mw + 6.0 <= vis_w {
                                    picked = Some((style_lg, mw, false));
                                }
                            }
                            if picked.is_none() {
                                label_buf.clear();
                                label_buf.push_str(letter);
                                label_buf.push_str(accidental);
                                let (sw, _) = atlas.measure_text(label_buf, style_lg);
                                if sw + 4.0 <= vis_w {
                                    picked = Some((style_lg, sw, false));
                                } else {
                                    let (lw_txt, _) = atlas.measure_text(letter, style_sm);
                                    if lw_txt + 3.0 <= vis_w {
                                        picked = Some((style_sm, lw_txt, true));
                                    }
                                }
                            }
                            picked
                        };

                        if let Some((style, tw, use_letter_only)) = chosen {
                            let txt_lbl = if use_letter_only {
                                letter
                            } else {
                                label_buf.as_str()
                            };
                            let left_align = vis_w >= 38.0 && tw + 6.0 <= vis_w;
                            let (tx, anchor) = if left_align {
                                (vis_x0 + 3.0, TextAnchor::W)
                            } else {
                                ((vis_x0 + vis_x1) * 0.5, TextAnchor::Center)
                            };
                            atlas.layout_text_with_width(
                                tx,
                                (y0 + y1) * 0.5 - 1.0,
                                txt_lbl,
                                style,
                                anchor,
                                white,
                                Some(tw),
                                &mut out.layers[1].texts,
                            );
                        }
                    }
                }
            }
        }
    }
}
