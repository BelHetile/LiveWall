//! What the app does for an update: it says whether it can be ended now, holds back changes while Sparkle installs, and
//! clears the record of the last update at start. The decisions are in `update_plan`.
use std::time::Instant;

use objc2::MainThreadMarker;
use proto::{ErrorCode, Request, Response};
use uuid::Uuid;

use super::App;
use crate::platform::schedule_block;
use crate::update_identity::{helper_running, production_image};
use crate::update_plan::{AtStart, InstallMarker, LastUpdate, RunningApp, UpdateIdentity, at_start};

/// The library window shows it for the few seconds between the last step of an update and the restart.
pub(super) const INSTALL_RESERVED: &str = "LiveWall is installing an update and will reopen by itself. If this takes longer than a minute, quit and reopen LiveWall.";
const HELPER_POLL_SECONDS: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateReadiness {
    Ready,
    Unsaved,
    Recovery,
    Busy,
}

impl UpdateReadiness {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Ready => "Ready to update.",
            Self::Unsaved => "Save your changes before installing an update.",
            Self::Recovery => "Resolve storage recovery before installing an update.",
            Self::Busy => "Finish active operations before installing an update.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent readiness inputs, not mutually exclusive phases")]
struct ReadinessFacts {
    recovery: bool,
    dirty: bool,
    critical_jobs: bool,
}

impl ReadinessFacts {
    fn evaluate(self) -> UpdateReadiness {
        if self.recovery {
            UpdateReadiness::Recovery
        } else if self.dirty {
            UpdateReadiness::Unsaved
        } else if self.critical_jobs {
            UpdateReadiness::Busy
        } else {
            UpdateReadiness::Ready
        }
    }
}

/// An answer to an earlier update cannot release a later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UpdateReservation(Uuid);

/// Whether Sparkle is installing an update right now. A new process always starts without it.
#[derive(Default)]
pub(super) struct UpdateControl {
    active: Option<UpdateReservation>,
}

impl UpdateControl {
    fn readiness(&self, facts: ReadinessFacts) -> UpdateReadiness {
        if self.active() { UpdateReadiness::Busy } else { facts.evaluate() }
    }

    fn reserve(&mut self, facts: ReadinessFacts) -> Result<UpdateReservation, UpdateReadiness> {
        let readiness = self.readiness(facts);
        if readiness != UpdateReadiness::Ready {
            return Err(readiness);
        }
        let token = UpdateReservation(Uuid::new_v4());
        self.active = Some(token);
        Ok(token)
    }

    fn release(&mut self, token: UpdateReservation) -> bool {
        if self.active != Some(token) {
            return false;
        }
        self.active = None;
        true
    }

    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }
}

/// While an update is being installed, only what changes nothing, locking and quitting.
pub(super) fn request_allowed(request: &Request) -> bool {
    matches!(
        request,
        Request::StorageGet
            | Request::PersistenceGet
            | Request::Status
            | Request::Current
            | Request::LibraryList
            | Request::PlaylistList
            | Request::SettingsGet
            | Request::Quit
            | Request::Lock
            | Request::Spaces
            | Request::Windows
            | Request::Desktop
            | Request::StaticBaselineStatus
            | Request::Rules
            | Request::HotkeysGet
            | Request::LoginItemGet
            | Request::Downloads
            | Request::DownloadStatus { .. }
            | Request::OptimizeStatus { .. }
            | Request::Menu
            | Request::Properties { .. }
    )
}

impl App {
    pub(crate) fn update_install_reserved(&self) -> bool {
        self.update_control.active()
    }

    pub(crate) fn mutation_busy(&self) -> bool {
        self.storage_busy() || self.update_install_reserved()
    }

    fn production_source(&self) -> Option<crate::update_identity::ProductionImage> {
        if !crate::updater::production_install_enabled() || self.is_staging() || !self.verify_persistence_owner() {
            return None;
        }
        crate::paths::verify_production_control_root(self.paths.control_dir()).ok()?;
        production_image().ok()
    }

