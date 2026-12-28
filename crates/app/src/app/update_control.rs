//! Main-thread admission and exact ownership for a Sparkle installation.
//!
//! A check/offer does not reserve anything. Only an accepted installation
//! may reserve clean authority before Sparkle receives the Install response.
use proto::{ErrorCode, Request, Response};
use uuid::Uuid;

use super::App;
use crate::control::{InstallMarker, UpdateIdentity};

pub(crate) const INSTALL_RESERVED: &str =
    "An update is being prepared. Finish or cancel the update before making changes.";
const INSTALL_UNRESOLVED: &str =
    "A previous update installation could not be verified. Changes are disabled until update recovery is verified.";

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

/// Generation is deliberately opaque; stale or duplicate UI/driver callbacks
/// can neither authorize installation nor release another session's hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UpdateReservation(Uuid);

#[derive(Default)]
pub(super) struct UpdateControl {
    active: Option<UpdateReservation>,
    marker: Option<InstallMarker>,
    reopened: bool,
}

impl UpdateControl {
    #[allow(
        clippy::large_types_passed_by_value,
        reason = "one cold startup ownership transfer into the retained control state"
    )]
    pub(super) fn reopened(marker: Option<InstallMarker>) -> Self {
        Self { active: marker.map(|marker| UpdateReservation(marker.generation)), marker, reopened: marker.is_some() }
    }

    fn readiness(&self, facts: ReadinessFacts) -> UpdateReadiness {
        if self.active.is_some() { UpdateReadiness::Busy } else { facts.evaluate() }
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

    fn ready(&self, token: UpdateReservation, facts: ReadinessFacts) -> bool {
        self.active == Some(token) && !self.reopened && facts.evaluate() == UpdateReadiness::Ready
    }

    fn release(&mut self, token: UpdateReservation) -> bool {
        if self.active != Some(token) || self.reopened {
            return false;
        }
        self.active = None;
        self.marker = None;
        true
    }

    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }
}

