//! Main-thread admission and exact ownership for a Sparkle installation.
//!
//! A check/offer does not reserve anything. Only an accepted installation
//! may reserve clean authority before Sparkle receives the Install response.
use proto::{ErrorCode, Request, Response};
use uuid::Uuid;

use super::App;
use crate::control::{InstallMarker, ProductionInstallPhase, UpdateIdentity};

pub(crate) const INSTALL_RESERVED: &str =
    "An update is being prepared. Finish or cancel the update before making changes.";
pub(super) const INSTALL_UNRESOLVED: &str =
    "A previous update installation could not be verified. Changes are disabled until update recovery is verified.";
pub(crate) const RECOVERY_REVIEWED: &str = "Update reviewed. Quit and reopen LiveWall to resume.";
pub(crate) const RECOVERY_REVIEW_FAILED: &str = "Update recovery could not be verified. Changes remain disabled.";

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RecoveryReviewState {
    #[default]
    Idle,
    Pending(Uuid),
    Blocked,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryReviewAvailability {
    Hidden,
    Review,
    Held,
    Released,
}

// No serialization, copying or public constructor. A local sheet captures
// this exact one-shot candidate; display alone cannot authorize removal.
pub(crate) struct RecoveryReviewTicket {
    nonce: Uuid,
    marker: Box<InstallMarker>,
}

// Constructed only after a matching confirmed review and fresh App proof.
// Consumed by ControlLock, which must independently revalidate actual data.
pub(crate) struct OwnerReviewedRecovery {
    marker: Box<InstallMarker>,
}

impl OwnerReviewedRecovery {
    pub(crate) fn marker(&self) -> &InstallMarker {
        &self.marker
    }
}

#[derive(Default)]
pub(super) struct UpdateControl {
    active: Option<UpdateReservation>,
    marker: Option<InstallMarker>,
    reopened: bool,
    review: RecoveryReviewState,
}

impl UpdateControl {
    #[allow(
        clippy::large_types_passed_by_value,
        reason = "one cold startup ownership transfer into the retained control state"
    )]
    pub(super) fn reopened(marker: Option<InstallMarker>) -> Self {
        Self {
            active: marker.map(|marker| UpdateReservation(marker.generation)),
            marker,
            reopened: marker.is_some(),
            review: RecoveryReviewState::Idle,
        }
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

    fn matches_recovery_marker(&self, marker: &InstallMarker) -> bool {
        self.reopened
            && self.active == Some(UpdateReservation(marker.generation))
            && self.marker.as_ref() == Some(marker)
            && marker.production_phase() == Some(ProductionInstallPhase::LateEligibilityObserved)
    }

    fn begin_review(&mut self, marker: &InstallMarker) -> Option<RecoveryReviewTicket> {
        if self.review != RecoveryReviewState::Idle || !self.matches_recovery_marker(marker) {
            return None;
        }
        let nonce = Uuid::new_v4();
        self.review = RecoveryReviewState::Pending(nonce);
        Some(RecoveryReviewTicket { nonce, marker: Box::new(*marker) })
    }

    fn cancel_review(&mut self, ticket: &RecoveryReviewTicket) {
        if self.review == RecoveryReviewState::Pending(ticket.nonce) {
            self.review = RecoveryReviewState::Idle;
        }
    }

    fn take_confirmed_review(&mut self, ticket: &RecoveryReviewTicket) -> bool {
        if self.review != RecoveryReviewState::Pending(ticket.nonce) {
            return false;
        }
        // Consume before any revalidation or I/O. Any uncertain result leaves
        // this process blocked; no stale/repeated callback can retry it.
        self.review = RecoveryReviewState::Blocked;
        self.matches_recovery_marker(&ticket.marker)
    }

    fn mark_review_released(&mut self, marker: &InstallMarker) -> bool {
        if self.review != RecoveryReviewState::Blocked || !self.matches_recovery_marker(marker) {
            return false;
        }
        self.review = RecoveryReviewState::Released;
        true
    }

    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }
}

/// Rendering and its power/rule work suspend while a storage or exact
/// installation reservation is held, including a current-process reservation.
/// This is not a general mutation/quit gate or an automatic retry signal.
pub(super) const fn live_render_held(storage_busy: bool, install_reserved: bool) -> bool {
    storage_busy || install_reserved
}

