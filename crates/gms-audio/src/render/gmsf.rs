use gms_core_public::codecs::gmsf_io::GMSFProject;
use gms_core_public::codecs::unroll::{unroll_repeat_grid_columns, MAX_UNROLL_GRID_COLS};
use gms_core_public::models::cells::{is_musical_note_id, Cell};
use gms_core_public::registry::{ID_AUDIO_GEAR, ID_REPEAT_END, ID_REPEAT_START, MAX_GEAR_SLOTS};

use crate::bank::SampleBank;
use crate::dsp::mix_add_waveform;
use crate::error::AudioError;

use super::mixer::{
    alloc_zeroed_f32, apply_render_boundary_fade_mono, checked_render_frames, prefetch_waveforms,
    try_mono_to_stereo_interleaved, waveform_slot, WAVEFORM_SLOTS,
};
use super::{RenderedGmsfAudio, RenderedMonoGmsfAudio};

/// Renders a quantized 14xW `.GMSF` grid (unrolling repeat markers) to mono `f32`
/// (in-place `tanh` soft-clipping + boundary fade, avoiding stereo buffer doubling).
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsf_grid_mono(
    gmsf: &GMSFProject,
    bank: &SampleBank,
    start_col: usize,
) -> Result<RenderedMonoGmsfAudio, AudioError> {
    let sr = bank.sample_rate().max(1);
    let sr_f = sr as f64;
    let bpm = gmsf.bpm.clamp(1, 1000);
    let width = gmsf.columns;
    let rows = gmsf.rows.min(gmsf.grid.len());
    let audio_gear_id = if gmsf.audio_gear_id != 0 {
        gmsf.audio_gear_id
    } else {
        ID_AUDIO_GEAR
    };
    let sec_per_step = 15.0 / (bpm as f64);

    let col_timeline = unroll_repeat_grid_columns(&gmsf.grid, width, rows, start_col, None, None);
    let total_sec = ((col_timeline.len() as f64) * sec_per_step + 2.2).max(0.25);
    let total_frames = checked_render_frames(total_sec, sr)?;

    let mut mix_buffer = alloc_zeroed_f32(total_frames)?;
    let seen_len = col_timeline
        .iter()
        .copied()
        .filter(|&c| c < width)
        .max()
        .map_or(0, |m| m.saturating_add(1))
        .min(MAX_UNROLL_GRID_COLS);
    let mut seen_cols = vec![false; seen_len];
    let mut unique_pairs = [false; WAVEFORM_SLOTS];
    for &col_x in &col_timeline {
        if col_x >= seen_cols.len() || seen_cols[col_x] {
            continue;
        }
        seen_cols[col_x] = true;
        for (y, row_cells) in gmsf.grid.iter().enumerate().take(rows) {
            let Some(cell) = row_cells.get(col_x) else {
                continue;
            };
            let cid = cell.id();
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            match cell {
                Cell::AudioGear(gear) if cid == audio_gear_id => {
                    for s in 0..MAX_GEAR_SLOTS {
                        let sub_id = gear.gear_data[s * 2];
                        let sub_y = gear.gear_data[s * 2 + 1];
                        if sub_id != 0 && is_musical_note_id(sub_id) {
                            if let Some(slot) = waveform_slot(sub_id, sub_y) {
                                unique_pairs[slot] = true;
                            }
                        }
                    }
                }
                Cell::Note(id) if is_musical_note_id(*id) => {
                    if let Some(slot) = waveform_slot(*id, y as u8) {
                        unique_pairs[slot] = true;
                    }
                }
                _ => {}
            }
        }
    }

    let wav_cache = prefetch_waveforms(bank, &unique_pairs);

    for (play_step, &col_x) in col_timeline.iter().enumerate() {
        let onset_f = ((play_step as f64) * sec_per_step * sr_f).round_ties_even() as isize;
        if onset_f >= total_frames as isize {
            break;
        }
        for (y, row_cells) in gmsf.grid.iter().enumerate().take(rows) {
            let Some(cell) = row_cells.get(col_x) else {
                continue;
            };
            let cid = cell.id();
            if cid == 0 || cid == ID_REPEAT_START || cid == ID_REPEAT_END {
                continue;
            }
            match cell {
                Cell::AudioGear(gear) if cid == audio_gear_id => {
                    let gain = (gear.volume.clamp(1, 100) as f32 / 100.0) * 0.35;
                    for s in 0..MAX_GEAR_SLOTS {
                        let sub_id = gear.gear_data[s * 2];
                        let sub_y = gear.gear_data[s * 2 + 1];
                        if sub_id != 0 && is_musical_note_id(sub_id) {
                            let cached = waveform_slot(sub_id, sub_y)
                                .and_then(|slot| wav_cache.get(slot))
                                .and_then(|o| o.as_deref());
                            if let Some(wav) = cached {
                                mix_add_waveform(&mut mix_buffer, wav, onset_f, gain);
                            } else {
                                let wav = bank.get_note_waveform(sub_id, sub_y);
                                mix_add_waveform(&mut mix_buffer, &wav, onset_f, gain);
                            }
                        }
                    }
                }
                Cell::Note(id) if is_musical_note_id(*id) => {
                    let cached = waveform_slot(*id, y as u8)
                        .and_then(|slot| wav_cache.get(slot))
                        .and_then(|o| o.as_deref());
                    if let Some(wav) = cached {
                        mix_add_waveform(&mut mix_buffer, wav, onset_f, 0.35);
                    } else {
                        let wav = bank.get_note_waveform(*id, y as u8);
                        mix_add_waveform(&mut mix_buffer, &wav, onset_f, 0.35);
                    }
                }
                _ => {}
            }
        }
    }

    drop(wav_cache);
    for s in &mut mix_buffer {
        *s = s.tanh();
    }
    apply_render_boundary_fade_mono(&mut mix_buffer, sr_f, false);

    Ok(RenderedMonoGmsfAudio {
        mono: mix_buffer,
        duration_seconds: (total_frames as f64) / sr_f,
        sample_rate: sr,
        col_timeline,
    })
}

