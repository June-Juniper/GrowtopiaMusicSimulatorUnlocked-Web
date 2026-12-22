// GMSU Studio Sequencer Shaders (WGSL -> WebGPU & WebGL2 via wgpu/naga).
// Pipelines:
// 1. vs_quad / fs_quad       - Instanced Note/Cell Quads (fill + water-tight border + LOD bitflags)
// 2. vs_stipple / fs_stipple - Screen-space @builtin(position) gray25/gray50 stippling
// 3. vs_line / fs_line       - Instanced Thick/Dashed Lines (normal extrusion + SDF dashes)
// 4. vs_text / fs_text       - Textured Glyph Atlas Quads (R8Unorm coverage)
// 5. vs_poly / fs_poly       - Flat-colored triangles (playhead triangle / polygons)

struct ViewportUniforms {
    // x: viewport width (logical points)
    // y: viewport height (logical points)
    // z: pixels_per_point (DPR)
    // w: 1.0 if target texture format is sRGB, 0.0 if gamma-encoded (Rgba8Unorm/Bgra8Unorm)
    viewport_info: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u_view: ViewportUniforms;

fn to_ndc(pos_pt: vec2<f32>) -> vec4<f32> {
    let w = max(u_view.viewport_info.x, 1.0);
    let h = max(u_view.viewport_info.y, 1.0);
    let nx = (pos_pt.x / w) * 2.0 - 1.0;
    let ny = 1.0 - (pos_pt.y / h) * 2.0;
    return vec4<f32>(nx, ny, 0.0, 1.0);
}

fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

fn finalize_color(gamma_rgba: vec4<f32>) -> vec4<f32> {
    if (u_view.viewport_info.w > 0.5) {
        return vec4<f32>(linear_from_gamma_rgb(gamma_rgba.rgb), gamma_rgba.a);
    }
    return gamma_rgba;
}

// Pre-linearized constants for fixed bevel/handle sRGB colors in `fs_quad`:
// #ffff99 -> (1.0, 1.0, 0.6)       => linear (1.0, 1.0, 0.3185468)
// #e0e0e0 -> (0.8784314, ..., ...) => linear (0.7454042, 0.7454042, 0.7454042)
// #ffffff, #00ff00, #00ffff are identical in sRGB and linear space.
const BEVEL_GOLD_SRGB: vec4<f32> = vec4<f32>(1.0, 1.0, 0.6, 1.0);
const BEVEL_GOLD_LINEAR: vec4<f32> = vec4<f32>(1.0, 1.0, 0.3185468, 1.0);
const HANDLE_GRAY_SRGB: vec4<f32> = vec4<f32>(0.8784314, 0.8784314, 0.8784314, 1.0);
const HANDLE_GRAY_LINEAR: vec4<f32> = vec4<f32>(0.7454042, 0.7454042, 0.7454042, 1.0);

// ============================================================================
// 1. Instanced Note/Cell Quad Pipeline
// ============================================================================

struct QuadOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pt: vec2<f32>,
    @location(1) box_size: vec2<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) outline_color: vec4<f32>,
    @location(4) params: vec4<f32>,
    @location(5) @interpolate(flat) flags: u32,
};

@vertex
fn vs_quad(
    @location(0) unit_pos: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) outline_color: vec4<f32>,
    @location(4) params: vec4<f32>,
    @location(5) flags: u32,
) -> QuadOut {
    var out: QuadOut;
    let size = max(rect.zw - rect.xy, vec2<f32>(0.0, 0.0));
    let pos_pt = rect.xy + unit_pos * size;
    out.clip_pos = to_ndc(pos_pt);
    out.local_pt = unit_pos * size;
    out.box_size = size;
    out.fill_color = finalize_color(fill_color);
    out.outline_color = finalize_color(outline_color);
    out.params = params;
    out.flags = flags;
    return out;
}

@fragment
fn fs_quad(in: QuadOut) -> @location(0) vec4<f32> {
    let bw = in.params.x;
    let vel_frac = in.params.y;
    let w = in.box_size.x;
    let h = in.box_size.y;
    let lx = in.local_pt.x;
    let ly = in.local_pt.y;
    let is_srgb = u_view.viewport_info.w > 0.5;

    // Water-tight non-overlapping border test
    if (bw > 0.0 && (lx < bw || lx >= w - bw || ly < bw || ly >= h - bw)) {
        if (in.outline_color.a <= 0.001) {
            discard;
        }
        return in.outline_color;
    }

    // LOD bit 0 (1u): top 1px highlight bevel (#ffffff for notes/repeats, #ffff99 for AudioGear)
    if ((in.flags & 1u) != 0u && ly >= bw && ly < bw + 1.0 && lx >= bw && lx < w - bw) {
        if ((in.flags & 8u) != 0u) {
            return select(BEVEL_GOLD_SRGB, BEVEL_GOLD_LINEAR, is_srgb);
        }
        return vec4<f32>(1.0, 1.0, 1.0, 1.0); // #ffffff
    }

    // LOD bit 1 (2u): bottom 2px green velocity bar (#00ff00)
    if ((in.flags & 2u) != 0u && ly >= h - bw - 2.0 && ly < h - bw) {
        let vel_w = max(2.0, w * clamp(vel_frac, 0.0, 1.0));
        if (lx >= bw && lx < min(w - bw, bw + vel_w)) {
            return vec4<f32>(0.0, 1.0, 0.0, 1.0);
        }
    }

    // LOD bit 2 (4u): right-edge resize handle (1px wide)
    if ((in.flags & 4u) != 0u && lx >= w - bw - 2.0 && lx < w - bw - 1.0 && ly >= bw + 2.0 && ly < h - bw - 2.0) {
        if ((in.flags & 16u) != 0u) {
            return select(BEVEL_GOLD_SRGB, BEVEL_GOLD_LINEAR, is_srgb); // #ffff99 primary selected
        } else if ((in.flags & 32u) != 0u) {
            return vec4<f32>(0.0, 1.0, 1.0, 1.0); // #00ffff multi selected
        }
        return select(HANDLE_GRAY_SRGB, HANDLE_GRAY_LINEAR, is_srgb); // #e0e0e0
    }

    if (in.fill_color.a <= 0.001) {
        discard;
    }
    return in.fill_color;
}

