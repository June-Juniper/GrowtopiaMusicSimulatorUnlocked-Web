//! Exact Dark CRT and Light Win98 theme palettes, 13-instrument colors,
//! and `egui::Visuals` builders ported from `gms_studio/ui/theme.py`.

use egui::{Color32, CornerRadius, Stroke, Visuals};

/// Active UI theme mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    /// Retro Dark Workstation + `#080b0e` CRT Sequencer Canvas + `#00ffcc` accent.
    #[default]
    Dark,
    /// Classic Windows 98 `#d4d0c8` Workstation + `#000000`/`#06100b` Sequencer Canvas.
    Light,
}

impl ThemeMode {
    /// Returns the canonical palette for this theme mode.
    #[inline]
    pub const fn palette(self) -> &'static ThemePalette {
        match self {
            Self::Dark => &DARK_PALETTE,
            Self::Light => &LIGHT_PALETTE,
        }
    }

    /// Returns `true` when this is [`ThemeMode::Dark`].
    #[inline]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// Returns the matching [`ThemeMode`] for an egui `dark_mode` flag.
    #[inline]
    pub const fn from_dark(dark: bool) -> Self {
        if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Canonical design tokens from `gms_studio/ui/theme.py` (`DESIGN_TOKENS`).
pub mod design_tokens {
    use super::{hex, Color32};

    pub const BG_ROOT: Color32 = hex("#1e1e1e");
    pub const BG_PANEL: Color32 = hex("#1e1e1e");
    pub const BG_CARD: Color32 = hex("#252526");
    pub const BG_CANVAS: Color32 = hex("#080b0e");
    pub const BG_ROW_EVEN: Color32 = hex("#080b0e");
    pub const BG_ROW_ODD: Color32 = hex("#0e1318");
    pub const BG_HEADER: Color32 = hex("#252526");
    pub const BORDER_LIGHT: Color32 = hex("#444444");
    pub const BORDER_DARK: Color32 = hex("#0a0a0a");
    pub const BORDER_DKSHADOW: Color32 = hex("#000000");
    pub const TEXT_PRIMARY: Color32 = hex("#e0e0e0");
    pub const TEXT_SECONDARY: Color32 = hex("#cccccc");
    pub const TEXT_MUTED: Color32 = hex("#888888");
    pub const WIN_NAVY: Color32 = hex("#003366");
    pub const CRT_GREEN: Color32 = hex("#00ff00");
    pub const CRT_AMBER: Color32 = hex("#ffcc00");
    pub const CRT_CYAN: Color32 = hex("#00ffff");
}

/// Complete theme color palette matching `THEMES["dark"]` and `THEMES["light"]` in `theme.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg: Color32,
    pub bg_raised: Color32,
    pub bg_active: Color32,
    pub bg_pressed: Color32,
    pub bg_tab_unsel: Color32,
    pub bg_field: Color32,
    pub fg: Color32,
    pub fg_disabled: Color32,
    pub accent_fg: Color32,
    pub ok_fg: Color32,
    pub compact_fg: Color32,
    pub danger_fg: Color32,
    pub menu_active_bg: Color32,
    pub menu_active_fg: Color32,
    pub bevel_light: Color32,
    pub bevel_mid: Color32,
    pub bevel_dark: Color32,
    pub sidebar_bg: Color32,
    pub sidebar_hover: Color32,
    pub sidebar_text: Color32,
    pub sidebar_hover_text: Color32,
    pub ruler_bg: Color32,
    pub ruler_tick: Color32,
    pub ruler_bar_fg: Color32,
    pub ruler_beat_fg: Color32,
    pub ruler_sub_fg: Color32,
    pub row_even: Color32,
    pub row_odd: Color32,
    pub row_hover: Color32,
    pub grid_cell: Color32,
    pub grid_beat: Color32,
    pub grid_bar: Color32,
    pub octave_line: Color32,
    pub scroll_trough: Color32,
}

