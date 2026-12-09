//! Mobile-friendly, theme-aware "Legal Notice, Credits & License" modal and
//! subtle disclaimer strip for GMSU Studio Web.

use egui::{RichText, Ui};

pub const UBISOFT_GROWTOPIA_FAQ_URL: &str =
    "https://ubisoft-mobile.helpshift.com/hc/en/26-growtopia/faq/977-ubisoft-has-the-legal-rights-to-every-single-part-of-growtopia/";
pub const UBISOFT_VIDEO_POLICY_URL: &str = "https://www.ubisoft.com/legal/documents/videopolicy";
pub const PROJECT_REPO_URL: &str =
    "https://github.com/June-Juniper/GrowtopiaMusicSimulatorUnlocked-Web";
pub const REFERENCE_GMSF_WEB_URL: &str =
    "https://github.com/Kixdev/GrowtopiaMusicSimulatorFinal-Web";
pub const REFERENCE_KIXNOWAY_URL: &str = "https://kixnoway.com";
pub const GPL_V3_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

/// Active section tab inside the Legal / Notice / Credits modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LegalTab {
    #[default]
    Notice,
    Credits,
    Assets,
    License,
}

/// Persistent UI state for the Legal Notice, Credits & License modal.
#[derive(Clone, Debug, Default)]
pub struct LegalDialogState {
    pub open: bool,
    pub active_tab: LegalTab,
}

impl LegalDialogState {
    /// Creates a closed modal state defaulting to the [`LegalTab::Notice`] tab.
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens the modal directly to the requested [`LegalTab`].
    #[allow(dead_code)]
    pub fn open_tab(&mut self, tab: LegalTab) {
        self.active_tab = tab;
        self.open = true;
    }

    /// Renders the responsive, scrollable Legal Notice, Credits & License modal
    /// when `self.open` is `true`.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }

        let screen = ctx.screen_rect();
        let max_w = (screen.width() - 16.0).max(260.0);
        let max_h = (screen.height() - 24.0).max(220.0);
        let default_w = max_w.min(620.0);
        let default_h = max_h.min(520.0);

        let mut open = self.open;
        let mut close_clicked = false;

        let title = if max_w < 360.0 {
            crate::dialogs::truncate_window_title("Legal & Credits", max_w)
        } else {
            crate::dialogs::truncate_window_title("Legal Notice, Credits & License", max_w)
        };

        egui::Window::new(title)
            .id(egui::Id::new("gmsu_legal_modal"))
            .open(&mut open)
            .collapsible(false)
            .constrain(true)
            .resizable(max_w > 480.0)
            .default_size([default_w, default_h])
            .max_size([max_w, max_h])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width((max_w - 16.0).max(240.0));

                let accent = ui.visuals().hyperlink_color;
                let muted = ui.visuals().widgets.noninteractive.fg_stroke.color;

                ui.label(
                    RichText::new("GMSU Studio — Web")
                        .color(accent)
                        .strong()
                        .size(15.0),
                );
                ui.label(
                    RichText::new(
                        "Open-Source Client (GPL-3.0-or-later) • Unofficial Fan-Made Companion Tool",
                    )
                    .color(muted)
                    .small(),
                );
                ui.add_space(4.0);

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.selectable_value(
                        &mut self.active_tab,
                        LegalTab::Notice,
                        "Notice & Trademarks",
                    );
                    ui.selectable_value(&mut self.active_tab, LegalTab::Credits, "Credits");
                    ui.selectable_value(&mut self.active_tab, LegalTab::Assets, "Assets");
                    ui.selectable_value(&mut self.active_tab, LegalTab::License, "License");
                });
                ui.separator();

                let body_h = (ui.available_height() - 40.0).max(120.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(body_h)
                    .show(ui, |ui| match self.active_tab {
                        LegalTab::Notice => show_notice_tab(ui),
                        LegalTab::Credits => show_credits_tab(ui),
                        LegalTab::Assets => show_assets_tab(ui),
                        LegalTab::License => show_license_tab(ui),
                    });

                ui.separator();
                if ui.available_width() < 300.0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Not affiliated with Ubisoft")
                                .color(muted)
                                .small(),
                        );
                        let btn = egui::Button::new(RichText::new("Close").strong())
                            .min_size(egui::vec2(72.0, 26.0));
                        if ui.add(btn).clicked() {
                            close_clicked = true;
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Not affiliated with Ubisoft")
                                .color(muted)
                                .small(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let btn = egui::Button::new(RichText::new("Close").strong())
                                .min_size(egui::vec2(72.0, 26.0));
                            if ui.add(btn).clicked() {
                                close_clicked = true;
                            }
                        });
                    });
                }
            });

        if !open || close_clicked {
            self.open = false;
        }
    }
}

