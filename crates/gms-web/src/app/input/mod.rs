//! Keyboard shortcuts, tool switching, and sequencer viewport pointer/touch interaction.

mod shortcuts;
mod viewport;

use gms_renderer::sequencer::{SequencerToolMode, SequencerViewMode};

use super::{GmsWebStudioApp, StudioTool};

impl GmsWebStudioApp {
    pub(super) fn set_tool(&mut self, tool: StudioTool) {
        self.tools.tool = tool;
        self.tools.vp.tool_mode = match tool {
            StudioTool::Draw => SequencerToolMode::Draw,
            StudioTool::Erase => SequencerToolMode::Erase,
            StudioTool::Select | StudioTool::Pan | StudioTool::Range => SequencerToolMode::Select,
        };
    }

    pub(super) fn toggle_view_mode(&mut self) {
        if self.audio.borrow().is_playing() || self.tools.vp.playhead_unit.is_some() {
            self.stop_playback();
        }
        self.tools.vp.view_mode = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => {
                self.tools.vp.scroll_x_units /= self.tools.vp.step_ticks.max(1) as f32;
                SequencerViewMode::Gmsf
            }
            SequencerViewMode::Gmsf => {
                self.tools.vp.scroll_x_units *= self.tools.vp.step_ticks.max(1) as f32;
                SequencerViewMode::Gmsu
            }
        };
        self.tools.render_cache = None;
        self.settings.ui.default_view_mode = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => "gmsu",
            SequencerViewMode::Gmsf => "gmsf",
        }
        .to_string();
        self.ui.status_text = match self.tools.vp.view_mode {
            SequencerViewMode::Gmsu => "Switched to Unquantized Piano Roll (.GMSU)".to_string(),
            SequencerViewMode::Gmsf => "Switched to 14-Row Quantized Sheet (.GMSF)".to_string(),
        };
        if let Err(e) = crate::storage::save_settings(&self.settings) {
            self.ui.status_text = e;
        }
    }
}
