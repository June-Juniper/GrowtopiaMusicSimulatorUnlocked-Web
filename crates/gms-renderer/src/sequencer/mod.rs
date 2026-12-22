//! 4-Layer Instanced Sequencer Viewport & `egui_wgpu::CallbackTrait` implementation
//! porting `gms_studio/ui/gui.py` and `gms_studio/ui/gpu_engine.py`.

pub mod batch;
pub mod gpu;
pub mod gpu_types;
pub mod model;
pub mod viewport;

#[cfg(test)]
mod tests;

/// Default sticky left sidebar width in logical points (`sidebar_label_width = 152`).
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 152.0;
/// Default top ruler height in logical points (`header_height = 32`).
pub const DEFAULT_HEADER_HEIGHT: f32 = 32.0;

pub use gms_core_public::registry::DRUM_NAMES;

pub use batch::build_sequencer_batches;
pub use gpu::{init_sequencer_resources, SequencerGpuResources, SequencerWgpuCallback};
pub use gpu_types::{
    quad_flags, LayerPrimitives, LineInstance, PolyVertex, QuadInstance, SequencerBatch,
    StippleInstance,
};
pub use model::{
    note_instrument_key, note_letter_and_accidental, RenderEventKind, SequencerEventItem,
    SequencerGridCell, SequencerRenderData, SequencerToolMode, SequencerViewMode,
};
pub use viewport::SequencerViewportState;