/// Exact Dark CRT palette (`THEMES["dark"]`).
pub const DARK_PALETTE: ThemePalette = ThemePalette {
    bg: hex("#1e1e1e"),
    bg_raised: hex("#282828"),
    bg_active: hex("#383838"),
    bg_pressed: hex("#141414"),
    bg_tab_unsel: hex("#161616"),
    bg_field: hex("#111111"),
    fg: hex("#e0e0e0"),
    fg_disabled: hex("#666666"),
    accent_fg: hex("#80b0e0"),
    ok_fg: hex("#72b882"),
    compact_fg: hex("#d4b268"),
    danger_fg: hex("#d47070"),
    menu_active_bg: hex("#004080"),
    menu_active_fg: hex("#ffffff"),
    bevel_light: hex("#444444"),
    bevel_mid: hex("#2c2c2c"),
    bevel_dark: hex("#0a0a0a"),
    sidebar_bg: hex("#222428"),
    sidebar_hover: hex("#2f343d"),
    sidebar_text: hex("#e0e0e0"),
    sidebar_hover_text: hex("#a6caf0"),
    ruler_bg: hex("#222428"),
    ruler_tick: hex("#d0d0d0"),
    ruler_bar_fg: hex("#80b0e0"),
    ruler_beat_fg: hex("#e0e0e0"),
    ruler_sub_fg: hex("#888888"),
    row_even: hex("#080b0e"),
    row_odd: hex("#0d1217"),
    row_hover: hex("#15232d"),
    grid_cell: hex("#1a242d"),
    grid_beat: hex("#2c3f4f"),
    grid_bar: hex("#43627a"),
    octave_line: hex("#386880"),
    scroll_trough: hex("#121212"),
};

/// Exact Light Win98 palette (`THEMES["light"]`).
pub const LIGHT_PALETTE: ThemePalette = ThemePalette {
    bg: hex("#d4d0c8"),
    bg_raised: hex("#d4d0c8"),
    bg_active: hex("#dedad2"),
    bg_pressed: hex("#b8b4ac"),
    bg_tab_unsel: hex("#c0bcb4"),
    bg_field: hex("#ffffff"),
    fg: hex("#000000"),
    fg_disabled: hex("#808080"),
    accent_fg: hex("#000080"),
    ok_fg: hex("#006000"),
    compact_fg: hex("#804000"),
    danger_fg: hex("#800000"),
    menu_active_bg: hex("#000080"),
    menu_active_fg: hex("#ffffff"),
    bevel_light: hex("#ffffff"),
    bevel_mid: hex("#808080"),
    bevel_dark: hex("#404040"),
    sidebar_bg: hex("#d4d0c8"),
    sidebar_hover: hex("#e4e2dc"),
    sidebar_text: hex("#000000"),
    sidebar_hover_text: hex("#000080"),
    ruler_bg: hex("#d4d0c8"),
    ruler_tick: hex("#000000"),
    ruler_bar_fg: hex("#000080"),
    ruler_beat_fg: hex("#000000"),
    ruler_sub_fg: hex("#404040"),
    row_even: hex("#000000"),
    row_odd: hex("#06100b"),
    row_hover: hex("#0c2218"),
    grid_cell: hex("#14281d"),
    grid_beat: hex("#224632"),
    grid_bar: hex("#356b4d"),
    octave_line: hex("#2e6044"),
    scroll_trough: hex("#e4e0d8"),
};

/// Exact 13-instrument color table (`INSTRUMENT_COLORS` in `theme.py`).
pub const INSTRUMENT_COLORS: [(&str, Color32); 13] = [
    ("piano", hex("#0080ff")),
    ("bass", hex("#8000ff")),
    ("drum", hex("#ff2020")),
    ("sax", hex("#ff9900")),
    ("flute", hex("#00cc66")),
    ("guitar", hex("#ff6600")),
    ("violin", hex("#cc3399")),
    ("lyre", hex("#00aaaa")),
    ("eguitar", hex("#cc0033")),
    ("trumpet", hex("#cccc00")),
    ("spooky", hex("#9933cc")),
    ("festive", hex("#00aa00")),
    ("other", hex("#808080")),
];