    pub(super) fn update_install_warning(&self) -> Option<&'static str> {
        self.update_install_reserved().then_some(INSTALL_RESERVED)
    }

    pub(super) fn update_mutation_guard(&self) -> Option<Response> {
        self.update_install_warning().map(|message| Response::err(ErrorCode::Busy, message))
    }

    fn save_before_update(&mut self) {
        let waiting = self.save_timer.take();
        let status = self.persistence_status();
        if waiting.is_some() || status.library_dirty {
            self.persist_library();
        }
        crate::platform::cancel_timer(waiting);
        if status.settings_dirty {
            self.persist_settings();
        }
    }

    pub(super) fn clean_idle_for_static_baseline(&self) -> bool {
        self.update_facts().evaluate() == UpdateReadiness::Ready && !self.mutation_busy()
    }

    fn update_facts(&self) -> ReadinessFacts {
        let status = self.persistence_status();
        let recovery = status.recovery_required
            || !self.verify_persistence_owner()
            || !self.storage.update_journals_clear()
            || !self.verify_staging_paths()
            || self.paths.media_root().is_some_and(|root| crate::storage::validate_root(root).is_err());
        ReadinessFacts {
            recovery,
            dirty: status.library_dirty || status.settings_dirty || self.save_timer.is_some(),
            critical_jobs: self.stopped
                || self.unlock_pending.is_some()
                || self.shortcut_recording
                || !self.storage.update_storage_idle()
                || (!self.is_staging() && !self.engine.update_install_idle())
                || self.pending_imports != 0
                || self.pending_property_copies != 0
                || !self.pending_property_assets.is_empty()
                || self.pending_tool_installs != 0
                || !self.reference_update_idle()
                || self.preparing_downloads != 0
                || !self.rotating.is_empty()
                || !self.optimize.is_idle()
                || !self.downloads.is_idle()
                || !self.workshop.is_idle()
                || !self.workshop.account_matches(self.settings.scenes.steam_account.as_deref()),
        }
    }
}

/// Not ready as long as another callback of the system holds the app.
pub(crate) fn update_readiness() -> UpdateReadiness {
    super::with(|app| app.update_control.readiness(app.update_facts())).unwrap_or(UpdateReadiness::Busy)
}

pub(crate) fn production_update_source() -> Option<crate::update_identity::ProductionImage> {
    super::with(|app| app.production_source()).flatten()
}

/// Sparkle has checked the update and is ready to install it. From here on nothing changes until the app has ended.
pub(crate) fn reserve_update(identity: UpdateIdentity) -> Result<UpdateReservation, UpdateReadiness> {
    super::with(|app| {
        app.save_before_update();
        let facts = app.update_facts();
        let token = app.update_control.reserve(facts)?;
        if let Err(error) = app.storage.record_install_marker(&InstallMarker { identity }) {
            tracing::warn!(%error, "cannot record the update");
            app.end_update(token);
            return Err(UpdateReadiness::Recovery);
        }
        app.sync_menu();
        crate::ui::changed();
        Ok(token)
    })
    .unwrap_or(Err(UpdateReadiness::Busy))
}

/// The update was not installed after all.
pub(crate) fn release_update(token: UpdateReservation) {
    let _ = super::with(|app| app.end_update(token));
}

impl App {
    pub(crate) fn update_offer_changed(&self) {
        self.sync_menu();
    }

    fn end_update(&mut self, token: UpdateReservation) {
        if !self.update_control.release(token) {
            return;
        }
        self.clear_install_marker();
        if !self.stopped && !self.storage_busy() {
            // Changes of the screen and of the playlists were left alone in the meantime.
            self.sync_after_session_return();
            self.refresh_rules();
        }
        self.sync_menu();
        crate::ui::changed();
    }

    /// The next start removes what stays here.
    fn clear_install_marker(&self) {
        if let Err(error) = self.storage.clear_install_marker() {
            tracing::warn!(%error, "cannot remove the record of the update");
        }
    }

