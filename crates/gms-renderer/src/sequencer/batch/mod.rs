//! CPU-side 4-layer sequencer batch builder and shared overlay/ruler/pill helpers.

pub mod gmsf;
pub mod gmsu;
pub mod sidebar;

use std::fmt::Write as _;

use gms_core_public::registry::STAFF_ROWS;

use crate::atlas::{GlyphAtlas, TextAnchor, TextStyle};
use crate::theme::{color32_to_rgba, hex, ThemePalette};

use super::gpu_types::{LineInstance, PolyVertex, SequencerBatch};
use super::model::{SequencerRenderData, SequencerToolMode, SequencerViewMode};
use super::viewport::SequencerViewportState;

/// Visible GMSU event record storing index into `SequencerRenderData::gmsu_events`
/// so [`SequencerBatchScratch`] can be stored persistently without lifetimes.
#[derive(Clone, Copy, Debug)]
pub(super) struct VisibleGmsuItem {
    pub(super) ev_idx: usize,
    pub(super) x0: f32,
    pub(super) x1: f32,
    pub(super) y0: f32,
    pub(super) y1: f32,
    pub(super) raw_y0: f32,
}

/// Reusable CPU-side scratch buffers hoisted onto `SequencerGpuResources` to eliminate
/// per-frame heap allocations during sequencer batch generation.
#[derive(Default)]
pub(crate) struct SequencerBatchScratch {
    pub(super) label_buf: String,
    pub(super) label_buf2: String,
    pub(super) visible_gmsu: Vec<VisibleGmsuItem>,
    pub(super) row_stacks: [Vec<(f32, f32)>; STAFF_ROWS],
    pub(super) stack_merge_tmp: Vec<(f32, f32)>,
    pub(super) vis_spans: Vec<(f32, f32)>,
}

/// Populates all 4 Z-order layers (including the playhead) for the given viewport size,
/// camera state, data, and glyph atlas.
pub fn build_sequencer_batches(
    width_pt: f32,
    height_pt: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    out: &mut SequencerBatch,
) {
    let mut scratch = SequencerBatchScratch::default();
    build_static_sequencer_batches(width_pt, height_pt, vp, data, atlas, &mut scratch, out);
    if let Some((line, tri)) = build_playhead_primitives(width_pt, vp) {
        out.layers[2].lines.push(line);
        out.layers[2].polys.extend_from_slice(&tri);
    }
}

/// Populates all 4 Z-order layers **excluding** the dynamic playhead line and triangle,
/// reusing `scratch` buffers. Pair with [`build_playhead_primitives`] for R1 static-layer caching.
///
/// If rasterizing glyphs during batch construction grows `atlas` (bumping
/// [`GlyphAtlas::generation`]), this rebuilds once more against the post-growth atlas so every
/// emitted [`TextInstance::uv_rect`](crate::atlas::TextInstance::uv_rect) matches the final atlas
/// coordinates.
pub(crate) fn build_static_sequencer_batches(
    width_pt: f32,
    height_pt: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    let gen_before = atlas.generation();
    build_static_sequencer_batches_once(width_pt, height_pt, vp, data, atlas, scratch, out);
    if atlas.generation() != gen_before {
        build_static_sequencer_batches_once(width_pt, height_pt, vp, data, atlas, scratch, out);
    }
}