/// Const-compatible `#RRGGBB` / `#RGB` hex parser returning an opaque [`Color32`].
pub const fn hex(s: &str) -> Color32 {
    const fn nibble(b: u8) -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        }
    }
    let bytes = s.as_bytes();
    let offset = if !bytes.is_empty() && bytes[0] == b'#' {
        1
    } else {
        0
    };
    if bytes.len() - offset >= 6 {
        let r = (nibble(bytes[offset]) << 4) | nibble(bytes[offset + 1]);
        let g = (nibble(bytes[offset + 2]) << 4) | nibble(bytes[offset + 3]);
        let b = (nibble(bytes[offset + 4]) << 4) | nibble(bytes[offset + 5]);
        Color32::from_rgb(r, g, b)
    } else if bytes.len() - offset == 3 {
        let r = nibble(bytes[offset]);
        let g = nibble(bytes[offset + 1]);
        let b = nibble(bytes[offset + 2]);
        Color32::from_rgb((r << 4) | r, (g << 4) | g, (b << 4) | b)
    } else {
        Color32::BLACK
    }
}

/// Converts a [`Color32`] to normalized gamma-space `[f32; 4]` RGBA with an explicit alpha override.
#[inline]
pub fn color32_to_rgba(c: Color32, alpha: f32) -> [f32; 4] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        alpha,
    ]
}

/// Converts a [`Color32`] to normalized gamma-space `[f32; 4]` preserving its alpha channel.
#[inline]
pub fn color32_to_rgba_unmultiplied(c: Color32) -> [f32; 4] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        c.a() as f32 / 255.0,
    ]
}

/// Looks up the instrument color for a canonical instrument key (`"piano"`, `"eguitar"`, etc.).
/// Falls back to `#0080ff` (`piano`) when unknown or `"other"` (`#808080`) when `"other"`.
pub fn instrument_color(key: &str) -> Color32 {
    let normalized = match key {
        "electric guitar" | "electric_guitar" => "eguitar",
        "mexican trumpet" | "mexican_trumpet" => "trumpet",
        "spanish guitar" | "spanish_guitar" => "guitar",
        other => other,
    };
    for &(k, col) in &INSTRUMENT_COLORS {
        if k == normalized {
            return col;
        }
    }
    hex("#0080ff")
}

/// Looks up the instrument color as normalized `[f32; 4]` RGBA.
#[inline]
pub fn instrument_rgba(key: &str, alpha: f32) -> [f32; 4] {
    color32_to_rgba(instrument_color(key), alpha)
}

