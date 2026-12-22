//! Preset management for MIDI Import Studio (built-in & custom localStorage/JSON presets).

use super::{MidiImportAsyncMsg, MidiImportState};
use crate::import_presets::{
    is_builtin_import_preset_name, CustomImportPreset, ImportPresetDef,
    MAX_IMPORT_PRESETS_JSON_BYTES, MIDI_IMPORT_PRESETS,
};
use crate::storage::{open_file_picker, save_custom_import_presets, trigger_file_download};

impl MidiImportState {
    pub fn apply_preset(&mut self, p: &ImportPresetDef, trigger_stage: bool) {
        self.presets.preset_name = p.name.to_string();
        self.routing.quantize.subdivision = p.subdivision.to_string();
        self.routing.quantize.time_scale = p.time_scale;
        self.routing.quantize.quantize_mode = "round".to_string();
        self.routing.quantize.velocity_cluster_step = p.vel_cluster;
        self.routing.quantize.normalize_lead_velocity = p.norm_lead;
        self.routing.quantize.sustain_roll_mode = p.sustain_roll.to_string();
        self.routing.quantize.compress_empty_repeats = p.compress_repeats;
        self.routing.quantize.max_world_cols = 300;
        self.routing.fold_octave = p.fold_octave;
        self.routing.smart_drums = p.smart_drums;
        self.routing.smart_synths = p.smart_synths;
        self.routing.legacy_drums = p.legacy_drums;
        self.routing.prefer_sideband = true;
        self.routing.vel_tolerance = 5;
        self.routing.global_base_midi_auto = true;
        self.routing.global_base_midi_val = 50;
        if trigger_stage {
            let _ = self.bump_stage_generation();
        }
    }

    pub fn apply_custom_preset(&mut self, p: &CustomImportPreset, trigger_stage: bool) {
        self.presets.preset_name = p.name.clone();
        self.routing.quantize.subdivision = p.subdivision.clone();
        self.routing.quantize.time_scale = p.time_scale;
        self.routing.quantize.quantize_mode = p.quantize_mode.clone();
        self.routing.quantize.velocity_cluster_step = p.vel_cluster;
        self.routing.quantize.normalize_lead_velocity = p.norm_lead;
        self.routing.quantize.sustain_roll_mode = p.sustain_roll.clone();
        self.routing.quantize.compress_empty_repeats = p.compress_repeats;
        self.routing.quantize.max_world_cols = p.max_world_cols;
        self.routing.fold_octave = p.fold_octave;
        self.routing.smart_drums = p.smart_drums;
        self.routing.smart_synths = p.smart_synths;
        self.routing.legacy_drums = p.legacy_drums;
        self.routing.prefer_sideband = p.prefer_sideband;
        self.routing.vel_tolerance = p.vel_tolerance;
        match p.base_midi {
            Some(bm) => {
                self.routing.global_base_midi_auto = false;
                self.routing.global_base_midi_val = bm.clamp(0, 127);
            }
            None => {
                self.routing.global_base_midi_auto = true;
            }
        }
        if trigger_stage {
            let _ = self.bump_stage_generation();
        }
    }

    pub fn apply_preset_by_name(&mut self, name: &str, trigger_stage: bool) -> bool {
        if let Some(builtin) = MIDI_IMPORT_PRESETS
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
        {
            self.apply_preset(builtin, trigger_stage);
            return true;
        }
        if let Some(custom) = self.presets.custom_presets.find(name).cloned() {
            self.apply_custom_preset(&custom, trigger_stage);
            return true;
        }
        false
    }

    pub fn snapshot_as_custom_preset(&self, name: String) -> CustomImportPreset {
        CustomImportPreset {
            name,
            subdivision: self.routing.quantize.subdivision.clone(),
            time_scale: self.routing.quantize.time_scale,
            quantize_mode: self.routing.quantize.quantize_mode.clone(),
            vel_cluster: self.routing.quantize.velocity_cluster_step,
            norm_lead: self.routing.quantize.normalize_lead_velocity,
            fold_octave: self.routing.fold_octave,
            smart_drums: self.routing.smart_drums,
            smart_synths: self.routing.smart_synths,
            legacy_drums: self.routing.legacy_drums,
            prefer_sideband: self.routing.prefer_sideband,
            vel_tolerance: self.routing.vel_tolerance,
            base_midi: if self.routing.global_base_midi_auto {
                None
            } else {
                Some(self.routing.global_base_midi_val.clamp(0, 127))
            },
            sustain_roll: self.routing.quantize.sustain_roll_mode.clone(),
            compress_repeats: self.routing.quantize.compress_empty_repeats,
            max_world_cols: self.routing.quantize.max_world_cols,
        }
    }

