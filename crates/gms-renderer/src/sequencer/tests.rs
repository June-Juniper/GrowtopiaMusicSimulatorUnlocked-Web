use std::mem::{offset_of, size_of};

use gms_core_public::models::cells::Cell;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS};

use crate::atlas::{GlyphAtlas, TextInstance};
use crate::theme::ThemeMode;

use super::gpu_types::{UnitVertex, ViewportUniforms};
use super::*;

#[test]
fn gpu_pod_struct_sizes_and_offsets_match_vertex_attr_layouts() {
    assert_eq!(size_of::<ViewportUniforms>(), 16);
    assert_eq!(offset_of!(ViewportUniforms, viewport_info), 0);

    assert_eq!(size_of::<UnitVertex>(), 8);
    assert_eq!(offset_of!(UnitVertex, unit_pos), 0);
    let unit_attrs = wgpu::vertex_attr_array![0 => Float32x2];
    assert_eq!(
        unit_attrs[0].offset,
        offset_of!(UnitVertex, unit_pos) as u64
    );

    assert_eq!(size_of::<QuadInstance>(), 80);
    let quad_attrs = wgpu::vertex_attr_array![
        1 => Float32x4,
        2 => Float32x4,
        3 => Float32x4,
        4 => Float32x4,
        5 => Uint32,
    ];
    assert_eq!(quad_attrs[0].offset, offset_of!(QuadInstance, rect) as u64);
    assert_eq!(
        quad_attrs[1].offset,
        offset_of!(QuadInstance, fill_color) as u64
    );
    assert_eq!(
        quad_attrs[2].offset,
        offset_of!(QuadInstance, outline_color) as u64
    );
    assert_eq!(
        quad_attrs[3].offset,
        offset_of!(QuadInstance, params) as u64
    );
    assert_eq!(quad_attrs[4].offset, offset_of!(QuadInstance, flags) as u64);

    assert_eq!(size_of::<StippleInstance>(), 48);
    let stipple_attrs = wgpu::vertex_attr_array![
        1 => Float32x4,
        2 => Float32x4,
        3 => Uint32,
    ];
    assert_eq!(
        stipple_attrs[0].offset,
        offset_of!(StippleInstance, rect) as u64
    );
    assert_eq!(
        stipple_attrs[1].offset,
        offset_of!(StippleInstance, color) as u64
    );
    assert_eq!(
        stipple_attrs[2].offset,
        offset_of!(StippleInstance, stipple_mode) as u64
    );

    assert_eq!(size_of::<LineInstance>(), 48);
    let line_attrs = wgpu::vertex_attr_array![
        1 => Float32x4,
        2 => Float32x4,
        3 => Float32x4,
    ];
    assert_eq!(
        line_attrs[0].offset,
        offset_of!(LineInstance, endpoints) as u64
    );
    assert_eq!(line_attrs[1].offset, offset_of!(LineInstance, color) as u64);
    assert_eq!(
        line_attrs[2].offset,
        offset_of!(LineInstance, params) as u64
    );

    assert_eq!(size_of::<TextInstance>(), 48);
    let text_attrs = wgpu::vertex_attr_array![
        1 => Float32x4,
        2 => Float32x4,
        3 => Float32x4,
    ];
    assert_eq!(text_attrs[0].offset, offset_of!(TextInstance, rect) as u64);
    assert_eq!(
        text_attrs[1].offset,
        offset_of!(TextInstance, uv_rect) as u64
    );
    assert_eq!(text_attrs[2].offset, offset_of!(TextInstance, color) as u64);

    assert_eq!(size_of::<PolyVertex>(), 24);
    let poly_attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4];
    assert_eq!(poly_attrs[0].offset, offset_of!(PolyVertex, pos) as u64);
    assert_eq!(poly_attrs[1].offset, offset_of!(PolyVertex, color) as u64);
}

#[test]
fn viewport_zoom_and_coordinate_round_trip() {
    let mut vp = SequencerViewportState::default();
    vp.sync_square_grid();
    assert_eq!(vp.pixels_per_col, 28.0);
    assert_eq!(vp.row_height, 28.0);

    vp.zoom(1.25);
    assert!(vp.row_height > 28.0 && vp.row_height <= 60.0);
    assert_eq!(vp.pixels_per_col, vp.row_height);

    let x = vp.col_to_x(10.0);
    assert_eq!(vp.x_to_col(x + 1.0), 10);

    let y = vp.row_to_y(7);
    assert_eq!(vp.y_to_row(y + 2.0), 7);
}

