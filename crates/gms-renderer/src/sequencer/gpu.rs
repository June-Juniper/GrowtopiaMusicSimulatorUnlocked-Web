//! Persistent `wgpu` pipelines, dynamic vertex/instance buffers, and `egui_wgpu::CallbackTrait`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use bytemuck::Pod;
use fontdue::Font;
use wgpu::util::DeviceExt as _;

use crate::atlas::{GlyphAtlas, TextInstance};
use crate::theme::ThemeMode;

use super::batch::{
    build_playhead_primitives, build_static_sequencer_batches, SequencerBatchScratch,
};
use super::gpu_types::{
    LineInstance, PolyVertex, QuadInstance, SequencerBatch, StippleInstance, UnitVertex,
    ViewportUniforms, UNIT_QUAD_VERTICES,
};
use super::model::{SequencerRenderData, SequencerToolMode, SequencerViewMode};
use super::viewport::SequencerViewportState;

struct DynamicGpuBuffer {
    buffer: wgpu::Buffer,
    capacity_bytes: u64,
    usage: wgpu::BufferUsages,
    label: &'static str,
}

impl DynamicGpuBuffer {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        initial_bytes: u64,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let max_buf = (device.limits().max_buffer_size & !3).max(64);
        let cap = initial_bytes.max(64).min(max_buf);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: cap,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_bytes: cap,
            usage,
            label,
        }
    }

    fn write_slice<T: Pod>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &[T],
    ) -> usize {
        if data.is_empty() {
            return 0;
        }
        let elem_size = std::mem::size_of::<T>() as u64;
        let max_buf = (device.limits().max_buffer_size & !3).max(64);
        let max_elems = max_buf
            .checked_div(elem_size)
            .map_or(data.len(), |v| usize::try_from(v).unwrap_or(usize::MAX));
        let write_count = data.len().min(max_elems);
        if write_count == 0 {
            return 0;
        }
        let bytes = bytemuck::cast_slice(&data[..write_count]);
        let needed = bytes.len() as u64;
        if needed > self.capacity_bytes {
            let next_cap = needed
                .next_power_of_two()
                .max(self.capacity_bytes.saturating_mul(2))
                .min(max_buf);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: next_cap,
                usage: self.usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity_bytes = next_cap;
        }
        queue.write_buffer(&self.buffer, 0, bytes);
        write_count
    }
}

#[derive(Clone, Default)]
struct LayerSliceRanges {
    quads: Range<u32>,
    stipples: Range<u32>,
    lines: Range<u32>,
    polys: Range<u32>,
    texts: Range<u32>,
}

/// Cache key covering all inputs that affect static Layers 0, 1, 2 (non-playhead), and 3.
/// When only `SequencerViewportState::playhead_unit` changes (while remaining `Some`), this key
/// stays equal and `prepare()` takes the playhead-only fast path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StaticBatchKey {
    viewport_w_bits: u32,
    viewport_h_bits: u32,
    dpr_bits: u32,
    target_is_srgb: bool,
    atlas_generation: u64,
    view_mode: SequencerViewMode,
    tool_mode: SequencerToolMode,
    theme: ThemeMode,
    scroll_x_bits: u32,
    scroll_y_bits: u32,
    row_height_bits: u32,
    pixels_per_col_bits: u32,
    pixels_per_tick_bits: u32,
    step_ticks: u32,
    snap_step_ticks: u32,
    draw_duration_ticks: u32,
    square_grid: bool,
    page_mode_100: bool,
    page_size_cols: u32,
    current_page: u32,
    sidebar_width_bits: u32,
    header_height_bits: u32,
    hover_row: Option<u8>,
    hover_col: Option<u32>,
    hover_tick: Option<u32>,
    hover_local_pos_bits: Option<[u32; 2]>,
    marquee_rect_bits: Option<[u32; 4]>,
    has_playhead: bool,
    show_gpu_hud: bool,
}

