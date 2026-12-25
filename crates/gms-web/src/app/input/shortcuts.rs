//! Keyboard shortcut dispatch for editing, playback, tools, and modals.

use egui::Key;

use super::super::{DragOperation, GmsWebStudioApp, StudioTool};

impl GmsWebStudioApp {
    pub(in super::super) fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            let mut closed_modal = false;
            if let Some(ref mut imp) = self.midi_import {
                if imp.open {
                    imp.bump_stage_generation();
                    self.audio.borrow_mut().stop();
                    imp.runtime.auditioning_slice = false;
                    imp.open = false;
                    closed_modal = true;
                }
            }
            if self.midi_import.as_ref().is_some_and(|m| !m.open) {
                self.midi_import = None;
            }
            if self.legal.open {
                self.legal.open = false;
                closed_modal = true;
            }
            if self.dialogs.prefs.open {
                self.dialogs.prefs.open = false;
                closed_modal = true;
            }
            if self.dialogs.new_song.open {
                self.dialogs.new_song.open = false;
                closed_modal = true;
            }
            if self.dialogs.health_check_open {
                self.dialogs.health_check_open = false;
                closed_modal = true;
            }
            if self.dialogs.shortcuts_open {
                self.dialogs.shortcuts_open = false;
                closed_modal = true;
            }
            if self.dialogs.api_config.open {
                self.dialogs.api_config.open = false;
                closed_modal = true;
            }
            if self.dialogs.about_open {
                self.dialogs.about_open = false;
                closed_modal = true;
            }
            if self.ui.mobile_inspector_open {
                self.ui.mobile_inspector_open = false;
                closed_modal = true;
            }
            if closed_modal {
                return;
            }
        }

        if ctx.wants_keyboard_input() || self.midi_import.as_ref().is_some_and(|m| m.open) {
            return;
        }
        if self.dialogs.prefs.open
            || self.dialogs.new_song.open
            || self.dialogs.health_check_open
            || self.dialogs.shortcuts_open
            || self.dialogs.api_config.open
            || self.dialogs.about_open
            || self.legal.open
        {
            return;
        }
        if !matches!(self.sel.drag_op, DragOperation::None) {
            return;
        }

        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                repeat,
                ..
            } = ev
            else {
                continue;
            };

            let ctrl = modifiers.ctrl || modifiers.command;
            let alt = modifiers.alt;
            let plain = !ctrl && !alt;
            match key {
                Key::Tab if plain && !repeat => self.toggle_view_mode(),
                Key::Space if plain && !repeat => self.toggle_playback(),
                Key::L if plain && !repeat => {
                    self.playback.loop_playback = !self.playback.loop_playback;
                    self.ui.status_text = format!(
                        "Loop playback: {}",
                        if self.playback.loop_playback {
                            "ON"
                        } else {
                            "OFF"
                        }
                    );
                }
                Key::G if plain && !repeat => {
                    self.tools.snap_to_grid = !self.tools.snap_to_grid;
                    self.sync_snap_division();
                    self.ui.status_text = format!(
                        "Grid Snap: {}",
                        if self.tools.snap_to_grid { "ON" } else { "OFF" }
                    );
                }
                Key::Num1 if plain && !repeat => self.set_tool(StudioTool::Select),
                Key::Num2 if plain && !repeat => self.set_tool(StudioTool::Draw),
                Key::Num3 if plain && !repeat => self.set_tool(StudioTool::Range),
                Key::Num4 if plain && !repeat => self.set_tool(StudioTool::Erase),
                Key::Num5 if plain && !repeat => self.set_tool(StudioTool::Pan),
                Key::Z if ctrl && !alt && !modifiers.shift => self.undo(),
                Key::Z if ctrl && !alt && modifiers.shift => self.redo(),
                Key::Y if ctrl && !alt => self.redo(),
                Key::X if ctrl && !alt && !repeat => self.action_cut(),
                Key::C if ctrl && !alt && !repeat => self.action_copy(),
                Key::V if ctrl && !alt && !repeat => self.action_paste(),
                Key::D if ctrl && !alt && !repeat => self.action_duplicate(),
                Key::A if ctrl && !alt && !repeat => self.action_select_all(),
                Key::S if ctrl && !alt && modifiers.shift && !repeat => self.action_save_gmsu(),
                Key::S if ctrl && !alt && !repeat => self.action_save_gmsu(),
                Key::O if ctrl && !alt && !repeat => self.trigger_open_file_dialog(ctx),
                Key::N if ctrl && !alt && !repeat => {
                    self.dialogs.new_song.open_with(&self.settings);
                }
                Key::Comma if ctrl && !alt && !repeat => {
                    self.dialogs.prefs.open_with(&self.settings);
                }
                Key::B if ctrl && !alt && modifiers.shift && !repeat => {
                    self.action_append_columns(16);
                }
                Key::W if ctrl && !alt && modifiers.shift && !repeat => {
                    self.action_append_columns(100);
                }
                Key::I if ctrl && !alt && modifiers.shift && !repeat => {
                    self.action_insert_col_at_cursor();
                }
                Key::Delete | Key::Backspace if !repeat => {
                    if ctrl && !alt {
                        self.action_ripple_delete_range();
                    } else if modifiers.shift && !alt {
                        self.action_delete_range();
                    } else if plain {
                        self.action_smart_delete();
                    }
                }
                Key::Insert if ctrl && !alt && !repeat => self.action_insert_silence_range(),
                Key::ArrowLeft if alt && !ctrl => {
                    self.action_adjust_duration(-1, modifiers.shift);
                }
                Key::ArrowRight if alt && !ctrl => {
                    self.action_adjust_duration(1, modifiers.shift);
                }
                Key::ArrowLeft if plain => self.action_nudge_horizontal(-1, modifiers.shift),
                Key::ArrowRight if plain => self.action_nudge_horizontal(1, modifiers.shift),
                Key::ArrowUp if plain => self.action_nudge_vertical(-1),
                Key::ArrowDown if plain => self.action_nudge_vertical(1),
                Key::OpenBracket | Key::PageUp if plain && !repeat => self.action_switch_page(-1),
                Key::CloseBracket | Key::PageDown if plain && !repeat => self.action_switch_page(1),
                Key::Plus | Key::Equals if !alt => {
                    self.tools.vp.zoom(1.25);
                }
                Key::Minus if !alt => {
                    self.tools.vp.zoom(0.80);
                }
                Key::F1 | Key::Questionmark if plain && !repeat => {
                    self.dialogs.shortcuts_open = true;
                }
                _ => {}
            }
        }
    }
}
