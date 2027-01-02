//! Durable authority and explicit unsaved/recovery state for App mutations.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io;
use std::path::Path;

use proto::{ErrorCode, Response, ResponseBody};
use serde::Serialize;

use super::{App, Event, ok, post};
use crate::control::CommitFailure;
use crate::model::Library;

pub(super) const UNSAVED: &str = "Changes could not be saved. Retry saving before closing LiveWall.";
pub(super) const RECOVERY_REQUIRED: &str =
    "It is not certain that the change was saved. Quit and reopen LiveWall. Your files are still there.";
pub(super) const PRIVACY_RECOVERY_REQUIRED: &str = "It is not certain that the wallpapers are hidden now. Quit and reopen LiveWall to finish. Your files are still there.";

#[derive(Clone, Copy)]
pub(super) enum Document {
    Library,
    Settings,
}

#[derive(Default)]
pub(super) struct Persistence {
    library_dirty: Cell<bool>,
    settings_dirty: Cell<bool>,
    recovery: Cell<bool>,
    privacy_recovery: Cell<bool>,
    epoch: Cell<u64>,
    library_failed: Cell<bool>,
    settings_failed: Cell<bool>,
    deferred_optimization: RefCell<HashSet<crate::model::ItemId>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct PersistenceStatus {
    pub library_dirty: bool,
    pub settings_dirty: bool,
    pub recovery_required: bool,
    pub error: Option<&'static str>,
}

impl Persistence {
    fn set_dirty(&self, document: Document, dirty: bool) {
        match document {
            Document::Library => {
                self.library_dirty.set(dirty);
                if !dirty {
                    self.library_failed.set(false);
                }
            }
            Document::Settings => {
                self.settings_dirty.set(dirty);
                if !dirty {
                    self.settings_failed.set(false);
                }
            }
        }
    }

    fn save_failed(&self, document: Document) {
        match document {
            Document::Library => self.library_failed.set(true),
            Document::Settings => self.settings_failed.set(true),
        }
        self.failure();
    }

    fn failure(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
    }

    pub(super) fn recovery_required(&self) -> bool {
        self.recovery.get()
    }

    pub(super) fn privacy_recovery_required(&self) -> bool {
        self.privacy_recovery.get()
    }

    pub(super) fn mark_privacy_recovery(&self) {
        self.privacy_recovery.set(true);
    }

    fn status(&self) -> PersistenceStatus {
        let library_dirty = self.library_dirty.get();
        let settings_dirty = self.settings_dirty.get();
        let recovery_required = self.recovery_required();
        PersistenceStatus {
            library_dirty,
            settings_dirty,
            recovery_required,
            error: if self.privacy_recovery_required() {
                Some(PRIVACY_RECOVERY_REQUIRED)
            } else if recovery_required {
                Some(RECOVERY_REQUIRED)
            } else if self.library_failed.get() || self.settings_failed.get() {
                Some(UNSAVED)
            } else {
                None
            },
        }
    }
}

impl App {
    pub fn persistence_status(&self) -> PersistenceStatus {
        let mut status = self.persistence.status();
        if self.storage.recovery_required() {
            status.recovery_required = true;
            status.error = Some(if self.persistence.privacy_recovery_required() {
                PRIVACY_RECOVERY_REQUIRED
            } else {
                RECOVERY_REQUIRED
            });
        }
        if status.error.is_none() {
            status.error = self.update_install_warning();
        }
        status
    }

    pub(crate) fn persistence_epoch(&self) -> u64 {
        self.persistence.epoch.get()
    }

    pub(crate) fn persistence_reply_since(&self, epoch: u64, response: Response) -> Response {
        if matches!(response.body, ResponseBody::Ok { .. }) && self.persistence_epoch() != epoch {
            return Response::err(ErrorCode::Internal, self.persistence_status().error.unwrap_or(UNSAVED));
        }
        response
    }

    pub(super) fn enter_persistence_recovery(&self) {
        if !self.persistence.recovery.replace(true) {
            self.hide_display_inventory();
            self.persistence.failure();
            post(Event::PersistenceRecovery);
            crate::ui::changed();
        }
    }

    pub(super) fn media_mutation_guard(&self) -> Option<Response> {
        self.storage_guard()
            .or_else(|| self.persistence.library_failed.get().then(|| Response::err(ErrorCode::Busy, UNSAVED)))
    }

    pub(super) fn verify_persistence_owner(&self) -> bool {
        if self.persistence.recovery_required() {
            return false;
        }
        if !self.verify_staging_paths() || self.storage.verify_owner(self.paths.control_dir()).is_err() {
            self.enter_persistence_recovery();
            return false;
        }
        true
    }

