//! Shared small egui widget & window layout helpers for `gms-web`.

use egui::{Pos2, Rect, Vec2};

/// Clamps ideal window dimensions to `(win_w, win_h, max_w, max_h)` inside the viewport
/// with an 8px margin on each side.
pub(crate) fn clamp_window_size(
    ctx: &egui::Context,
    ideal_w: f32,
    ideal_h: f32,
) -> (f32, f32, f32, f32) {
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 16.0).max(1.0);
    let max_h = (screen.height() - 16.0).max(1.0);
    (ideal_w.min(max_w), ideal_h.min(max_h), max_w, max_h)
}

/// Truncates a modal window title to fit within `max_w` without forcing the window wider.
pub(crate) fn truncate_window_title(title: &str, max_w: f32) -> String {
    // Reserve space for window title bar padding + close button, and estimate
    // ~9.5px per glyph at heading size so the title bar never forces Window > max_w.
    let max_chars = (((max_w - 56.0).max(80.0)) / 9.5).floor() as usize;
    let char_count = title.chars().count();
    if char_count <= max_chars || max_chars < 4 {
        return title.to_string();
    }
    let mut out: String = title.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Renders an `egui` menu button with a painted downward triangle indicator on the right,
/// matching `egui::ComboBox` and the active theme visuals (Dark CRT / Light Win98).
pub(crate) fn dropdown_menu_button<R>(
    ui: &mut egui::Ui,
    label: &str,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let icon_w = 7.0_f32;
    let icon_h = 4.5_f32;
    let icon_gap = 5.0_f32;

    let space_w = ui
        .fonts(|f| f.glyph_width(&egui::TextStyle::Button.resolve(ui.style()), ' '))
        .max(3.0);
    let n_spaces = (((icon_gap + icon_w) / space_w).ceil() as usize).clamp(2, 6);

    let mut padded = String::with_capacity(label.len() + n_spaces);
    padded.push_str(label);
    for _ in 0..n_spaces {
        padded.push(' ');
    }

    let inner = ui.menu_button(padded, add_contents);
    let is_open = inner.inner.is_some();
    let visuals = if is_open {
        &ui.visuals().widgets.open
    } else {
        ui.style().interact(&inner.response)
    };

    let rect = inner.response.rect;
    let pad_x = ui.spacing().button_padding.x;
    let icon_center = Pos2::new(rect.right() - pad_x - icon_w * 0.5, rect.center().y + 0.5);
    let icon_rect = Rect::from_center_size(icon_center, Vec2::new(icon_w, icon_h));

    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            icon_rect.left_top(),
            icon_rect.right_top(),
            icon_rect.center_bottom(),
        ],
        visuals.fg_stroke.color,
        egui::Stroke::NONE,
    ));

    inner
}

#[cfg(test)]
mod tests {
    use super::truncate_window_title;

    #[test]
    fn truncate_window_title_preserves_short_titles() {
        assert_eq!(
            truncate_window_title("Studio Preferences", 380.0),
            "Studio Preferences"
        );
        assert_eq!(truncate_window_title("Short", 260.0), "Short");
    }

    #[test]
    fn truncate_window_title_clamps_long_midi_filenames_for_mobile() {
        let long = "MIDI Import — Faith_is_for_the_Transient_People_-_ZUN_Full_Arrange.mid";
        let out = truncate_window_title(long, 344.0);
        assert!(out.ends_with('…'));
        assert!(
            out.chars().count() <= 30,
            "got {} chars: {out}",
            out.chars().count()
        );
    }

    #[test]
    fn truncate_window_title_handles_unicode_safely() {
        let title = "MIDI Import — 東方風神録_信仰は儚き人間の為に_Full.mid";
        let out = truncate_window_title(title, 300.0);
        assert!(out.ends_with('…'));
        assert!(out.chars().count() < title.chars().count());
    }
}