/// Convenience wrapper matching `dialogs.rs` function style.
#[allow(dead_code)]
pub fn show_legal_modal(ctx: &egui::Context, state: &mut LegalDialogState) {
    state.show(ctx);
}

/// Stateless-friendly helper if a caller only tracks `open: &mut bool`.
/// Persists the active tab inside `egui::Context` memory.
#[allow(dead_code)]
pub fn show_legal_dialog(ctx: &egui::Context, open: &mut bool) {
    if !*open {
        return;
    }
    let tab_id = egui::Id::new("gmsu_legal_modal_active_tab");
    let active_tab = ctx.data_mut(|d| d.get_temp::<LegalTab>(tab_id).unwrap_or_default());
    let mut state = LegalDialogState {
        open: *open,
        active_tab,
    };
    state.show(ctx);
    *open = state.open;
    ctx.data_mut(|d| d.insert_temp(tab_id, state.active_tab));
}

/// Subtle, non-intrusive disclaimer strip items rendered directly into an
/// existing horizontal/wrapping layout (avoids nested wrapping boxes on mobile).
pub fn show_disclaimer_strip_inline(ui: &mut Ui, state: &mut LegalDialogState, compact: bool) {
    let muted = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let text = if compact {
        "Unofficial fan tool •"
    } else {
        "Unofficial fan-made tool • Not affiliated with Ubisoft •"
    };
    ui.label(RichText::new(text).color(muted).small());
    if ui
        .link(
            RichText::new(if compact {
                "Legal & Credits"
            } else {
                "Legal, Credits & Assets"
            })
            .small(),
        )
        .clicked()
    {
        state.open_tab(LegalTab::Notice);
    }
    ui.label(RichText::new("•").color(muted).small());
    ui.hyperlink_to(RichText::new("GitHub").small(), PROJECT_REPO_URL);
}

/// Subtle, non-intrusive single-line/wrapped disclaimer strip with a clickable
/// button that opens the Legal Notice, Credits & License modal.
#[allow(dead_code)]
pub fn show_disclaimer_strip(ui: &mut Ui, state: &mut LegalDialogState) {
    let compact = ui.available_width() < 420.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        show_disclaimer_strip_inline(ui, state, compact);
    });
}

fn section_heading(ui: &mut Ui, title: &str) {
    let accent = ui.visuals().hyperlink_color;
    ui.add_space(4.0);
    ui.label(RichText::new(title).color(accent).strong());
}