    // Called on the main queue once. The latch blocks writes immediately,
    // even if ownership was detected through an immutable save/read boundary.
    pub(super) fn freeze_persistence(&mut self) {
        self.storage.freeze_recovery(RECOVERY_REQUIRED);
        self.rotation.stop();
        self.stop_reference_checks();
        crate::platform::cancel_timer(self.save_timer.take());
        crate::platform::cancel_timer(self.geometry_timer.take());
        self.engine.freeze_for_recovery();
        self.nap.end();
        crate::ui::changed();
    }

    fn save_document<T: Serialize>(&self, document: Document, path: &Path, value: &T) -> Result<(), CommitFailure> {
        self.save_document_checked(document, path, value, || Ok(()))
    }

    fn save_document_checked<T: Serialize>(
        &self,
        document: Document,
        path: &Path,
        value: &T,
        extra: impl Fn() -> io::Result<()>,
    ) -> Result<(), CommitFailure> {
        if !self.verify_persistence_owner() {
            return Err(CommitFailure { cause: io::Error::other(RECOVERY_REQUIRED), replaced: false });
        }
        // Last authority boundary, including callers not using IPC/dispatch.
        if self.update_install_reserved() {
            return Err(CommitFailure {
                cause: io::Error::other(super::update_control::INSTALL_RESERVED),
                replaced: false,
            });
        }
        #[cfg(not(feature = "test-support"))]
        let _ = document;
        #[cfg(feature = "test-support")]
        let fault = test_fault(self.paths.control_dir(), document);
        #[cfg(feature = "test-support")]
        if fault == Some(Fault::Before) {
            return Err(CommitFailure { cause: io::Error::other("injected pre-rename save failure"), replaced: false });
        }
        let result = self.storage.commit_owned_checked(path, value, extra);
        if result.is_err() && self.storage.verify_owner(self.paths.control_dir()).is_err() {
            self.enter_persistence_recovery();
        }
        #[cfg(feature = "test-support")]
        if result.is_ok() && fault == Some(Fault::After) {
            return Err(CommitFailure { cause: io::Error::other("injected post-rename save failure"), replaced: true });
        }
        result
    }

    fn record_ordinary_save(&self, document: Document, result: Result<(), CommitFailure>) -> bool {
        let ok = result.is_ok();
        self.persistence.set_dirty(document, !ok);
        if let Err(error) = result {
            self.persistence.save_failed(document);
            tracing::warn!(%error.cause, "cannot durably save changes");
        }
        crate::ui::changed();
        ok
    }

    pub(super) fn persist_library_checked(&self) -> bool {
        self.direct_assignment.invalidate();
        #[cfg(feature = "staging-support")]
        if self.is_staging() && super::staging_guard::validate_library(&self.paths, &self.library).is_err() {
            self.persistence.set_dirty(Document::Library, true);
            self.persistence.save_failed(Document::Library);
            return false;
        }
        if self.mutation_busy() {
            self.persistence.set_dirty(Document::Library, true);
            self.persistence.save_failed(Document::Library);
            return false;
        }
        self.record_ordinary_save(
            Document::Library,
            self.save_document(Document::Library, &self.paths.library_file(), &self.library),
        )
    }

    pub(super) fn persist_settings_checked(&self) -> bool {
        #[cfg(feature = "staging-support")]
        if self.is_staging() && super::staging_guard::validate_settings(&self.settings).is_err() {
            self.persistence.set_dirty(Document::Settings, true);
            self.persistence.save_failed(Document::Settings);
            return false;
        }
        if self.mutation_busy() {
            self.persistence.set_dirty(Document::Settings, true);
            self.persistence.save_failed(Document::Settings);
            return false;
        }
        self.record_ordinary_save(
            Document::Settings,
            self.save_document(Document::Settings, &self.paths.settings_file(), &self.settings),
        )
    }

    pub(super) fn defer_import_optimization(&self, items: Vec<crate::model::ItemId>) {
        self.persistence.deferred_optimization.borrow_mut().extend(items);
    }

    pub(super) fn mark_library_pending(&self) {
        self.direct_assignment.invalidate();
        self.persistence.set_dirty(Document::Library, true);
    }

    // A proposed manifest is not live state until a verified durable commit.
    // Before-rename failure leaves memory and media untouched. On ambiguity
    // never allow the old manifest to overwrite the possibly committed one.
    pub(super) fn commit_candidate(&self, next: &Library) -> Result<(), CommitFailure> {
        self.commit_candidate_checked(next, || Ok(()))
    }
    pub(super) fn commit_candidate_checked(
        &self,
        next: &Library,
        extra: impl Fn() -> io::Result<()>,
    ) -> Result<(), CommitFailure> {
        self.direct_assignment.invalidate();
        #[cfg(feature = "staging-support")]
        if self.is_staging() {
            super::staging_guard::validate_library(&self.paths, next)
                .map_err(|cause| CommitFailure { cause, replaced: false })?;
        }
        let result = self.save_document_checked(Document::Library, &self.paths.library_file(), next, extra);
        match &result {
            Ok(()) => self.persistence.set_dirty(Document::Library, false),
            Err(error) => {
                self.persistence.failure();
                tracing::warn!(%error.cause, "cannot durably commit proposed library");
                if error.replaced {
                    self.enter_persistence_recovery();
                }
            }
        }
        crate::ui::changed();
        result
    }

