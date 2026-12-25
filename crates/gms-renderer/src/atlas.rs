//! Dynamic DPR-scaled `fontdue` glyph atlas (`R8Unorm`) and `wgpu::Texture` uploader.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use fontdue::{Font, FontSettings};

/// Font family slot matching `gpu_engine.py` (`sans` vs `mono`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtlasFontFamily {
    Sans,
    Mono,
}

/// Typography descriptor for sequencer and ruler labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStyle {
    pub family: AtlasFontFamily,
    pub size_pt: u8,
    pub bold: bool,
}

impl TextStyle {
    pub const fn new(family: AtlasFontFamily, size_pt: u8, bold: bool) -> Self {
        Self {
            family,
            size_pt,
            bold,
        }
    }

    pub const fn sans(size_pt: u8) -> Self {
        Self::new(AtlasFontFamily::Sans, size_pt, false)
    }

    pub const fn sans_bold(size_pt: u8) -> Self {
        Self::new(AtlasFontFamily::Sans, size_pt, true)
    }

    pub const fn mono(size_pt: u8) -> Self {
        Self::new(AtlasFontFamily::Mono, size_pt, false)
    }

    pub const fn mono_bold(size_pt: u8) -> Self {
        Self::new(AtlasFontFamily::Mono, size_pt, true)
    }
}

/// Text alignment anchor matching `tk.Canvas` anchors (`W`, `Center`, etc.).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextAnchor {
    #[default]
    Center,
    W,
    E,
    N,
    S,
    NW,
    NE,
    SW,
    SE,
}

/// GPU instance data for a single textured glyph quad (`vs_text`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct TextInstance {
    /// Logical-point screen rectangle `[x0, y0, x1, y1]`.
    pub rect: [f32; 4],
    /// Normalized texture atlas UVs `[u0, v0, u1, v1]`.
    pub uv_rect: [f32; 4],
    /// Gamma-space RGBA color `[r, g, b, a]`.
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    family: AtlasFontFamily,
    size_pt: u8,
    bold: bool,
}

#[derive(Clone, Copy, Debug)]
struct CachedGlyph {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    width_pt: f32,
    height_pt: f32,
    /// Offset from glyph pen `(x, top_of_line)` in logical points.
    offset_x_pt: f32,
    offset_y_pt: f32,
    advance_pt: f32,
}

#[derive(Clone, Copy, Debug)]
struct LineMetricsPt {
    ascent_pt: f32,
    line_height_pt: f32,
}

/// Dynamic `fontdue` glyph cache packing into an `R8Unorm` texture atlas.
pub struct GlyphAtlas {
    sans_font: Arc<Font>,
    mono_font: Arc<Font>,
    atlas_size: u32,
    max_atlas_size: u32,
    dpr: f32,
    pixels: Vec<u8>,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
    /// Flat printable-ASCII (`0x20..=0x7F`) fast-path lookup tables keyed by `TextStyle`.
    ascii_glyphs: Vec<(TextStyle, Box<[Option<CachedGlyph>; 96]>)>,
    glyphs: HashMap<GlyphKey, CachedGlyph>,
    line_metrics: HashMap<(AtlasFontFamily, u8), LineMetricsPt>,
    coverage_lut_normal: [u8; 256],
    coverage_lut_bold: [u8; 256],
    dirty: bool,
    dirty_y_min: u32,
    dirty_y_max: u32,
    generation: u64,
    needs_reset: bool,
    gpu: Option<GpuAtlasResources>,
}

