//! Storage migration is a copy/verify/manifest transaction. The old paths stay
//! live and authoritative until commit; a committed or ambiguous manifest is
//! never overwritten by the old in-memory library during shutdown.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use proto::{ErrorCode, Request, Response, ResponseBody};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{App, Event, ok, post};
use crate::control::{CommitFailure, ControlLock, commit_manifest};
use crate::model::{Library, MediaRoot};
use crate::platform::cancel_timer;
use crate::storage::{self, MigrationPlan, StagedMigration, StorageError};

const PLAN_LIFETIME: Duration = Duration::from_mins(10);
const BUSY: &str = "Wait for imports, downloads, conversion, and previews to finish before moving storage.";
const FROZEN: &str = "Storage migration is in progress or requires restarting LiveWall.";
const STALE: &str = "The storage plan expired or the library changed. Review a new plan.";
const RECOVERY: &str = "Storage commit could not be fully synchronized. Close and reopen LiveWall; both media directories have been retained.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    #[default]
    Idle,
    Planning,
    Ready,
    Copying,
    Cancelled,
    Failed,
    RestartRequired,
    RecoveryRequired,
}

impl Phase {
    fn blocked(self) -> bool {
        matches!(self, Self::Copying | Self::RestartRequired | Self::RecoveryRequired)
    }
}

#[derive(Default)]
struct Progress {
    files: AtomicU64,
    bytes: AtomicU64,
}

struct Ready {
    plan: MigrationPlan,
    signature: [u8; 32],
    expires: Instant,
}

struct Running {
    id: Uuid,
    signature: [u8; 32],
    cancel: Arc<AtomicBool>,
    progress: Arc<Progress>,
}

pub(super) struct StorageControl {
    control: Option<Arc<ControlLock>>,
    owner: Uuid,
    phase: Phase,
    restore_debt: crate::engine::restore_debt::RestoreDebtLatch,
    planning: Option<Uuid>,
    ready: Option<Ready>,
    job: Option<Running>,
    report: Option<Value>,
    committed_root: Option<MediaRoot>,
    error: Option<String>,
    files_total: u64,
    bytes_total: u64,
}

impl StorageControl {
    pub(super) fn new(control: Option<Arc<ControlLock>>, owner: Uuid) -> Self {
        Self {
            control,
            owner,
            phase: Phase::Idle,
            restore_debt: crate::engine::restore_debt::RestoreDebtLatch::default(),
            planning: None,
            ready: None,
            job: None,
            report: None,
            committed_root: None,
            error: None,
            files_total: 0,
            bytes_total: 0,
        }
    }

    pub(super) fn verify_owner(&self, root: &std::path::Path) -> std::io::Result<()> {
        if let Some(lock) = &self.control {
            lock.verify()?;
            if lock.root() != root {
                return Err(std::io::Error::other("control root does not match owner lock"));
            }
        } else if !cfg!(feature = "test-support") {
            return Err(std::io::Error::other("control owner lock is missing"));
        }
        Ok(())
    }

    pub(super) fn load_settings(
        &self,
        path: &std::path::Path,
        read_only: bool,
    ) -> (crate::model::Settings, Option<crate::store::Warning>) {
        if let Some(lock) = &self.control { lock.load_settings(path, read_only) } else { crate::store::load(path) }
    }

    pub(super) fn conversion_owner(&self) -> Option<(Arc<ControlLock>, Uuid)> {
        self.control.as_ref().map(|lock| (Arc::clone(lock), self.owner))
    }

    pub(super) fn commit_owned_checked<T: Serialize>(
        &self,
        path: &std::path::Path,
        value: &T,
        extra: impl Fn() -> std::io::Result<()>,
    ) -> Result<(), CommitFailure> {
        if let Some(lock) = &self.control {
            lock.commit_checked(path, value, extra)
        } else {
            extra().map_err(|cause| CommitFailure { cause, replaced: false })?;
            commit_manifest(path, value)
        }
    }

    pub(super) fn freeze_recovery(&mut self, reason: &str) {
        self.cancel_on_shutdown();
        self.fail(Phase::RecoveryRequired, reason);
    }

    pub(super) fn recovery_required(&self) -> bool {
        self.phase == Phase::RecoveryRequired
    }

    pub(super) fn blocked(&self) -> bool {
        self.phase.blocked()
    }