impl StaticBatchKey {
    pub(crate) fn from_inputs(
        w: f32,
        h: f32,
        dpr: f32,
        target_is_srgb: bool,
        atlas_generation: u64,
        vp: &SequencerViewportState,
    ) -> Self {
        Self {
            viewport_w_bits: w.to_bits(),
            viewport_h_bits: h.to_bits(),
            dpr_bits: dpr.to_bits(),
            target_is_srgb,
            atlas_generation,
            view_mode: vp.view_mode,
            tool_mode: vp.tool_mode,
            theme: vp.theme,
            scroll_x_bits: vp.scroll_x_units.to_bits(),
            scroll_y_bits: vp.scroll_y_px.to_bits(),
            row_height_bits: vp.row_height.to_bits(),
            pixels_per_col_bits: vp.pixels_per_col.to_bits(),
            pixels_per_tick_bits: vp.pixels_per_tick.to_bits(),
            step_ticks: vp.step_ticks,
            snap_step_ticks: vp.snap_step_ticks,
            draw_duration_ticks: vp.draw_duration_ticks,
            square_grid: vp.square_grid,
            page_mode_100: vp.page_mode_100,
            page_size_cols: vp.page_size_cols,
            current_page: vp.current_page,
            sidebar_width_bits: vp.sidebar_width.to_bits(),
            header_height_bits: vp.header_height.to_bits(),
            hover_row: vp.hover_row,
            hover_col: vp.hover_col,
            hover_tick: vp.hover_tick,
            hover_local_pos_bits: vp.hover_local_pos.map(|[x, y]| [x.to_bits(), y.to_bits()]),
            marquee_rect_bits: vp
                .marquee_rect
                .map(|[x0, y0, x1, y1]| [x0.to_bits(), y0.to_bits(), x1.to_bits(), y1.to_bits()]),
            has_playhead: vp.playhead_unit.is_some(),
            show_gpu_hud: vp.show_gpu_hud,
        }
    }
}

pub(crate) const VIEWPORT_PRUNE_AFTER_FRAMES: u64 = 60;

/// Advances `frame_counter` on the initial viewport, after a prior `paint()` completed a frame,
/// or when a repeating viewport signals a new render frame (headless/no-paint fallback), so `K`
/// distinct active viewports prepared in one frame share the same frame index and never evict each
/// other mid-frame while preserving the 60-frame idle TTL even for non-repeating transient IDs.
pub(crate) fn advance_frame_for_viewport<T>(
    frame_counter: &mut u64,
    viewports: &HashMap<u64, T>,
    viewport_id: u64,
    painted_since_advance: bool,
    mut last_used_frame: impl FnMut(&T) -> u64,
) -> u64 {
    if *frame_counter == 0
        || painted_since_advance
        || viewports
            .get(&viewport_id)
            .is_some_and(|vp| last_used_frame(vp) == *frame_counter)
    {
        *frame_counter = frame_counter.saturating_add(1);
    }
    *frame_counter
}

pub(crate) fn retain_active_viewports<T>(
    viewports: &mut HashMap<u64, T>,
    current_frame: u64,
    max_idle_frames: u64,
    mut last_used_frame: impl FnMut(&T) -> u64,
) {
    viewports.retain(|_, vp| current_frame.saturating_sub(last_used_frame(vp)) <= max_idle_frames);
}

struct PreparedViewportBuffers {
    atlas: GlyphAtlas,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    quad_instances: DynamicGpuBuffer,
    stipple_instances: DynamicGpuBuffer,
    line_instances: DynamicGpuBuffer,
    poly_vertices: DynamicGpuBuffer,
    text_instances: DynamicGpuBuffer,
    playhead_line: wgpu::Buffer,
    playhead_poly: wgpu::Buffer,
    playhead_visible: bool,
    layer_ranges: [LayerSliceRanges; 4],
    cached_key: Option<StaticBatchKey>,
    cached_data: Weak<SequencerRenderData>,
    last_used_frame: u64,
}