#[test]
fn batch_builder_populates_all_four_z_layers() {
    let mut vp = SequencerViewportState {
        page_mode_100: true,
        playhead_unit: Some(60.0),
        hover_row: Some(3),
        hover_col: Some(2),
        marquee_rect: Some([170.0, 40.0, 310.0, 180.0]),
        show_gpu_hud: true,
        ..Default::default()
    };
    vp.sync_square_grid();

    let data = SequencerRenderData {
        gmsu_events: vec![
            SequencerEventItem {
                tick: 15, // micro-timing delta_tick != 0 triggers yellow tether
                duration_ticks: 120,
                row_y: 2,
                vol_pct: 90,
                kind: RenderEventKind::from_note_id(2, 0),
                is_primary_selected: true,
                is_multi_selected: false,
            },
            SequencerEventItem {
                tick: 240,
                duration_ticks: 120,
                row_y: 5,
                vol_pct: 80,
                kind: RenderEventKind::from_note_id(15, 3),
                is_primary_selected: false,
                is_multi_selected: false,
            },
        ],
        total_project_cols: 16,
        target_cols: 295,
        world_limit_cols: 400,
        range_start_tick: 0,
        range_end_tick: 480,
        adapter_name: "TestGPU".to_string(),
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);

    // Layer 0: 14 rows + ruler + range stipple + ruler labels
    assert!(batch.layers[0].quads.len() >= 15);
    assert!(!batch.layers[0].stipples.is_empty());
    assert!(!batch.layers[0].lines.is_empty());
    assert!(!batch.layers[0].texts.is_empty());

    // Layer 1: 2 events + yellow delta_tick tether + labels
    assert_eq!(batch.layers[1].quads.len(), 2);
    assert!(batch.layers[1].quads[0].flags & quad_flags::TOP_BEVEL != 0);
    assert!(batch.layers[1].quads[0].flags & quad_flags::VELOCITY_BAR != 0);
    assert!(batch.layers[1].quads[0].flags & quad_flags::RESIZE_HANDLE != 0);
    assert!(!batch.layers[1].lines.is_empty()); // yellow delta_tick tether
    assert!(!batch.layers[1].texts.is_empty());

    // Layer 2: marquee stipple + playhead triangle + playhead/song-end lines
    assert!(!batch.layers[2].stipples.is_empty());
    assert_eq!(batch.layers[2].polys.len(), 3);
    assert!(!batch.layers[2].lines.is_empty());

    // Layer 3: sticky 152px sidebar (background + 14 row fills + 14 pitch badges + HUD)
    assert!(batch.layers[3].quads.len() >= 29);
    assert!(batch.layers[3].texts.len() >= 29);
}

#[test]
fn gmsf_mode_batch_builder_and_core_adapters() {
    use gms_core_public::codecs::gmsf_io::GMSFProject;
    use gms_core_public::models::cells::AudioGearCell;
    use gms_core_public::models::gmsu::GMSUEvent;

    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 960;
    proj.events.push(GMSUEvent::new(
        0,
        120,
        0,
        1,
        0,
        100,
        71,
        127,
        Some("piano"),
        None,
    ));
    proj.events.push(GMSUEvent::new(
        120,
        120,
        1,
        15,
        4,
        80,
        0,
        100,
        Some("other"),
        Some(&[1, 0, 4, 5]),
    ));

    let mut data = SequencerRenderData::from_gmsu_project(&proj, Some(0), &[1], None);
    assert_eq!(data.gmsu_events.len(), 2);
    assert!(data.gmsu_events[0].is_primary_selected);
    assert!(data.gmsu_events[1].is_multi_selected);

    let mut grid = vec![vec![Cell::Note(0); 8]; STAFF_ROWS];
    grid[0][0] = Cell::Note(1);
    grid[1][1] = Cell::AudioGear(AudioGearCell::new(15, &[1, 0, 4, 5], 90));
    grid[2][2] = Cell::Note(ID_REPEAT_START);
    grid[2][4] = Cell::Note(ID_REPEAT_END);
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: 15,
        bpm: 120,
        columns: 8,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };
    data.populate_from_gmsf(&gmsf, Some((3, 3)), &[(1, 1)]);
    assert_eq!(data.gmsf_cells.len(), 4);
    assert_eq!(data.selected_empty_gmsf_cell, Some((3, 3)));

    let vp = SequencerViewportState {
        view_mode: SequencerViewMode::Gmsf,
        page_mode_100: true,
        theme: ThemeMode::Light,
        ..Default::default()
    };
    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);

    // 4 occupied cells + 1 empty selected outline
    assert_eq!(batch.layers[1].quads.len(), 5);
    assert!(!batch.layers[1].texts.is_empty());
}