    pub(super) fn update_storage_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Cancelled | Phase::Failed)
            && self.job.is_none()
            && self.planning.is_none()
            && self.ready.is_none()
    }

    #[cfg(feature = "staging-support")]
    pub(super) fn staging_marker(
        &self,
        generation: Uuid,
        identity: crate::control::UpdateIdentity,
        staging: crate::control::StagingBinding,
    ) -> std::io::Result<crate::control::InstallMarker> {
        Ok(crate::control::InstallMarker::with_staging(
            self.owner,
            generation,
            identity,
            staging,
            self.update_documents()?,
        ))
    }

    pub(super) fn production_binding(
        &self,
        image: &crate::update_identity::ProductionImage,
    ) -> std::io::Result<crate::control::ProductionBinding> {
        self.control
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Missing update owner lock."))?
            .production_binding(image)
    }

    pub(super) fn production_marker(
        &self,
        generation: Uuid,
        identity: crate::control::UpdateIdentity,
        binding: crate::control::ProductionBinding,
    ) -> std::io::Result<crate::control::InstallMarker> {
        Ok(crate::control::InstallMarker::with_production(
            self.owner,
            generation,
            identity,
            binding,
            self.update_documents()?,
        ))
    }

    pub(super) fn verify_production_recovery_candidate(
        &self,
        expected: &crate::control::InstallMarker,
    ) -> std::io::Result<()> {
        self.control
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Missing update owner lock."))?
            .verify_production_recovery_candidate(expected, &self.restore_debt)
    }

    pub(super) fn clear_owner_reviewed_production(
        &self,
        approval: super::OwnerReviewedRecovery,
    ) -> std::io::Result<()> {
        self.control
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Missing update owner lock."))?
            .clear_owner_reviewed_production(approval, &self.restore_debt)
    }

    pub(super) fn update_documents(&self) -> std::io::Result<crate::control::UpdateDocuments> {
        self.control.as_ref().ok_or_else(|| std::io::Error::other("Missing update owner lock."))?.update_documents()
    }

    pub(super) fn transition_update_marker(
        &self,
        expected: &crate::control::InstallMarker,
        next: &crate::control::InstallMarker,
    ) -> Result<(), CommitFailure> {
        self.control
            .as_ref()
            .ok_or_else(|| CommitFailure {
                cause: std::io::Error::other("Missing update owner lock."),
                replaced: false,
            })?
            .transition_install_marker(expected, next, &self.restore_debt)
    }

    #[cfg(feature = "staging-support")]
    pub(super) fn update_owner(&self) -> Uuid {
        self.owner
    }

    pub(super) fn record_update_marker(&self, marker: &crate::control::InstallMarker) -> Result<(), CommitFailure> {
        let control = self.control.as_ref().ok_or_else(|| CommitFailure {
            cause: std::io::Error::other("Missing update owner lock."),
            replaced: false,
        })?;
        control.record_install_marker(marker, &self.restore_debt)
    }

    pub(super) fn update_marker_matches(&self, expected: Option<&crate::control::InstallMarker>) -> bool {
        self.control
            .as_ref()
            .is_some_and(|control| control.install_marker().is_ok_and(|value| value.as_ref() == expected))
    }

    #[cfg(feature = "staging-support")]
    pub(super) fn clear_staging_target(
        &self,
        expected: &crate::control::InstallMarker,
        profile: &crate::staging::VerifiedProfile,
    ) -> std::io::Result<()> {
        self.control
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Missing update owner lock."))?
            .clear_staging_target(expected, profile)
    }

    pub(super) fn clear_update_marker(&self, expected: &crate::control::InstallMarker) -> std::io::Result<()> {
        self.control
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Missing update owner lock."))?
            .clear_install_marker(expected, &self.restore_debt)
    }

    pub(super) fn update_restore_debt_clear(
        &self,
        paths: &crate::paths::Paths,
        staging: bool,
        memory_clear: bool,
    ) -> bool {
        self.restore_debt.permits_update(staging, memory_clear, || {
            let control = self.control.as_ref().ok_or_else(|| std::io::Error::other("Missing desktop owner lock."))?;
            crate::engine::artifacts::update_restore_debt_clear(control, paths, self.owner)
        })
    }

    pub(super) fn update_journals_clear(&self) -> bool {
        self.control.as_ref().is_some_and(|control| {
            control.media_journal::<Value>().is_ok_and(|journal| journal.is_none())
                && control.privacy_journal::<Value>().is_ok_and(|journal| journal.is_none())
                && control.load_static::<Value>().is_ok_and(|journal| journal.is_none())
        })
    }

    pub(super) fn cancel_on_shutdown(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }

    fn fail(&mut self, phase: Phase, message: impl Into<String>) {
        self.phase = phase;
        self.error = Some(message.into());
        self.ready = None;
        self.planning = None;
        self.job = None;
    }
}

