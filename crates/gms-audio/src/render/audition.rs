use gms_core_public::models::cells::is_musical_note_id;
use gms_core_public::registry::{note_id_to_instrument_key, MAX_GEAR_SLOTS};

use crate::bank::SampleBank;
use crate::dsp::{shape_waveform_for_duration_cow, tanh_stereo_interleaved};

/// Renders a single note or 5-slot AudioGear cell for immediate click auditioning,
/// returning interleaved stereo `f32` samples (or `None` for non-musical cells).
/// Mirrors `GrowtopiaAudioEngine.audition_single_cell()`.
#[allow(clippy::too_many_arguments)]
pub fn audition_single_cell(
    bank: &SampleBank,
    note_id: u8,
    row_y: u8,
    vol_pct: u8,
    gear_data: Option<&[u8]>,
    dur_ticks: Option<u32>,
    step_ticks: Option<u32>,
    sec_per_tick: Option<f64>,
) -> Option<Vec<f32>> {
    let sr = bank.sample_rate().max(1);
    let gain = (vol_pct.clamp(1, 100) as f32 / 100.0) * 0.40;
    let mut mix: Vec<f32> = Vec::new();
    let mut any_note = false;

    let mut mix_note = |nid: u8, ry: u8| {
        let base = bank.get_note_waveform(nid, ry);
        let shaped = match (dur_ticks, step_ticks, sec_per_tick) {
            (Some(dt), Some(st), Some(spt)) => {
                let ikey = note_id_to_instrument_key(nid).unwrap_or("piano");
                shape_waveform_for_duration_cow(&base, ikey, dt, st, spt, sr)
            }
            _ => base,
        };
        if shaped.len() > mix.len() {
            mix.resize(shaped.len(), 0.0_f32);
        }
        for (dst, &src) in mix.iter_mut().zip(shaped.iter()) {
            *dst += src * gain;
        }
        any_note = true;
    };

    if let Some(gd) = gear_data {
        let num_slots = MAX_GEAR_SLOTS.min(gd.len() / 2);
        for s in 0..num_slots {
            let sub_id = gd[s * 2];
            let sub_y = gd[s * 2 + 1];
            if sub_id != 0 && is_musical_note_id(sub_id) {
                mix_note(sub_id, sub_y);
            }
        }
    } else if is_musical_note_id(note_id) {
        mix_note(note_id, row_y);
    }

    if !any_note {
        return None;
    }

    Some(tanh_stereo_interleaved(&mix))
}