fn build_static_sequencer_batches_once(
    width_pt: f32,
    height_pt: f32,
    vp: &SequencerViewportState,
    data: &SequencerRenderData,
    atlas: &mut GlyphAtlas,
    scratch: &mut SequencerBatchScratch,
    out: &mut SequencerBatch,
) {
    out.clear();
    let w = width_pt.max(1.0);
    let h = height_pt.max(1.0);
    let lw = vp.sidebar_width;
    let hh = vp.header_height;
    let rh = vp.row_height;
    let grid_bottom = vp.grid_bottom();
    let p = vp.theme.palette();
    let dark_mode = vp.theme.is_dark();

    // Layer 0: Base Grid & Row Bands
    draw_base_grid(w, h, lw, hh, rh, grid_bottom, vp, p, out);

    match vp.view_mode {
        SequencerViewMode::Gmsu => {
            gmsu::draw_gmsu_layers(
                w,
                lw,
                hh,
                rh,
                grid_bottom,
                vp,
                data,
                dark_mode,
                atlas,
                scratch,
                out,
            );
        }
        SequencerViewMode::Gmsf => {
            gmsf::draw_gmsf_layers(
                w,
                lw,
                hh,
                rh,
                grid_bottom,
                vp,
                data,
                dark_mode,
                atlas,
                scratch,
                out,
            );
        }
    }

    // Layer 2 (static): Marquee Selection & Ghost Cursor
    draw_layer2_static_overlays(w, lw, hh, rh, grid_bottom, vp, out);

    // Layer 3: Sticky Left Row Sidebar & Optional GPU Telemetry HUD Pill
    sidebar::draw_sidebar_and_hud(w, lw, hh, rh, grid_bottom, vp, data, atlas, scratch, out);
}

/// Builds the dynamic playhead vertical line + top triangle primitives (Layer 2) if visible.
pub(crate) fn build_playhead_primitives(
    width_pt: f32,
    vp: &SequencerViewportState,
) -> Option<(LineInstance, [PolyVertex; 3])> {
    let pu = vp.playhead_unit?;
    let w = width_pt.max(1.0);
    let lw = vp.sidebar_width;
    let px = match vp.view_mode {
        SequencerViewMode::Gmsu => vp.tick_to_x(pu),
        SequencerViewMode::Gmsf => vp.col_to_x(pu) + vp.pixels_per_col * 0.5,
    };
    if !px.is_finite() || px < lw || px > w {
        return None;
    }
    let grid_bottom = vp.grid_bottom();
    let green = color32_to_rgba(hex("#00ff00"), 1.0);
    let line = LineInstance {
        endpoints: [px, 0.0, px, grid_bottom],
        color: green,
        params: [2.0, 0.0, 0.0, 0.0],
    };
    let tri = [
        PolyVertex {
            pos: [px - 6.0, 0.0],
            color: green,
        },
        PolyVertex {
            pos: [px + 6.0, 0.0],
            color: green,
        },
        PolyVertex {
            pos: [px, 10.0],
            color: green,
        },
    ];
    Some((line, tri))
}

#[allow(clippy::too_many_arguments)]
fn draw_base_grid(
    w: f32,
    h: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    p: &ThemePalette,
    out: &mut SequencerBatch,
) {
    if h > grid_bottom {
        out.push_quad(
            0,
            0.0,
            grid_bottom,
            w,
            h,
            color32_to_rgba(p.bg, 1.0),
            [0.0; 4],
            0.0,
            0.0,
            0,
        );
        out.push_line(
            0,
            0.0,
            grid_bottom + 0.5,
            w,
            grid_bottom + 0.5,
            color32_to_rgba(p.bevel_mid, 1.0),
            1.0,
            None,
        );
    }

    let grid_cell_rgba = color32_to_rgba(p.grid_cell, 1.0);
    let octave_rgba = color32_to_rgba(p.octave_line, 1.0);
    for r in 0..STAFF_ROWS {
        let y0 = vp.row_to_y(r as u8);
        let y1 = y0 + rh;
        if y1 <= hh {
            continue;
        }
        let cy0 = y0.max(hh);
        let is_hover = vp.hover_row == Some(r as u8);
        let row_col = if is_hover {
            p.row_hover
        } else if r % 2 == 0 {
            p.row_even
        } else {
            p.row_odd
        };
        out.push_quad(
            0,
            lw,
            cy0,
            w,
            y1,
            color32_to_rgba(row_col, 1.0),
            grid_cell_rgba,
            1.0,
            0.0,
            0,
        );
        if r == 7 && y0 >= hh {
            out.push_line(0, lw, y0, w, y0, octave_rgba, 2.0, None);
        }
    }
}