// ============================================================================
// 2. Screen-Space @builtin(position) Stipple Pipeline (gray25 / gray50)
// ============================================================================

struct StippleOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) @interpolate(flat) stipple_mode: u32,
};

@vertex
fn vs_stipple(
    @location(0) unit_pos: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) stipple_mode: u32,
) -> StippleOut {
    var out: StippleOut;
    let size = max(rect.zw - rect.xy, vec2<f32>(0.0, 0.0));
    let pos_pt = rect.xy + unit_pos * size;
    out.clip_pos = to_ndc(pos_pt);
    out.color = finalize_color(color);
    out.stipple_mode = stipple_mode;
    return out;
}

@fragment
fn fs_stipple(in: StippleOut) -> @location(0) vec4<f32> {
    let px = u32(floor(in.clip_pos.x));
    let py = u32(floor(in.clip_pos.y));

    var is_dot = false;
    var bg_alpha = 0.18;
    if (in.stipple_mode == 1u) {
        // gray50 checkerboard: 0xAA / 0x55
        is_dot = ((px + py) & 1u) == 0u;
        bg_alpha = 0.35;
    } else {
        // gray25 1-in-4 dither: 0x88 / 0x22
        is_dot = (((py & 1u) == 0u) && ((px & 3u) == 0u)) || (((py & 1u) == 1u) && ((px & 3u) == 2u));
        bg_alpha = 0.18;
    }

    let alpha = select(bg_alpha, 0.75, is_dot) * in.color.a;
    return vec4<f32>(in.color.rgb, alpha);
}

// ============================================================================
// 3. Instanced Thick / Dashed Line Pipeline
// ============================================================================

struct LineOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) dist_along: f32,
    @location(2) dash_on: f32,
    @location(3) dash_off: f32,
};

@vertex
fn vs_line(
    @location(0) unit_pos: vec2<f32>,
    @location(1) endpoints: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
) -> LineOut {
    var out: LineOut;
    let p0 = endpoints.xy;
    let p1 = endpoints.zw;
    let delta = p1 - p0;
    let seg_len = max(length(delta), 0.0001);
    let tangent = delta / seg_len;
    let normal = vec2<f32>(-tangent.y, tangent.x);

    let line_w = max(1.0, params.x);
    let offset_n = (unit_pos.y - 0.5) * line_w;
    let pos_pt = p0 + tangent * (unit_pos.x * seg_len) + normal * offset_n;

    out.clip_pos = to_ndc(pos_pt);
    out.color = finalize_color(color);
    out.dist_along = unit_pos.x * seg_len;
    out.dash_on = params.y;
    out.dash_off = params.z;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    if (in.dash_on > 0.0 && in.dash_off > 0.0) {
        let period = in.dash_on + in.dash_off;
        let phase = in.dist_along - period * floor(in.dist_along / period);
        if (phase > in.dash_on) {
            discard;
        }
    }
    return in.color;
}

// ============================================================================
// 4. Textured Glyph Atlas Quad Pipeline (R8Unorm)
// ============================================================================

@group(1) @binding(0)
var t_atlas: texture_2d<f32>;
@group(1) @binding(1)
var s_atlas: sampler;

struct TextOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_text(
    @location(0) unit_pos: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) color: vec4<f32>,
) -> TextOut {
    var out: TextOut;
    let size = rect.zw - rect.xy;
    let pos_pt = rect.xy + unit_pos * size;
    out.clip_pos = to_ndc(pos_pt);
    out.uv = mix(uv_rect.xy, uv_rect.zw, unit_pos);
    out.color = finalize_color(color);
    return out;
}

@fragment
fn fs_text(in: TextOut) -> @location(0) vec4<f32> {
    let cov = textureSample(t_atlas, s_atlas, in.uv).r;
    if (cov <= 0.004) {
        discard;
    }
    return vec4<f32>(in.color.rgb, in.color.a * cov);
}

// ============================================================================
// 5. Flat Colored Polygon Triangles (Playhead Indicator, Polygons)
// ============================================================================

struct PolyOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_poly(
    @location(0) pos_pt: vec2<f32>,
    @location(1) color: vec4<f32>,
) -> PolyOut {
    var out: PolyOut;
    out.clip_pos = to_ndc(pos_pt);
    out.color = finalize_color(color);
    return out;
}

@fragment
fn fs_poly(in: PolyOut) -> @location(0) vec4<f32> {
    return in.color;
}