/// Persistent `wgpu` pipelines, shared font handles, and per-viewport instance buffers/atlases
/// stored inside `egui_wgpu::CallbackResources`.
pub struct SequencerGpuResources {
    target_format: wgpu::TextureFormat,
    unit_quad_buffer: wgpu::Buffer,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    atlas_bind_group_layout: wgpu::BindGroupLayout,
    quad_pipeline: wgpu::RenderPipeline,
    stipple_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    text_pipeline: wgpu::RenderPipeline,
    poly_pipeline: wgpu::RenderPipeline,
    sans_font: Arc<Font>,
    mono_font: Arc<Font>,
    batch_scratch: SequencerBatchScratch,
    scratch_batch: SequencerBatch,
    scratch_quads: Vec<QuadInstance>,
    scratch_stipples: Vec<StippleInstance>,
    scratch_lines: Vec<LineInstance>,
    scratch_polys: Vec<PolyVertex>,
    scratch_texts: Vec<TextInstance>,
    frame_counter: u64,
    painted_since_advance: AtomicBool,
    viewports: HashMap<u64, PreparedViewportBuffers>,
}

impl SequencerGpuResources {
    /// Compiles WGSL shaders and builds all 5 WebGPU/WebGL2-compatible render pipelines.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gms_sequencer_shaders"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("../shaders.wgsl"))),
        });

        let unit_quad_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gms_unit_quad_vb"),
            contents: bytemuck::cast_slice(&UNIT_QUAD_VERTICES),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gms_viewport_uniform_bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<ViewportUniforms>() as u64
                        ),
                    },
                    count: None,
                }],
            });

        let atlas_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gms_atlas_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let basic_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("gms_basic_pipeline_layout"),
                bind_group_layouts: &[&uniform_bind_group_layout],
                push_constant_ranges: &[],
            });

        let text_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gms_text_pipeline_layout"),
            bind_group_layouts: &[&uniform_bind_group_layout, &atlas_bind_group_layout],
            push_constant_ranges: &[],
        });

        let alpha_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };

        let unit_vb_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UnitVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2],
        };

        let quad_pipeline = Self::create_pipeline(
            device,
            "gms_quad_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_quad",
            "fs_quad",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<QuadInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                        4 => Float32x4,
                        5 => Uint32,
                    ],
                },
            ],
        );

        let stipple_pipeline = Self::create_pipeline(
            device,
            "gms_stipple_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_stipple",
            "fs_stipple",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<StippleInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Uint32,
                    ],
                },
            ],
        );

        let line_pipeline = Self::create_pipeline(
            device,
            "gms_line_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_line",
            "fs_line",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout.clone(),
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<LineInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                    ],
                },
            ],
        );

        let text_pipeline = Self::create_pipeline(
            device,
            "gms_text_pipeline",
            &text_pipeline_layout,
            &module,
            "vs_text",
            "fs_text",
            target_format,
            alpha_blend,
            &[
                unit_vb_layout,
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<TextInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                    ],
                },
            ],
        );

        let poly_pipeline = Self::create_pipeline(
            device,
            "gms_poly_pipeline",
            &basic_pipeline_layout,
            &module,
            "vs_poly",
            "fs_poly",
            target_format,
            alpha_blend,
            &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PolyVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
            }],
        );

        let (sans_font, mono_font) = GlyphAtlas::load_default_fonts();

        Self {
            target_format,
            unit_quad_buffer,
            uniform_bind_group_layout,
            atlas_bind_group_layout,
            quad_pipeline,
            stipple_pipeline,
            line_pipeline,
            text_pipeline,
            poly_pipeline,
            sans_font,
            mono_font,
            batch_scratch: SequencerBatchScratch::default(),
            scratch_batch: SequencerBatch::default(),
            scratch_quads: Vec::new(),
            scratch_stipples: Vec::new(),
            scratch_lines: Vec::new(),
            scratch_polys: Vec::new(),
            scratch_texts: Vec::new(),
            frame_counter: 0,
            painted_since_advance: AtomicBool::new(false),
            viewports: HashMap::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pipeline(
        device: &wgpu::Device,
        label: &str,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        vs_entry: &str,
        fs_entry: &str,
        target_format: wgpu::TextureFormat,
        blend: wgpu::BlendState,
        buffers: &[wgpu::VertexBufferLayout<'_>],
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vs_entry),
                buffers,
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview: None,
            cache: None,
        })
    }

    /// Returns the isolated [`GlyphAtlas`] for `viewport_id`, if initialized.
    pub fn viewport_atlas(&self, viewport_id: u64) -> Option<&GlyphAtlas> {
        self.viewports.get(&viewport_id).map(|vp| &vp.atlas)
    }

    /// Drops all cached GPU buffers and glyph atlas state for `viewport_id`, returning `true` if
    /// an entry was present.
    pub fn remove_viewport(&mut self, viewport_id: u64) -> bool {
        self.viewports.remove(&viewport_id).is_some()
    }

    pub(crate) fn prune_stale_viewports(&mut self, current_frame: u64) {
        retain_active_viewports(
            &mut self.viewports,
            current_frame,
            VIEWPORT_PRUNE_AFTER_FRAMES,
            |vp| vp.last_used_frame,
        );
    }

    fn get_or_create_viewport_in<'a>(
        viewports: &'a mut HashMap<u64, PreparedViewportBuffers>,
        device: &wgpu::Device,
        uniform_bgl: &wgpu::BindGroupLayout,
        sans_font: &Arc<Font>,
        mono_font: &Arc<Font>,
        viewport_id: u64,
        current_frame: u64,
    ) -> &'a mut PreparedViewportBuffers {
        let vp = viewports.entry(viewport_id).or_insert_with(|| {
            let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("gms_viewport_uniform_buf"),
                contents: bytemuck::cast_slice(&[ViewportUniforms {
                    viewport_info: [800.0, 480.0, 1.0, 0.0],
                }]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gms_viewport_uniform_bg"),
                layout: uniform_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                }],
            });
            PreparedViewportBuffers {
                atlas: GlyphAtlas::from_shared_fonts(
                    Arc::clone(sans_font),
                    Arc::clone(mono_font),
                    512,
                ),
                uniform_buffer,
                uniform_bind_group,
                quad_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_quad_instances",
                    4096 * std::mem::size_of::<QuadInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                stipple_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_stipple_instances",
                    64 * std::mem::size_of::<StippleInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                line_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_line_instances",
                    2048 * std::mem::size_of::<LineInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                poly_vertices: DynamicGpuBuffer::new(
                    device,
                    "gms_poly_vertices",
                    128 * std::mem::size_of::<PolyVertex>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                text_instances: DynamicGpuBuffer::new(
                    device,
                    "gms_text_instances",
                    4096 * std::mem::size_of::<TextInstance>() as u64,
                    wgpu::BufferUsages::VERTEX,
                ),
                playhead_line: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gms_playhead_line"),
                    size: std::mem::size_of::<LineInstance>() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                playhead_poly: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gms_playhead_poly"),
                    size: (3 * std::mem::size_of::<PolyVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                playhead_visible: false,
                layer_ranges: Default::default(),
                cached_key: None,
                cached_data: Weak::new(),
                last_used_frame: current_frame,
            }
        });
        vp.last_used_frame = current_frame;
        vp
    }
}

