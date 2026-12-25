//! Song Health Check modal and diagnostic report computation.

use std::collections::BTreeMap;

use egui::RichText;
use gms_core_public::codecs::unroll::resolve_project_step_ticks;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    default_base_midi_for_key, GT_REGISTRY, ID_REPEAT_END, ID_REPEAT_START, STAFF_ROWS,
};
use gms_renderer::theme::ThemeMode;

use crate::ui_widgets::{clamp_window_size, truncate_window_title};

#[derive(Clone, Debug, Default)]
pub struct HealthCheckCache {
    pub epoch: u64,
    pub path: String,
    pub world_limit: u32,
    pub q_step_ticks: u32,
    pub plain_count: usize,
    pub gear_count: usize,
    pub rep_count: usize,
    pub sub100: usize,
    pub mins: u64,
    pub secs: u64,
    pub est_cols: u32,
    pub fits_world: bool,
    pub report: String,
}

pub(super) fn compute_health_check_cache(
    proj: &GMSUProject,
    project_epoch: u64,
    current_path: &str,
    world_limit: u32,
    q_step_ticks: u32,
) -> HealthCheckCache {
    let plain_count = proj.events.iter().filter(|e| e.cell_type == 0).count();
    let gear_count = proj.events.iter().filter(|e| e.cell_type == 1).count();
    let rep_count = proj
        .events
        .iter()
        .filter(|e| e.cell_type == 2 || e.note_id == ID_REPEAT_START || e.note_id == ID_REPEAT_END)
        .count();
    let sub100 = proj.events.iter().filter(|e| e.vol_pct < 100).count();

    let mut inst_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut nid_counts: BTreeMap<u8, usize> = BTreeMap::new();
    for e in &proj.events {
        *inst_counts.entry(e.key.as_ref()).or_insert(0) += 1;
        *nid_counts.entry(e.note_id).or_insert(0) += 1;
    }

    let dur_sec = proj.duration_seconds();
    let mins = (dur_sec as u64) / 60;
    let secs = (dur_sec as u64) % 60;
    let step_override = (q_step_ticks > 0).then_some(q_step_ticks);
    let st_ticks = resolve_project_step_ticks(proj, step_override).max(1);
    let max_ev_t = proj
        .events
        .iter()
        .map(|e| e.tick.saturating_add(e.duration_ticks.max(1)))
        .max()
        .unwrap_or(0);
    let total_t = if proj.events.is_empty() {
        proj.duration_ticks
    } else {
        proj.duration_ticks.max(max_ev_t)
    };
    let est_cols = total_t.div_ceil(st_ticks).max(1);
    let fits_world = est_cols <= world_limit;

    let mut lines = vec![
        format!("Song: {current_path}"),
        format!(
            "Tempo & Timing: {} BPM ({} PPQN) | Length: ~{}m {:02}s ({} ticks)",
            proj.bpm, proj.ppqn, mins, secs, proj.duration_ticks
        ),
        format!(
            "Sheet Size: ~{} cols ({} ticks/col) | World Limit: {} cols",
            est_cols, st_ticks, world_limit
        ),
        String::new(),
        "=== INSTRUMENT BREAKDOWN & BASE MIDI ===".to_string(),
        format!(
            "{:<14} {:<8} {:<10} {}",
            "Instrument", "Notes", "Share", "Base MIDI"
        ),
    ];
    let tot = proj.events.len().max(1) as f64;
    let mut sorted_inst: Vec<(&&str, &usize)> = inst_counts.iter().collect();
    sorted_inst.sort_by(|a, b| b.1.cmp(a.1));
    for (k, cnt) in sorted_inst {
        let pct = (*cnt as f64 / tot) * 100.0;
        let bm = proj
            .base_midi_by_key
            .get(*k)
            .copied()
            .unwrap_or_else(|| default_base_midi_for_key(k));
        lines.push(format!("{:<14} {:<8} {:6.2}%    {}", k, cnt, pct, bm));
    }
    lines.push(String::new());
    lines.push("=== GROWTOPIA NOTE BLOCK USAGE ===".to_string());
    for (nid, cnt) in &nid_counts {
        let info = GT_REGISTRY.notes.get(*nid as usize);
        let name = info.map(|i| i.name).unwrap_or("Unknown");
        let letter = info.and_then(|i| i.letter).unwrap_or('-');
        lines.push(format!("[{:02}] {:<24} ({}) : {}", nid, name, letter, cnt));
    }
    if !proj.metadata.trim().is_empty() {
        lines.push(String::new());
        lines.push("=== SONG METADATA ===".to_string());
        lines.push(proj.metadata.trim().to_string());
    }

    HealthCheckCache {
        epoch: project_epoch,
        path: current_path.to_string(),
        world_limit,
        q_step_ticks,
        plain_count,
        gear_count,
        rep_count,
        sub100,
        mins,
        secs,
        est_cols,
        fits_world,
        report: lines.join("\n"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_health_check_dialog(
    ctx: &egui::Context,
    open_flag: &mut bool,
    cache_slot: &mut Option<HealthCheckCache>,
    proj: &GMSUProject,
    project_epoch: u64,
    current_path: &str,
    world_limit: u32,
    q_step_ticks: u32,
) {
    if !*open_flag {
        return;
    }

    let cache_valid = cache_slot.as_ref().is_some_and(|c| {
        c.epoch == project_epoch
            && c.world_limit == world_limit
            && c.q_step_ticks == q_step_ticks
            && c.path == current_path
    });
    if !cache_valid {
        *cache_slot = None;
    }
    let cached = cache_slot.get_or_insert_with(|| {
        compute_health_check_cache(proj, project_epoch, current_path, world_limit, q_step_ticks)
    });
    let plain_count = cached.plain_count;
    let gear_count = cached.gear_count;
    let rep_count = cached.rep_count;
    let sub100 = cached.sub100;
    let mins = cached.mins;
    let secs = cached.secs;
    let est_cols = cached.est_cols;
    let fits_world = cached.fits_world;
    let report = cached.report.clone();

    let mut open = *open_flag;
    let mut should_close = false;
    let (win_w, win_h, max_w, max_h) = clamp_window_size(ctx, 620.0, 520.0);
    let health_title = if max_w < 430.0 {
        truncate_window_title("Song Health Check", max_w)
    } else {
        truncate_window_title("Song Health Check — Project Diagnostics", max_w)
    };
    egui::Window::new(health_title)
        .id(egui::Id::new("gmsu_song_health_check_modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .constrain(true)
        .default_size([win_w, win_h])
        .min_size([260.0_f32.min(max_w), 140.0_f32.min(max_h)])
        .max_size([max_w, max_h])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width((max_w - 16.0).max(1.0));
            let p = ThemeMode::from_dark(ui.visuals().dark_mode).palette();
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Song: {current_path}"))
                        .color(p.accent_fg)
                        .strong(),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(format!(
                    "{} BPM | {} PPQN | ~{}m {:02}s | {} / {} cols",
                    proj.bpm, proj.ppqn, mins, secs, est_cols, world_limit
                ))
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(if fits_world {
                        format!("[OK] Fits in 1 Growtopia World ({est_cols}/{world_limit} cols)")
                    } else {
                        format!(
                            "[!] Exceeds World Limit ({est_cols}/{world_limit} cols — consider Compact 5.1)"
                        )
                    })
                    .color(if fits_world { p.ok_fg } else { p.danger_fg }),
                )
                .wrap(),
            );
            ui.separator();

            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Total Events: {}", proj.events.len()));
                ui.separator();
                ui.label(format!("Plain Notes: {plain_count}"));
                ui.separator();
                ui.label(format!("AudioGears: {gear_count}"));
                ui.separator();
                ui.label(format!("Repeats: {rep_count}"));
                ui.separator();
                ui.label(format!("Sub-100% Vol: {sub100}"));
                ui.separator();
                ui.label(format!("Rows: {STAFF_ROWS}"));
            });
            ui.separator();

            let body_h = (ui.available_height() - 44.0).max(32.0);
            egui::ScrollArea::vertical()
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut report.as_str())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });

            ui.separator();
            if ui.available_width() < 340.0 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copy Summary to Clipboard").clicked() {
                        ctx.copy_text(report.clone());
                    }
                    if ui.button("Close").clicked() {
                        should_close = true;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    if ui.button("Copy Summary to Clipboard").clicked() {
                        ctx.copy_text(report.clone());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            should_close = true;
                        }
                    });
                });
            }
        });

    if !open || should_close {
        *open_flag = false;
    }
}