struct GpuAtlasResources {
    allocated_size: u32,
    _texture: wgpu::Texture,
    _view: wgpu::TextureView,
    _sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphAtlas {
    /// Parses `egui`'s embedded default fonts (`Ubuntu-Light` & `Hack`) into shareable handles.
    pub(crate) fn load_default_fonts() -> (Arc<Font>, Arc<Font>) {
        let defs = egui::FontDefinitions::default();
        let hack_bytes: &[u8] = defs
            .font_data
            .get("Hack")
            .map(|d| d.font.as_ref())
            .unwrap_or(&[]);
        let ubuntu_bytes: &[u8] = defs
            .font_data
            .get("Ubuntu-Light")
            .map(|d| d.font.as_ref())
            .unwrap_or(hack_bytes);

        let mono_font = Arc::new(
            Font::from_bytes(
                if hack_bytes.is_empty() {
                    ubuntu_bytes
                } else {
                    hack_bytes
                },
                FontSettings::default(),
            )
            .expect("embedded Hack font must parse with fontdue"),
        );

        let sans_font = Arc::new(
            Font::from_bytes(
                if ubuntu_bytes.is_empty() {
                    hack_bytes
                } else {
                    ubuntu_bytes
                },
                FontSettings::default(),
            )
            .expect("embedded Ubuntu-Light font must parse with fontdue"),
        );

        (sans_font, mono_font)
    }

    /// Creates a new `GlyphAtlas` using `egui`'s embedded default fonts (`Ubuntu-Light` & `Hack`).
    pub fn new() -> Self {
        let (sans_font, mono_font) = Self::load_default_fonts();
        Self::from_fonts(sans_font, mono_font, 512)
    }

    /// Creates a `GlyphAtlas` from explicit TTF/OTF font bytes.
    pub fn from_font_bytes(
        sans_bytes: &[u8],
        mono_bytes: &[u8],
        initial_size: u32,
    ) -> Result<Self, &'static str> {
        let sans_font = Arc::new(Font::from_bytes(sans_bytes, FontSettings::default())?);
        let mono_font = Arc::new(Font::from_bytes(mono_bytes, FontSettings::default())?);
        Ok(Self::from_fonts(sans_font, mono_font, initial_size))
    }

    pub(crate) fn from_shared_fonts(
        sans_font: Arc<Font>,
        mono_font: Arc<Font>,
        initial_size: u32,
    ) -> Self {
        Self::from_fonts(sans_font, mono_font, initial_size)
    }

    fn from_fonts(sans_font: Arc<Font>, mono_font: Arc<Font>, initial_size: u32) -> Self {
        let sz = initial_size.clamp(256, 2048).next_power_of_two();
        Self {
            sans_font,
            mono_font,
            atlas_size: sz,
            max_atlas_size: 2048,
            dpr: 1.0,
            pixels: vec![0u8; (sz * sz) as usize],
            cursor_x: 1,
            cursor_y: 1,
            row_height: 0,
            ascii_glyphs: Vec::new(),
            glyphs: HashMap::new(),
            line_metrics: HashMap::new(),
            coverage_lut_normal: Self::build_coverage_lut(false),
            coverage_lut_bold: Self::build_coverage_lut(true),
            dirty: true,
            dirty_y_min: 0,
            dirty_y_max: sz,
            generation: 0,
            needs_reset: false,
            gpu: None,
        }
    }

    fn build_coverage_lut(bold: bool) -> [u8; 256] {
        let mut lut = [0u8; 256];
        let (gamma, gain) = if bold { (0.76, 1.14) } else { (0.84, 1.06) };
        let mut i = 1usize;
        while i < 256 {
            let norm = i as f32 / 255.0;
            lut[i] = ((norm.powf(gamma) * gain * 255.0).round()).clamp(0.0, 255.0) as u8;
            i += 1;
        }
        lut
    }

    #[inline]
    fn mark_dirty_rows(&mut self, y_min: u32, y_max: u32) {
        if y_max > y_min {
            self.dirty = true;
            self.dirty_y_min = self.dirty_y_min.min(y_min);
            self.dirty_y_max = self.dirty_y_max.max(y_max);
        }
    }

    /// Monotonic generation counter incremented whenever cached glyph UVs are invalidated
    /// (atlas reset or texture growth).
    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the pending dirty row band `[y_min, y_max)` if the atlas has un-uploaded rows.
    #[inline]
    pub fn dirty_row_band(&self) -> Option<(u32, u32)> {
        if self.dirty && self.dirty_y_max > self.dirty_y_min {
            Some((
                self.dirty_y_min.min(self.atlas_size),
                self.dirty_y_max.min(self.atlas_size),
            ))
        } else {
            None
        }
    }

