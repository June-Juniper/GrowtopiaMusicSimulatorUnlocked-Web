//! `#[repr(C)]` POD GPU vertex/instance layouts matching `shaders.wgsl` and CPU-side layer queues.

use bytemuck::{Pod, Zeroable};

use crate::atlas::TextInstance;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct ViewportUniforms {
    pub(crate) viewport_info: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UnitVertex {
    pub(crate) unit_pos: [f32; 2],
}

pub(crate) const UNIT_QUAD_VERTICES: [UnitVertex; 6] = [
    UnitVertex {
        unit_pos: [0.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 1.0],
    },
    UnitVertex {
        unit_pos: [0.0, 0.0],
    },
    UnitVertex {
        unit_pos: [1.0, 1.0],
    },
    UnitVertex {
        unit_pos: [0.0, 1.0],
    },
];

/// LOD bitflags passed via `QuadInstance::flags`.
pub mod quad_flags {
    pub const TOP_BEVEL: u32 = 1 << 0;
    pub const VELOCITY_BAR: u32 = 1 << 1;
    pub const RESIZE_HANDLE: u32 = 1 << 2;
    pub const GEAR_GOLD_BEVEL: u32 = 1 << 3;
    pub const RESIZE_PRIMARY_SEL: u32 = 1 << 4;
    pub const RESIZE_MULTI_SEL: u32 = 1 << 5;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    pub rect: [f32; 4],
    pub fill_color: [f32; 4],
    pub outline_color: [f32; 4],
    /// `[border_w, vel_frac, unused, unused]`
    pub params: [f32; 4],
    pub flags: u32,
    pub _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct StippleInstance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    /// `0` = `gray25`, `1` = `gray50`
    pub stipple_mode: u32,
    pub _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct LineInstance {
    pub endpoints: [f32; 4],
    pub color: [f32; 4],
    /// `[width, dash_on, dash_off, unused]`
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PolyVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
}

/// CPU-side 4-layer primitive queues before GPU upload.
#[derive(Clone, Debug, Default)]
pub struct LayerPrimitives {
    pub quads: Vec<QuadInstance>,
    pub stipples: Vec<StippleInstance>,
    pub lines: Vec<LineInstance>,
    pub polys: Vec<PolyVertex>,
    pub texts: Vec<TextInstance>,
}

impl LayerPrimitives {
    pub(crate) fn clear(&mut self) {
        self.quads.clear();
        self.stipples.clear();
        self.lines.clear();
        self.polys.clear();
        self.texts.clear();
    }
}

/// 4 Z-order layer batch accumulator (`0`: Grid/Ruler, `1`: Notes/Cells, `2`: Overlays/Playhead, `3`: Sidebar).
#[derive(Clone, Debug, Default)]
pub struct SequencerBatch {
    pub layers: [LayerPrimitives; 4],
}

impl SequencerBatch {
    pub fn clear(&mut self) {
        for l in &mut self.layers {
            l.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_quad(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        fill_color: [f32; 4],
        outline_color: [f32; 4],
        border_w: f32,
        vel_frac: f32,
        flags: u32,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.layers[layer].quads.push(QuadInstance {
            rect: [x0, y0, x1, y1],
            fill_color,
            outline_color,
            params: [border_w, vel_frac, 0.0, 0.0],
            flags,
            _pad: [0; 3],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_stipple(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        gray50: bool,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.layers[layer].stipples.push(StippleInstance {
            rect: [x0, y0, x1, y1],
            color,
            stipple_mode: u32::from(gray50),
            _pad: [0; 3],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_line(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        width: f32,
        dash: Option<(f32, f32)>,
    ) {
        let (dash_on, dash_off) = dash.unwrap_or((0.0, 0.0));
        self.layers[layer].lines.push(LineInstance {
            endpoints: [x0, y0, x1, y1],
            color,
            params: [width.max(1.0), dash_on, dash_off, 0.0],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_dashed_rect_outline(
        &mut self,
        layer: usize,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [f32; 4],
        width: f32,
        dash: Option<(f32, f32)>,
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.push_line(layer, x0, y0, x1, y0, color, width, dash);
        self.push_line(layer, x1, y0, x1, y1, color, width, dash);
        self.push_line(layer, x1, y1, x0, y1, color, width, dash);
        self.push_line(layer, x0, y1, x0, y0, color, width, dash);
    }
}