fn show_notice_tab(ui: &mut Ui) {
    let warn = ui.visuals().warn_fg_color;

    ui.group(|ui| {
        ui.label(RichText::new("Trademarks & Non-Affiliation").color(warn).strong());
        ui.label(
            "Growtopia and Ubisoft are trademarks and properties of their respective owners \
             (Ubisoft Entertainment). GMSU Studio Web is NOT affiliated with, \
             sponsored by, or endorsed by Ubisoft.",
        );
    });

    section_heading(ui, "Fan-Made Companion Tool");
    ui.label(
        "This web application is an unofficial, fan-made companion tool intended for creating, \
         editing, converting, and previewing Growtopia music compositions (.GMSU, .GMSF, and MIDI).",
    );

    section_heading(ui, "Non-Commercial Intent & Compliance");
    ui.label(
        "This tool is operated strictly as a free, non-commercial fan-made companion tool. There \
         is no sale, paywall, or commercial monetization of Ubisoft or Growtopia assets. Usage \
         and hosting remain subject to applicable rights-holder policies, including \
         non-commercial requirements, attribution, and prompt removal upon request.",
    );

    section_heading(ui, "Open-Source Client & Optional Remote Backend");
    ui.label(
        "All non-server client-side source code of GMSU Studio Web (web UI, GPU \
         sequencer renderer, client-side audio engine, and .GMSU/.GMSF/MIDI codecs) is \
         open-source under GNU GPL v3.0 or later (GPL-3.0-or-later). Optional remote \
         server-side processing services are operated separately over HTTP and are not part \
         of the open-source client distribution.",
    );

    section_heading(ui, "Rights-Holder Takedown / Removal Contact");
    ui.label(
        "Any asset or content will be promptly removed or disabled upon a valid rights-holder \
         request. Contact: legal@jun.lgbt",
    );

    section_heading(ui, "Ubisoft / Growtopia Policy References");
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to(
            "Ubisoft / Growtopia Legal Rights FAQ",
            UBISOFT_GROWTOPIA_FAQ_URL,
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to("Ubisoft Video & Content Policy", UBISOFT_VIDEO_POLICY_URL);
    });
}

fn show_credits_tab(ui: &mut Ui) {
    section_heading(ui, "Upstream & Community Credits");
    ui.label(
        "GMSU Studio Web includes files and format conventions adapted/transformed from \
         Kixdev / GrowtopiaMusicSimulatorFinal-Web (kixnoway.com, GPL-3.0-or-later, modified 2026), \
         building on foundational Growtopia music simulator community work:",
    );
    ui.add_space(4.0);

    let credits = [
        ("Kixdev", "GrowtopiaMusicSimulatorFinal-Web (adapted files, GPL-3.0-or-later)"),
        ("MyLegGuy", "Original GMSF Programming & Format"),
        ("Bonk", "BPM Formula"),
    ];
    if ui.available_width() < 380.0 {
        for (idx, (author, role)) in credits.iter().enumerate() {
            if idx > 0 {
                ui.add_space(4.0);
            }
            ui.label(RichText::new(*author).strong());
            ui.add(egui::Label::new(*role).wrap());
        }
    } else {
        egui::Grid::new("legal_community_credits_grid")
            .num_columns(2)
            .striped(true)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for (author, role) in credits {
                    ui.label(RichText::new(author).strong());
                    ui.add(egui::Label::new(role).wrap());
                    ui.end_row();
                }
            });
    }

    section_heading(ui, "Upstream Reference");
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to(
            "Kixdev / GrowtopiaMusicSimulatorFinal-Web",
            REFERENCE_GMSF_WEB_URL,
        );
        ui.label("(");
        ui.hyperlink_to("kixnoway.com", REFERENCE_KIXNOWAY_URL);
        ui.label(")");
    });

    section_heading(ui, "GMSU Studio Web");
    ui.label(
        "Copyright (C) 2026 June-Juniper / GMSU Studio Authors. Open-source \
         (GPL-3.0-or-later) Rust + WebAssembly studio client (original UI, theming, eframe/egui + \
         egui-wgpu + Web Audio API) featuring dual-projection .GMSU Piano Roll and 14xW .GMSF \
         sheet editing, with optional separate server-side MIDI/Compact 5.1 services.",
    );
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to(
            "June-Juniper / GrowtopiaMusicSimulatorUnlocked-Web (Source Code)",
            PROJECT_REPO_URL,
        );
    });

    section_heading(ui, "Third-Party Open-Source Libraries, Fonts & Icons");
    ui.label(
        "The open-source client incorporates open-source Rust crates (including eframe, egui, \
         egui-wgpu, wgpu, serde, zip, flacenc, and fontdue) used under their respective licenses, \
         embedded egui default fonts (Hack: MIT, Ubuntu-Light: Ubuntu-font-1.0, NotoEmoji: OFL-1.1), \
         and the music favicon from MingCute Icon (Apache-2.0, modified adaptive light/dark fill).",
    );
}

