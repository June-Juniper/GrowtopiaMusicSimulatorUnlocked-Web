//! Slice audition tick mapping and pitch-matrix click audition helpers.

use gms_core_public::codecs::unroll::try_unroll_gmsu_events;
use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::registry::{
    instrument_key_to_default_note_id, is_valid_instrument_key, remap_gm_drum_to_gt,
    DRUM_MIDI_NOTES, DRUM_ROWS_FIXED,
};
use gms_renderer::import_canvases::MiniRollNote;

fn instrument_key_to_pitch_note_id(ikey: &str, pitch_class: u8) -> u8 {
    let base_id = instrument_key_to_default_note_id(ikey);
    let is_sharp = matches!(pitch_class, 1 | 3 | 6 | 8 | 10);
    if is_sharp
        && !matches!(ikey, "drum" | "spooky" | "festive" | "other")
        && is_valid_instrument_key(ikey)
    {
        base_id + 1
    } else {
        base_id
    }
}

/// Maps compressed source-column viewport position to the first corresponding unrolled tick
/// when repeat markers exist in `proj`.
pub fn resolve_slice_audition_start_tick(
    proj: &GMSUProject,
    viewport_col_start: u32,
    st: u32,
) -> u32 {
    let step_ticks = st.max(1);
    if let Ok((_, col_timeline, _)) = try_unroll_gmsu_events(proj, 0, None, Some(step_ticks)) {
        if !col_timeline.is_empty() {
            let target = viewport_col_start as usize;
            let unrolled_step = col_timeline
                .iter()
                .position(|&c| c == target)
                .or_else(|| col_timeline.iter().position(|&c| c >= target))
                .unwrap_or_else(|| col_timeline.len().saturating_sub(1));
            return (unrolled_step as u32).saturating_mul(step_ticks);
        }
    }
    viewport_col_start.saturating_mul(step_ticks)
}

/// Resolves `(note_id, row_y)` for clicking a cell in the 12xN PitchMatrix.
/// Maps GM drum pitches via `remap_gm_drum_to_gt` + `DRUM_ROWS_FIXED` so Kick plays Kick.
pub fn resolve_pitch_matrix_audition(
    staged_project: Option<&GMSUProject>,
    mini_notes: &[MiniRollNote],
    instrument_key: &str,
    pitch_class: u8,
) -> (u8, u8) {
    if instrument_key == "drum" {
        let gm_midi = staged_project
            .and_then(|p| {
                p.events
                    .iter()
                    .find(|e| e.key == "drum" && (e.raw_midi % 12) == pitch_class)
                    .map(|e| e.raw_midi)
            })
            .or_else(|| {
                mini_notes
                    .iter()
                    .find(|n| n.instrument_key == "drum" && (n.raw_midi % 12) == pitch_class)
                    .map(|n| n.raw_midi)
            })
            .or_else(|| {
                DRUM_MIDI_NOTES
                    .iter()
                    .copied()
                    .find(|&m| m % 12 == pitch_class)
            })
            .unwrap_or(36u8.saturating_add(pitch_class));
        let target_drum = remap_gm_drum_to_gt(gm_midi as i32);
        let d_idx = DRUM_MIDI_NOTES
            .iter()
            .position(|&d| d == target_drum)
            .unwrap_or(0);
        return (7, DRUM_ROWS_FIXED[d_idx] as u8);
    }

    let row_y = match pitch_class {
        0 | 1 => 6,
        2 | 3 => 5,
        4 => 4,
        5 | 6 => 3,
        7 | 8 => 2,
        9 | 10 => 1,
        _ => 0,
    };
    let nid = instrument_key_to_pitch_note_id(instrument_key, pitch_class);
    (nid, row_y)
}