    /// Current atlas square texture width/height in texels.
    #[inline]
    pub fn atlas_size(&self) -> u32 {
        self.atlas_size
    }

    /// Number of glyphs currently cached in the atlas.
    #[inline]
    pub fn cached_glyph_count(&self) -> usize {
        let ascii_count: usize = self
            .ascii_glyphs
            .iter()
            .map(|(_, table)| table.iter().filter(|g| g.is_some()).count())
            .sum();
        self.glyphs.len() + ascii_count
    }

    /// Returns `true` if the CPU pixel buffer has un-uploaded changes.
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the CPU `R8Unorm` pixel buffer (`atlas_size x atlas_size`).
    #[inline]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns the uploaded GPU bind group (`@group(1)`), if [`Self::sync_gpu`] has run.
    #[inline]
    pub fn gpu_bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.gpu.as_ref().map(|g| &g.bind_group)
    }

    /// Applies any deferred atlas repack before a frame begins emitting `TextInstance`s.
    pub fn begin_frame(&mut self) {
        if self.needs_reset {
            self.reset_packing();
        }
    }

    /// Updates the active device pixel ratio (`pixels_per_point`). Clears and re-rasterizes
    /// cached glyphs on the next draw when DPR changes materially.
    pub fn set_dpr(&mut self, pixels_per_point: f32) {
        let clamped = pixels_per_point.clamp(0.5, 4.0);
        if (clamped - self.dpr).abs() > 0.02 {
            self.dpr = clamped;
            self.reset_packing();
        }
    }

    fn reset_packing(&mut self) {
        self.pixels.fill(0);
        self.cursor_x = 1;
        self.cursor_y = 1;
        self.row_height = 0;
        self.ascii_glyphs.clear();
        self.glyphs.clear();
        self.line_metrics.clear();
        self.dirty = true;
        self.dirty_y_min = 0;
        self.dirty_y_max = self.atlas_size;
        self.generation = self.generation.wrapping_add(1);
        self.needs_reset = false;
    }

    fn font_for(&self, family: AtlasFontFamily) -> &Font {
        match family {
            AtlasFontFamily::Sans => &self.sans_font,
            AtlasFontFamily::Mono => &self.mono_font,
        }
    }

    fn px_size(&self, size_pt: u8) -> f32 {
        let base_px = match size_pt {
            0..=6 => 9.0,
            7 => 10.0,
            8 => 11.5,
            9 => 12.5,
            10 => 13.5,
            n => n as f32 * 1.35,
        };
        (base_px * self.dpr).max(6.0)
    }

    fn line_metrics_pt(&mut self, family: AtlasFontFamily, size_pt: u8) -> LineMetricsPt {
        let key = (family, size_pt);
        if let Some(&lm) = self.line_metrics.get(&key) {
            return lm;
        }
        let px = self.px_size(size_pt);
        let font = self.font_for(family);
        let lm = if let Some(hm) = font.horizontal_line_metrics(px) {
            LineMetricsPt {
                ascent_pt: hm.ascent / self.dpr,
                line_height_pt: (hm.ascent - hm.descent).max(px * 0.9) / self.dpr,
            }
        } else {
            LineMetricsPt {
                ascent_pt: (px * 0.8) / self.dpr,
                line_height_pt: (px * 1.15) / self.dpr,
            }
        };
        self.line_metrics.insert(key, lm);
        lm
    }

    fn get_or_rasterize(&mut self, ch: char, style: TextStyle) -> CachedGlyph {
        let code = ch as u32;
        if (32..128).contains(&code) {
            let idx = (code - 32) as usize;
            if let Some((_, table)) = self.ascii_glyphs.iter().find(|(s, _)| *s == style) {
                if let Some(g) = table[idx] {
                    return g;
                }
            }
            let cached = self.rasterize_and_pack(ch, style);
            if let Some((_, table)) = self.ascii_glyphs.iter_mut().find(|(s, _)| *s == style) {
                table[idx] = Some(cached);
            } else {
                let mut table = Box::new([None; 96]);
                table[idx] = Some(cached);
                self.ascii_glyphs.push((style, table));
            }
            return cached;
        }

        let key = GlyphKey {
            ch,
            family: style.family,
            size_pt: style.size_pt,
            bold: style.bold,
        };
        if let Some(&g) = self.glyphs.get(&key) {
            return g;
        }

        let cached = self.rasterize_and_pack(ch, style);
        self.glyphs.insert(key, cached);
        cached
    }

    fn rasterize_and_pack(&mut self, ch: char, style: TextStyle) -> CachedGlyph {
        let px = self.px_size(style.size_pt);
        let lm = self.line_metrics_pt(style.family, style.size_pt);
        let (metrics, bitmap) = self.font_for(style.family).rasterize(ch, px);

        let raw_w = metrics.width as u32;
        let raw_h = metrics.height as u32;

        // Apply bold horizontal dilation (+1px) and CRT gamma contrast transfer curve via LUT
        let (gw, gh, processed): (u32, u32, Vec<u8>) = if raw_w == 0 || raw_h == 0 {
            (0, 0, Vec::new())
        } else if style.bold {
            let lut = &self.coverage_lut_bold;
            let bw = raw_w + 1;
            let mut buf = vec![0u8; (bw * raw_h) as usize];
            for y in 0..raw_h {
                for x in 0..raw_w {
                    let v = bitmap[(y * raw_w + x) as usize];
                    let boosted = lut[v as usize];
                    let i0 = (y * bw + x) as usize;
                    let i1 = (y * bw + x + 1) as usize;
                    if boosted > buf[i0] {
                        buf[i0] = boosted;
                    }
                    // Subtle 0.7x bold right-neighbor dilation
                    let dil = ((boosted as f32) * 0.72) as u8;
                    if dil > buf[i1] {
                        buf[i1] = dil;
                    }
                }
            }
            (bw, raw_h, buf)
        } else {
            let lut = &self.coverage_lut_normal;
            let buf = bitmap.iter().map(|&v| lut[v as usize]).collect();
            (raw_w, raw_h, buf)
        };

        let empty_glyph = CachedGlyph {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0,
            v1: 0.0,
            width_pt: 0.0,
            height_pt: 0.0,
            offset_x_pt: 0.0,
            offset_y_pt: 0.0,
            advance_pt: metrics.advance_width / self.dpr,
        };

        if gw == 0 || gh == 0 {
            empty_glyph
        } else if let Some(cached) =
            self.pack_glyph_bitmap(gw, gh, &processed, &metrics, lm, style.bold)
        {
            cached
        } else {
            empty_glyph
        }
    }

    #[inline]
    #[cfg(test)]
    fn boost_coverage(&self, v: u8, bold: bool) -> u8 {
        if bold {
            self.coverage_lut_bold[v as usize]
        } else {
            self.coverage_lut_normal[v as usize]
        }
    }

    fn pack_glyph_bitmap(
        &mut self,
        gw: u32,
        gh: u32,
        bitmap: &[u8],
        metrics: &fontdue::Metrics,
        lm: LineMetricsPt,
        bold: bool,
    ) -> Option<CachedGlyph> {
        const PAD: u32 = 1;
        let need_w = gw.saturating_add(PAD * 2);
        let need_h = gh.saturating_add(PAD * 2);

        // Guard against glyphs larger than `atlas_size - 2` (plus left/top 1px margin).
        if gw > self.atlas_size.saturating_sub(2)
            || gh > self.atlas_size.saturating_sub(2)
            || need_w + PAD > self.atlas_size
            || need_h + PAD > self.atlas_size
        {
            if self.atlas_size < self.max_atlas_size
                && gw <= self.max_atlas_size.saturating_sub(2)
                && gh <= self.max_atlas_size.saturating_sub(2)
                && need_w + PAD <= self.max_atlas_size
                && need_h + PAD <= self.max_atlas_size
            {
                self.grow_atlas();
                return self.pack_glyph_bitmap(gw, gh, bitmap, metrics, lm, bold);
            }
            return None;
        }

        if self.cursor_x + need_w > self.atlas_size {
            self.cursor_x = 1;
            self.cursor_y += self.row_height + PAD;
            self.row_height = 0;
        }

        if self.cursor_y + need_h > self.atlas_size {
            if self.atlas_size < self.max_atlas_size {
                self.grow_atlas();
                return self.pack_glyph_bitmap(gw, gh, bitmap, metrics, lm, bold);
            }
            // Atlas saturated at max_atlas_size; defer reset until the next frame
            // so earlier TextInstance UVs from this frame remain valid.
            self.needs_reset = true;
            return None;
        }

        let gx = self.cursor_x;
        let gy = self.cursor_y;
        let atlas_w = self.atlas_size;
        if gx + gw > atlas_w || gy + gh > atlas_w {
            return None;
        }

        for row in 0..gh {
            let dst_start = ((gy + row) * atlas_w + gx) as usize;
            let src_start = (row * gw) as usize;
            self.pixels[dst_start..dst_start + gw as usize]
                .copy_from_slice(&bitmap[src_start..src_start + gw as usize]);
        }

        self.cursor_x += need_w;
        if need_h > self.row_height {
            self.row_height = need_h;
        }
        self.mark_dirty_rows(gy, gy + gh);

        let inv = 1.0 / atlas_w as f32;
        let u0 = gx as f32 * inv;
        let v0 = gy as f32 * inv;
        let u1 = (gx + gw) as f32 * inv;
        let v1 = (gy + gh) as f32 * inv;

        // fontdue ymin is relative to baseline (positive upward); convert to top-of-line downward.
        let top_from_baseline_pt = (metrics.ymin as f32 + metrics.height as f32) / self.dpr;
        let offset_y_pt = lm.ascent_pt - top_from_baseline_pt;
        let offset_x_pt = metrics.xmin as f32 / self.dpr;
        let adv_extra = if bold { 0.35 } else { 0.0 };

        Some(CachedGlyph {
            u0,
            v0,
            u1,
            v1,
            width_pt: gw as f32 / self.dpr,
            height_pt: gh as f32 / self.dpr,
            offset_x_pt,
            offset_y_pt,
            advance_pt: (metrics.advance_width / self.dpr) + adv_extra,
        })
    }

    fn grow_atlas(&mut self) {
        let old_size = self.atlas_size;
        let new_size = (old_size * 2).min(self.max_atlas_size);
        if new_size == old_size {
            return;
        }
        let mut new_pixels = vec![0u8; (new_size * new_size) as usize];
        for row in 0..old_size {
            let old_off = (row * old_size) as usize;
            let new_off = (row * new_size) as usize;
            new_pixels[new_off..new_off + old_size as usize]
                .copy_from_slice(&self.pixels[old_off..old_off + old_size as usize]);
        }
        let scale = old_size as f32 / new_size as f32;
        for g in self.glyphs.values_mut() {
            g.u0 *= scale;
            g.v0 *= scale;
            g.u1 *= scale;
            g.v1 *= scale;
        }
        for (_, table) in &mut self.ascii_glyphs {
            for slot in table.iter_mut().flatten() {
                slot.u0 *= scale;
                slot.v0 *= scale;
                slot.u1 *= scale;
                slot.v1 *= scale;
            }
        }
        self.pixels = new_pixels;
        self.atlas_size = new_size;
        self.dirty = true;
        self.dirty_y_min = 0;
        self.dirty_y_max = new_size;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Measures `(width_pt, line_height_pt)` of a single-line string in logical points.
    pub fn measure_text(&mut self, text: &str, style: TextStyle) -> (f32, f32) {
        let mut w = 0.0f32;
        for ch in text.chars() {
            let g = self.get_or_rasterize(ch, style);
            w += g.advance_pt;
        }
        let lm = self.line_metrics_pt(style.family, style.size_pt);
        (w, lm.line_height_pt)
    }

    /// Lays out a string at `(x, y)` in viewport-local logical points, snapping to physical pixels,
    /// and appends textured glyph quad instances into `out`.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        style: TextStyle,
        anchor: TextAnchor,
        color: [f32; 4],
        out: &mut Vec<TextInstance>,
    ) {
        self.layout_text_with_width(x, y, text, style, anchor, color, None, out);
    }

    /// Lays out a string at `(x, y)` using an optional premeasured `width_pt` (skipping the
    /// measurement pass for left-aligned anchors `W`/`NW`/`SW` or when `premeasured_width` is `Some`).
    #[allow(clippy::too_many_arguments)]
    pub fn layout_text_with_width(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        style: TextStyle,
        anchor: TextAnchor,
        color: [f32; 4],
        premeasured_width: Option<f32>,
        out: &mut Vec<TextInstance>,
    ) {
        if text.is_empty() {
            return;
        }

        let (raw_x, line_h) = match anchor {
            TextAnchor::W | TextAnchor::NW | TextAnchor::SW => {
                let lm = self.line_metrics_pt(style.family, style.size_pt);
                (x, lm.line_height_pt)
            }
            TextAnchor::E | TextAnchor::NE | TextAnchor::SE => {
                let (tot_w, line_h) = match premeasured_width {
                    Some(w) => (
                        w,
                        self.line_metrics_pt(style.family, style.size_pt)
                            .line_height_pt,
                    ),
                    None => self.measure_text(text, style),
                };
                (x - tot_w, line_h)
            }
            TextAnchor::Center | TextAnchor::N | TextAnchor::S => {
                let (tot_w, line_h) = match premeasured_width {
                    Some(w) => (
                        w,
                        self.line_metrics_pt(style.family, style.size_pt)
                            .line_height_pt,
                    ),
                    None => self.measure_text(text, style),
                };
                (x - tot_w * 0.5, line_h)
            }
        };

        let raw_y = match anchor {
            TextAnchor::N | TextAnchor::NW | TextAnchor::NE => y,
            TextAnchor::S | TextAnchor::SW | TextAnchor::SE => y - line_h,
            TextAnchor::Center | TextAnchor::W | TextAnchor::E => y - line_h * 0.5,
        };

        let dpr = self.dpr;
        let snap = |v: f32| (v * dpr).round() / dpr;

        let mut pen_x = snap(raw_x);
        let pen_y = snap(raw_y);

        for ch in text.chars() {
            let g = self.get_or_rasterize(ch, style);
            if g.width_pt > 0.0 && g.height_pt > 0.0 {
                let x0 = snap(pen_x + g.offset_x_pt);
                let y0 = snap(pen_y + g.offset_y_pt);
                let x1 = x0 + g.width_pt;
                let y1 = y0 + g.height_pt;
                out.push(TextInstance {
                    rect: [x0, y0, x1, y1],
                    uv_rect: [g.u0, g.v0, g.u1, g.v1],
                    color,
                });
            }
            pen_x += g.advance_pt;
        }
    }

    /// Uploads the CPU `R8Unorm` atlas buffer to a `wgpu::Texture` if dirty or uninitialized,
    /// and returns the active texture bind group (`@group(1)`).
    pub fn sync_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bind_group_layout: &wgpu::BindGroupLayout,
    ) -> &wgpu::BindGroup {
        let needs_realloc = self
            .gpu
            .as_ref()
            .is_none_or(|g| g.allocated_size != self.atlas_size);

        if needs_realloc {
            let size = self.atlas_size;
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("gms_glyph_atlas_r8"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("gms_glyph_atlas_sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                mipmap_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gms_glyph_atlas_bind_group"),
                layout: bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ],
            });
            self.gpu = Some(GpuAtlasResources {
                allocated_size: size,
                _texture: texture,
                _view: view,
                _sampler: sampler,
                bind_group,
            });
            self.dirty = true;
            self.dirty_y_min = 0;
            self.dirty_y_max = size;
        }

        if self.dirty {
            if let Some(gpu) = &self.gpu {
                let y0 = self.dirty_y_min.min(self.atlas_size);
                let y1 = self.dirty_y_max.min(self.atlas_size);
                if y1 > y0 {
                    let row_bytes = self.atlas_size as usize;
                    let byte_start = y0 as usize * row_bytes;
                    let byte_end = y1 as usize * row_bytes;
                    let band_h = y1 - y0;
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &gpu._texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &self.pixels[byte_start..byte_end],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(self.atlas_size),
                            rows_per_image: Some(band_h),
                        },
                        wgpu::Extent3d {
                            width: self.atlas_size,
                            height: band_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
            self.dirty = false;
            self.dirty_y_min = u32::MAX;
            self.dirty_y_max = 0;
        }

        &self.gpu.as_ref().expect("gpu atlas initialized").bind_group
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_atlas_rasterizes_and_grows_on_dpr() {
        let mut atlas = GlyphAtlas::new();
        assert_eq!(atlas.atlas_size(), 512);
        let mut instances = Vec::new();
        atlas.layout_text(
            10.0,
            20.0,
            "C1 P# @Gear(3) 100%",
            TextStyle::mono_bold(8),
            TextAnchor::W,
            [1.0, 1.0, 1.0, 1.0],
            &mut instances,
        );
        // Space has 0x0 bitmap so 16 visible glyphs out of 19 chars
        assert!(instances.len() >= 15);
        assert!(atlas.cached_glyph_count() >= 14);
        assert!(atlas.is_dirty());
        assert!(atlas.pixels().iter().any(|&b| b > 0));

        // DPR change invalidates and re-rasterizes cleanly
        atlas.set_dpr(2.0);
        assert_eq!(atlas.cached_glyph_count(), 0);
        let mut hi_dpi = Vec::new();
        atlas.layout_text(
            10.0,
            20.0,
            "Pitch / Drum",
            TextStyle::sans_bold(8),
            TextAnchor::Center,
            [0.0, 1.0, 0.8, 1.0],
            &mut hi_dpi,
        );
        assert!(hi_dpi.len() >= 10);
    }

    #[test]
    fn oversized_glyph_and_midframe_saturation_do_not_panic_or_wipe() {
        let mut atlas = GlyphAtlas::new();
        atlas.max_atlas_size = 256;
        atlas.atlas_size = 256;
        atlas.pixels = vec![0u8; 256 * 256];

        // Oversized glyph (> atlas_size - 2) must be rejected cleanly without panicking.
        let mut insts = Vec::new();
        atlas.layout_text(
            0.0,
            0.0,
            "W",
            TextStyle::sans_bold(255),
            TextAnchor::W,
            [1.0; 4],
            &mut insts,
        );
        assert!(insts.is_empty());

        // Pack an initial glyph in the current frame, then saturate the 256x256 atlas.
        atlas.layout_text(
            0.0,
            0.0,
            "A",
            TextStyle::mono_bold(10),
            TextAnchor::W,
            [1.0; 4],
            &mut insts,
        );
        assert_eq!(insts.len(), 1);
        let first_uv = insts[0].uv_rect;
        let u0_px = (first_uv[0] * 256.0).round() as usize;
        let v0_px = (first_uv[1] * 256.0).round() as usize;
        let u1_px = (first_uv[2] * 256.0).round() as usize;
        let v1_px = (first_uv[3] * 256.0).round() as usize;
        assert!(u1_px > u0_px && v1_px > v0_px);

        let before_region: Vec<u8> = (v0_px..v1_px)
            .flat_map(|y| &atlas.pixels()[y * 256 + u0_px..y * 256 + u1_px])
            .copied()
            .collect();
        assert!(before_region.iter().any(|&b| b > 0));

        // Force saturation using large glyphs so packing overflows mid-frame.
        for ch in ('\u{00C0}'..='\u{024F}').take(120) {
            let mut s = [0u8; 4];
            let txt = ch.encode_utf8(&mut s);
            atlas.layout_text(
                0.0,
                0.0,
                txt,
                TextStyle::sans_bold(32),
                TextAnchor::W,
                [1.0; 4],
                &mut insts,
            );
        }

        // Earlier glyph region must still be intact (not wiped mid-frame).
        let after_region: Vec<u8> = (v0_px..v1_px)
            .flat_map(|y| &atlas.pixels()[y * 256 + u0_px..y * 256 + u1_px])
            .copied()
            .collect();
        assert_eq!(before_region, after_region);
        assert!(atlas.needs_reset);

        // Next frame's begin_frame() applies the deferred reset cleanly.
        atlas.begin_frame();
        assert!(!atlas.needs_reset);
        assert_eq!(atlas.cached_glyph_count(), 0);
    }

    #[test]
    fn dirty_band_tracks_incremental_rows_and_resets_on_grow() {
        let mut atlas = GlyphAtlas::new();
        // Fresh atlas starts with full band dirty [0, 512)
        assert_eq!(atlas.dirty_row_band(), Some((0, 512)));
        let gen0 = atlas.generation();

        // Simulate a completed upload clearing the dirty band
        atlas.dirty = false;
        atlas.dirty_y_min = u32::MAX;
        atlas.dirty_y_max = 0;
        assert_eq!(atlas.dirty_row_band(), None);

        // Rasterizing a small ASCII string should only dirty the top band (well below 512)
        let mut insts = Vec::new();
        atlas.layout_text(
            0.0,
            0.0,
            "C1#",
            TextStyle::mono_bold(8),
            TextAnchor::W,
            [1.0; 4],
            &mut insts,
        );
        let (y0, y1) = atlas.dirty_row_band().expect("dirty band must be set");
        assert!(
            y0 >= 1 && y1 > y0 && y1 < 64,
            "unexpected band ({y0}, {y1})"
        );
        assert_eq!(atlas.generation(), gen0);

        // Growing the atlas must bump generation and mark the entire new atlas dirty
        atlas.grow_atlas();
        assert_eq!(atlas.atlas_size(), 1024);
        assert_eq!(atlas.generation(), gen0 + 1);
        assert_eq!(atlas.dirty_row_band(), Some((0, 1024)));
    }

    #[test]
    fn ascii_fast_path_lut_and_premeasured_width_match_reference() {
        let mut atlas = GlyphAtlas::new();

        // Verify precomputed coverage LUTs match the exact powf formula for all 256 values
        for v in 0u8..=255 {
            for bold in [false, true] {
                let expected = if v == 0 {
                    0
                } else {
                    let norm = v as f32 / 255.0;
                    let (gamma, gain) = if bold { (0.76, 1.14) } else { (0.84, 1.06) };
                    ((norm.powf(gamma) * gain * 255.0).round()).clamp(0.0, 255.0) as u8
                };
                assert_eq!(atlas.boost_coverage(v, bold), expected);
            }
        }

        // Verify ASCII fast-path caches into ascii_glyphs (not HashMap) while non-ASCII uses HashMap
        let style = TextStyle::mono_bold(8);
        let (w_ascii, _) = atlas.measure_text("A#123", style);
        assert!(w_ascii > 0.0);
        assert_eq!(atlas.glyphs.len(), 0);
        assert_eq!(atlas.cached_glyph_count(), 5);

        // Non-ASCII character goes to HashMap fallback
        let _ = atlas.measure_text("—", style);
        assert_eq!(atlas.glyphs.len(), 1);
        assert_eq!(atlas.cached_glyph_count(), 6);

        // Verify layout_text_with_width produces identical TextInstances to layout_text
        for anchor in [TextAnchor::W, TextAnchor::Center, TextAnchor::E] {
            let mut a = Vec::new();
            let mut b = Vec::new();
            atlas.layout_text(50.0, 20.0, "A#123", style, anchor, [1.0; 4], &mut a);
            atlas.layout_text_with_width(
                50.0,
                20.0,
                "A#123",
                style,
                anchor,
                [1.0; 4],
                Some(w_ascii),
                &mut b,
            );
            assert_eq!(a.len(), b.len());
            for (ga, gb) in a.iter().zip(b.iter()) {
                assert_eq!(ga.rect, gb.rect);
                assert_eq!(ga.uv_rect, gb.uv_rect);
                assert_eq!(ga.color, gb.color);
            }
        }
    }
}