    pub fn is_preset_modified(&self) -> bool {
        if let Some(builtin) = MIDI_IMPORT_PRESETS
            .iter()
            .find(|p| p.name == self.presets.preset_name)
        {
            return self.routing.quantize.subdivision != builtin.subdivision
                || (self.routing.quantize.time_scale - builtin.time_scale).abs() > 1e-6
                || self.routing.quantize.quantize_mode != "round"
                || self.routing.quantize.velocity_cluster_step != builtin.vel_cluster
                || self.routing.quantize.normalize_lead_velocity != builtin.norm_lead
                || self.routing.quantize.sustain_roll_mode != builtin.sustain_roll
                || self.routing.quantize.compress_empty_repeats != builtin.compress_repeats
                || self.routing.quantize.max_world_cols != 300
                || self.routing.fold_octave != builtin.fold_octave
                || self.routing.smart_drums != builtin.smart_drums
                || self.routing.smart_synths != builtin.smart_synths
                || self.routing.legacy_drums != builtin.legacy_drums
                || !self.routing.prefer_sideband
                || self.routing.vel_tolerance != 5
                || !self.routing.global_base_midi_auto;
        }
        if let Some(custom) = self.presets.custom_presets.find(&self.presets.preset_name) {
            let cur_base = if self.routing.global_base_midi_auto {
                None
            } else {
                Some(self.routing.global_base_midi_val.clamp(0, 127))
            };
            return self.routing.quantize.subdivision != custom.subdivision
                || (self.routing.quantize.time_scale - custom.time_scale).abs() > 1e-6
                || self.routing.quantize.quantize_mode != custom.quantize_mode
                || self.routing.quantize.velocity_cluster_step != custom.vel_cluster
                || self.routing.quantize.normalize_lead_velocity != custom.norm_lead
                || self.routing.quantize.sustain_roll_mode != custom.sustain_roll
                || self.routing.quantize.compress_empty_repeats != custom.compress_repeats
                || self.routing.quantize.max_world_cols != custom.max_world_cols
                || self.routing.fold_octave != custom.fold_octave
                || self.routing.smart_drums != custom.smart_drums
                || self.routing.smart_synths != custom.smart_synths
                || self.routing.legacy_drums != custom.legacy_drums
                || self.routing.prefer_sideband != custom.prefer_sideband
                || self.routing.vel_tolerance != custom.vel_tolerance
                || cur_base != custom.base_midi;
        }
        false
    }

    pub fn save_current_as_custom_preset(&mut self, name: String) -> Result<String, String> {
        let preset = self.snapshot_as_custom_preset(name);
        let saved_name = self.presets.custom_presets.upsert(preset)?;
        self.presets.preset_name = saved_name.clone();
        if let Err(err) = save_custom_import_presets(&self.presets.custom_presets) {
            self.presets.preset_feedback = Some((true, err.clone()));
            return Err(err);
        }
        self.presets.save_preset_open = false;
        self.presets.preset_feedback = Some((false, format!("Saved preset '{saved_name}'.")));
        Ok(saved_name)
    }

    pub fn delete_selected_custom_preset(&mut self) -> bool {
        let target = self.presets.preset_name.clone();
        if is_builtin_import_preset_name(&target) {
            return false;
        }
        if !self.presets.custom_presets.delete(&target) {
            return false;
        }
        let fallback = self
            .presets
            .custom_presets
            .effective_default_name()
            .to_string();
        if !self.apply_preset_by_name(&fallback, false) {
            self.apply_preset(&MIDI_IMPORT_PRESETS[0], false);
        }
        match save_custom_import_presets(&self.presets.custom_presets) {
            Ok(()) => {
                self.presets.preset_feedback = Some((false, format!("Deleted preset '{target}'.")));
            }
            Err(err) => {
                self.presets.preset_feedback = Some((true, err));
            }
        }
        true
    }

    pub fn pin_selected_as_default(&mut self) -> Result<String, String> {
        let target = self.presets.preset_name.clone();
        let canonical = self.presets.custom_presets.set_default(&target)?;
        if let Err(err) = save_custom_import_presets(&self.presets.custom_presets) {
            self.presets.preset_feedback = Some((true, err.clone()));
            return Err(err);
        }
        self.presets.preset_feedback =
            Some((false, format!("Default preset set to '{canonical}'.")));
        Ok(canonical)
    }

    pub fn export_custom_presets_json(&mut self) {
        match self.presets.custom_presets.to_json_pretty() {
            Ok(json) => {
                match trigger_file_download(
                    "gms_import_presets.json",
                    json.as_bytes(),
                    "application/json",
                ) {
                    Ok(()) => {
                        self.presets.preset_feedback = Some((
                            false,
                            format!(
                                "Exported {} custom preset(s).",
                                self.presets.custom_presets.presets.len()
                            ),
                        ));
                    }
                    Err(err) => {
                        self.presets.preset_feedback = Some((true, err));
                    }
                }
            }
            Err(err) => {
                self.presets.preset_feedback = Some((true, err));
            }
        }
    }

    pub fn open_import_presets_picker(&self, ctx: &egui::Context) {
        let inbox = self.runtime.inbox.clone();
        let ctx_c = ctx.clone();
        open_file_picker(
            ".json,application/json",
            MAX_IMPORT_PRESETS_JSON_BYTES,
            move |filename, bytes| {
                inbox
                    .borrow_mut()
                    .push(MidiImportAsyncMsg::PresetsJsonLoaded { filename, bytes });
                ctx_c.request_repaint();
            },
        );
    }
}