/// Builds an [`egui::Visuals`] matching the Dark CRT or Light Win98 GMSU Studio theme.
pub fn build_egui_visuals(mode: ThemeMode) -> Visuals {
    let p = mode.palette();
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.dark_mode = mode.is_dark();
    // Do NOT set `override_text_color`: doing so overrides `selection.stroke`
    // and makes selected text / active tabs / blue-highlighted widgets unreadable
    // (black-on-navy in Light mode).
    visuals.override_text_color = None;
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.bg;
    visuals.faint_bg_color = p.bg_raised;
    visuals.extreme_bg_color = p.bg_field;
    visuals.code_bg_color = p.bg_field;
    visuals.warn_fg_color = p.compact_fg;
    visuals.error_fg_color = p.danger_fg;
    visuals.hyperlink_color = p.accent_fg;

    visuals.window_corner_radius = CornerRadius::ZERO;
    visuals.menu_corner_radius = CornerRadius::ZERO;
    visuals.window_stroke = Stroke::new(1.0_f32, p.bevel_light);

    visuals.selection.bg_fill = p.menu_active_bg;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.menu_active_fg);

    visuals.widgets.noninteractive.bg_fill = p.bg;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_raised;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.bevel_mid);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.fg);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::ZERO;

    visuals.widgets.inactive.bg_fill = p.bg_raised;
    visuals.widgets.inactive.weak_bg_fill = p.bg_raised;
    visuals.widgets.inactive.bg_stroke = Stroke::new(
        1.0_f32,
        if mode.is_dark() {
            p.bevel_light
        } else {
            p.bevel_mid
        },
    );
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.fg);
    visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;

    visuals.widgets.hovered.bg_fill = p.bg_active;
    visuals.widgets.hovered.weak_bg_fill = p.bg_active;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent_fg);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.sidebar_hover_text);
    visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;

    visuals.widgets.active.bg_fill = p.bg_pressed;
    visuals.widgets.active.weak_bg_fill = p.bg_pressed;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent_fg);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.accent_fg);
    visuals.widgets.active.corner_radius = CornerRadius::ZERO;

    visuals.widgets.open.bg_fill = p.bg_active;
    visuals.widgets.open.weak_bg_fill = p.bg_active;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.bevel_light);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.fg);
    visuals.widgets.open.corner_radius = CornerRadius::ZERO;

    visuals.text_cursor.stroke = Stroke::new(2.0_f32, p.accent_fg);
    visuals
}

/// Applies the GMSU Studio theme visuals to an [`egui::Context`].
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let egui_theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    let visuals = build_egui_visuals(mode);
    ctx.set_theme(egui_theme);
    ctx.set_visuals_of(egui_theme, visuals.clone());
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_match_exact_hex_tokens() {
        assert_eq!(DARK_PALETTE.row_even, Color32::from_rgb(0x08, 0x0b, 0x0e));
        assert_eq!(DARK_PALETTE.bg, Color32::from_rgb(0x1e, 0x1e, 0x1e));
        assert_eq!(DARK_PALETTE.accent_fg, Color32::from_rgb(0x80, 0xb0, 0xe0));
        assert_eq!(DARK_PALETTE.ok_fg, Color32::from_rgb(0x72, 0xb8, 0x82));

        assert_eq!(LIGHT_PALETTE.bg, Color32::from_rgb(0xd4, 0xd0, 0xc8));
        assert_eq!(LIGHT_PALETTE.ok_fg, Color32::from_rgb(0x00, 0x60, 0x00));
        assert_eq!(LIGHT_PALETTE.row_even, Color32::from_rgb(0x00, 0x00, 0x00));
        assert_eq!(LIGHT_PALETTE.row_odd, Color32::from_rgb(0x06, 0x10, 0x0b));
    }

    #[test]
    fn all_13_instrument_colors_resolve() {
        assert_eq!(INSTRUMENT_COLORS.len(), 13);
        assert_eq!(
            instrument_color("piano"),
            Color32::from_rgb(0x00, 0x80, 0xff)
        );
        assert_eq!(
            instrument_color("eguitar"),
            Color32::from_rgb(0xcc, 0x00, 0x33)
        );
        assert_eq!(
            instrument_color("electric guitar"),
            Color32::from_rgb(0xcc, 0x00, 0x33)
        );
        assert_eq!(
            instrument_color("other"),
            Color32::from_rgb(0x80, 0x80, 0x80)
        );
    }

    #[test]
    fn egui_visuals_build_cleanly() {
        let dark = build_egui_visuals(ThemeMode::Dark);
        assert!(dark.dark_mode);
        assert_eq!(dark.panel_fill, DARK_PALETTE.bg);
        assert_eq!(dark.window_corner_radius, CornerRadius::ZERO);

        let light = build_egui_visuals(ThemeMode::Light);
        assert!(!light.dark_mode);
        assert_eq!(light.panel_fill, LIGHT_PALETTE.bg);
        assert_eq!(light.extreme_bg_color, Color32::WHITE);
    }
}