/// Quitting remains allowed. No ordinary native desktop restore or process
/// group cleanup during an exact installation hold (current or reopened).
/// Inert staging likewise never receives ordinary production shutdown effects.
pub(super) const fn ordinary_shutdown_effects_allowed(staging: bool, install_reserved: bool) -> bool {
    !staging && !install_reserved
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

    pub(crate) fn update_recovery_held(&self) -> bool {
        !self.is_staging() && self.update_control.reopened && self.update_control.active()
    }

    // Only the real production updater may obtain this local image proof.
    // This does not inspect readiness, so the matching reserved installer can
    // revalidate it at the final boundary without rejecting its own hold.
    fn production_source(&self) -> Option<crate::update_identity::ProductionImage> {
        if !crate::updater::production_install_enabled() || self.is_staging() || !self.verify_persistence_owner() {
            return None;
        }
        let image = crate::update_identity::production_image().ok()?;
        self.storage.production_binding(&image).ok()?;
        Some(image)
    }

    pub(super) fn update_install_warning(&self) -> Option<&'static str> {
        self.update_install_reserved().then_some(if !self.update_control.reopened {
            INSTALL_RESERVED
        } else if self.update_control.review == RecoveryReviewState::Released {
            RECOVERY_REVIEWED
        } else {
            INSTALL_UNRESOLVED
        })
    }

    pub(super) fn update_recovery_warning(&self) -> Option<&'static str> {
        if self.update_recovery_held() { self.update_install_warning() } else { None }
    }

    pub(super) fn update_mutation_guard(&self) -> Option<Response> {
        self.update_install_warning().map(|message| Response::err(ErrorCode::Busy, message))
    }

    fn verified_production_recovery_candidate(&self) -> std::io::Result<InstallMarker> {
        let invalid = || std::io::Error::other(RECOVERY_REVIEW_FAILED);
        let marker = self.update_control.marker.ok_or_else(invalid)?;
        if !self.update_recovery_held()
            || !self.update_control.matches_recovery_marker(&marker)
            || self.update_facts().evaluate() != UpdateReadiness::Ready
        {
            return Err(invalid());
        }
        self.storage.verify_production_recovery_candidate(&marker).map_err(|_| invalid())?;
        if self.update_facts().evaluate() != UpdateReadiness::Ready {
            return Err(invalid());
        }
        Ok(marker)
    }

    fn make_install_marker(
        &self,
        token: UpdateReservation,
        identity: UpdateIdentity,
    ) -> Result<InstallMarker, UpdateReadiness> {
        if !self.is_staging() {
            let image = self.production_source().ok_or(UpdateReadiness::Busy)?;
            if !identity.valid()
                || identity.from_build != image.build
                || identity.from_cdhash != image.cdhash
                || identity.from_executable != image.executable
            {
                return Err(UpdateReadiness::Recovery);
            }
            let binding = self.storage.production_binding(&image).map_err(|_| UpdateReadiness::Recovery)?;
            return self.storage.production_marker(token.0, identity, binding).map_err(|_| UpdateReadiness::Recovery);
        }
        // Isolated staging has a different sealed fixture/profile binding.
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

    // A successful write is not a native reply. On any failure retain the
    // observed marker (if exact) and keep the original process fenced.
    fn commit_production_phase(&mut self, expected: &InstallMarker, next: &InstallMarker) -> bool {
        if let Err(error) = self.storage.transition_update_marker(expected, next) {
            if error.replaced && self.storage.update_marker_matches(Some(next)) {
                self.update_control.marker = Some(*next);
            }
            self.enter_persistence_recovery();
            return false;
        }
        self.update_control.marker = Some(*next);
        if !self.storage.update_marker_matches(Some(next)) {
            self.enter_persistence_recovery();
            return false;
        }
        true
    }

    fn refuse_production_phase(&mut self, token: UpdateReservation) {
        if self.update_control.active != Some(token) || self.update_control.reopened {
            return;
        }
        let Some(expected) = self.update_control.marker else { return };
        if expected.production_phase().is_none() {
            return;
        }
        // Best effort, never weaken the existing durable guards or invent a
        // new marker. A lost refusal cannot be inferred from disk after exit.
        if let Some(next) = expected.advanced_production(ProductionInstallPhase::RefusedOrInterrupted) {
            let _ = self.commit_production_phase(&expected, &next);
        }
        self.enter_persistence_recovery();
    }

    fn verify_install_bundle(&self) -> bool {
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            return profile.verify_current().is_ok();
        }
        let Some(marker) = self.update_control.marker else { return false };
        let Some(image) = self.production_source() else { return false };
        marker.production.is_some()
            && self.storage.production_binding(&image).ok() == marker.production
            && marker.identity.is_some_and(|id| {
                id.from_build == image.build && id.from_cdhash == image.cdhash && id.from_executable == image.executable
            })
    }

    pub(super) fn clean_idle_for_static_baseline(&self) -> bool {
        self.update_facts().evaluate() == UpdateReadiness::Ready && !self.mutation_busy()
    }

    fn update_facts(&self) -> ReadinessFacts {
        let status = self.persistence_status();
        let recovery =
            status.recovery_required
                || !self.verify_persistence_owner()
                || !self.storage.update_journals_clear()
                || !self.storage.update_restore_debt_clear(
                    &self.paths,
                    self.is_staging(),
                    self.engine.update_restore_memory_clear(),
                )
                || !self.storage.update_marker_matches(self.update_control.marker.as_ref())
                || !self.verify_staging_paths()
                || self.paths.media_root().is_some_and(|root| crate::storage::validate_root(root).is_err())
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

// Deliberately fail closed when App is absent or mutably borrowed by an
// AppKit callback. The bridge invokes these only on the main thread.
pub(crate) fn update_readiness() -> UpdateReadiness {
    super::with(|app| app.update_control.readiness(app.update_facts())).unwrap_or(UpdateReadiness::Busy)
}

pub(crate) fn production_update_source() -> Option<crate::update_identity::ProductionImage> {
    super::with(|app| app.production_source()).flatten()
}

pub(crate) fn reserve_update(identity: UpdateIdentity) -> Result<UpdateReservation, UpdateReadiness> {
    super::with(|app| {
        let facts = app.update_facts();
        let token = app.update_control.reserve(facts)?;
        app.direct_assignment.invalidate();
        app.hide_display_inventory();
        let marker = match app.make_install_marker(token, identity) {
            Ok(marker) => marker,
            Err(error) => {
                app.update_control.release(token);
                app.refresh_display_inventory(false);
                app.sync_after_session_return();
                app.refresh_rules();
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
                app.refresh_display_inventory(false);
                app.sync_after_session_return();
                app.refresh_rules();
            }
            return Err(UpdateReadiness::Recovery);
        }
        app.update_control.marker = Some(marker);
        if !app.storage.update_marker_matches(Some(&marker)) || !app.verify_install_bundle() {
            app.enter_persistence_recovery();
            return Err(UpdateReadiness::Recovery);
        }
        // Drop queued deadlines/waits, not the persisted cursor. No missed
        // tick is replayed after cancel. Passive playback and privacy remain.
        app.rotation.stop();
        app.engine.clear_static_baseline_plan();
        app.stop_reference_checks();
        app.engine.invalidate_live_authority();
        // The shared observer and renderer are now retired. Do not retain
        // geometry polling or an App Nap assertion while the hold is active.
        app.refresh_power();
        // Recheck the same process latch and durable boundary after the hold
        // is established, before the driver receives a token. If anything
        // changed, retain the exact marker; do not authorize or clean debt.
        if marker.production.is_some()
            && (!app.verify_install_bundle() || !app.update_control.ready(token, app.update_facts()))
        {
            app.enter_persistence_recovery();
            return Err(UpdateReadiness::Recovery);
        }
        app.sync_menu();
        crate::ui::changed();
        Ok(token)
    })
    .unwrap_or(Err(UpdateReadiness::Busy))
}

pub(crate) fn update_reservation_ready(token: UpdateReservation, retry: bool) -> bool {
    super::with(|app| {
        app.update_control.marker.is_some_and(|marker| {
            if app.is_staging() {
                true
            } else {
                marker.production_phase()
                    == Some(if retry {
                        ProductionInstallPhase::LateEligibilityObserved
                    } else {
                        ProductionInstallPhase::InitialConsentHeld
                    })
            }
        }) && app.verify_install_bundle()
            && app.update_control.ready(token, app.update_facts())
    })
    .unwrap_or(false)
}

/// Narrow authority only for the exact live production reservation. The driver
/// correlates the current generation before calling; a reopened hold is inert.
pub(crate) fn refuse_update_final(token: UpdateReservation) {
    let _ = super::with(|app| app.refuse_production_phase(token));
}

/// Live production records an attempt, then observed eligibility, before
/// the final native reply. Neither checkpoint establishes reply delivery.
/// Isolated schema-2 staging retains its separate proven fixture protocol.
pub(crate) fn authorize_update_final(token: UpdateReservation) -> bool {
    super::with(|app| {
        if !app.verify_install_bundle() || !app.update_control.ready(token, app.update_facts()) {
            app.refuse_production_phase(token);
            return false;
        }
        let Some(expected) = app.update_control.marker else { return false };
        if !app.is_staging() {
            let Some(attempt) = expected.advanced_production(ProductionInstallPhase::LateAttempted) else {
                app.refuse_production_phase(token);
                return false;
            };
            if !app.commit_production_phase(&expected, &attempt)
                || !app.verify_install_bundle()
                || !app.update_control.ready(token, app.update_facts())
            {
                app.refuse_production_phase(token);
                return false;
            }
            let Some(observed) = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved) else {
                app.refuse_production_phase(token);
                return false;
            };
            if !app.commit_production_phase(&attempt, &observed)
                || !app.verify_install_bundle()
                || !app.update_control.ready(token, app.update_facts())
            {
                app.refuse_production_phase(token);
                return false;
            }
            return true;
        }
        let Some(next) = expected.authorized() else { return false };
        if let Err(error) = app.storage.transition_update_marker(&expected, &next) {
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

/// Product startup never clears a reopened marker. Current verified evidence
/// is review-only; even exact matches stay inert until explicit local review.
pub fn review_production_install() -> std::io::Result<()> {
    let invalid = || std::io::Error::other(RECOVERY_REVIEW_FAILED);
    super::with(|app| {
        if app.is_staging() {
            return Err(invalid());
        }
        if app.update_control.marker.is_none() {
            return if app.update_install_reserved() { Err(invalid()) } else { Ok(()) };
        }
        app.verified_production_recovery_candidate()?;
        Err(std::io::Error::other("The exact installed target matches the reservation; owner recovery review is required. Changes remain disabled."))
    })
    .ok_or_else(invalid)?
}

/// Cheap display projection only; it neither hashes the image nor authorizes
/// recovery. The explicit local Settings action revalidates every fact.
pub(crate) fn production_recovery_review_availability() -> RecoveryReviewAvailability {
    super::with(|app| {
        if !app.update_recovery_held() {
            RecoveryReviewAvailability::Hidden
        } else if app.update_control.review == RecoveryReviewState::Released {
            RecoveryReviewAvailability::Released
        } else if app.update_control.review == RecoveryReviewState::Idle
            && app
                .update_control
                .marker
                .as_ref()
                .is_some_and(|marker| app.update_control.matches_recovery_marker(marker))
        {
            RecoveryReviewAvailability::Review
        } else {
            RecoveryReviewAvailability::Held
        }
    })
    .unwrap_or(RecoveryReviewAvailability::Hidden)
}

pub(crate) fn begin_production_recovery_review() -> std::io::Result<RecoveryReviewTicket> {
    let invalid = || std::io::Error::other(RECOVERY_REVIEW_FAILED);
    super::with(|app| {
        if app.update_control.review != RecoveryReviewState::Idle {
            return Err(invalid());
        }
        let marker = app.verified_production_recovery_candidate()?;
        let ticket = app.update_control.begin_review(&marker).ok_or_else(invalid)?;
        crate::ui::changed();
        Ok(ticket)
    })
    .ok_or_else(invalid)?
}

pub(crate) fn cancel_production_recovery_review(ticket: RecoveryReviewTicket) {
    let _ = super::with(|app| {
        app.update_control.cancel_review(&ticket);
        crate::ui::changed();
    });
    drop(ticket);
}

/// Called only by the affirmative response of the local owner-review sheet.
/// This consumes the exact ticket, not a caller-provided permission flag.
/// The process stays inert even after verified deletion; ordinary manual
/// quit/reopen is the only way to resume the application.
pub(crate) fn confirm_production_recovery_review(ticket: RecoveryReviewTicket) -> std::io::Result<()> {
    let invalid = || std::io::Error::other(RECOVERY_REVIEW_FAILED);
    super::with(|app| {
        if !app.update_control.take_confirmed_review(&ticket) {
            return Err(invalid());
        }
        let result = (|| {
            if app.verified_production_recovery_candidate()? != *ticket.marker {
                return Err(invalid());
            }
            let expected = *ticket.marker;
            let approval = OwnerReviewedRecovery { marker: ticket.marker };
            app.storage.clear_owner_reviewed_production(approval).map_err(|_| invalid())?;
            if !app.storage.update_marker_matches(None) || !app.update_control.mark_review_released(&expected) {
                return Err(invalid());
            }
            // Active, marker and reopened remain retained. Even after an owner
            // approved exact removal, this process never resumes effects.
            Ok(())
        })();
        app.sync_menu();
        crate::ui::changed();
        result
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
        if !marker.cancellation_phase()
            || !app.verify_install_bundle()
            || (!app.is_staging() && !app.update_control.ready(token, app.update_facts()))
        {
            return false;
        }
        if app.storage.clear_update_marker(&marker).is_err()
            || (!app.is_staging() && !app.storage.update_marker_matches(None))
        {
            app.enter_persistence_recovery();
            return false;
        }
        if !app.update_control.release(token) {
            return false;
        }
        app.refresh_display_inventory(false);
        if !app.stopped && !app.storage_busy() {
            app.sync_after_session_return();
            // Re-evaluate the latest power/session signals after the exact
            // release rather than replaying the old rendering verdict.
            app.refresh_rules();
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
    fn ordinary_shutdown_effects_never_run_during_current_or_reopened_reservation() {
        let mut control = UpdateControl::default();
        assert!(ordinary_shutdown_effects_allowed(false, control.active()));
        assert!(!ordinary_shutdown_effects_allowed(true, control.active()));
        let token = control.reserve(ReadinessFacts::default()).unwrap();
        assert!(!ordinary_shutdown_effects_allowed(false, control.active()));
        assert!(!ordinary_shutdown_effects_allowed(true, control.active()));
        assert!(control.release(token));
        assert!(ordinary_shutdown_effects_allowed(false, control.active()));
        let marker = InstallMarker::new(Uuid::from_u128(1), Uuid::from_u128(2), 107, 108);
        let reopened = UpdateControl::reopened(Some(marker));
        assert!(reopened.active());
        assert!(!ordinary_shutdown_effects_allowed(false, reopened.active()));
        assert!(!ordinary_shutdown_effects_allowed(true, reopened.active()));
    }

    #[test]
    fn durable_restore_debt_blocks_reservation_and_later_recheck() {
        use crate::engine::restore_debt::RestoreDebtLatch;
        let gate = RestoreDebtLatch::default();
        let facts = |debt_clear| ReadinessFacts {
            recovery: !gate.permits_update(false, true, || Ok(debt_clear)),
            ..ReadinessFacts::default()
        };
        let mut update = UpdateControl::default();
        let token = update.reserve(facts(true)).unwrap();
        assert!(update.ready(token, facts(true)));
        assert!(!update.ready(token, facts(false)));
        assert_eq!(facts(true).evaluate(), UpdateReadiness::Recovery);
        let held = RestoreDebtLatch::default();
        let debt =
            ReadinessFacts { recovery: !held.permits_update(false, true, || Ok(false)), ..ReadinessFacts::default() };
        let mut next = UpdateControl::default();
        assert_eq!(next.reserve(debt), Err(UpdateReadiness::Recovery));
    }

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
    fn live_render_work_stays_held_until_exact_current_reservation_release_and_storage_ready() {
        let facts = ReadinessFacts::default();
        let mut state = UpdateControl::default();
        assert!(!live_render_held(false, state.active()));
        assert!(live_render_held(true, state.active()));
        let first = state.reserve(facts).unwrap();
        assert!(live_render_held(false, state.active()));
        assert!(live_render_held(true, state.active()));
        assert!(!state.release(UpdateReservation(Uuid::new_v4())));
        assert!(live_render_held(false, state.active()));
        assert!(state.release(first));
        assert!(!live_render_held(false, state.active()));
        assert!(live_render_held(true, state.active()));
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

#[cfg(test)]
#[path = "production_marker_stress.rs"]
mod production_marker_stress;