#[test]
fn wgsl_shader_contains_all_required_pipelines() {
    let src = include_str!("../shaders.wgsl");
    for entry in [
        "vs_quad",
        "fs_quad",
        "vs_stipple",
        "fs_stipple",
        "vs_line",
        "fs_line",
        "vs_text",
        "fs_text",
        "vs_poly",
        "fs_poly",
        "@builtin(position)",
        "linear_from_gamma_rgb",
    ] {
        assert!(src.contains(entry), "missing {entry} in shaders.wgsl");
    }
}

#[test]
fn draw_gmsu_layers_handles_u32_max_ticks_without_overflow_or_hang() {
    // Case 1: duration_ticks = u32::MAX with st = 120 and event near u32::MAX
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = u32::MAX;
    proj.events
        .push(gms_core_public::models::gmsu::GMSUEvent::new(
            (u32::MAX - 10) as i64,
            120,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
    let data = SequencerRenderData::from_gmsu_project(&proj, None, &[], Some(120));
    let mut vp = SequencerViewportState {
        step_ticks: 120,
        snap_step_ticks: 30,
        scroll_x_units: (u32::MAX - 2400) as f32,
        ..Default::default()
    };
    vp.sync_square_grid();
    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(1280.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(!batch.layers[0].lines.is_empty());

    // Case 2: exact release infinite-loop trigger (st = 255, render_end_t + st == u32::MAX)
    let vp_loop = SequencerViewportState {
        step_ticks: 255,
        snap_step_ticks: 51,
        pixels_per_tick: 28.0 / 255.0,
        scroll_x_units: 4_294_956_750.0,
        ..Default::default()
    };
    build_sequencer_batches(1280.0, 520.0, &vp_loop, &data, &mut atlas, &mut batch);
    assert!(!batch.layers[0].lines.is_empty());
}

#[test]
fn sequencer_regression_fixes_long_note_zoom_nan_zero_gmsf_cols_and_dur_label() {
    // 1. zoom(NaN / Inf / <= 0) must be a no-op
    let mut vp = SequencerViewportState::default();
    vp.sync_square_grid();
    let orig_rh = vp.row_height;
    let orig_ppc = vp.pixels_per_col;
    vp.zoom(f32::NAN);
    vp.zoom(f32::INFINITY);
    vp.zoom(0.0);
    vp.zoom(-2.0);
    assert_eq!(vp.row_height, orig_rh);
    assert_eq!(vp.pixels_per_col, orig_ppc);

    // 2. Long note > 15360 ticks stays visible when scrolled past tick + 15360
    let mut proj = GMSUProject::new(480, 120.0);
    proj.duration_ticks = 60_000;
    proj.events
        .push(gms_core_public::models::gmsu::GMSUEvent::new(
            0,
            40_000,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
    let data = SequencerRenderData::from_gmsu_project(&proj, None, &[], Some(120));
    assert_eq!(data.project_max_dur, 40_000);
    let mut vp_scrolled = SequencerViewportState {
        step_ticks: 120,
        scroll_x_units: 30_000.0,
        ..Default::default()
    };
    vp_scrolled.sync_square_grid();
    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(1280.0, 520.0, &vp_scrolled, &data, &mut atlas, &mut batch);
    assert_eq!(batch.layers[1].quads.len(), 1);

    // 3. Duplicate "cc" duration label fixed (2.00 cols -> " 2c", not " 2.00cc")
    let mut proj_dur = GMSUProject::new(480, 120.0);
    proj_dur.duration_ticks = 960;
    proj_dur
        .events
        .push(gms_core_public::models::gmsu::GMSUEvent::new(
            0,
            240, // 2 cols at step_ticks=120
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        ));
    let data_dur = SequencerRenderData::from_gmsu_project(&proj_dur, None, &[], Some(120));
    let mut vp_dur = SequencerViewportState {
        step_ticks: 120,
        pixels_per_col: 96.0,
        pixels_per_tick: 96.0 / 120.0,
        square_grid: false,
        ..Default::default()
    };
    vp_dur.clamp_params();
    let mut atlas_dur = GlyphAtlas::new();
    let mut batch_dur = SequencerBatch::default();
    build_sequencer_batches(
        1280.0,
        520.0,
        &vp_dur,
        &data_dur,
        &mut atlas_dur,
        &mut batch_dur,
    );
    // "C[1] 2c" -> 6 visible glyphs (space has 0x0 bitmap), NOT 10 ("C[1] 2.00cc")!
    assert_eq!(batch_dur.layers[1].texts.len(), 6);

    // 4. gmsf_total_cols == 0 draws no phantom column lines
    let empty_gmsf_data = SequencerRenderData {
        gmsf_total_cols: 0,
        ..Default::default()
    };
    let vp_gmsf = SequencerViewportState {
        view_mode: SequencerViewMode::Gmsf,
        ..Default::default()
    };
    let mut batch_gmsf = SequencerBatch::default();
    build_sequencer_batches(
        1280.0,
        520.0,
        &vp_gmsf,
        &empty_gmsf_data,
        &mut atlas_dur,
        &mut batch_gmsf,
    );
    // Only the grid bottom bevel (1) + octave divider (1) + ruler top/bottom bevels (2) = 4 lines (no phantom column lines or labels).
    assert_eq!(batch_gmsf.layers[0].lines.len(), 4);
    assert!(batch_gmsf.layers[0].texts.is_empty());

    // 5. from_gmsu_project extends total_project_cols to trailing notes past duration_ticks
    let mut proj_trail = GMSUProject::new(480, 120.0);
    proj_trail.duration_ticks = 240; // 2 cols
    proj_trail
        .events
        .push(gms_core_public::models::gmsu::GMSUEvent::new(
            480,
            240,
            0,
            1,
            0,
            100,
            60,
            100,
            Some("piano"),
            None,
        )); // ends at 720 => 6 cols
    let data_trail = SequencerRenderData::from_gmsu_project(&proj_trail, None, &[], Some(120));
    assert_eq!(data_trail.total_project_cols, 6);

    // 6. sync_square_grid keeps pixels_per_col == pixels_per_tick * step_ticks when row_height/st < 0.01
    let mut vp_sq = SequencerViewportState {
        square_grid: true,
        row_height: 14.0,
        step_ticks: 1920,
        ..Default::default()
    };
    vp_sq.sync_square_grid();
    assert!((vp_sq.pixels_per_tick - 0.01).abs() < 1e-6);
    assert!((vp_sq.pixels_per_col - vp_sq.pixels_per_tick * 1920.0).abs() < 1e-4);
}

#[test]
fn r1_static_batch_plus_playhead_matches_full_batch_byte_for_byte() {
    use super::batch::{
        build_playhead_primitives, build_static_sequencer_batches, SequencerBatchScratch,
    };
    use super::gpu::StaticBatchKey;

    let mut vp1 = SequencerViewportState {
        page_mode_100: true,
        playhead_unit: Some(120.0),
        hover_row: Some(2),
        hover_col: Some(4),
        marquee_rect: Some([180.0, 50.0, 320.0, 160.0]),
        ..Default::default()
    };
    vp1.sync_square_grid();

    let mut vp2 = vp1.clone();
    vp2.playhead_unit = Some(360.0);

    // Changing only playhead_unit (while remaining Some) must keep StaticBatchKey identical.
    let key1 = StaticBatchKey::from_inputs(1280.0, 520.0, 1.0, true, 0, &vp1);
    let key2 = StaticBatchKey::from_inputs(1280.0, 520.0, 1.0, true, 0, &vp2);
    assert_eq!(key1, key2);

    // Transitioning playhead Some -> None must invalidate StaticBatchKey (ghost cursor toggles).
    let mut vp_none = vp1.clone();
    vp_none.playhead_unit = None;
    let key_none = StaticBatchKey::from_inputs(1280.0, 520.0, 1.0, true, 0, &vp_none);
    assert_ne!(key1, key_none);

    let data = SequencerRenderData {
        gmsu_events: vec![
            SequencerEventItem {
                tick: 0,
                duration_ticks: 120,
                row_y: 1,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(1, 0),
                is_primary_selected: true,
                is_multi_selected: false,
            },
            SequencerEventItem {
                tick: 240,
                duration_ticks: 240,
                row_y: 4,
                vol_pct: 75,
                kind: RenderEventKind::from_note_id(15, 2),
                is_primary_selected: false,
                is_multi_selected: true,
            },
        ],
        total_project_cols: 32,
        target_cols: 295,
        world_limit_cols: 400,
        ..Default::default()
    };

    // Build full batch for vp2 directly
    let mut atlas_full = GlyphAtlas::new();
    let mut full_batch = SequencerBatch::default();
    build_sequencer_batches(1280.0, 520.0, &vp2, &data, &mut atlas_full, &mut full_batch);

    // Build static batch from vp1, then attach vp2's playhead primitives (R1 fast path)
    let mut atlas_cached = GlyphAtlas::new();
    let mut cached_batch = SequencerBatch::default();
    let mut scratch = SequencerBatchScratch::default();
    build_static_sequencer_batches(
        1280.0,
        520.0,
        &vp1,
        &data,
        &mut atlas_cached,
        &mut scratch,
        &mut cached_batch,
    );
    let (ph_line, ph_tri) =
        build_playhead_primitives(1280.0, &vp2).expect("playhead at tick 360 is visible");
    cached_batch.layers[2].lines.push(ph_line);
    cached_batch.layers[2].polys.extend_from_slice(&ph_tri);

    for layer in 0..4 {
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&full_batch.layers[layer].quads),
            bytemuck::cast_slice::<_, u8>(&cached_batch.layers[layer].quads),
            "layer {layer} quads mismatch"
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&full_batch.layers[layer].stipples),
            bytemuck::cast_slice::<_, u8>(&cached_batch.layers[layer].stipples),
            "layer {layer} stipples mismatch"
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&full_batch.layers[layer].lines),
            bytemuck::cast_slice::<_, u8>(&cached_batch.layers[layer].lines),
            "layer {layer} lines mismatch"
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&full_batch.layers[layer].polys),
            bytemuck::cast_slice::<_, u8>(&cached_batch.layers[layer].polys),
            "layer {layer} polys mismatch"
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&full_batch.layers[layer].texts),
            bytemuck::cast_slice::<_, u8>(&cached_batch.layers[layer].texts),
            "layer {layer} texts mismatch"
        );
    }
}

