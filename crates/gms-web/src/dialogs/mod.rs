//! Studio modal dialogs: 6-tab Preferences, New Song / Sheet, Song Health Check,
//! Shortcuts Guide, Server Connection Settings, and Quickstart Tutorial.

mod health_check;
mod preferences;
mod simple;
#[cfg(test)]
mod tests;
mod tutorial;

use gms_core_public::models::gmsu::GMSUProject;
use gms_core_public::settings::AppSettings;

use health_check::HealthCheckCache;
pub(crate) use preferences::parse_settings_json_bytes;
use preferences::PreferencesDialogState;
use simple::ApiConfigDialogState;
pub use simple::NewSongDialogState;
pub use tutorial::{TutorialDialogState, TutorialLiveState};

#[derive(Default)]
pub struct StudioDialogs {
    pub prefs: PreferencesDialogState,
    pub new_song: NewSongDialogState,
    pub health_check_open: bool,
    pub health_cache: Option<HealthCheckCache>,
    pub shortcuts_open: bool,
    pub api_config: ApiConfigDialogState,
    pub about_open: bool,
    pub tutorial: TutorialDialogState,
}

/// Actions emitted by dialogs to `GmsWebStudioApp`.
pub enum DialogAction {
    ApplySettings(AppSettings),
    ApplySettingsAndReload(AppSettings),
    ImportSettingsJson(AppSettings),
    CreateNewSong { cols: u32, bpm: u16, ppqn: u16 },
    SaveApiBaseUrl(String),
    TriggerLoadSampleZip,
    RetryLoadDefaultSamples,
    OpenLegalModal,
    SetTutorialSeen(bool),
}

#[allow(clippy::too_many_arguments)]
pub fn show_dialogs(
    ctx: &egui::Context,
    dialogs: &mut StudioDialogs,
    project: &GMSUProject,
    project_epoch: u64,
    current_path: &str,
    world_limit: u32,
    q_step_ticks: u32,
    sample_status_text: &str,
    sample_has_error: bool,
    active_adapter: &str,
    imported_settings_slot: &std::rc::Rc<std::cell::RefCell<Option<Result<AppSettings, String>>>>,
    tutorial_live: TutorialLiveState,
    is_compact: bool,
) -> Vec<DialogAction> {
    let mut actions = Vec::new();

    if let Some(res) = imported_settings_slot.borrow_mut().take() {
        match res {
            Ok(s) => {
                dialogs.prefs.open_with(&s);
                dialogs.prefs.status_msg = Some("Imported settings JSON into draft.".to_string());
                actions.push(DialogAction::ImportSettingsJson(s));
            }
            Err(e) => {
                dialogs.prefs.status_msg = Some(e);
            }
        }
    }

    preferences::show_preferences_dialog(
        ctx,
        &mut dialogs.prefs,
        sample_status_text,
        sample_has_error,
        active_adapter,
        imported_settings_slot,
        &mut actions,
    );
    simple::show_new_song_dialog(ctx, &mut dialogs.new_song, &mut actions);
    health_check::show_health_check_dialog(
        ctx,
        &mut dialogs.health_check_open,
        &mut dialogs.health_cache,
        project,
        project_epoch,
        current_path,
        world_limit,
        q_step_ticks,
    );
    simple::show_shortcuts_dialog(ctx, &mut dialogs.shortcuts_open);
    simple::show_api_config_dialog(ctx, &mut dialogs.api_config, &mut actions);
    simple::show_about_dialog(ctx, &mut dialogs.about_open, &mut actions);
    tutorial::show_tutorial_dialog(
        ctx,
        &mut dialogs.tutorial,
        tutorial_live,
        is_compact,
        &mut actions,
    );

    actions
}