fn signature(library: &Library) -> Result<[u8; 32], Response> {
    serde_json::to_vec(library)
        .map(|bytes| Sha256::digest(&bytes).into())
        .map_err(|_| Response::err(ErrorCode::Internal, "Cannot verify the library manifest."))
}

fn response_error(response: &Response) -> String {
    match &response.body {
        ResponseBody::Err(error) => error.message.clone(),
        ResponseBody::Ok { .. } => "Storage migration failed.".into(),
    }
}

fn commit_preflight(owned: bool, signature_matches: bool) -> Result<(), Phase> {
    if !owned {
        return Err(Phase::RecoveryRequired);
    }
    if !signature_matches {
        return Err(Phase::Failed);
    }
    Ok(())
}

fn valid_plan(signature: [u8; 32], expected: [u8; 32], now: Instant, expires: Instant) -> bool {
    signature == expected && now < expires
}

pub(super) fn request_allowed(request: &Request) -> bool {
    matches!(
        request,
        Request::StorageGet
            | Request::PersistenceGet
            | Request::PersistenceRetry
            | Request::StorageCancel { .. }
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
    pub fn storage_busy(&self) -> bool {
        self.storage.blocked() || self.persistence.recovery_required()
    }

    pub(super) fn storage_guard(&self) -> Option<Response> {
        if !self.verify_persistence_owner() {
            return Some(Response::err(ErrorCode::Internal, super::persistence::RECOVERY_REQUIRED));
        }
        self.update_mutation_guard().or_else(|| self.storage_busy().then(|| Response::err(ErrorCode::Busy, FROZEN)))
    }

    fn private_storage_locked(&self) -> bool {
        !self.unlocked && self.library.items.iter().any(|item| self.library.is_private(item))
    }

    fn storage_jobs_idle(&self) -> bool {
        self.pending_imports == 0
            && self.pending_property_copies == 0
            && self.pending_tool_installs == 0
            && self.reference_jobs_idle()
            && self.preparing_downloads == 0
            && self.rotating.is_empty()
            && self.pending_thumbnails.borrow().is_empty()
            && self.optimize.is_idle()
            && self.downloads.is_idle()
            && self.workshop.is_idle()
            && self.engine.storage_idle()
    }

    pub fn storage_status(&self) -> Response {
        let progress = self.storage.job.as_ref().map(|job| {
            json!({
                "files":job.progress.files.load(Ordering::Acquire), "bytes":job.progress.bytes.load(Ordering::Acquire),
                "files-total":self.storage.files_total, "bytes-total":self.storage.bytes_total,
            })
        });
        let media = self.storage.committed_root.as_ref().or(self.library.media_root.as_ref());
        let cancel_id = self
            .storage
            .job
            .as_ref()
            .map(|job| job.id)
            .or_else(|| self.storage.ready.as_ref().map(|ready| ready.plan.id()));
        let private = self.private_storage_locked();
        ok(&json!({"phase":self.storage.phase,"media-root":media,
            "control-root":self.paths.control_dir(), "media-base": self.storage.committed_root.as_ref().map_or_else(||self.paths.media_base().to_string_lossy().into_owned(), |root|root.path.clone()),
            "plan":if private {None} else {self.storage.report.as_ref()}, "progress":if private {None}else{progress},
            "cancel-id":cancel_id,"media-jobs-idle":self.storage_jobs_idle(),"error":if private&&self.storage.error.is_some(){Some("Storage operation is unavailable while private folders are locked.")}else{self.storage.error.as_deref()},"restart-required":matches!(self.storage.phase,Phase::RestartRequired|Phase::RecoveryRequired),
        }))
    }

    pub(super) fn start_storage_plan(&mut self, parent: String, reply: oneshot::Sender<Response>) {
        let outcome = self.prepare_storage_plan(parent, reply);
        if let Err((response, reply)) = outcome {
            let _ = reply.send(response);
        }
    }

    fn prepare_storage_plan(
        &mut self,
        parent: String,
        reply: oneshot::Sender<Response>,
    ) -> Result<(), (Response, oneshot::Sender<Response>)> {
        let fail = |response, reply| Err((response, reply));
        if self.storage.control.is_none() {
            return fail(Response::err(ErrorCode::Internal, "Storage owner lock is unavailable."), reply);
        }
        if self.mutation_busy() || self.storage.phase == Phase::Planning || !self.storage_jobs_idle() {
            return fail(Response::err(ErrorCode::Busy, BUSY), reply);
        }
        if self.private_storage_locked() {
            return fail(Response::err(ErrorCode::Locked, "Unlock private folders before moving the library."), reply);
        }
        let signature = match signature(&self.library) {
            Ok(signature) => signature,
            Err(error) => return fail(error, reply),
        };
        let request = Uuid::new_v4();
        let paths = self.paths.clone();
        let library = self.library.clone();
        let owner = self.storage.owner;
        self.storage.phase = Phase::Planning;
        self.storage.planning = Some(request);
        self.storage.ready = None;
        self.storage.report = None;
        self.storage.error = None;
        crate::ui::changed();
        self.handle.spawn(async move {
            let outcome =
                tokio::task::spawn_blocking(move || storage::plan(&paths, &library, &PathBuf::from(parent), owner))
                    .await;
            post(Event::StoragePlanReady { request, signature, outcome: outcome.ok(), reply });
        });
        Ok(())
    }

    pub(super) fn finish_storage_plan(
        &mut self,
        request: Uuid,
        expected: [u8; 32],
        outcome: Option<Result<MigrationPlan, StorageError>>,
        reply: oneshot::Sender<Response>,
    ) {
        if self.storage.planning != Some(request) {
            let _ = reply.send(Response::err(ErrorCode::Invalid, STALE));
            return;
        }
        self.storage.planning = None;
        let result = match outcome {
            Some(Ok(plan))
                if !self.private_storage_locked() && signature(&self.library).is_ok_and(|value| value == expected) =>
            {
                let report = plan.report();
                let response = ok(&report);
                self.storage.files_total = report.files;
                self.storage.bytes_total = report.bytes;
                self.storage.report = serde_json::to_value(report).ok();
                self.storage.ready = Some(Ready { plan, signature: expected, expires: Instant::now() + PLAN_LIFETIME });
                self.storage.phase = Phase::Ready;
                response
            }
            Some(Ok(_)) => Response::err(ErrorCode::Invalid, STALE),
            Some(Err(error)) => error.response(),
            None => Response::err(ErrorCode::Internal, "Storage planning was interrupted."),
        };
        if matches!(result.body, ResponseBody::Err(_)) {
            self.storage.fail(Phase::Failed, response_error(&result));
        }
        crate::ui::changed();
        let _ = reply.send(result);
    }

    pub(super) fn begin_storage_migration(&mut self, token: &str, consent: bool) -> Response {
        if !consent {
            return Response::err(ErrorCode::ConsentRequired, "Review the storage plan and confirm the move.");
        }
        let Ok(id) = Uuid::parse_str(token) else { return Response::err(ErrorCode::Invalid, STALE) };
        if self.mutation_busy() || !self.storage_jobs_idle() {
            return Response::err(ErrorCode::Busy, BUSY);
        }
        if self.private_storage_locked() {
            return Response::err(ErrorCode::Locked, "Unlock private folders before moving the library.");
        }
        let Some(ready) = self.storage.ready.as_ref() else { return Response::err(ErrorCode::Invalid, STALE) };
        let Ok(current) = signature(&self.library) else {
            return Response::err(ErrorCode::Internal, "Cannot verify the library manifest.");
        };
        if ready.plan.id() != id || !valid_plan(current, ready.signature, Instant::now(), ready.expires) {
            return Response::err(ErrorCode::Invalid, STALE);
        }
        let Some(control) = self.storage.control.as_ref() else {
            return Response::err(ErrorCode::Internal, "Storage owner lock is unavailable.");
        };
        if control.verify().is_err() {
            self.storage
                .fail(Phase::RecoveryRequired, "LiveWall storage owner lock was replaced. Close and reopen LiveWall.");
            self.hide_display_inventory();
            self.rotation.stop();
            self.stop_reference_checks();
            let _ = self.engine.quiesce_storage();
            self.nap.end();
            crate::ui::changed();
            return Response::err(ErrorCode::Internal, "LiveWall storage owner lock was replaced.");
        }
        // Flush the old authoritative manifest with explicit error handling.
        if !self.persist_library_checked() {
            return Response::err(ErrorCode::Internal, "Cannot save the current library; no migration started.");
        }
        // No new live target/native observation during storage quiescence.
        self.hide_display_inventory();
        if !self.engine.quiesce_storage() {
            self.refresh_display_inventory(false);
            self.sync_after_session_return();
            return Response::err(ErrorCode::Busy, BUSY);
        }
        cancel_timer(self.save_timer.take());
        cancel_timer(self.geometry_timer.take());
        self.rotation.stop();
        self.stop_reference_checks();
        self.nap.end();
        // Quiesce succeeded: block all changing routes and prevent pending UI
        // callbacks from opening new media while the worker copies the snapshot.
        let Some(ready) = self.storage.ready.take() else { return Response::err(ErrorCode::Invalid, STALE) };
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        self.storage.job = Some(Running {
            id,
            signature: ready.signature,
            cancel: Arc::clone(&cancel),
            progress: Arc::clone(&progress),
        });
        self.storage.phase = Phase::Copying;
        self.storage.error = None;
        crate::ui::changed();
        self.handle.spawn(async move {
            let notification = Mutex::new(Instant::now());
            let result = tokio::task::spawn_blocking(move || {
                storage::stage(ready.plan, &cancel, move |files, bytes| {
                    progress.files.store(files, Ordering::Release);
                    progress.bytes.store(bytes, Ordering::Release);
                    if let Ok(mut last) = notification.lock()
                        && last.elapsed() >= Duration::from_millis(500)
                    {
                        *last = Instant::now();
                        post(Event::StorageProgress { id });
                    }
                })
            })
            .await;
            post(Event::StorageMigrationDone { id, outcome: result.ok() });
        });
        ok(&json!({"id":id,"phase":"copying"}))
    }

    pub(super) fn cancel_storage(&mut self, token: &str) -> Response {
        let Ok(id) = Uuid::parse_str(token) else { return Response::err(ErrorCode::Invalid, STALE) };
        if self.storage.ready.as_ref().is_some_and(|ready| ready.plan.id() == id) {
            self.storage.ready = None;
            self.storage.phase = Phase::Cancelled;
            self.storage.error = None;
            crate::ui::changed();
            return ok(&json!({"phase":"cancelled"}));
        }
        if let Some(job) = self.storage.job.as_ref().filter(|job| job.id == id) {
            job.cancel.store(true, Ordering::Release);
            crate::ui::changed();
            return ok(&json!({"phase":"copying","cancelling":true}));
        }
        Response::err(ErrorCode::Invalid, "No matching cancellable storage plan.")
    }

    pub(super) fn storage_relocked(&mut self) {
        if self.private_storage_locked() {
            self.storage.cancel_on_shutdown();
            if self.storage.phase == Phase::Ready || self.storage.phase == Phase::Planning {
                self.storage.fail(Phase::Cancelled, "Storage plan closed because private folders locked.");
                self.storage.report = None;
            }
            if self.storage_busy() {
                self.engine.restore_desktop();
            }
        }
    }

    pub(super) fn storage_progress(&self, id: Uuid) {
        if self.storage.job.as_ref().is_some_and(|job| job.id == id) {
            crate::ui::changed();
        }
    }

    pub(super) fn finish_storage_migration(
        &mut self,
        id: Uuid,
        outcome: Option<Result<StagedMigration, StorageError>>,
    ) {
        if self.storage.job.as_ref().is_none_or(|job| job.id != id) {
            return;
        }
        let Some(job) = self.storage.job.take() else { return };
        let cancelled = job.cancel.load(Ordering::Acquire);
        if cancelled || self.private_storage_locked() {
            self.storage.fail(Phase::Cancelled, "Storage migration cancelled; the original library was retained.");
            self.resume_storage();
            return;
        }
        let staged = match outcome {
            Some(Ok(staged)) => staged,
            Some(Err(error)) => {
                self.storage.fail(Phase::Failed, response_error(&error.response()));
                self.resume_storage();
                return;
            }
            None => {
                self.storage.fail(Phase::Failed, "Storage copying was interrupted; the original library was retained.");
                self.resume_storage();
                return;
            }
        };
        let owned = self.storage.control.as_ref().is_some_and(|lock| lock.verify().is_ok());
        let same = signature(&self.library).is_ok_and(|value| value == job.signature);
        if let Err(phase) = commit_preflight(owned, same) {
            if phase == Phase::RecoveryRequired {
                self.storage.fail(phase, "LiveWall storage owner lock was replaced. Close and reopen LiveWall.");
                crate::ui::changed();
            } else {
                self.storage.fail(phase, STALE);
                self.resume_storage();
            }
            return;
        }
        // Preserve the exact Ready staging proof until this serialized commit
        // decision: revalidate source and destination stamps after the queued
        // event and immediately before the durable manifest replacement.
        let next = match staged.apply_to(&self.library) {
            Ok(next) => next,
            Err(error) => {
                self.storage.fail(Phase::Failed, response_error(&error.response()));
                self.resume_storage();
                return;
            }
        };
        if next
            .media_root
            .as_ref()
            .is_none_or(|root| root.owner != self.storage.owner || storage::validate_root(root).is_err())
        {
            self.storage
                .fail(Phase::Failed, "The ready media root could not be verified; the original library was retained.");
            self.resume_storage();
            return;
        }
        if self.storage.control.as_ref().is_none_or(|lock| lock.verify().is_err()) {
            self.storage
                .fail(Phase::RecoveryRequired, "LiveWall storage owner lock was replaced. Close and reopen LiveWall.");
            crate::ui::changed();
            return;
        }
        match self.commit_candidate(&next) {
            Ok(()) => {
                self.storage.committed_root.clone_from(&next.media_root);
                self.storage.phase = Phase::RestartRequired;
                self.storage.error = None;
                // The old App Paths and in-memory view stay read-only until
                // exit. Never combine them with the new manifest or save them.
            }
            Err(error) if error.replaced => {
                tracing::warn!(%error.cause,"storage manifest rename could not be durably synchronized");
                self.storage.fail(Phase::RecoveryRequired, RECOVERY);
            }
            Err(error) => {
                tracing::warn!(%error.cause,"storage manifest commit failed before replacement");
                self.storage
                    .fail(Phase::Failed, "Cannot save the new library. Original and copied media are retained.");
                self.resume_storage();
                return;
            }
        }
        crate::ui::changed();
    }

    fn resume_storage(&mut self) {
        if self.storage.control.as_ref().is_none_or(|lock| lock.verify().is_err())
            || self.paths.media_root().is_some_and(|root| storage::validate_root(root).is_err())
        {
            self.storage.fail(
                Phase::RecoveryRequired,
                "Configured storage is unavailable or its owner changed. Close and reopen LiveWall.",
            );
            crate::ui::changed();
            return;
        }
        if !self.stopped && !self.storage_busy() {
            self.refresh_display_inventory(false);
            self.sync_after_session_return();
            self.refresh_rules();
            self.restart_rotation();
        }
        crate::ui::changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_plan_token_fails_after_manifest_edit_or_expiry() {
        let mut library = Library::default();
        let before = signature(&library).unwrap();
        let now = Instant::now();
        assert!(valid_plan(before, before, now, now + PLAN_LIFETIME));
        library.create_folder("Changed".into());
        assert!(!valid_plan(signature(&library).unwrap(), before, now, now + PLAN_LIFETIME));
        assert!(!valid_plan(before, before, now + PLAN_LIFETIME, now + PLAN_LIFETIME));
    }

    #[test]
    fn replaced_control_identity_requires_recovery_before_any_resume() {
        assert_eq!(commit_preflight(false, true), Err(Phase::RecoveryRequired));
        assert_eq!(commit_preflight(false, false), Err(Phase::RecoveryRequired));
        assert_eq!(commit_preflight(true, false), Err(Phase::Failed));
        assert_eq!(commit_preflight(true, true), Ok(()));
    }

    #[test]
    fn committed_or_ambiguous_migration_cannot_resume_mutating_routes() {
        assert!(Phase::Copying.blocked());
        assert!(Phase::RestartRequired.blocked());
        assert!(Phase::RecoveryRequired.blocked());
        assert!(!Phase::Ready.blocked());
        assert!(request_allowed(&Request::StorageGet));
        assert!(request_allowed(&Request::Quit));
        assert!(!request_allowed(&Request::LibraryRemove { ids: vec![] }));
        assert!(!request_allowed(&Request::LibraryAdd { paths: vec![], folder: None }));
    }
}
