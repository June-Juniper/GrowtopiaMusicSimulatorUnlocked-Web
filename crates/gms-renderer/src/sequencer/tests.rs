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

#[test]
fn per_viewport_glyph_atlases_are_isolated_from_midframe_wipe_or_growth() {
    let (sans, mono) = GlyphAtlas::load_default_fonts();
    let mut atlas_vp0 = GlyphAtlas::from_shared_fonts(
        std::sync::Arc::clone(&sans),
        std::sync::Arc::clone(&mono),
        512,
    );
    let mut atlas_vp1 = GlyphAtlas::from_shared_fonts(sans, mono, 512);

    let mut insts0 = Vec::new();
    atlas_vp0.layout_text(
        10.0,
        20.0,
        "C1#",
        crate::atlas::TextStyle::mono_bold(8),
        crate::atlas::TextAnchor::W,
        [1.0; 4],
        &mut insts0,
    );
    let gen0_before = atlas_vp0.generation();
    let size0_before = atlas_vp0.atlas_size();
    let cached0_before = atlas_vp0.cached_glyph_count();
    let uvs0_before: Vec<[f32; 4]> = insts0.iter().map(|t| t.uv_rect).collect();

    // Saturate and reset vp1's atlas via DPR changes + large glyphs; vp0 must remain untouched.
    atlas_vp1.set_dpr(3.5);
    let mut insts1 = Vec::new();
    for ch in ('\u{00C0}'..='\u{024F}').take(150) {
        let mut s = [0u8; 4];
        let txt = ch.encode_utf8(&mut s);
        atlas_vp1.layout_text(
            0.0,
            0.0,
            txt,
            crate::atlas::TextStyle::sans_bold(32),
            crate::atlas::TextAnchor::W,
            [1.0; 4],
            &mut insts1,
        );
    }
    atlas_vp1.begin_frame();

    assert_eq!(atlas_vp0.generation(), gen0_before);
    assert_eq!(atlas_vp0.atlas_size(), size0_before);
    assert_eq!(atlas_vp0.cached_glyph_count(), cached0_before);

    let mut insts0_after = Vec::new();
    atlas_vp0.layout_text(
        10.0,
        20.0,
        "C1#",
        crate::atlas::TextStyle::mono_bold(8),
        crate::atlas::TextAnchor::W,
        [1.0; 4],
        &mut insts0_after,
    );
    let uvs0_after: Vec<[f32; 4]> = insts0_after.iter().map(|t| t.uv_rect).collect();
    assert_eq!(uvs0_before, uvs0_after);
}