    fn running_app(&self) -> Option<RunningApp> {
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            profile.verify_current().ok()?;
            let identity = profile.identity();
            return Some(RunningApp {
                build: identity.current_build,
                cdhash: crate::control::decode_hex(&identity.bundle_cdhash)?,
                executable: crate::control::decode_hex(&identity.executable_sha256)?,
            });
        }
        let image = self.production_source()?;
        Some(RunningApp { build: image.build, cdhash: image.cdhash, executable: image.executable })
    }
}

/// Ends the update of the last run, whatever became of it, and starts the updater. Everything else works meanwhile.
pub fn settle_update(mtm: MainThreadMarker) {
    let last = super::with(|app| app.storage.last_update()).unwrap_or(LastUpdate::None);
    if last == LastUpdate::None {
        return start_updater(mtm);
    }
    let running = super::with(|app| app.running_app()).flatten();
    settle(mtm, last, running, Instant::now());
}

fn settle(mtm: MainThreadMarker, last: LastUpdate, running: Option<RunningApp>, since: Instant) {
    let outcome = at_start(last, running, helper_running(), since.elapsed());
    match outcome {
        AtStart::Wait => {
            schedule_block(HELPER_POLL_SECONDS, false, move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    settle(mtm, last, running, since);
                }
            });
            return;
        }
        AtStart::Installed => tracing::info!("the update is installed"),
        AtStart::Over => tracing::info!("the last update did not take place"),
    }
    let _ = super::with(|app| app.clear_install_marker());
    #[cfg(feature = "staging-support")]
    if outcome == AtStart::Installed
        && crate::staging_active()
        && let Err(error) = crate::staging::record_completion_receipt()
    {
        tracing::warn!(%error, "verified staging completion receipt could not be retained");
    }
    start_updater(mtm);
}

fn start_updater(mtm: MainThreadMarker) {
    #[cfg(feature = "staging-support")]
    if crate::staging_active() {
        if let Err(reason) = crate::updater::start_staging(mtm) {
            tracing::warn!(%reason, "isolated staging updater unavailable");
        }
        return;
    }
    crate::updater::start(mtm);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_precedence_and_exact_generation_ownership() {
        let clean = ReadinessFacts::default();
        let mut state = UpdateControl::default();
        for (facts, expected) in [
            (ReadinessFacts { recovery: true, dirty: true, critical_jobs: true }, UpdateReadiness::Recovery),
            (ReadinessFacts { dirty: true, critical_jobs: true, ..clean }, UpdateReadiness::Unsaved),
            (ReadinessFacts { critical_jobs: true, ..clean }, UpdateReadiness::Busy),
        ] {
            assert_eq!(state.reserve(facts), Err(expected));
            assert!(!state.active());
        }
        let first = state.reserve(clean).unwrap();
        assert_eq!(state.reserve(clean), Err(UpdateReadiness::Busy));
        assert!(state.release(first));
        let second = state.reserve(clean).unwrap();
        assert_ne!(first, second);
        assert!(!state.release(first));
        assert!(state.release(second));
        assert!(!state.release(second));
    }

    #[test]
    fn reservation_is_read_only_but_lock_and_quit_remain_available() {
        for request in [
            Request::Status,
            Request::Current,
            Request::LibraryList,
            Request::PlaylistList,
            Request::PersistenceGet,
            Request::Lock,
            Request::Quit,
        ] {
            assert!(request_allowed(&request));
        }
        for request in [
            Request::PersistenceRetry,
            Request::LockFollowDesktop,
            Request::Resume,
            Request::LibraryRemove { ids: vec![Uuid::new_v4().to_string()] },
            Request::SettingsSet { patch: serde_json::json!({"muted":true}) },
            Request::ToolsInstall { tool: "ffmpeg".into(), consent: true },
            Request::StorageMigrate { plan: Uuid::new_v4().to_string(), consent: true },
        ] {
            assert!(!request_allowed(&request));
        }
    }
}

#[cfg(test)]
#[path = "update_control_stress.rs"]
pub(super) mod update_control_stress;