/// Optional eager initializer for [`SequencerGpuResources`] using an `egui_wgpu::RenderState`.
pub fn init_sequencer_resources(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if renderer
        .callback_resources
        .get::<SequencerGpuResources>()
        .is_none()
    {
        renderer
            .callback_resources
            .insert(SequencerGpuResources::new(
                &render_state.device,
                render_state.target_format,
            ));
    }
}

/// Custom `egui_wgpu::CallbackTrait` rendering the 4-layer GMSU/GMSF sequencer directly into
/// the active swapchain render pass with zero readback.
pub struct SequencerWgpuCallback {
    pub viewport_id: u64,
    pub target_format: wgpu::TextureFormat,
    pub viewport_size_pt: [f32; 2],
    pub viewport: SequencerViewportState,
    pub data: Arc<SequencerRenderData>,
}

impl SequencerWgpuCallback {
    /// Creates an [`egui::Shape::Callback`] ready to submit to `ui.painter().add(...)`.
    pub fn paint_shape(
        rect: egui::Rect,
        target_format: wgpu::TextureFormat,
        viewport: SequencerViewportState,
        data: Arc<SequencerRenderData>,
    ) -> egui::Shape {
        Self::paint_shape_with_id(0, rect, target_format, viewport, data)
    }

    /// Creates an [`egui::Shape::Callback`] with an explicit `viewport_id` when multiple
    /// sequencer canvases exist in the same frame.
    pub fn paint_shape_with_id(
        viewport_id: u64,
        rect: egui::Rect,
        target_format: wgpu::TextureFormat,
        viewport: SequencerViewportState,
        data: Arc<SequencerRenderData>,
    ) -> egui::Shape {
        let cb = Self {
            viewport_id,
            target_format,
            viewport_size_pt: [rect.width(), rect.height()],
            viewport,
            data,
        };
        egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(rect, cb))
    }
}