/// Unlike an ordinary settings lock, this is a deny-by-default installation
/// fence. Read-only projections, privacy Lock and ordinary Quit remain legal.
/// `LibraryList` must not schedule new reference validation while reserved.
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

    pub(super) fn update_install_warning(&self) -> Option<&'static str> {
        self.update_install_reserved().then_some(if self.update_control.reopened {
            INSTALL_UNRESOLVED
        } else {
            INSTALL_RESERVED
        })
    }

    pub(super) fn update_mutation_guard(&self) -> Option<Response> {
        self.update_install_warning().map(|message| Response::err(ErrorCode::Busy, message))
    }

    fn make_staging_install_marker(
        &self,
        token: UpdateReservation,
        identity: UpdateIdentity,
    ) -> Result<InstallMarker, UpdateReadiness> {
        if !self.is_staging() {
            return Err(UpdateReadiness::Busy);
        }
        // No real App can authorize installation yet. The disposable full
        // product is the only mode with the verified sealed proof.
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            let id = profile.identity();
            if !identity.valid()
                || profile.verify_current().is_err()
                || id.current_build != identity.from_build
                || id.from_build != identity.from_build
                || id.target_build != identity.target_build
                || crate::control::decode_hex(&id.bundle_cdhash) != Some(identity.from_cdhash)
                || crate::control::decode_hex(&id.executable_sha256) != Some(identity.from_executable)
            {
                return Err(UpdateReadiness::Recovery);
            }
            let binding =
                crate::control::StagingBinding::from_profile(profile).map_err(|_| UpdateReadiness::Recovery)?;
            return self.storage.staging_marker(token.0, identity, binding).map_err(|_| UpdateReadiness::Recovery);
        }
        let _ = (token, identity);
        Err(UpdateReadiness::Busy)
    }

    fn verify_install_bundle(&self) -> bool {
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            return profile.verify_current().is_ok();
        }
        let _ = self;
        false
    }

    fn update_facts(&self) -> ReadinessFacts {
        let status = self.persistence_status();
        let recovery =
            status.recovery_required
                || !self.verify_persistence_owner()
                || !self.storage.update_journals_clear()
                || !self.storage.update_marker_matches(self.update_control.marker.as_ref())
                || !self.verify_staging_paths()
                || self.update_control.marker.and_then(|marker| marker.documents).is_some_and(|documents| {
                    self.storage.update_documents().map_or(true, |actual| actual != documents)
                });
        ReadinessFacts {
            recovery,
            dirty: status.library_dirty || status.settings_dirty || self.save_timer.is_some(),
            critical_jobs: self.stopped
                || self.unlock_pending.is_some()
                || self.shortcut_recording
                || !self.storage.update_storage_idle()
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

// Deliberately fail closed when App is absent or mutably borrowed by an
// AppKit callback. The bridge invokes these only on the main thread.
pub(crate) fn update_readiness() -> UpdateReadiness {
    super::with(|app| app.update_control.readiness(app.update_facts())).unwrap_or(UpdateReadiness::Busy)
}

pub(crate) fn reserve_update(identity: UpdateIdentity) -> Result<UpdateReservation, UpdateReadiness> {
    super::with(|app| {
        let facts = app.update_facts();
        let token = app.update_control.reserve(facts)?;
        let marker = match app.make_staging_install_marker(token, identity) {
            Ok(marker) => marker,
            Err(error) => {
                app.update_control.release(token);
                return Err(error);
            }
        };
        if let Err(error) = app.storage.record_update_marker(&marker) {
            if error.replaced || !app.storage.update_marker_matches(None) {
                // No Install reply was forwarded. Retain the uncertain hold
                // and require recovery rather than overwriting unknown proof.
                app.update_control.marker = Some(marker);
                app.enter_persistence_recovery();
            } else {
                app.update_control.release(token);
            }
            return Err(UpdateReadiness::Recovery);
        }
        app.update_control.marker = Some(marker);
        if !app.storage.update_marker_matches(Some(&marker)) {
            app.enter_persistence_recovery();
            return Err(UpdateReadiness::Recovery);
        }
        // Drop queued deadlines/waits, not the persisted cursor. No missed
        // tick is replayed after cancel. Passive playback and privacy remain.
        app.rotation.stop();
        app.stop_reference_checks();
        app.sync_menu();
        crate::ui::changed();
        Ok(token)
    })
    .unwrap_or(Err(UpdateReadiness::Busy))
}

pub(crate) fn update_reservation_ready(token: UpdateReservation) -> bool {
    super::with(|app| {
        app.update_control.marker.is_some()
            && app.verify_install_bundle()
            && app.update_control.ready(token, app.update_facts())
    })
    .unwrap_or(false)
}

/// The exact durable `FinalAuthorized` checkpoint precedes the final Sparkle
/// Install reply. A failed or ambiguous transition keeps the mutation fence.
pub(crate) fn authorize_update_final(token: UpdateReservation) -> bool {
    super::with(|app| {
        if !app.verify_install_bundle() || !app.update_control.ready(token, app.update_facts()) {
            return false;
        }
        let Some(expected) = app.update_control.marker else { return false };
        let Some(next) = expected.authorized() else { return false };
        if let Err(error) = app.storage.authorize_update_marker(&expected, &next) {
            // Retain whichever exact marker can be verified; never authorize
            // Install when durability/result is uncertain.
            if error.replaced && app.storage.update_marker_matches(Some(&next)) {
                app.update_control.marker = Some(next);
            }
            app.enter_persistence_recovery();
            return false;
        }
        app.update_control.marker = Some(next);
        app.storage.update_marker_matches(Some(&next)) && app.update_control.ready(token, app.update_facts())
    })
    .unwrap_or(false)
}

/// Called only after real staged `AppKit`/IPC startup of the verified target.
/// Numeric build, process exit or a retained marker alone cannot clear it.
#[cfg(feature = "staging-support")]
pub fn complete_staging_install() -> std::io::Result<bool> {
    let invalid = || std::io::Error::other("Staging update completion could not be verified; changes remain disabled.");
    super::with(|app| {
        let profile = app.staging_profile.as_ref().ok_or_else(invalid)?;
        profile.verify_current()?;
        let Some(marker) = app.update_control.marker else { return Ok(false) };
        let actual = profile.identity();
        let binding = crate::control::StagingBinding::from_profile(profile)?;
        let cdhash = crate::control::decode_hex(&actual.bundle_cdhash).ok_or_else(invalid)?;
        let executable = crate::control::decode_hex(&actual.executable_sha256).ok_or_else(invalid)?;
        if !app.update_control.reopened
            || actual.current_build != actual.target_build
            || marker.from_build != actual.from_build
            || marker.target_build != actual.target_build
            || !marker.matches_target(
                app.storage.update_owner(),
                binding,
                actual.current_build,
                cdhash,
                executable,
                app.storage.update_documents()?,
            )
            || app.update_facts().evaluate() != UpdateReadiness::Ready
        {
            return Err(invalid());
        }
        crate::app::staging_guard::validate_library(&app.paths, &app.library)?;
        crate::app::staging_guard::validate_settings(&app.settings)?;
        if app.storage.clear_staging_target(&marker, profile).is_err() || !app.storage.update_marker_matches(None) {
            app.enter_persistence_recovery();
            return Err(invalid());
        }
        app.update_control = UpdateControl::default();
        app.sync_menu();
        crate::ui::changed();
        Ok(true)
    })
    .ok_or_else(invalid)?
}

/// Called only after the driver proves no prepared installation can execute.
/// A session-ended flag or a cancellation request to the helper isn't proof.
pub(crate) fn release_update(token: UpdateReservation) -> bool {
    super::with(|app| {
        if app.update_control.active != Some(token) || app.update_control.reopened {
            return false;
        }
        let Some(marker) = app.update_control.marker else { return false };
        if marker.final_authorized {
            return false;
        }
        if app.storage.clear_update_marker(&marker).is_err() {
            app.enter_persistence_recovery();
            return false;
        }
        if !app.update_control.release(token) {
            return false;
        }
        if !app.stopped && !app.storage_busy() {
            app.restart_rotation();
            app.refresh_active_references();
        }
        app.sync_menu();
        crate::ui::changed();
        true
    })
    .unwrap_or(false)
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
        assert!(state.ready(first, clean));
        assert!(!state.ready(first, ReadinessFacts { dirty: true, ..clean }));
        assert!(state.release(first));
        let second = state.reserve(clean).unwrap();
        assert_ne!(first, second);
        assert!(!state.release(first));
        assert!(!state.ready(first, clean));
        assert!(state.ready(second, clean));
        assert!(state.release(second));
        assert!(!state.release(second));
    }

    #[test]
    fn reopened_marker_cannot_be_authorized_or_released_even_by_a_late_matching_callback() {
        let marker = InstallMarker::new(Uuid::new_v4(), Uuid::new_v4(), 107, 112);
        let token = UpdateReservation(marker.generation);
        let mut state = UpdateControl::reopened(Some(marker));
        assert!(state.active());
        assert_eq!(state.marker, Some(marker));
        assert_eq!(state.readiness(ReadinessFacts::default()), UpdateReadiness::Busy);
        assert_eq!(state.reserve(ReadinessFacts::default()), Err(UpdateReadiness::Busy));
        assert!(!state.ready(token, ReadinessFacts::default()));
        assert!(!state.release(token));
        assert_eq!(state.marker, Some(marker));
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