fn draw_layer2_static_overlays(
    w: f32,
    lw: f32,
    hh: f32,
    rh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    out: &mut SequencerBatch,
) {
    if let Some([mx0, my0, mx1, my1]) = vp.marquee_rect {
        let bx0 = mx0.min(mx1).max(lw);
        let bx1 = mx0.max(mx1).min(w);
        let by0 = my0.min(my1).max(hh);
        let by1 = my0.max(my1).min(grid_bottom);
        if bx1 > bx0 && by1 > by0 {
            out.push_stipple(
                2,
                bx0,
                by0,
                bx1,
                by1,
                color32_to_rgba(hex("#005577"), 1.0),
                false,
            );
            out.push_dashed_rect_outline(
                2,
                bx0,
                by0,
                bx1,
                by1,
                color32_to_rgba(hex("#00ffff"), 1.0),
                1.0,
                Some((3.0, 2.0)),
            );
        }
    }

    if let (Some(h_row), Some(h_col)) = (vp.hover_row, vp.hover_col) {
        if vp.playhead_unit.is_none() {
            let st = vp.step_ticks.max(1);
            let (hx0, hx1) = match vp.view_mode {
                SequencerViewMode::Gmsu => {
                    let ht0 = vp.hover_tick.unwrap_or_else(|| h_col.saturating_mul(st));
                    let preview_dur = if vp.tool_mode == SequencerToolMode::Draw {
                        vp.draw_duration_ticks.max(1)
                    } else if vp.snap_step_ticks > 1 {
                        vp.snap_step_ticks
                    } else {
                        (st / 8).max(4)
                    };
                    let x0 = vp.tick_to_x(ht0 as f32);
                    let x1 = vp
                        .tick_to_x(ht0.saturating_add(preview_dur) as f32)
                        .max(x0 + 4.0);
                    (x0, x1)
                }
                SequencerViewMode::Gmsf => {
                    let x0 = vp.col_to_x(h_col as f32);
                    (x0, x0 + vp.pixels_per_col)
                }
            };
            let hy0 = vp.row_to_y(h_row);
            let hy1 = hy0 + rh;
            if hx1 > lw && hx0 < w && hy1 > hh {
                let outline_col = match vp.tool_mode {
                    SequencerToolMode::Draw => hex("#ffff00"),
                    SequencerToolMode::Erase => hex("#ff5555"),
                    SequencerToolMode::Select => hex("#00ffff"),
                };
                out.push_dashed_rect_outline(
                    2,
                    hx0.max(lw),
                    hy0.max(hh),
                    hx1.min(w),
                    hy1,
                    color32_to_rgba(outline_col, 1.0),
                    1.0,
                    Some((2.0, 2.0)),
                );
            }
        }
    }
}

pub(super) fn draw_ruler_background(
    w: f32,
    lw: f32,
    hh: f32,
    p: &ThemePalette,
    out: &mut SequencerBatch,
) {
    out.push_quad(
        0,
        lw,
        0.0,
        w,
        hh,
        color32_to_rgba(p.ruler_bg, 1.0),
        color32_to_rgba(p.bevel_mid, 1.0),
        1.0,
        0.0,
        0,
    );
    out.push_line(
        0,
        lw,
        0.5,
        w,
        0.5,
        color32_to_rgba(p.bevel_light, 1.0),
        1.0,
        None,
    );
    out.push_line(
        0,
        lw,
        hh - 0.5,
        w,
        hh - 0.5,
        color32_to_rgba(p.bevel_dark, 1.0),
        1.0,
        None,
    );
}