impl egui_wgpu::CallbackTrait for SequencerWgpuCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let needs_create = callback_resources
            .get::<SequencerGpuResources>()
            .is_none_or(|r| r.target_format != self.target_format);

        if needs_create {
            callback_resources.insert(SequencerGpuResources::new(device, self.target_format));
        }

        let res = callback_resources
            .get_mut::<SequencerGpuResources>()
            .expect("SequencerGpuResources inserted");

        let dpr = screen_descriptor.pixels_per_point;
        let w = self.viewport_size_pt[0].max(1.0);
        let h = self.viewport_size_pt[1].max(1.0);
        let target_is_srgb = self.target_format.is_srgb();

        let painted_since_advance = res.painted_since_advance.swap(false, Ordering::Relaxed);
        let current_frame = advance_frame_for_viewport(
            &mut res.frame_counter,
            &res.viewports,
            self.viewport_id,
            painted_since_advance,
            |vp| vp.last_used_frame,
        );

        let vp_bufs = SequencerGpuResources::get_or_create_viewport_in(
            &mut res.viewports,
            device,
            &res.uniform_bind_group_layout,
            &res.sans_font,
            &res.mono_font,
            self.viewport_id,
            current_frame,
        );
        vp_bufs.atlas.begin_frame();
        vp_bufs.atlas.set_dpr(dpr);

        let static_key = StaticBatchKey::from_inputs(
            w,
            h,
            dpr,
            target_is_srgb,
            vp_bufs.atlas.generation(),
            &self.viewport,
        );

        let static_cache_hit = vp_bufs.cached_key.as_ref() == Some(&static_key)
            && vp_bufs
                .cached_data
                .upgrade()
                .is_some_and(|prev| Arc::ptr_eq(&prev, &self.data));

        if !static_cache_hit {
            let batch = &mut res.scratch_batch;
            build_static_sequencer_batches(
                w,
                h,
                &self.viewport,
                &self.data,
                &mut vp_bufs.atlas,
                &mut res.batch_scratch,
                batch,
            );

            let _ = vp_bufs
                .atlas
                .sync_gpu(device, queue, &res.atlas_bind_group_layout);

            // Flatten 4 layers into reusable scratch Vecs for single-buffer instanced draws.
            let all_quads = &mut res.scratch_quads;
            let all_stipples = &mut res.scratch_stipples;
            let all_lines = &mut res.scratch_lines;
            let all_polys = &mut res.scratch_polys;
            let all_texts = &mut res.scratch_texts;
            all_quads.clear();
            all_stipples.clear();
            all_lines.clear();
            all_polys.clear();
            all_texts.clear();

            let mut ranges: [LayerSliceRanges; 4] = Default::default();

            for (i, layer) in batch.layers.iter().enumerate() {
                let q0 = all_quads.len() as u32;
                all_quads.extend_from_slice(&layer.quads);
                let q1 = all_quads.len() as u32;

                let s0 = all_stipples.len() as u32;
                all_stipples.extend_from_slice(&layer.stipples);
                let s1 = all_stipples.len() as u32;

                let l0 = all_lines.len() as u32;
                all_lines.extend_from_slice(&layer.lines);
                let l1 = all_lines.len() as u32;

                let p0 = all_polys.len() as u32;
                all_polys.extend_from_slice(&layer.polys);
                let p1 = all_polys.len() as u32;

                let t0 = all_texts.len() as u32;
                all_texts.extend_from_slice(&layer.texts);
                let t1 = all_texts.len() as u32;

                ranges[i] = LayerSliceRanges {
                    quads: q0..q1,
                    stipples: s0..s1,
                    lines: l0..l1,
                    polys: p0..p1,
                    texts: t0..t1,
                };
            }

            // Refresh static_key with post-build atlas_generation in case building grew the atlas.
            // (`build_static_sequencer_batches` rebuilds once on generation change so all emitted
            // TextInstance UVs already match this post-growth atlas.)
            let final_static_key = StaticBatchKey::from_inputs(
                w,
                h,
                dpr,
                target_is_srgb,
                vp_bufs.atlas.generation(),
                &self.viewport,
            );
            let uniforms = ViewportUniforms {
                viewport_info: [w, h, dpr, if target_is_srgb { 1.0 } else { 0.0 }],
            };
            queue.write_buffer(&vp_bufs.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
            let max_q = vp_bufs
                .quad_instances
                .write_slice(device, queue, all_quads)
                .min(u32::MAX as usize) as u32;
            let max_s = vp_bufs
                .stipple_instances
                .write_slice(device, queue, all_stipples)
                .min(u32::MAX as usize) as u32;
            let max_l = vp_bufs
                .line_instances
                .write_slice(device, queue, all_lines)
                .min(u32::MAX as usize) as u32;
            let max_p = vp_bufs
                .poly_vertices
                .write_slice(device, queue, all_polys)
                .min(u32::MAX as usize) as u32;
            let max_t = vp_bufs
                .text_instances
                .write_slice(device, queue, all_texts)
                .min(u32::MAX as usize) as u32;
            for r in &mut ranges {
                r.quads = r.quads.start.min(max_q)..r.quads.end.min(max_q);
                r.stipples = r.stipples.start.min(max_s)..r.stipples.end.min(max_s);
                r.lines = r.lines.start.min(max_l)..r.lines.end.min(max_l);
                r.polys = r.polys.start.min(max_p)..r.polys.end.min(max_p);
                r.texts = r.texts.start.min(max_t)..r.texts.end.min(max_t);
            }
            vp_bufs.layer_ranges = ranges;
            vp_bufs.cached_key = Some(final_static_key);
            vp_bufs.cached_data = Arc::downgrade(&self.data);
        } else if vp_bufs.atlas.gpu_bind_group().is_none() || vp_bufs.atlas.is_dirty() {
            let _ = vp_bufs
                .atlas
                .sync_gpu(device, queue, &res.atlas_bind_group_layout);
        }

        // Dynamic Layer 2 playhead fast path: upload only the 48B line + 72B triangle when visible.
        if let Some((line, tri)) = build_playhead_primitives(w, &self.viewport) {
            queue.write_buffer(&vp_bufs.playhead_line, 0, bytemuck::bytes_of(&line));
            queue.write_buffer(&vp_bufs.playhead_poly, 0, bytemuck::cast_slice(&tri));
            vp_bufs.playhead_visible = true;
        } else {
            vp_bufs.playhead_visible = false;
        }

        // Prune viewports idle beyond VIEWPORT_PRUNE_AFTER_FRAMES; current viewport already has
        // `last_used_frame == current_frame` so it is never evicted in the frame it renders.
        res.prune_stale_viewports(current_frame);

        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = callback_resources.get::<SequencerGpuResources>() else {
            return;
        };
        res.painted_since_advance.store(true, Ordering::Relaxed);
        let Some(vp_bufs) = res.viewports.get(&self.viewport_id) else {
            return;
        };
        let Some(atlas_gpu) = vp_bufs.atlas.gpu_bind_group() else {
            return;
        };

        // R7: Bind @group(0) (viewport uniforms) once before the 4-layer loop (shared across all 5 pipelines),
        // and track slot-0 unit_quad_buffer binding to avoid redundant rebinds.
        render_pass.set_bind_group(0, &vp_bufs.uniform_bind_group, &[]);
        render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
        let mut unit_quad_bound = true;

        for (layer_idx, layer_range) in vp_bufs.layer_ranges.iter().enumerate() {
            // Pass 1: Instanced Note/Cell/Grid Quads
            if !layer_range.quads.is_empty() {
                render_pass.set_pipeline(&res.quad_pipeline);
                if !unit_quad_bound {
                    render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                    unit_quad_bound = true;
                }
                render_pass.set_vertex_buffer(1, vp_bufs.quad_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.quads.clone());
            }

            // Pass 1B: Screen-Space Stippled Quads (gray25 / gray50)
            if !layer_range.stipples.is_empty() {
                render_pass.set_pipeline(&res.stipple_pipeline);
                if !unit_quad_bound {
                    render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                    unit_quad_bound = true;
                }
                render_pass.set_vertex_buffer(1, vp_bufs.stipple_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.stipples.clone());
            }

            // Pass 2: Flat Polygons (static polys + Layer 2 dynamic playhead triangle)
            let draw_playhead_poly = layer_idx == 2 && vp_bufs.playhead_visible;
            if !layer_range.polys.is_empty() || draw_playhead_poly {
                render_pass.set_pipeline(&res.poly_pipeline);
                unit_quad_bound = false;
                if !layer_range.polys.is_empty() {
                    render_pass.set_vertex_buffer(0, vp_bufs.poly_vertices.buffer.slice(..));
                    render_pass.draw(layer_range.polys.clone(), 0..1);
                }
                if draw_playhead_poly {
                    render_pass.set_vertex_buffer(0, vp_bufs.playhead_poly.slice(..));
                    render_pass.draw(0..3, 0..1);
                }
            }

            // Pass 3: Instanced Thick / Dashed Lines (static lines + Layer 2 dynamic playhead line)
            let draw_playhead_line = layer_idx == 2 && vp_bufs.playhead_visible;
            if !layer_range.lines.is_empty() || draw_playhead_line {
                render_pass.set_pipeline(&res.line_pipeline);
                if !unit_quad_bound {
                    render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                    unit_quad_bound = true;
                }
                if !layer_range.lines.is_empty() {
                    render_pass.set_vertex_buffer(1, vp_bufs.line_instances.buffer.slice(..));
                    render_pass.draw(0..6, layer_range.lines.clone());
                }
                if draw_playhead_line {
                    render_pass.set_vertex_buffer(1, vp_bufs.playhead_line.slice(..));
                    render_pass.draw(0..6, 0..1);
                }
            }

            // Pass 4: Textured Glyph Atlas Quads
            if !layer_range.texts.is_empty() {
                render_pass.set_pipeline(&res.text_pipeline);
                render_pass.set_bind_group(1, atlas_gpu, &[]);
                if !unit_quad_bound {
                    render_pass.set_vertex_buffer(0, res.unit_quad_buffer.slice(..));
                    unit_quad_bound = true;
                }
                render_pass.set_vertex_buffer(1, vp_bufs.text_instances.buffer.slice(..));
                render_pass.draw(0..6, layer_range.texts.clone());
            }
        }
    }
}
