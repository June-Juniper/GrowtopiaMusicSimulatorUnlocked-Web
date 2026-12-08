//! wgpu (WGSL -> WebGPU / WebGL2) 4-layer instanced sequencer & MIDI Import renderer.

pub mod atlas;
pub mod import_canvases;
pub mod sequencer;
pub mod theme;

pub use atlas::{AtlasFontFamily, GlyphAtlas, TextAnchor, TextInstance, TextStyle};
pub use import_canvases::{
    heatmap_density_color, show_collision_heatmap, show_mini_roll, show_pitch_matrix,
    HeatmapData, HeatmapResponse, MiniRollData, MiniRollLane, MiniRollNote, MiniRollResponse,
    PitchMatrixData, PitchMatrixHit, HEATMAP_HEIGHT, IMPORT_COL_WIDTH, IMPORT_HEADER_WIDTH,
    MINI_ROLL_HEIGHT, PITCH_CLASS_NAMES,
};
pub use gms_core_public::registry::{
    DRUM_ROWS_FIXED, DRUM_ROWS_LEGACY_BUGGY, GT_ROW_NOTE_LETTERS, NATURAL_PITCHES, STAFF_ROWS,
};
pub use sequencer::{
    build_sequencer_batches, init_sequencer_resources, note_instrument_key,
    note_letter_and_accidental, quad_flags, LayerPrimitives, LineInstance, PolyVertex,
    QuadInstance, RenderEventKind, SequencerBatch, SequencerEventItem, SequencerGpuResources,
    SequencerGridCell, SequencerRenderData, SequencerToolMode, SequencerViewMode,
    SequencerViewportState, SequencerWgpuCallback, StippleInstance, DEFAULT_HEADER_HEIGHT,
    DEFAULT_SIDEBAR_WIDTH, DRUM_NAMES,
};
pub use theme::{
    apply_theme, build_egui_visuals, color32_to_rgba, color32_to_rgba_unmultiplied, design_tokens,
    hex, instrument_color, instrument_rgba, ThemeMode, ThemePalette, DARK_PALETTE,
    INSTRUMENT_COLORS, LIGHT_PALETTE,
};