    pub(super) fn retry_persistence(&mut self) -> Response {
        if let Some(error) = self.update_mutation_guard() {
            return error;
        }
        if self.persistence_status().recovery_required || !self.verify_persistence_owner() {
            return Response::err(ErrorCode::Busy, self.persistence_status().error.unwrap_or(RECOVERY_REQUIRED));
        }
        if self.storage_busy() {
            return Response::err(
                ErrorCode::Busy,
                "The library cannot be changed now. Wait until it has been moved, or quit and reopen LiveWall.",
            );
        }
        let status = self.persistence_status();
        let library = !status.library_dirty || self.persist_library_checked();
        let settings = !status.settings_dirty || self.persist_settings_checked();
        if library {
            crate::platform::cancel_timer(self.save_timer.take());
            let queued = std::mem::take(&mut *self.persistence.deferred_optimization.borrow_mut());
            if self.settings.optimize_on_import {
                for item in queued {
                    let _ = self.on_optimize_requested(item);
                }
            }
        }
        if library && settings {
            ok(&self.persistence_status())
        } else {
            Response::err(ErrorCode::Internal, self.persistence_status().error.unwrap_or(UNSAVED))
        }
    }
}

#[cfg(feature = "test-support")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    Before,
    After,
}

// Deliberately opt-in, test-support-only, fixed marker in an explicitly
// separate temporary control root. Never enable on the installed profile.
#[cfg(feature = "test-support")]
fn test_fault(base: &Path, document: Document) -> Option<Fault> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(feature = "staging-support")]
    if crate::staging_active() {
        return staging_fault(base, document);
    }

    if std::env::var("LIVEWALL_TEST_SAVE_FAULTS").ok().as_deref() != Some("1")
        || std::env::var_os("LIVEWALL_SOCKET").is_none()
        || std::env::var_os("LIVEWALL_DATA_DIR")
            .and_then(|path| std::path::PathBuf::from(path).canonicalize().ok())
            .as_deref()
            != Some(base)
        || !std::env::temp_dir().canonicalize().ok().is_some_and(|temp| base.starts_with(&temp) && base != temp)
    {
        return None;
    }
    let marker = base.join("test-save-fault");
    let meta = std::fs::symlink_metadata(&marker).ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 64 || meta.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let name = match document {
        Document::Library => "library",
        Document::Settings => "settings",
    };
    let value = std::fs::read_to_string(&marker).ok()?;
    let fault = if value.trim() == format!("{name}-before") {
        Fault::Before
    } else if value.trim() == format!("{name}-after") {
        Fault::After
    } else {
        return None;
    };
    std::fs::remove_file(marker).ok()?;
    Some(fault)
}

/// One-shot fault fixture only inside the sealed staging data root; no
/// ambient environment switch and no production profile access.
#[cfg(feature = "staging-support")]
fn staging_fault(base: &Path, document: Document) -> Option<Fault> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let profile = crate::staging::active_profile()?;
    profile.verify_paths().ok()?;
    if base != profile.data() {
        return None;
    }
    let path = base.join("staging-save-fault");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.len() > 64
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o600
    {
        return None;
    }
    crate::storage::owner_only_acl(&file).ok()?;
    let mut value = String::new();
    (&mut file).take(65).read_to_string(&mut value).ok()?;
    let name = match document {
        Document::Library => "library",
        Document::Settings => "settings",
    };
    let fault = if value.trim() == format!("{name}-before") {
        Fault::Before
    } else if value.trim() == format!("{name}-after") {
        Fault::After
    } else {
        return None;
    };
    let named = std::fs::symlink_metadata(&path).ok()?;
    if (named.dev(), named.ino()) != (meta.dev(), meta.ino()) || value.len() as u64 != meta.len() {
        return None;
    }
    profile.verify_paths().ok()?;
    std::fs::remove_file(path).ok()?;
    Some(fault)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dirt_and_recovery_latch_independently() {
        let state = Persistence::default();
        assert_eq!(state.status(), PersistenceStatus::default());
        state.set_dirty(Document::Library, true);
        state.set_dirty(Document::Settings, true);
        state.save_failed(Document::Settings);
        assert_eq!(state.status().error, Some(UNSAVED));
        assert_eq!(state.epoch.get(), 1);
        state.set_dirty(Document::Library, false);
        assert!(!state.status().library_dirty && state.status().settings_dirty);
        state.recovery.set(true);
        state.set_dirty(Document::Settings, false);
        assert_eq!(state.status().error, Some(RECOVERY_REQUIRED));
    }
}