pub(super) fn draw_range_highlight(
    raw_rx0: f32,
    raw_rx1: f32,
    lw: f32,
    w: f32,
    hh: f32,
    grid_bottom: f32,
    out: &mut SequencerBatch,
) {
    let rx0 = raw_rx0.max(lw);
    let rx1 = raw_rx1.min(w);
    if rx1 > rx0 {
        out.push_stipple(
            0,
            rx0,
            hh,
            rx1,
            grid_bottom,
            color32_to_rgba(hex("#00384d"), 1.0),
            false,
        );
        let cyan = color32_to_rgba(hex("#00ffff"), 1.0);
        if raw_rx0 >= lw && raw_rx0 <= w {
            out.push_line(
                0,
                raw_rx0,
                hh,
                raw_rx0,
                grid_bottom,
                cyan,
                1.0,
                Some((4.0, 2.0)),
            );
        }
        if raw_rx1 >= lw && raw_rx1 <= w {
            out.push_line(
                0,
                raw_rx1,
                hh,
                raw_rx1,
                grid_bottom,
                cyan,
                1.0,
                Some((4.0, 2.0)),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_page_100_curtain(
    px_end: f32,
    w: f32,
    lw: f32,
    hh: f32,
    grid_bottom: f32,
    vp: &SequencerViewportState,
    page_start_col: u32,
    page_end_col: u32,
    amber: [f32; 4],
    p: &ThemePalette,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    if px_end >= lw && px_end < w {
        out.push_stipple(
            2,
            px_end,
            hh,
            w,
            grid_bottom,
            color32_to_rgba(hex("#050505"), 1.0),
            true,
        );
        out.push_line(
            2,
            px_end,
            0.0,
            px_end,
            grid_bottom,
            amber,
            2.0,
            Some((4.0, 2.0)),
        );
        label_buf.clear();
        let _ = write!(
            label_buf,
            "End of Page {} (Steps {}..{})",
            vp.current_page + 1,
            page_start_col + 1,
            page_end_col
        );
        let fg = color32_to_rgba(p.compact_fg, 1.0);
        atlas.layout_text(
            px_end + 6.0,
            hh * 0.5 - 2.0,
            label_buf,
            TextStyle::sans_bold(8),
            TextAnchor::W,
            fg,
            &mut out.layers[2].texts,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_song_end_line(
    ex: f32,
    lw: f32,
    w: f32,
    hh: f32,
    grid_bottom: f32,
    tot_cols: u32,
    p: &ThemePalette,
    atlas: &mut GlyphAtlas,
    label_buf: &mut String,
    out: &mut SequencerBatch,
) {
    if ex >= lw && ex <= w {
        let song_end_col = color32_to_rgba(hex("#00ff88"), 1.0);
        out.push_line(
            2,
            ex,
            0.0,
            ex,
            grid_bottom,
            song_end_col,
            2.0,
            Some((4.0, 2.0)),
        );
        let fg = color32_to_rgba(p.ok_fg, 1.0);
        label_buf.clear();
        let _ = write!(
            label_buf,
            "Song End ({tot_cols} Steps) — Draw here or +Step to extend"
        );
        atlas.layout_text(
            ex + 4.0,
            hh - 10.0,
            label_buf,
            TextStyle::sans_bold(8),
            TextAnchor::W,
            fg,
            &mut out.layers[2].texts,
        );
    }
}

pub(super) struct PopoutPillParams<'a> {
    pub anchor_x0: f32,
    pub y0: f32,
    pub y1: f32,
    pub min_w: f32,
    pub pad: f32,
    pub text_w: f32,
    pub lw: f32,
    pub w: f32,
    pub fill_color: [f32; 4],
    pub vel_frac: f32,
    pub flags: u32,
    pub label: &'a str,
    pub style: TextStyle,
    pub anchor: TextAnchor,
    pub text_y: f32,
    pub text_color: [f32; 4],
}

pub(super) fn draw_hovered_popout_pill(
    params: PopoutPillParams<'_>,
    atlas: &mut GlyphAtlas,
    out: &mut SequencerBatch,
) {
    let pill_w = (params.text_w + params.pad * 2.0).max(params.min_w);
    let px0 = params
        .anchor_x0
        .max(params.lw + 1.0)
        .min((params.w - 2.0 - pill_w).max(params.lw + 1.0));
    let px1 = px0 + pill_w;
    out.push_quad(
        2,
        px0,
        params.y0,
        px1,
        params.y1,
        params.fill_color,
        [1.0, 1.0, 1.0, 1.0],
        1.5,
        params.vel_frac,
        params.flags,
    );
    let tx = match params.anchor {
        TextAnchor::W => px0 + params.pad,
        _ => (px0 + px1) * 0.5,
    };
    atlas.layout_text_with_width(
        tx,
        params.text_y,
        params.label,
        params.style,
        params.anchor,
        params.text_color,
        Some(params.text_w),
        &mut out.layers[2].texts,
    );
}