#[test]
fn gmsu_long_note_label_span_clamped_to_visible_viewport_and_pops_out() {
    // Note spans ticks 0..2400 (20 columns wide). Scroll to tick 2220 so only 1.5 columns (42px)
    // remain visible to the right of the 152px sidebar.
    let mut vp = SequencerViewportState {
        step_ticks: 120,
        scroll_x_units: 2220.0,
        ..Default::default()
    };
    vp.sync_square_grid();
    let lw = vp.sidebar_width;
    let w = 800.0;

    let data = SequencerRenderData {
        gmsu_events: vec![SequencerEventItem {
            tick: 0,
            duration_ticks: 2400,
            row_y: 2,
            vol_pct: 100,
            kind: RenderEventKind::from_note_id(1, 0),
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        total_project_cols: 32,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(w, 520.0, &vp, &data, &mut atlas, &mut batch);

    // Every Layer 1 note label glyph must stay inside [lw, w], never hidden behind sidebar.
    assert!(
        !batch.layers[1].texts.is_empty(),
        "expected visible portion of long note to emit a short label"
    );
    for t in &batch.layers[1].texts {
        assert!(
            t.rect[0] >= lw && t.rect[2] <= w,
            "label glyph leaked outside [lw={lw}, w={w}]: {:?}",
            t.rect
        );
    }

    // Hovering the visible sliver must trigger a Layer 2 popout pill because full label doesn't fit in 42px.
    vp.hover_local_pos = Some([lw + 10.0, vp.row_to_y(2) + 10.0]);
    build_sequencer_batches(w, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert_eq!(
        batch.layers[2].quads.len(),
        1,
        "expected popout pill quad on Layer 2 when visible span is narrower than full label"
    );
    let popout_texts: Vec<_> = batch.layers[2]
        .texts
        .iter()
        .filter(|t| t.rect[1] >= vp.header_height)
        .collect();
    assert!(
        !popout_texts.is_empty(),
        "expected popout pill text on Layer 2"
    );
    for t in popout_texts {
        assert!(
            t.rect[0] >= lw && t.rect[2] <= w,
            "popout glyph leaked outside [lw={lw}, w={w}]: {:?}",
            t.rect
        );
    }

    // Long note extending off-screen right: only 35px visible before w.
    let mut vp_right = SequencerViewportState {
        step_ticks: 120,
        scroll_x_units: 0.0,
        ..Default::default()
    };
    vp_right.sync_square_grid();
    let w_narrow = lw + 100.0;
    let data_right = SequencerRenderData {
        gmsu_events: vec![SequencerEventItem {
            tick: 280, // starts at lw + 65.3px (34.7px visible before w_narrow)
            duration_ticks: 2400,
            row_y: 2,
            vol_pct: 100,
            kind: RenderEventKind::from_note_id(1, 0),
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        total_project_cols: 32,
        ..Default::default()
    };
    build_sequencer_batches(
        w_narrow,
        520.0,
        &vp_right,
        &data_right,
        &mut atlas,
        &mut batch,
    );
    for t in &batch.layers[1].texts {
        assert!(
            t.rect[0] >= lw && t.rect[2] <= w_narrow,
            "right-clipped note label leaked past w_narrow={w_narrow}: {:?}",
            t.rect
        );
    }
    vp_right.hover_local_pos = Some([w_narrow - 10.0, vp_right.row_to_y(2) + 10.0]);
    build_sequencer_batches(
        w_narrow,
        520.0,
        &vp_right,
        &data_right,
        &mut atlas,
        &mut batch,
    );
    assert_eq!(
        batch.layers[2].quads.len(),
        1,
        "expected Layer 2 popout pill when right edge clips visible span"
    );
}

#[test]
fn gmsu_resize_handle_distinguishes_primary_vs_multi_selection() {
    let mut vp = SequencerViewportState::default();
    vp.sync_square_grid();

    let data = SequencerRenderData {
        gmsu_events: vec![
            SequencerEventItem {
                tick: 0,
                duration_ticks: 120,
                row_y: 0,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(1, 0),
                is_primary_selected: true,
                is_multi_selected: false,
            },
            SequencerEventItem {
                tick: 240,
                duration_ticks: 120,
                row_y: 1,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(2, 0),
                is_primary_selected: false,
                is_multi_selected: true,
            },
        ],
        total_project_cols: 8,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);

    assert_eq!(batch.layers[1].quads.len(), 2);
    let q0 = batch.layers[1].quads[0].flags;
    let q1 = batch.layers[1].quads[1].flags;
    assert_ne!(q0 & quad_flags::RESIZE_HANDLE, 0);
    assert_ne!(q0 & quad_flags::RESIZE_PRIMARY_SEL, 0);
    assert_eq!(q0 & quad_flags::RESIZE_MULTI_SEL, 0);

    assert_ne!(q1 & quad_flags::RESIZE_HANDLE, 0);
    assert_eq!(q1 & quad_flags::RESIZE_PRIMARY_SEL, 0);
    assert_ne!(q1 & quad_flags::RESIZE_MULTI_SEL, 0);
}

#[test]
fn partially_scrolled_row_text_does_not_bleed_onto_header() {
    // At row_height = 28, row 0's center is at hh + 14 - scroll_y_px.
    // Scrolling by 9.0 places row 0's center at hh + 5.0 (< hh + 7.0) -> row 0 text must be hidden.
    // Scrolling by 7.0 places row 0's center at hh + 7.0 (>= hh + 7.0) -> row 0 text shown without bleeding above hh.
    let mut vp = SequencerViewportState {
        scroll_y_px: 9.0,
        show_gpu_hud: false,
        ..Default::default()
    };
    vp.sync_square_grid();
    let hh = vp.header_height;

    let data = SequencerRenderData {
        gmsu_events: vec![SequencerEventItem {
            tick: 0,
            duration_ticks: 120,
            row_y: 0,
            vol_pct: 100,
            kind: RenderEventKind::from_note_id(1, 0),
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        gmsf_total_cols: 4,
        gmsf_cells: vec![SequencerGridCell {
            col: 0,
            row_y: 0,
            kind: RenderEventKind::from_note_id(1, 0),
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        total_project_cols: 4,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();

    // GMSU mode at scroll_y_px = 9.0 (center = hh + 5.0): row 0 note text suppressed, sidebar row 0 hidden.
    build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(
        batch.layers[1].texts.is_empty(),
        "partially scrolled row 0 GMSU text should be gated off"
    );
    // Sidebar header text lives strictly in y < hh; no row text may cross hh from below.
    for t in &batch.layers[3].texts {
        assert!(
            t.rect[3] <= hh || t.rect[1] >= hh,
            "sidebar text straddles header boundary hh={hh}: {:?}",
            t.rect
        );
    }

    // GMSF mode at scroll_y_px = 9.0: row 0 cell text also suppressed.
    vp.view_mode = SequencerViewMode::Gmsf;
    build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(
        batch.layers[1].texts.is_empty(),
        "partially scrolled row 0 GMSF text should be gated off"
    );

    // At scroll_y_px = 7.0 (center = hh + 7.0), row 0 text renders cleanly at or below hh.
    vp.scroll_y_px = 7.0;
    for mode in [SequencerViewMode::Gmsu, SequencerViewMode::Gmsf] {
        vp.view_mode = mode;
        build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);
        assert!(
            !batch.layers[1].texts.is_empty(),
            "expected row 0 text at threshold center_y == hh + 7.0"
        );
        for t in &batch.layers[1].texts {
            assert!(
                t.rect[1] >= hh,
                "row 0 text bled into header (y0={} < hh={hh})",
                t.rect[1]
            );
        }
        for t in &batch.layers[3].texts {
            assert!(
                t.rect[3] <= hh || t.rect[1] >= hh,
                "sidebar text straddles header boundary hh={hh}: {:?}",
                t.rect
            );
        }
    }
}

#[test]
fn viewport_zoom_one_is_noop_and_clamp_params_sanitizes_non_finite() {
    let mut vp = SequencerViewportState {
        square_grid: true,
        row_height: 28.0,
        ..Default::default()
    };
    vp.sync_square_grid();
    let before = vp.clone();

    vp.zoom(1.0);
    assert_eq!(vp, before, "zoom(1.0) must be a no-op in square-grid mode");
    vp.zoom(1.0 + 1e-7);
    assert_eq!(vp, before, "zoom(~1.0) must be a no-op");

    // Non-finite values in clamp_params must be replaced with finite defaults before clamping.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut dirty = SequencerViewportState {
            row_height: bad,
            pixels_per_col: bad,
            pixels_per_tick: bad,
            scroll_x_units: bad,
            scroll_y_px: bad,
            ..Default::default()
        };
        dirty.clamp_params();
        assert!(dirty.row_height.is_finite());
        assert_eq!(dirty.row_height, 28.0);
        assert!(dirty.pixels_per_col.is_finite());
        assert_eq!(dirty.pixels_per_col, 28.0);
        assert!(dirty.pixels_per_tick.is_finite());
        assert!((dirty.pixels_per_tick - 28.0 / 120.0).abs() < 1e-6);
        assert_eq!(dirty.scroll_x_units, 0.0);
        assert_eq!(dirty.scroll_y_px, 0.0);

        dirty.scroll_y_px = bad;
        dirty.clamp_scroll_y(520.0);
        assert_eq!(dirty.scroll_y_px, 0.0);
    }
}

#[test]
fn viewport_pruning_evicts_stale_entries_and_preserves_current_frame() {
    use std::collections::HashMap;

    use super::gpu::{retain_active_viewports, VIEWPORT_PRUNE_AFTER_FRAMES};

    let mut viewports: HashMap<u64, u64> = HashMap::from([
        (1, 0),  // stale at frame 61 (age 61 > 60)
        (2, 1),  // boundary at frame 61 (age 60 <= 60)
        (3, 61), // current frame (age 0 <= 60)
        (4, 10), // stale at frame 100, unless refreshed
    ]);

    let current_frame = VIEWPORT_PRUNE_AFTER_FRAMES + 1;
    // Simulate viewport 4 being rendered in `current_frame` before pruning runs.
    *viewports.get_mut(&4).unwrap() = current_frame;

    retain_active_viewports(
        &mut viewports,
        current_frame,
        VIEWPORT_PRUNE_AFTER_FRAMES,
        |&last_used| last_used,
    );

    assert!(
        !viewports.contains_key(&1),
        "stale viewport 1 must be pruned"
    );
    assert!(
        viewports.contains_key(&2),
        "boundary viewport 2 (age == VIEWPORT_PRUNE_AFTER_FRAMES) must remain"
    );
    assert!(
        viewports.contains_key(&3),
        "current-frame viewport 3 must remain"
    );
    assert!(
        viewports.contains_key(&4),
        "refreshed viewport 4 rendered in current frame must not be evicted"
    );
}

#[test]
fn multi_viewport_sequence_exceeding_prune_window_does_not_evict_viewport_one() {
    use std::collections::HashMap;

    use super::gpu::{
        advance_frame_for_viewport, retain_active_viewports, VIEWPORT_PRUNE_AFTER_FRAMES,
    };

    let mut frame_counter = 0u64;
    let mut viewports: HashMap<u64, u64> = HashMap::new();
    let total_viewports = VIEWPORT_PRUNE_AFTER_FRAMES + 5; // 65 > 61

    fn simulate_prepare(
        frame_counter: &mut u64,
        viewports: &mut std::collections::HashMap<u64, u64>,
        viewport_id: u64,
    ) {
        let current_frame = advance_frame_for_viewport(
            frame_counter,
            viewports,
            viewport_id,
            false,
            |&last_used| last_used,
        );
        viewports.insert(viewport_id, current_frame);
        retain_active_viewports(
            viewports,
            current_frame,
            VIEWPORT_PRUNE_AFTER_FRAMES,
            |&last_used| last_used,
        );
    }

    // Frame 1: prepare >61 distinct viewports in sequence; viewport #1 must never be evicted.
    for id in 1..=total_viewports {
        simulate_prepare(&mut frame_counter, &mut viewports, id);
    }
    assert_eq!(frame_counter, 1);
    assert_eq!(viewports.len(), total_viewports as usize);
    assert!(
        viewports.contains_key(&1),
        "viewport #1 must not be evicted while preparing >61 viewports in the same frame"
    );

    // Frame 2 (reversed iteration order): repeating viewport #total_viewports starts frame 2 once,
    // and all 65 viewports remain live without evicting each other.
    for id in (1..=total_viewports).rev() {
        simulate_prepare(&mut frame_counter, &mut viewports, id);
    }
    assert_eq!(frame_counter, 2);
    assert_eq!(viewports.len(), total_viewports as usize);
    assert!(viewports.contains_key(&1));

    // Advance 60 frames with only viewports 2..=total_viewports active: viewport #1 stays until TTL.
    for _ in 0..VIEWPORT_PRUNE_AFTER_FRAMES {
        for id in 2..=total_viewports {
            simulate_prepare(&mut frame_counter, &mut viewports, id);
        }
    }
    assert_eq!(frame_counter, 2 + VIEWPORT_PRUNE_AFTER_FRAMES);
    assert!(
        viewports.contains_key(&1),
        "viewport #1 at exact boundary age == VIEWPORT_PRUNE_AFTER_FRAMES must remain"
    );

    // On the 61st idle frame, viewport #1 is pruned while all active viewports remain.
    for id in 2..=total_viewports {
        simulate_prepare(&mut frame_counter, &mut viewports, id);
    }
    assert!(
        !viewports.contains_key(&1),
        "idle viewport #1 must be pruned after VIEWPORT_PRUNE_AFTER_FRAMES idle frames"
    );
    assert_eq!(viewports.len(), (total_viewports - 1) as usize);
}

#[test]
fn non_repeating_transient_viewports_advance_on_paint_and_prune_after_ttl() {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::gpu::{
        advance_frame_for_viewport, retain_active_viewports, VIEWPORT_PRUNE_AFTER_FRAMES,
    };

    let mut frame_counter = 0u64;
    let painted_since_advance = AtomicBool::new(false);
    let mut viewports: HashMap<u64, u64> = HashMap::new();
    let mut next_transient_id = 1u64;

    fn run_frame(
        frame_counter: &mut u64,
        painted_since_advance: &AtomicBool,
        viewports: &mut HashMap<u64, u64>,
        next_transient_id: &mut u64,
        count_in_frame: u64,
    ) -> (u64, Vec<u64>) {
        let mut ids = Vec::with_capacity(count_in_frame as usize);
        for _ in 0..count_in_frame {
            let id = *next_transient_id;
            *next_transient_id += 1;
            let painted = painted_since_advance.swap(false, Ordering::Relaxed);
            let current_frame =
                advance_frame_for_viewport(frame_counter, viewports, id, painted, |&last_used| {
                    last_used
                });
            viewports.insert(id, current_frame);
            retain_active_viewports(
                viewports,
                current_frame,
                VIEWPORT_PRUNE_AFTER_FRAMES,
                |&last_used| last_used,
            );
            ids.push(id);
        }
        // Paint runs once after all viewports in the frame have been prepared.
        painted_since_advance.store(true, Ordering::Relaxed);
        (*frame_counter, ids)
    }

    // Frame 1: two transient viewports share frame 1.
    let (f1, f1_ids) = run_frame(
        &mut frame_counter,
        &painted_since_advance,
        &mut viewports,
        &mut next_transient_id,
        2,
    );
    assert_eq!(f1, 1);
    assert_eq!(f1_ids, vec![1, 2]);
    assert_eq!(viewports.len(), 2);

    // Frames 2..=61 (60 more frames): monotonic non-repeating IDs advance once per frame,
    // and frame 1's viewports remain until exact boundary age == VIEWPORT_PRUNE_AFTER_FRAMES.
    for expected_frame in 2..=(1 + VIEWPORT_PRUNE_AFTER_FRAMES) {
        let (f, _) = run_frame(
            &mut frame_counter,
            &painted_since_advance,
            &mut viewports,
            &mut next_transient_id,
            2,
        );
        assert_eq!(f, expected_frame);
    }
    assert_eq!(frame_counter, 1 + VIEWPORT_PRUNE_AFTER_FRAMES);
    assert!(
        viewports.contains_key(&1) && viewports.contains_key(&2),
        "transient viewports at exact boundary age == VIEWPORT_PRUNE_AFTER_FRAMES must remain"
    );

    // Frame 62: frame 1's transient viewports exceed TTL and are pruned; newer ones remain.
    let (f_prune, f_prune_ids) = run_frame(
        &mut frame_counter,
        &painted_since_advance,
        &mut viewports,
        &mut next_transient_id,
        2,
    );
    assert_eq!(f_prune, 2 + VIEWPORT_PRUNE_AFTER_FRAMES);
    assert!(!viewports.contains_key(&1));
    assert!(!viewports.contains_key(&2));
    assert!(viewports.contains_key(&3) && viewports.contains_key(&4));
    for id in f_prune_ids {
        assert!(viewports.contains_key(&id));
    }
    assert_eq!(
        viewports.len(),
        (2 * (VIEWPORT_PRUNE_AFTER_FRAMES + 1)) as usize
    );
}

#[test]
fn gmsf_hover_ignores_sidebar_ruler_and_right_overflow() {
    // Narrow GMSF columns (6px wide, cell_w = 4px < min_char_w) so hovering triggers a Layer 2
    // popout pill ONLY when the cursor is inside [lw..w, hh..].
    let mut vp = SequencerViewportState {
        view_mode: SequencerViewMode::Gmsf,
        square_grid: false,
        pixels_per_col: 6.0,
        row_height: 28.0,
        scroll_x_units: 0.25,
        scroll_y_px: 4.0, // row 0 raw_y0 = hh - 3.0 < hh, center = hh + 10.0 >= hh + 7.0
        ..Default::default()
    };
    let lw = vp.sidebar_width;
    let hh = vp.header_height;
    let w_clip = lw + 37.0;

    let data = SequencerRenderData {
        gmsf_total_cols: 16,
        gmsf_cells: vec![
            // Col 1: x0 = lw + 5.5, x1 = lw + 9.5, center = lw + 7.5 >= lw + 4.0
            SequencerGridCell {
                col: 1,
                row_y: 0,
                kind: RenderEventKind::from_note_id(1, 0),
                is_primary_selected: false,
                is_multi_selected: false,
            },
            // Col 6: x0 = lw + 35.5, x1 = lw + 39.5 (straddles w_clip = lw + 37.0)
            SequencerGridCell {
                col: 6,
                row_y: 1,
                kind: RenderEventKind::from_note_id(2, 0),
                is_primary_selected: false,
                is_multi_selected: false,
            },
        ],
        total_project_cols: 16,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();

    // Cursor over ruler (hy = hh - 0.5 < hh) -> must NOT hover.
    vp.hover_local_pos = Some([lw + 7.5, hh - 0.5]);
    build_sequencer_batches(w_clip, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(
        batch.layers[2].quads.is_empty(),
        "GMSF hover over ruler (hy < hh) must not emit Layer 2 popout pill"
    );

    // Cursor past right edge w_clip while still inside cell (col 6: [lw + 35.5, lw + 39.5]) -> must NOT hover.
    vp.hover_local_pos = Some([w_clip + 1.0, vp.row_to_y(1) + 10.0]);
    build_sequencer_batches(w_clip, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(
        batch.layers[2].quads.is_empty(),
        "GMSF hover past right edge w must not emit Layer 2 popout pill"
    );

    // Cursor inside [lw, w_clip] and >= hh on col 1 -> MUST hover and emit Layer 2 popout pill.
    vp.hover_local_pos = Some([lw + 7.5, hh + 5.0]);
    build_sequencer_batches(w_clip, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert_eq!(
        batch.layers[2].quads.len(),
        1,
        "GMSF hover inside active grid must emit Layer 2 popout pill"
    );

    // AudioGear cell straddling sticky sidebar (col 0: x0 = lw - 0.8, x1 = lw + 9.2, center = lw + 4.2 >= lw + 4.0).
    let mut vp_sidebar = SequencerViewportState {
        view_mode: SequencerViewMode::Gmsf,
        square_grid: false,
        pixels_per_col: 12.0,
        row_height: 28.0,
        scroll_x_units: 0.15,
        ..Default::default()
    };
    let data_gear = SequencerRenderData {
        gmsf_total_cols: 4,
        gmsf_cells: vec![SequencerGridCell {
            col: 0,
            row_y: 0,
            kind: RenderEventKind::AudioGear { slot_count: 4 },
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        total_project_cols: 4,
        ..Default::default()
    };
    // Cursor over sticky sidebar (hx = lw - 0.5, inside [x0, x1]) -> must NOT hover.
    vp_sidebar.hover_local_pos = Some([lw - 0.5, hh + 10.0]);
    build_sequencer_batches(
        800.0,
        520.0,
        &vp_sidebar,
        &data_gear,
        &mut atlas,
        &mut batch,
    );
    assert!(
        batch.layers[2].quads.is_empty(),
        "GMSF hover inside sticky sidebar (hx < lw) must not emit Layer 2 popout pill"
    );
}

#[test]
fn playhead_primitives_reject_non_finite_positions() {
    use super::batch::build_playhead_primitives;

    for mode in [SequencerViewMode::Gmsu, SequencerViewMode::Gmsf] {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut vp = SequencerViewportState {
                view_mode: mode,
                playhead_unit: Some(bad),
                ..Default::default()
            };
            vp.sync_square_grid();
            assert!(
                build_playhead_primitives(800.0, &vp).is_none(),
                "non-finite playhead_unit ({bad:?}) in {mode:?} must return None"
            );
        }

        let mut vp_ok = SequencerViewportState {
            view_mode: mode,
            playhead_unit: Some(1.0),
            ..Default::default()
        };
        vp_ok.sync_square_grid();
        let (line, tri) =
            build_playhead_primitives(800.0, &vp_ok).expect("valid in-bounds playhead");
        assert!(line.endpoints.iter().all(|v| v.is_finite()));
        assert!(tri
            .iter()
            .all(|v| v.pos[0].is_finite() && v.pos[1].is_finite()));
    }
}

#[test]
fn page_100_culls_offscreen_gmsu_events_and_early_returns_before_page_start() {
    let mut vp = SequencerViewportState {
        page_mode_100: true,
        page_size_cols: 100,
        current_page: 1, // ticks 12_000..24_000 at step_ticks = 120
        step_ticks: 120,
        scroll_x_units: 12_000.0,
        ..Default::default()
    };
    vp.sync_square_grid();

    let data = SequencerRenderData {
        gmsu_events: vec![
            // Visible at start of page 1 (tick 12_000)
            SequencerEventItem {
                tick: 12_000,
                duration_ticks: 120,
                row_y: 1,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(1, 0),
                is_primary_selected: false,
                is_multi_selected: false,
            },
            // On page 1 (tick 20_000) but off-screen right of 400pt viewport (end_t ~ 13_062)
            SequencerEventItem {
                tick: 20_000,
                duration_ticks: 120,
                row_y: 2,
                vol_pct: 100,
                kind: RenderEventKind::from_note_id(2, 0),
                is_primary_selected: false,
                is_multi_selected: false,
            },
        ],
        total_project_cols: 200,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(400.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert_eq!(
        batch.layers[1].quads.len(),
        1,
        "off-screen event at tick 20_000 must be culled even in page_mode_100"
    );

    // Scrolled completely before page 1 (end_t < page_start_t): must emit 0 events.
    vp.scroll_x_units = 0.0;
    build_sequencer_batches(400.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(
        batch.layers[1].quads.is_empty(),
        "viewport entirely before page_start_t must cull all page events"
    );
}

#[test]
fn range_highlight_omits_phantom_boundary_lines_when_clipped_at_edges() {
    // Viewport width 500, sidebar lw = 152, ppt = 28/120.
    // Range [0, 3600] spans off-screen left (scroll = 600 -> raw_rx0 < lw) and off-screen right (raw_rx1 > 500).
    let mut vp = SequencerViewportState {
        scroll_x_units: 600.0,
        ..Default::default()
    };
    vp.sync_square_grid();
    let lw = vp.sidebar_width;
    let w = 500.0;

    let mut data = SequencerRenderData {
        range_start_tick: 0,
        range_end_tick: 3600,
        total_project_cols: 64,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(w, 520.0, &vp, &data, &mut atlas, &mut batch);

    // Stipple spans [lw, w], and NO dashed cyan lines (params.y == 4.0) should be drawn at lw or w.
    assert_eq!(batch.layers[0].stipples.len(), 1);
    assert_eq!(batch.layers[0].stipples[0].rect[0], lw);
    assert_eq!(batch.layers[0].stipples[0].rect[2], w);
    let range_lines: Vec<_> = batch.layers[0]
        .lines
        .iter()
        .filter(|l| l.params[1] == 4.0 && l.params[2] == 2.0)
        .collect();
    assert!(
        range_lines.is_empty(),
        "expected no phantom range boundary lines when both bounds are off-screen: {range_lines:?}"
    );

    // Now test GMSF mode with left bound off-screen and right bound visible inside (lw, w).
    vp.view_mode = SequencerViewMode::Gmsf;
    vp.scroll_x_units = 4.0;
    data.gmsf_total_cols = 32;
    data.range_start_col = 0;
    data.range_end_col = 8;
    build_sequencer_batches(w, 520.0, &vp, &data, &mut atlas, &mut batch);
    let gmsf_range_lines: Vec<_> = batch.layers[0]
        .lines
        .iter()
        .filter(|l| l.params[1] == 4.0 && l.params[2] == 2.0)
        .collect();
    assert_eq!(
        gmsf_range_lines.len(),
        1,
        "only the visible right boundary line should be drawn"
    );
    assert!((gmsf_range_lines[0].endpoints[0] - vp.col_to_x(8.0)).abs() < 1e-4);
}

#[test]
fn repeat_marker_with_min_visual_width_stays_visible_past_tick_end() {
    // RepeatStart at tick 100 with duration_ticks = 1 (ev_end_t = 101).
    // Scroll to tick 110 so ev_end_t < render_start_t (110), while x1 = x0 + 16.0 > lw.
    let mut vp = SequencerViewportState {
        step_ticks: 120,
        scroll_x_units: 110.0,
        ..Default::default()
    };
    vp.sync_square_grid();

    let data = SequencerRenderData {
        gmsu_events: vec![SequencerEventItem {
            tick: 100,
            duration_ticks: 1,
            row_y: 0,
            vol_pct: 100,
            kind: RenderEventKind::RepeatStart,
            is_primary_selected: false,
            is_multi_selected: false,
        }],
        total_project_cols: 8,
        ..Default::default()
    };

    let mut atlas = GlyphAtlas::new();
    let mut batch = SequencerBatch::default();
    build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert_eq!(
        batch.layers[1].quads.len(),
        1,
        "RepeatStart extending into viewport via 16pt min width must not prematurely pop out"
    );
    assert!(batch.layers[1].quads[0].rect[2] > vp.sidebar_width);

    // Scroll far enough left that x1 <= lw: now it must cull cleanly.
    vp.scroll_x_units = 200.0;
    build_sequencer_batches(800.0, 520.0, &vp, &data, &mut atlas, &mut batch);
    assert!(batch.layers[1].quads.is_empty());
}

#[test]
fn fit_100_page_width_reconciles_scales_and_clears_square_grid() {
    let mut vp = SequencerViewportState {
        square_grid: true,
        step_ticks: 1920,
        row_height: 28.0,
        ..Default::default()
    };
    vp.fit_100_page_width(1200.0);

    assert!(!vp.square_grid);
    assert!((vp.pixels_per_tick - 0.01).abs() < 1e-6);
    assert!((vp.pixels_per_col - vp.pixels_per_tick * 1920.0).abs() < 1e-4);

    let after_fit = vp.clone();
    vp.sync_square_grid();
    assert_eq!(
        vp, after_fit,
        "sync_square_grid() must not revert fit_100_page_width()"
    );
}