fn show_assets_tab(ui: &mut Ui) {
    let warn = ui.visuals().warn_fg_color;

    ui.group(|ui| {
        ui.label(RichText::new("Asset Ownership").color(warn).strong());
        ui.label(
            "Growtopia audio samples, instrument names, and related game concepts are the sole \
             intellectual property of Ubisoft Entertainment / Growtopia. GMSU Studio \
             claims no ownership over any Ubisoft or Growtopia game assets and does not sell or \
             commercially monetize them.",
        );
    });

    section_heading(ui, "How Sound Assets (notes.zip) Are Loaded");
    ui.label(
        "• Default Sound Pack: On startup, the web client fetches assets/notes.zip from the \
         static frontend bundle and caches decoded audio buffers locally in your browser's \
         IndexedDB cache.",
    );
    ui.label(
        "• Custom Local Sound Packs: You can load your own notes.zip locally via drag-and-drop \
         or Preferences -> Audio & Samples -> Load Custom notes.zip... Custom packs stay strictly \
         in your browser and are never uploaded to the backend server.",
    );

    section_heading(ui, "Non-Commercial Use & Rights-Holder Removal");
    ui.label(
        "Sound assets are used solely for personal, non-commercial fan music previewing. Users \
         supplying custom packs are responsible for having permission to use those files. Any \
         hosted asset will be promptly removed, disabled, or replaced upon a valid rights-holder \
         request (Contact: legal@jun.lgbt).",
    );
}

fn show_license_tab(ui: &mut Ui) {
    let warn = ui.visuals().warn_fg_color;

    ui.group(|ui| {
        ui.label(
            RichText::new("GNU GENERAL PUBLIC LICENSE v3.0 OR LATER (GPL-3.0-or-later)")
                .color(warn)
                .strong(),
        );
        ui.label(
            "Copyright (C) 2026 June-Juniper / GMSU Studio Authors. All non-server \
             client-side source code of GMSU Studio Web is open-source under the GNU \
             General Public License v3.0 or later (including portions adapted from \
             Kixdev/GrowtopiaMusicSimulatorFinal-Web, modified 2026).",
        );
    });

    section_heading(ui, "1. Open-Source Client Scope");
    ui.label(
        "The web UI, theming, GPU sequencer renderer, client-side audio engine, and \
         .GMSU/.GMSF/MIDI format codecs are free software: you can redistribute them and/or \
         modify them under the terms of the GNU General Public License as published by the Free \
         Software Foundation, either version 3 of the License, or (at your option) any later \
         version.",
    );
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to(
            "Source Code: June-Juniper / GrowtopiaMusicSimulatorUnlocked-Web",
            PROJECT_REPO_URL,
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to("GNU GPL v3.0 Full License Text", GPL_V3_URL);
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("•");
        ui.hyperlink_to(
            "Upstream Adapted Source (GPL-3.0-or-later): Kixdev / GrowtopiaMusicSimulatorFinal-Web",
            REFERENCE_GMSF_WEB_URL,
        );
    });

    section_heading(ui, "2. Separate Optional Remote Backend & Assets");
    ui.label(
        "Optional remote server-side processing services are operated separately over HTTP and \
         are not part of the GPL-licensed client distribution. Growtopia/Ubisoft game assets \
         (such as audio samples) are NOT licensed under the GPL and remain the sole property of \
         Ubisoft Entertainment (see the Assets & Notice tabs).",
    );

    section_heading(ui, "3. No Warranty & Limitation of Liability");
    ui.label(
        "THIS PROGRAM IS DISTRIBUTED IN THE HOPE THAT IT WILL BE USEFUL, BUT WITHOUT ANY \
         WARRANTY; WITHOUT EVEN THE IMPLIED WARRANTY OF MERCHANTABILITY OR FITNESS FOR A \
         PARTICULAR PURPOSE. SEE THE GNU GENERAL PUBLIC LICENSE FOR MORE DETAILS. IN NO EVENT \
         SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES, OR OTHER \
         LIABILITY ARISING FROM USE OF THE SOFTWARE OR HOSTED SERVICE.",
    );
}