#[test]
fn r2_gmsf_column_major_order_and_binary_search_culling_parity() {
    use gms_core_public::codecs::gmsf_io::GMSFProject;

    let total_cols = 200usize;
    let mut grid = vec![vec![Cell::Note(0); total_cols]; STAFF_ROWS];
    // Scatter notes across columns and rows
    for c in (0..total_cols).step_by(3) {
        let r = c % STAFF_ROWS;
        grid[r][c] = Cell::Note(((c % 11) + 1) as u8);
        if c % 6 == 0 {
            let r2 = (r + 5) % STAFF_ROWS;
            grid[r2][c] = Cell::Note(2);
        }
    }
    let gmsf = GMSFProject {
        ver: 1,
        magic: 0,
        audio_gear_id: 15,
        bpm: 120,
        columns: total_cols,
        rows: STAFF_ROWS,
        grid,
        metadata: String::new(),
    };

    let mut data = SequencerRenderData::default();
    data.populate_from_gmsf(&gmsf, None, &[]);

    // Verify strictly non-decreasing column-major order
    for pair in data.gmsf_cells.windows(2) {
        assert!(
            (pair[0].col, pair[0].row_y) < (pair[1].col, pair[1].row_y),
            "gmsf_cells not strictly column-major: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    // Scroll to the middle of the sheet (col 80) and verify only visible columns are emitted
    let vp = SequencerViewportState {
        view_mode: SequencerViewMode::Gmsf,
        scroll_x_units: 80.0,
        pixels_per_col: 28.0,
        row_height: 28.0,
        ..Default::default()
    };
    let w = 600.0;
    let start_c = vp.x_to_col(vp.sidebar_width);
    let end_c = (vp.x_to_col(w) + 1).min(data.gmsf_total_cols.saturating_sub(1));

    let expected_visible_count = data
        .gmsf_cells
        .iter()
        .filter(|c| c.col >= start_c && c.col <= end_c)
        .count();
    assert!(expected_visible_count > 0 && expected_visible_count < data.gmsf_cells.len());

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(w, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert_eq!(batch.layers[1].quads.len(), expected_visible_count);
}

#[test]
fn mid_batch_atlas_growth_rebuilds_text_uvs_to_post_growth_coordinates() {
    use super::batch::{build_static_sequencer_batches, SequencerBatchScratch};

    let defs = egui::FontDefinitions::default();
    let hack_bytes: &[u8] = defs
        .font_data
        .get("Hack")
        .map(|d| d.font.as_ref())
        .expect("embedded Hack font");
    let ubuntu_bytes: &[u8] = defs
        .font_data
        .get("Ubuntu-Light")
        .map(|d| d.font.as_ref())
        .unwrap_or(hack_bytes);

    // Start at the minimum 256x256 atlas with high DPR so distinct ruler/note/sidebar/HUD glyphs
    // overflow 256x256 and trigger grow_atlas() mid-batch.
    let mut atlas =
        GlyphAtlas::from_font_bytes(ubuntu_bytes, hack_bytes, 256).expect("small atlas init");
    atlas.set_dpr(3.0);
    assert_eq!(atlas.atlas_size(), 256);
    let gen_before = atlas.generation();

    let mut vp = SequencerViewportState {
        page_mode_100: true,
        playhead_unit: Some(120.0),
        hover_row: Some(3),
        hover_col: Some(2),
        show_gpu_hud: true,
        ..Default::default()
    };
    vp.sync_square_grid();

    let data = SequencerRenderData {
        gmsu_events: vec![
            SequencerEventItem {
                tick: 0,
                duration_ticks: 240,
                row_y: 1,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(1, 0),
                is_primary_selected: true,
                is_multi_selected: false,
            },
            SequencerEventItem {
                tick: 240,
                duration_ticks: 240,
                row_y: 5,
                vol_pct: 80,
                kind: RenderEventKind::from_note_id(15, 4),
                is_primary_selected: false,
                is_multi_selected: false,
            },
        ],
        total_project_cols: 32,
        target_cols: 295,
        world_limit_cols: 400,
        adapter_name: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*()"
            .to_string(),
        ..Default::default()
    };

    let mut scratch = SequencerBatchScratch::default();
    let mut batch_grown = SequencerBatch::default();
    build_static_sequencer_batches(
        1280.0,
        520.0,
        &vp,
        &data,
        &mut atlas,
        &mut scratch,
        &mut batch_grown,
    );

    // Confirm grow_atlas() actually fired mid-batch and text was emitted across multiple layers.
    assert!(
        atlas.atlas_size() > 256,
        "expected atlas to grow beyond 256, got {}",
        atlas.atlas_size()
    );
    let gen_after = atlas.generation();
    assert!(
        gen_after > gen_before,
        "expected atlas generation to advance during batch build"
    );
    assert!(
        !batch_grown.layers[0].texts.is_empty(),
        "expected Layer 0 ruler text before mid-batch growth"
    );
    assert!(
        !batch_grown.layers[3].texts.is_empty(),
        "expected Layer 3 sidebar/HUD text"
    );

    // Build a reference batch on the already-grown atlas (no further growth) and assert every
    // emitted TextInstance matches post-growth coordinates exactly.
    let mut batch_ref = SequencerBatch::default();
    build_static_sequencer_batches(
        1280.0,
        520.0,
        &vp,
        &data,
        &mut atlas,
        &mut scratch,
        &mut batch_ref,
    );
    assert_eq!(
        atlas.generation(),
        gen_after,
        "reference pass must not grow atlas again"
    );

    for layer in 0..4 {
        assert_eq!(
            batch_grown.layers[layer].texts.len(),
            batch_ref.layers[layer].texts.len(),
            "layer {layer} text count mismatch"
        );
        for (idx, (got, expected)) in batch_grown.layers[layer]
            .texts
            .iter()
            .zip(batch_ref.layers[layer].texts.iter())
            .enumerate()
        {
            assert_eq!(
                got.uv_rect, expected.uv_rect,
                "layer {layer} glyph {idx} uv_rect stale after mid-batch grow_atlas"
            );
            assert_eq!(
                got.rect, expected.rect,
                "layer {layer} glyph {idx} rect mismatch"
            );
            assert_eq!(
                got.color, expected.color,
                "layer {layer} glyph {idx} color mismatch"
            );
        }
    }
}