/// Renders a quantized 14xW `.GMSF` grid (unrolling repeat markers) to stereo `f32`.
/// Returns `AudioError::RenderLimitExceeded` if the timeline exceeds `MAX_RENDER_SECONDS` or `MAX_RENDER_SAMPLES`.
pub fn try_render_gmsf_grid(
    gmsf: &GMSFProject,
    bank: &SampleBank,
    start_col: usize,
) -> Result<RenderedGmsfAudio, AudioError> {
    let mono_audio = try_render_gmsf_grid_mono(gmsf, bank, start_col)?;
    let stereo_interleaved = try_mono_to_stereo_interleaved(&mono_audio.mono)?;
    Ok(RenderedGmsfAudio {
        stereo_interleaved,
        duration_seconds: mono_audio.duration_seconds,
        sample_rate: mono_audio.sample_rate,
        col_timeline: mono_audio.col_timeline,
    })
}

/// Renders a quantized 14xW `.GMSF` grid (unrolling repeat markers) to stereo `f32`.
/// Mirrors `GrowtopiaAudioEngine.render_gmsf_grid()`.
/// Returns an empty `RenderedGmsfAudio` if the timeline exceeds render limits.
pub fn render_gmsf_grid(
    gmsf: &GMSFProject,
    bank: &SampleBank,
    start_col: usize,
) -> RenderedGmsfAudio {
    try_render_gmsf_grid(gmsf, bank, start_col).unwrap_or_else(|_| RenderedGmsfAudio {
        stereo_interleaved: Vec::new(),
        duration_seconds: 0.0,
        sample_rate: bank.sample_rate().max(1),
        col_timeline: Vec::new(),
    })
}
