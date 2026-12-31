//! The control root owns the authoritative manifest independently of the IPC socket.
//! Keep the lock inode for the process lifetime; unlinking it permits split-brain writers.

use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::app::OwnerReviewedRecovery;
use crate::engine::restore_debt::RestoreDebtLatch;
use crate::model::{Library, Settings};
use crate::paths::Paths;
use crate::store::Warning;

const OWNER_FILE: &str = "control-owner.json";
const READY_FILE: &str = "manifest.initialized";
const MANIFEST: &str = "library.json";
const MEDIA_JOURNAL: &str = "media-conversion.json";
const MEDIA_JOURNAL_LIMIT: u64 = 128 * 1024;
const PRIVACY_JOURNAL: &str = "privacy-relocation.json";
const PRIVACY_JOURNAL_LIMIT: u64 = 8 * 1024 * 1024;
const ARTIFACT_LEDGER: &str = "artifacts.json";
const ARTIFACT_LEDGER_LIMIT: u64 = 16 * 1024 * 1024;
const ARTIFACT_MARKER: &str = "artifacts.initialized";
const STATIC_SCREEN: &str = "default-screen-static.json";
const INSTALL_MARKER: &str = "update-installation.json";
const MODE: u32 = 0o600;
const ROOT_MODE: u32 = 0o700;
const OWNER_LIMIT: u64 = 4096;
// Bound the direct control-root prefix scan for historical swap backups.
const LEGACY_SWAP_SCAN_LIMIT: usize = 4096;
// Metadata is bounded separately from media bytes. Existing library JSON can be
// large, but an invalid or oversized manifest is never replaced with an empty one.
const MANIFEST_LIMIT: u64 = 256 * 1024 * 1024;
const SETTINGS_LIMIT: u64 = 32 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// A fixed startup refusal for an older or incompletely initialized profile
/// whose original-wallpaper recovery evidence cannot be verified absent.
/// It is not a restoration or backup certificate.
#[derive(Debug)]
pub struct LegacyRecoveryRequired;

impl std::fmt::Display for LegacyRecoveryRequired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "Original-wallpaper recovery evidence could not be verified for this older or incomplete profile.",
        )
    }
}

impl std::error::Error for LegacyRecoveryRequired {}

fn legacy_recovery_required() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, LegacyRecoveryRequired)
}

fn owner_uid() -> u32 {
    // SAFETY: no parameters or side effects.
    unsafe { libc::geteuid() }
}

fn identity(metadata: &fs::Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn regular(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && metadata.uid() == owner_uid() && metadata.nlink() == 1
}

fn directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && metadata.uid() == owner_uid()
}

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC).open(path)
}

// A missing historical manifest is not proof of an empty profile. These
// probes inspect fixed leaves and known damaged-backup prefixes relative to
// held directory descriptors, never read a media file or use a legacy path
// string as authority.
fn legacy_leaf(parent: &File, name: &CStr) -> io::Result<Option<libc::stat>> {
    let mut metadata = std::mem::MaybeUninit::uninit();
    // SAFETY: parent and NUL-terminated leaf live for the call; stat is
    // initialized on success. Never follow the final symbolic link.
    if unsafe { libc::fstatat(parent.as_raw_fd(), name.as_ptr(), metadata.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) }
        == 0
    {
        // SAFETY: successful fstatat initialized the value.
        return Ok(Some(unsafe { metadata.assume_init() }));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENOENT) { Ok(None) } else { Err(error) }
}

fn legacy_fd_identity(file: &File) -> io::Result<(libc::dev_t, libc::ino_t)> {
    let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: the live descriptor initializes stat on success.
    if unsafe { libc::fstat(file.as_raw_fd(), metadata.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful fstat initialized the value.
    let metadata = unsafe { metadata.assume_init() };
    Ok((metadata.st_dev, metadata.st_ino))
}

fn legacy_leaf_absent(parent: &File, name: &CStr) -> io::Result<()> {
    if legacy_leaf(parent, name)?.is_some() {
        return Err(invalid(
            "LiveWall library is missing but historical profile evidence remains. Restore a verified backup before opening LiveWall.",
        ));
    }
    Ok(())
}

fn legacy_owned_dir(parent: &File, name: &CStr) -> io::Result<Option<File>> {
    let Some(named) = legacy_leaf(parent, name)? else { return Ok(None) };
    // SAFETY: one fixed leaf relative to the live parent; successful openat
    // returns a descriptor owned by us. Never traverse aliases or special files.
    let raw = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returned a new descriptor.
    let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    let meta = file.metadata()?;
    if !directory(&meta)
        || meta.mode() & 0o7777 != ROOT_MODE
        || meta.dev() != parent.metadata()?.dev()
        || legacy_fd_identity(&file)? != (named.st_dev, named.st_ino)
    {
        return Err(invalid("LiveWall historical directory is not an exact owned directory."));
    }
    crate::storage::owner_only_acl(&file)?;
    Ok(Some(file))
}

fn legacy_dir_stamp_matches(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    identity(before) == identity(after)
        && before.mode() == after.mode()
        && before.uid() == after.uid()
        && before.nlink() == after.nlink()
        && before.len() == after.len()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

fn verify_legacy_dir(parent: &File, name: &CStr, file: &File, before: &fs::Metadata) -> io::Result<()> {
    let named = legacy_leaf(parent, name)?.ok_or_else(|| invalid("LiveWall historical directory disappeared."))?;
    if legacy_fd_identity(file)? != (named.st_dev, named.st_ino) || !legacy_dir_stamp_matches(before, &file.metadata()?)
    {
        return Err(invalid("LiveWall historical directory changed."));
    }
    crate::storage::owner_only_acl(file)?;
    Ok(())
}

fn check_legacy_directory(file: &File, check_name: impl Fn(&[u8]) -> io::Result<()>) -> io::Result<()> {
    // Enumerate the held directory through a new open file description,
    // not a duplicate sharing the prior stream's directory offset. No names
    // or contents leave the probe.
    // SAFETY: "." is anchored to the live descriptor; on success openat
    // returns a new owned descriptor with an independent offset.
    let raw = unsafe {
        libc::openat(
            file.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openat returned a new descriptor.
    let scan = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    if legacy_fd_identity(&scan)? != legacy_fd_identity(file)? {
        return Err(invalid("LiveWall historical directory changed before verification."));
    }
    let raw = scan.into_raw_fd();
    // SAFETY: raw is a live owned directory descriptor. fdopendir takes it
    // only on success; closedir consumes it after the scan.
    let stream = unsafe { libc::fdopendir(raw) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so raw remains ours.
        drop(unsafe { OwnedFd::from_raw_fd(raw) });
        return Err(error);
    }
    let result = loop {
        // SAFETY: Darwin errno is thread-local. Clear it to distinguish EOF
        // from readdir failure, then inspect the live DIR stream.
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            // SAFETY: same thread's errno immediately after readdir.
            let error = unsafe { *libc::__error() };
            break if error == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(error)) };
        }
        // SAFETY: readdir returned a live Darwin record until the next
        // call. Inspect its fixed header before accessing the variable
        // record name; do not borrow the full nominal dirent size.
        let (name_len, record_len) = unsafe { (usize::from((*entry).d_namlen), usize::from((*entry).d_reclen)) };
        // Darwin's pinned libc dirent has d_name[1024]. Require the exact
        // declared name and NUL to fit both the field and the record.
        if name_len == 0 || name_len >= 1024 || record_len < std::mem::offset_of!(libc::dirent, d_name) + name_len + 1 {
            break Err(invalid("LiveWall historical directory changed before verification."));
        }
        // SAFETY: the checked name and terminating NUL fit this live record.
        let name = unsafe { std::slice::from_raw_parts((&raw const (*entry).d_name).cast::<u8>(), name_len + 1) };
        let Ok(name) = CStr::from_bytes_with_nul(name) else {
            break Err(invalid("LiveWall historical directory changed before verification."));
        };
        if let Err(error) = check_name(name.to_bytes()) {
            break Err(error);
        }
    };
    // SAFETY: the live stream owns the independently opened descriptor.
    if unsafe { libc::closedir(stream) } != 0 {
        return Err(io::Error::last_os_error());
    }
    result
}

fn require_empty_legacy_directory(file: &File) -> io::Result<()> {
    check_legacy_directory(file, |name| {
        if name == b"." || name == b".." {
            return Ok(());
        }
        Err(invalid(
            "LiveWall library is missing but historical media remains. Restore a verified backup before opening LiveWall.",
        ))
    })
}

fn require_no_legacy_damaged_backups(file: &File) -> io::Result<()> {
    // Older builds move corrupt library, settings and desktop swap journals
    // into uniquely named root backups. Their existence, of any leaf type,
    // is evidence even if the original documents and media are absent.
    check_legacy_directory(file, |name| {
        if [b"library-damaged-".as_slice(), b"settings-damaged-".as_slice(), b"swap-state-damaged-".as_slice()]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return Err(invalid(
                "LiveWall library is missing but historical profile evidence remains. Restore a verified backup before opening LiveWall.",
            ));
        }
        Ok(())
    })
}

fn legacy_empty_dir_if_present(parent: &File, name: &CStr) -> io::Result<()> {
    if let Some(file) = legacy_owned_dir(parent, name)? {
        let before = file.metadata()?;
        require_empty_legacy_directory(&file)?;
        verify_legacy_dir(parent, name, &file, &before)
    } else {
        legacy_leaf_absent(parent, name)
    }
}

fn create_control(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if directory(&metadata) => Ok(()),
        Ok(_) => Err(invalid("LiveWall control root must be a real directory owned by this user.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| invalid("Invalid LiveWall control root."))?;
            fs::create_dir_all(parent)?;
            match fs::DirBuilder::new().mode(ROOT_MODE).create(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

// Private cleanup purpose: a cancelled reservation is not a successful install.
#[derive(Clone, Copy)]
enum InstallMarkerClear<'a> {
    Cancellation,
    #[cfg(feature = "staging-support")]
    StagingCompletion,
    ProductionCancellation(&'a RestoreDebtLatch),
    OwnerReviewedProduction(&'a OwnerReviewedRecovery, &'a RestoreDebtLatch),
}

// Process-local authority is never reconstructed from a durable marker.
// A successful initial record may advance or cancel; ambiguity may only refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveProductionInstall {
    Active(Uuid),
    RefusalOnly(Uuid),
}

/// Held until all workers are shut down, not just until the socket is removed.
pub struct ControlLock {
    root: PathBuf,
    dir: File,
    lock: File,
    live_production_install: Mutex<Option<LiveProductionInstall>>,
}

impl ControlLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
        create_control(path)?;
        let requested = fs::symlink_metadata(path)?;
        if !directory(&requested) {
            return Err(invalid("LiveWall control root is not an owned real directory."));
        }
        let root = path.canonicalize()?;
        let dir = open_directory(&root)?;
        let metadata = dir.metadata()?;
        if !directory(&metadata) || identity(&metadata) != identity(&requested) {
            return Err(invalid("LiveWall control root changed during acquisition."));
        }
        // Anchor the lock relative to the verified directory descriptor. Never
        // follow a symlink, reuse a hardlink, or unlink somebody else's inode.
        let raw = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c"owner.lock".as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0o600 as libc::c_uint,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a unique owned descriptor.
        let lock = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
        let lock_meta = lock.metadata()?;
        if !regular(&lock_meta) || lock_meta.mode() & 0o777 != MODE {
            return Err(invalid("LiveWall owner lock must be an owned regular 0600 file."));
        }
        // SAFETY: lock descriptor is live and close releases the advisory lock.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = Self { root, dir, lock, live_production_install: Mutex::new(None) };
        guard.verify()?;
        // The control root alone is app-owned. Never chmod a selected media parent.
        guard.dir.set_permissions(fs::Permissions::from_mode(ROOT_MODE))?;
        Ok(guard)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        let root = fs::symlink_metadata(&self.root)?;
        let lock = fs::symlink_metadata(self.root.join("owner.lock"))?;
        if !directory(&root)
            || identity(&root) != identity(&self.dir.metadata()?)
            || !regular(&lock)
            || lock.mode() & 0o777 != MODE
            || identity(&lock) != identity(&self.lock.metadata()?)
        {
            return Err(invalid("LiveWall control root or owner lock was replaced."));
        }
        Ok(())
    }

    /// Read-only GUI eligibility, not permission to migrate or restore a
    /// profile. An overridden HOME/control root never opens a startup modal.
    pub fn verified_default_profile_for_notice(&self) -> bool {
        // SAFETY: no parameters or side effects.
        let real_uid = unsafe { libc::getuid() };
        owner_uid() != 0
            && owner_uid() == real_uid
            && self.verify().is_ok()
            && crate::paths::verify_production_control_root(self.root()).is_ok()
    }

    /// The caller holds this lock through shutdown. Only after reading the
    /// authoritative manifest may Paths validate the configured media volume.
    pub fn bootstrap(&self, paths: &Paths) -> io::Result<Startup> {
        self.bootstrap_checked(paths, true, |_, installation| {
            if installation.is_some_and(|marker| marker.staging.is_some()) {
                return Err(invalid("An isolated update reservation cannot enter production startup."));
            }
            Ok(())
        })
    }

    #[cfg(feature = "staging-support")]
    pub fn bootstrap_staging(&self, paths: &Paths, profile: &crate::staging::VerifiedProfile) -> io::Result<Startup> {
        profile.verify_paths()?;
        if self.root() != profile.data() || paths.control_dir() != self.root() || paths.media_root().is_some() {
            return Err(invalid("Staging control root does not match the sealed fixture."));
        }
        let check_settings = || -> io::Result<()> {
            if let Some(bytes) = read_owned_mode(&paths.settings_file(), SETTINGS_LIMIT, Some(MODE))? {
                let settings: Settings = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                crate::app::staging_guard::validate_settings(&settings)?;
            }
            Ok(())
        };
        // Preflight legacy documents before even initializing owner metadata.
        if let Some(bytes) = read_owned_mode(&paths.library_file(), MANIFEST_LIMIT, Some(MODE))? {
            let library: Library = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            crate::app::staging_guard::validate_library(paths, &library)?;
        }
        check_settings()?;
        let binding = StagingBinding::from_profile(profile)?;
        if self.media_journal::<serde_json::Value>()?.is_some()
            || self.privacy_journal::<serde_json::Value>()?.is_some()
            || self.load_static::<serde_json::Value>()?.is_some()
        {
            return Err(invalid("Staging refuses unresolved media transactions."));
        }
        let mut startup = self.bootstrap_checked(paths, false, |library, installation| {
            profile.verify_paths()?;
            check_settings()?;
            crate::app::staging_guard::validate_library(paths, library)?;
            if let Some(marker) = installation
                && (marker.production.is_some() || marker.staging.is_some_and(|staging| staging != binding))
            {
                return Err(invalid("Update reservation belongs to a different staging profile."));
            }
            Ok(())
        })?;
        startup.staging = Some(binding);
        Ok(startup)
    }

    fn bootstrap_checked(
        &self,
        paths: &Paths,
        protect_legacy_startup: bool,
        preflight: impl FnOnce(&Library, Option<InstallMarker>) -> io::Result<()>,
    ) -> io::Result<Startup> {
        if paths.control_dir().canonicalize()? != self.root {
            return Err(invalid("LiveWall control root does not match the locked directory."));
        }
        // An update hold is never inferred from a missing/corrupt owner or a
        // later version string. Verify the durable reservation before any
        // initialization or transaction cleanup.
        let installation = self.install_marker()?;
        let static_screen = self.load_static::<serde_json::Value>()?.is_some();
        if let Some(marker) = installation {
            self.verify_install_marker_owner(&marker)?;
            if static_screen {
                return Err(invalid("Conflicting desktop and update transactions require recovery."));
            }
        }
        if static_screen {
            // Before load() can initialize a fresh manifest/owner, require
            // the prior exact owner records and existing typed lease ledger.
            let known = |name| -> io::Result<Uuid> {
                let bytes = read_owned(&self.root.join(name), OWNER_LIMIT)?
                    .ok_or_else(|| invalid("Static screen storage owner is missing."))?;
                serde_json::from_slice::<Owner>(&bytes).map(|owner| owner.id).map_err(io::Error::other)
            };
            let owner = known(OWNER_FILE)?;
            if owner.is_nil() || owner != known(READY_FILE)? {
                return Err(invalid("Static screen storage owner changed."));
            }
            crate::engine::artifacts::verify_initialized(self, owner)?;
        }
        let (library, owner) = self.load_checked(protect_legacy_startup)?;
        preflight(&library, installation)?;
        let conversion = self.media_journal::<serde_json::Value>()?.is_some();
        let privacy = self.privacy_journal::<serde_json::Value>()?.is_some();
        if (conversion && privacy) || (installation.is_some() && (conversion || privacy)) {
            return Err(invalid("Conflicting media or update transactions require recovery."));
        }
        let paths = paths.with_control_root(self.root()).with_media_root(library.media_root.as_ref());
        if installation.is_some() {
            // A durable installation hold is not a normal startup: verify the
            // existing layout, but never create/repair or clean its media/scratch.
            paths.verify_update_layout()?;
            if self.artifact_ledger::<serde_json::Value>()?.is_none()
                || self.artifact_ledger_marker::<serde_json::Value>()?.is_none()
            {
                return Err(invalid("Update reservation artwork authority is missing. Media has been retained."));
            }
        } else {
            paths.ensure()?;
        }
        if privacy
            && (self.artifact_ledger::<serde_json::Value>()?.is_none()
                || self.artifact_ledger_marker::<serde_json::Value>()?.is_none())
        {
            return Err(invalid("Privacy relocation artwork authority is missing. Media has been retained."));
        }
        if installation.is_some() {
            crate::engine::artifacts::verify_initialized(self, owner)?;
        } else {
            crate::engine::artifacts::initialize(self, &paths, &library, owner)?;
            crate::media::transaction::recover(self, &paths, &library, owner)?;
            crate::media::privacy_transaction::recover(self, &paths, &library, owner)?;
        }
        self.verify()?;
        Ok(Startup {
            paths,
            library,
            owner,
            installation,
            #[cfg(feature = "staging-support")]
            staging: None,
        })
    }

    /// Durable app writes use the same verified canonical directory that owns the lock.
    pub(crate) fn commit<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), CommitFailure> {
        self.commit_checked(path, value, || Ok(()))
    }

    pub(crate) fn commit_checked<T: Serialize>(
        &self,
        path: &Path,
        value: &T,
        extra: impl Fn() -> io::Result<()>,
    ) -> Result<(), CommitFailure> {
        let verify = || {
            self.verify()?;
            if path.parent() != Some(self.root()) {
                return Err(invalid("LiveWall control write escaped the locked directory."));
            }
            if matches!(path.file_name().and_then(std::ffi::OsStr::to_str), Some(MANIFEST | "settings.json"))
                && self.install_marker()?.is_some()
            {
                return Err(invalid("Update reservation prevents changing library or settings."));
            }
            extra()
        };
        commit_guarded(path, value, verify)
    }

    pub(crate) fn transaction_manifest(&self) -> io::Result<Library> {
        self.verify()?;
        let bytes = read_owned(&self.root.join(MANIFEST), MANIFEST_LIMIT)?
            .ok_or_else(|| invalid("missing authoritative media transaction manifest"))?;
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid authoritative media transaction manifest"))
    }

    pub(crate) fn media_journal<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.verify()?;
        read_owned(&self.root.join(MEDIA_JOURNAL), MEDIA_JOURNAL_LIMIT)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| invalid("invalid media conversion journal")))
            .transpose()
    }

    pub(crate) fn record_media_journal<T: Serialize>(&self, journal: &T) -> Result<(), CommitFailure> {
        // Never replace an unreconciled journal, including a malformed leaf.
        if self.privacy_journal::<serde_json::Value>().map_or(true, |value| value.is_some())
            || self.install_marker().map_or(true, |value| value.is_some())
        {
            return Err(CommitFailure {
                cause: invalid("Another media transaction requires recovery."),
                replaced: false,
            });
        }
        commit_guarded_mode(&self.root.join(MEDIA_JOURNAL), journal, || self.verify(), true)
    }

    pub(crate) fn clear_media_journal<T: DeserializeOwned + PartialEq>(&self, expected: &T) -> io::Result<()> {
        self.verify()?;
        if self.media_journal::<T>()?.as_ref() != Some(expected) {
            return Err(invalid("media conversion journal changed"));
        }
        fs::remove_file(self.root.join(MEDIA_JOURNAL))?;
        open_directory(&self.root)?.sync_all()?;
        self.verify()
    }

    pub(crate) fn privacy_journal<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.private_control_document(PRIVACY_JOURNAL, PRIVACY_JOURNAL_LIMIT)
    }

    pub(crate) fn record_privacy_journal<T: Serialize>(&self, journal: &T) -> Result<(), CommitFailure> {
        if self.media_journal::<serde_json::Value>().map_or(true, |value| value.is_some())
            || self.install_marker().map_or(true, |value| value.is_some())
        {
            return Err(CommitFailure {
                cause: invalid("Another media transaction requires recovery."),
                replaced: false,
            });
        }
        commit_guarded_mode(&self.root.join(PRIVACY_JOURNAL), journal, || self.verify(), true)
    }

    pub(crate) fn clear_privacy_journal<T: DeserializeOwned + PartialEq>(&self, expected: &T) -> io::Result<()> {
        self.verify()?;
        if self.privacy_journal::<T>()?.as_ref() != Some(expected) {
            return Err(invalid("Privacy relocation journal changed."));
        }
        fs::remove_file(self.root.join(PRIVACY_JOURNAL))?;
        open_directory(&self.root)?.sync_all()?;
        self.verify()
    }

    fn private_control_document<T: DeserializeOwned>(&self, name: &str, limit: u64) -> io::Result<Option<T>> {
        self.verify()?;
        read_owned_mode(&self.root.join(name), limit, Some(MODE))?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid private control document.")))
            .transpose()
    }

    pub(crate) fn update_documents(&self) -> io::Result<UpdateDocuments> {
        self.verify()?;
        let library = digest_owned(&self.root.join(MANIFEST), MANIFEST_LIMIT)?
            .ok_or_else(|| invalid("Missing update library proof."))?;
        let settings = digest_owned(&self.root.join("settings.json"), SETTINGS_LIMIT)?;
        self.verify()?;
        Ok(UpdateDocuments { library, settings })
    }

    pub(crate) fn install_marker(&self) -> io::Result<Option<InstallMarker>> {
        let marker = self.private_control_document::<InstallMarker>(INSTALL_MARKER, OWNER_LIMIT)?;
        if marker.is_some_and(|marker| !marker.valid_for(marker.owner)) {
            return Err(invalid("Invalid update reservation."));
        }
        Ok(marker)
    }

    fn verify_install_marker_owner(&self, marker: &InstallMarker) -> io::Result<()> {
        self.verify()?;
        let known_owner = |name| -> io::Result<Uuid> {
            let bytes = read_owned(&self.root.join(name), OWNER_LIMIT)?
                .ok_or_else(|| invalid("Update reservation owner is missing."))?;
            serde_json::from_slice::<Owner>(&bytes)
                .map(|value| value.id)
                .map_err(|_| invalid("Update reservation owner is invalid."))
        };
        let root = self.dir.metadata()?;
        if !marker.valid_for(known_owner(OWNER_FILE)?)
            || marker.owner != known_owner(READY_FILE)?
            || marker.production.is_some_and(|binding| (binding.control_dev, binding.control_ino) != identity(&root))
        {
            return Err(invalid("Update reservation belongs to a different storage owner."));
        }
        Ok(())
    }

    pub(crate) fn production_binding(
        &self,
        image: &crate::update_identity::ProductionImage,
    ) -> io::Result<ProductionBinding> {
        self.verify()?;
        crate::paths::verify_production_control_root(self.root())?;
        crate::storage::owner_only_acl(&self.dir)?;
        let meta = self.dir.metadata()?;
        if meta.mode() & 0o777 != ROOT_MODE {
            return Err(invalid("Production control root is not owner-only."));
        }
        let binding = ProductionBinding {
            control_dev: meta.dev(),
            control_ino: meta.ino(),
            parent_dev: image.parent_dev,
            parent_ino: image.parent_ino,
            app_path_sha256: image.app_path_sha256,
            bundle_id_sha256: image.bundle_id_sha256,
            key_sha256: image.key_sha256,
            feed_sha256: image.feed_sha256,
        };
        if !binding.valid() {
            return Err(invalid("Production update binding is invalid."));
        }
        self.verify()?;
        Ok(binding)
    }

    // The App's memory admission has already been checked. Independently
    // recheck durable debt under this same owner lock and the SAME process
    // latch at every marker transaction boundary. Never acquire a new lock.
    fn verify_install_restore_debt(&self, marker: &InstallMarker, latch: &RestoreDebtLatch) -> io::Result<()> {
        if marker.production.is_some()
            && !latch.permits_update(false, true, || {
                crate::engine::artifacts::update_restore_debt_clear_locked(self, marker.owner)
            })
        {
            return Err(invalid("Unresolved desktop restoration prevents installing an update."));
        }
        Ok(())
    }

    fn verify_record_install_marker(&self, marker: &InstallMarker, latch: &RestoreDebtLatch) -> io::Result<()> {
        self.verify_install_marker_owner(marker)?;
        if self.media_journal::<serde_json::Value>()?.is_some()
            || self.privacy_journal::<serde_json::Value>()?.is_some()
            || self.load_static::<serde_json::Value>()?.is_some()
            || marker
                .documents
                .is_some_and(|documents| self.update_documents().map_or(true, |current| current != documents))
        {
            return Err(invalid("Another media transaction or changed document requires recovery."));
        }
        self.verify_install_restore_debt(marker, latch)
    }

    pub(crate) fn record_install_marker(
        &self,
        marker: &InstallMarker,
        latch: &RestoreDebtLatch,
    ) -> Result<(), CommitFailure> {
        let before = |cause| CommitFailure { cause, replaced: false };
        if !marker.initial_recordable() {
            return Err(before(invalid("Invalid initial update reservation.")));
        }
        let mut live = if marker.production.is_some() {
            let state =
                self.live_production_install.lock().map_err(|_| before(invalid("Update authority is unavailable.")))?;
            if state.is_some() {
                return Err(before(invalid("Another live update reservation requires recovery.")));
            }
            Some(state)
        } else {
            None
        };
        if self.install_marker().map_or(true, |v| v.is_some()) {
            return Err(before(invalid("Another update reservation requires recovery.")));
        }
        let verify = || self.verify_record_install_marker(marker, latch);
        let result = commit_guarded_mode(&self.root.join(INSTALL_MARKER), marker, verify, true);
        if let Some(state) = live.as_mut() {
            if result.is_ok() {
                if self.install_marker().ok().flatten().as_ref() != Some(marker) {
                    **state = Some(LiveProductionInstall::RefusalOnly(marker.generation));
                    return Err(CommitFailure {
                        cause: invalid("Initial update reservation readback failed."),
                        replaced: true,
                    });
                }
                **state = Some(LiveProductionInstall::Active(marker.generation));
            } else if result.as_ref().is_err_and(|error| error.replaced) {
                **state = Some(LiveProductionInstall::RefusalOnly(marker.generation));
            }
        }
        result
    }

    fn verify_transition_install_marker(&self, marker: &InstallMarker, latch: &RestoreDebtLatch) -> io::Result<()> {
        self.verify_install_marker_owner(marker)?;
        if self.install_marker()?.as_ref() != Some(marker)
            || marker.documents != Some(self.update_documents()?)
            || self.media_journal::<serde_json::Value>()?.is_some()
            || self.privacy_journal::<serde_json::Value>()?.is_some()
            || self.load_static::<serde_json::Value>()?.is_some()
        {
            return Err(invalid("Update reservation proof changed."));
        }
        self.verify_install_restore_debt(marker, latch)
    }

    pub(crate) fn transition_install_marker(
        &self,
        expected: &InstallMarker,
        next: &InstallMarker,
        latch: &RestoreDebtLatch,
    ) -> Result<(), CommitFailure> {
        let before = |cause| CommitFailure { cause, replaced: false };
        if expected.authorized().as_ref() != Some(next)
            && next.production_phase.and_then(|phase| expected.advanced_production(phase)).as_ref() != Some(next)
        {
            return Err(before(invalid("Invalid update phase transition.")));
        }
        let refusal = next.production_phase == Some(ProductionInstallPhase::RefusedOrInterrupted);
        let mut live = if expected.production.is_some() {
            let state =
                self.live_production_install.lock().map_err(|_| before(invalid("Update authority is unavailable.")))?;
            if *state != Some(LiveProductionInstall::Active(expected.generation))
                && !(refusal && *state == Some(LiveProductionInstall::RefusalOnly(expected.generation)))
            {
                return Err(before(invalid("No current process owns this update transition.")));
            }
            Some(state)
        } else {
            None
        };
        // Exact OLD marker before rename and exact NEW marker after sync. Even
        // a refusal uses the same owner, document, journal and debt guards.
        let result = commit_guarded_limit_phases(
            &self.root.join(INSTALL_MARKER),
            next,
            || self.verify_transition_install_marker(expected, latch),
            || self.verify_transition_install_marker(next, latch),
            false,
            OWNER_LIMIT,
        );
        if let Some(state) = live.as_mut() {
            if refusal || result.is_err() {
                **state = Some(LiveProductionInstall::RefusalOnly(expected.generation));
            }
            if result.is_ok() && self.install_marker().ok().flatten().as_ref() != Some(next) {
                **state = Some(LiveProductionInstall::RefusalOnly(expected.generation));
                return Err(CommitFailure { cause: invalid("Update phase readback failed."), replaced: true });
            }
        }
        result
    }

    pub(crate) fn clear_install_marker(&self, expected: &InstallMarker, latch: &RestoreDebtLatch) -> io::Result<()> {
        if !expected.cancellation_phase() {
            return Err(invalid("Update reservation requires recovery."));
        }
        if expected.production.is_none() {
            return self.clear_exact_install_marker(expected, InstallMarkerClear::Cancellation);
        }
        let mut state = self.live_production_install.lock().map_err(|_| invalid("Update authority is unavailable."))?;
        if *state != Some(LiveProductionInstall::Active(expected.generation)) {
            return Err(invalid("No current process owns this update cancellation."));
        }
        let result = self.clear_exact_install_marker(expected, InstallMarkerClear::ProductionCancellation(latch));
        if result.is_ok() && self.install_marker().is_ok_and(|value| value.is_none()) {
            *state = None;
            Ok(())
        } else {
            *state = Some(LiveProductionInstall::RefusalOnly(expected.generation));
            result.and(Err(invalid("Update cancellation could not be verified.")))
        }
    }

    #[cfg(feature = "staging-support")]
    pub(crate) fn clear_staging_target(
        &self,
        expected: &InstallMarker,
        profile: &crate::staging::VerifiedProfile,
    ) -> io::Result<()> {
        profile.verify_current()?;
        let actual = profile.identity();
        if crate::staging::active_profile().is_none_or(|active| !std::ptr::eq(std::sync::Arc::as_ptr(active), profile))
            || self.root() != profile.data()
            || actual.current_build != actual.target_build
            || expected.from_build != actual.from_build
            || expected.target_build != actual.target_build
            || !expected.matches_target(
                expected.owner,
                StagingBinding::from_profile(profile)?,
                actual.current_build,
                decode_hex(&actual.bundle_cdhash).ok_or_else(|| invalid("Invalid target signature digest."))?,
                decode_hex(&actual.executable_sha256).ok_or_else(|| invalid("Invalid target executable digest."))?,
                self.update_documents()?,
            )
        {
            return Err(invalid("Staging target proof is not verified."));
        }
        self.clear_exact_install_marker(expected, InstallMarkerClear::StagingCompletion)
    }

    // The local review is evidence of current eligibility only. It cannot
    // establish whether a historical native reply or refusal was delivered.
    fn verify_production_recovery_target(&self, expected: &InstallMarker, latch: &RestoreDebtLatch) -> io::Result<()> {
        if expected.production_phase() != Some(ProductionInstallPhase::LateEligibilityObserved) {
            return Err(invalid("Update reservation is not eligible for owner review."));
        }
        let actual = crate::update_identity::production_image()?;
        let binding = self.production_binding(&actual)?;
        if !expected.matches_production_review_candidate(
            expected.owner,
            binding,
            actual.build,
            actual.cdhash,
            actual.executable,
            self.update_documents()?,
        ) {
            return Err(invalid("Production recovery target proof changed."));
        }
        self.verify_transition_install_marker(expected, latch)
    }

    pub(crate) fn verify_production_recovery_candidate(
        &self,
        expected: &InstallMarker,
        latch: &RestoreDebtLatch,
    ) -> io::Result<()> {
        let live = self.live_production_install.lock().map_err(|_| invalid("Update authority is unavailable."))?;
        if live.is_some() {
            return Err(invalid("A live production reservation cannot enter owner recovery."));
        }
        self.verify_production_recovery_target(expected, latch)
    }

    /// The capability can only be constructed by the exact matching local
    /// owner-review confirmation path. No general production clear or live
    /// generation is revived. Keep the same owner lock and live-state mutex
    /// through independent proof, removal, sync and readback.
    pub(crate) fn clear_owner_reviewed_production(
        &self,
        approval: OwnerReviewedRecovery,
        latch: &RestoreDebtLatch,
    ) -> io::Result<()> {
        let live = self.live_production_install.lock().map_err(|_| invalid("Update authority is unavailable."))?;
        if live.is_some() {
            return Err(invalid("A live production reservation cannot enter owner recovery."));
        }
        self.clear_exact_install_marker(
            approval.marker(),
            InstallMarkerClear::OwnerReviewedProduction(&approval, latch),
        )?;
        drop(approval);
        self.verify_install_marker_absent()
    }

    fn verify_install_marker_absent(&self) -> io::Result<()> {
        if self.install_marker()?.is_some() {
            return Err(invalid("Update reservation removal could not be verified."));
        }
        self.verify()
    }

    fn clear_exact_install_marker(&self, expected: &InstallMarker, purpose: InstallMarkerClear<'_>) -> io::Result<()> {
        let production_latch = match purpose {
            InstallMarkerClear::Cancellation if expected.production.is_none() && expected.cancellation_phase() => None,
            #[cfg(feature = "staging-support")]
            InstallMarkerClear::StagingCompletion if expected.final_authorized && expected.staging.is_some() => None,
            InstallMarkerClear::ProductionCancellation(latch)
                if expected.production.is_some() && expected.cancellation_phase() =>
            {
                Some(latch)
            }
            InstallMarkerClear::OwnerReviewedProduction(approval, latch)
                if approval.marker() == expected
                    && expected.production_phase() == Some(ProductionInstallPhase::LateEligibilityObserved) =>
            {
                Some(latch)
            }
            _ => return Err(invalid("Update reservation cleanup purpose does not match the marker.")),
        };
        self.verify_install_marker_owner(expected)?;
        let path = self.root.join(INSTALL_MARKER);
        let original = fs::symlink_metadata(&path)?;
        if self.install_marker()?.as_ref() != Some(expected)
            || identity(&fs::symlink_metadata(&path)?) != identity(&original)
            || expected
                .documents
                .is_some_and(|documents| self.update_documents().map_or(true, |current| current != documents))
            || self.media_journal::<serde_json::Value>()?.is_some()
            || self.privacy_journal::<serde_json::Value>()?.is_some()
            || self.load_static::<serde_json::Value>()?.is_some()
        {
            return Err(invalid("Update reservation changed."));
        }
        self.verify()?;
        if let Some(latch) = production_latch {
            // Production removal always requires current clean debt evidence.
            // Owner review independently recaptures the actual canonical image,
            // documents and durable owner proof immediately at this boundary.
            // Neither purpose removes debt or proves historical restoration.
            if matches!(purpose, InstallMarkerClear::OwnerReviewedProduction(..)) {
                self.verify_production_recovery_target(expected, latch)?;
            } else {
                self.verify_install_restore_debt(expected, latch)?;
            }
            // Revalidate the exact marker after the bounded durable inspection.
            if self.install_marker()?.as_ref() != Some(expected)
                || identity(&fs::symlink_metadata(&path)?) != identity(&original)
            {
                return Err(invalid("Update reservation changed."));
            }
            self.verify()?;
        }
        // Anchor removal to the same owned root descriptor; a retargeted
        // named control directory cannot redirect this exact marker cleanup.
        if unsafe { libc::unlinkat(self.dir.as_raw_fd(), c"update-installation.json".as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.dir.sync_all()?;
        self.verify()
    }

    pub(crate) fn load_static<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.private_control_document(STATIC_SCREEN, ARTIFACT_LEDGER_LIMIT)
    }

    pub(crate) fn save_static<T: Serialize>(&self, value: &T) -> Result<(), CommitFailure> {
        self.commit_checked(&self.root.join(STATIC_SCREEN), value, || {
            // The named parent is still held by the control lock. Before any
            // replacement, refuse unreadable/aliased/non-owner-only old proof.
            self.load_static::<serde_json::Value>()?;
            if self.install_marker()?.is_some()
                || self.artifact_ledger::<serde_json::Value>()?.is_none()
                || self.artifact_ledger_marker::<serde_json::Value>()?.is_none()
            {
                return Err(invalid("Static screen artwork authority is unavailable."));
            }
            Ok(())
        })
    }

    pub(crate) fn clear_static<T: DeserializeOwned + PartialEq>(&self, expected: &T) -> io::Result<()> {
        self.verify()?;
        let path = self.root.join(STATIC_SCREEN);
        let original = fs::symlink_metadata(&path)?;
        if self.load_static::<T>()?.as_ref() != Some(expected)
            || identity(&fs::symlink_metadata(&path)?) != identity(&original)
            || self.install_marker()?.is_some()
        {
            return Err(invalid("Static screen reservation changed."));
        }
        self.verify()?;
        // SAFETY: the owner-held root descriptor and fixed leaf are live.
        if unsafe { libc::unlinkat(self.dir.as_raw_fd(), c"default-screen-static.json".as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.dir.sync_all()?;
        self.verify()
    }

    pub(crate) fn artifact_ledger<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.private_control_document(ARTIFACT_LEDGER, ARTIFACT_LEDGER_LIMIT)
    }

    pub(crate) fn commit_artifact_ledger<T: Serialize>(&self, value: &T) -> Result<(), CommitFailure> {
        self.commit(&self.root.join(ARTIFACT_LEDGER), value)
    }

    pub(crate) fn artifact_ledger_marker<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.private_control_document(ARTIFACT_MARKER, OWNER_LIMIT)
    }

    pub(crate) fn commit_artifact_ledger_marker<T: Serialize>(&self, value: &T) -> Result<(), CommitFailure> {
        self.commit(&self.root.join(ARTIFACT_MARKER), value)
    }

    pub(crate) fn load_settings(&self, path: &Path, read_only: bool) -> (Settings, Option<Warning>) {
        if self.verify().is_err() || path.parent() != Some(self.root()) {
            return (
                Settings::default(),
                Some(Warning { message: "LiveWall settings owner could not be verified.".into(), backup: None }),
            );
        }
        read_settings_with(path, |path| {
            self.verify()?;
            if read_only {
                return Err(invalid("Settings retained while an update reservation requires verification."));
            }
            crate::store::damaged_backup(path)
        })
    }

    // Only the ordinary initialized manifest is authority to interpret
    // historical library state. Do not initialize missing legacy state if
    // any recognized media, settings or durable transaction evidence remains.
    // This is a conservative point-in-time owner-lock proof, not a guarantee
    // against a same-UID legacy writer or proof of historical absence.
    fn require_empty_legacy_profile(&self) -> io::Result<()> {
        self.verify()?;
        crate::storage::owner_only_acl(&self.dir)?;
        let before = self.dir.metadata()?;
        if !directory(&before) || before.mode() & 0o7777 != ROOT_MODE {
            return Err(invalid("LiveWall control root is not owner-only."));
        }
        for leaf in [
            c"library.json",
            c"manifest.initialized",
            c"settings.json",
            c"swap-state.json",
            c"media-conversion.json",
            c"privacy-relocation.json",
            c"artifacts.json",
            c"artifacts.initialized",
            c"default-screen-static.json",
            c"update-installation.json",
        ] {
            legacy_leaf_absent(&self.dir, leaf)?;
        }
        // Read only root entry names for the three exact historical backup
        // prefixes; do not open, decode or report any backup leaf.
        require_no_legacy_damaged_backups(&self.dir)?;
        // A settings-only old profile cannot prove that its former manifest
        // did not reference other media locations. No settings parser or
        // selected external root is trusted without the manifest itself.
        for leaf in [c"Wallpapers", c"Incoming", c"Stills", c"Thumbs", c"Icons", c"Tools", c"Wallpaper Engine"] {
            legacy_empty_dir_if_present(&self.dir, leaf)?;
        }
        if let Some(private) = legacy_owned_dir(&self.dir, c"private")? {
            let private_before = private.metadata()?;
            for leaf in [c"Wallpapers", c"Incoming", c"Stills", c"Thumbs"] {
                legacy_empty_dir_if_present(&private, leaf)?;
            }
            verify_legacy_dir(&self.dir, c"private", &private, &private_before)?;
        } else {
            legacy_leaf_absent(&self.dir, c"private")?;
        }
        if !legacy_dir_stamp_matches(&before, &self.dir.metadata()?) {
            return Err(invalid("LiveWall historical profile changed during verification."));
        }
        self.verify()
    }

    // For ordinary first-run legacy or incomplete authority only, establish
    // exact absence of the old recovery leaf and known damaged backup prefix.
    // No contents are opened/decoded and no names leave the held scan. This
    // is bounded point-in-time proof under the cooperative owner lock, not
    // proof of restoration or a sandbox against noncooperating same-UID writes.
    fn require_legacy_recovery_evidence_absent(&self) -> io::Result<()> {
        self.verify().map_err(|_| legacy_recovery_required())?;
        crate::storage::owner_only_acl(&self.dir).map_err(|_| legacy_recovery_required())?;
        let before = self.dir.metadata().map_err(|_| legacy_recovery_required())?;
        if !directory(&before)
            || before.mode() & 0o7777 != ROOT_MODE
            || !matches!(legacy_leaf(&self.dir, c"swap-state.json"), Ok(None))
        {
            return Err(legacy_recovery_required());
        }
        // Both the old public release and current store use this exact
        // root-level prefix when retaining a damaged swap-state.json.
        let count = std::cell::Cell::new(0_usize);
        check_legacy_directory(&self.dir, |name| {
            let seen = count.get();
            if seen >= LEGACY_SWAP_SCAN_LIMIT || name.starts_with(b"swap-state-damaged-") {
                return Err(legacy_recovery_required());
            }
            count.set(seen + 1);
            Ok(())
        })
        .map_err(|_| legacy_recovery_required())?;
        if !matches!(legacy_leaf(&self.dir, c"swap-state.json"), Ok(None))
            || !legacy_dir_stamp_matches(&before, &self.dir.metadata().map_err(|_| legacy_recovery_required())?)
        {
            return Err(legacy_recovery_required());
        }
        crate::storage::owner_only_acl(&self.dir).map_err(|_| legacy_recovery_required())?;
        self.verify().map_err(|_| legacy_recovery_required())
    }

    fn require_initialized_legacy_authority(
        &self,
        protect_legacy_startup: bool,
        initialized: bool,
        owner: Uuid,
    ) -> io::Result<()> {
        // A ready marker alone is not complete initialization authority.
        // A late legacy READY publication can survive a postcheck failure
        // while artwork authority was never initialized. On a subsequent
        // ordinary launch with recovery evidence present/unknown, require
        // the existing full typed, private owner-bound artwork authority
        // before continuing its established initialized recovery path.
        if protect_legacy_startup && initialized && self.require_legacy_recovery_evidence_absent().is_err() {
            self.verify().map_err(|_| legacy_recovery_required())?;
            crate::storage::owner_only_acl(&self.dir).map_err(|_| legacy_recovery_required())?;
            crate::engine::artifacts::verify_initialized(self, owner).map_err(|_| legacy_recovery_required())?;
            self.verify().map_err(|_| legacy_recovery_required())?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn load(&self) -> io::Result<(Library, Uuid)> {
        self.load_checked(true)
    }

    /// Strictly load before any cleanup. The generic historical recovery path
    /// must never replace a missing/corrupt authoritative manifest with defaults.
    fn load_checked(&self, protect_legacy_startup: bool) -> io::Result<(Library, Uuid)> {
        self.verify()?;
        let manifest = self.root.join(MANIFEST);
        let ready = self.root.join(READY_FILE);
        let ready_owner = read_owned(&ready, OWNER_LIMIT)?
            .map(|bytes| {
                serde_json::from_slice::<Owner>(&bytes)
                    .map(|marker| marker.id)
                    .map_err(|_| invalid("LiveWall manifest initialization record is invalid."))
            })
            .transpose()?;
        let initialized = ready_owner.is_some();
        let existing = read_owned(&manifest, MANIFEST_LIMIT)?;
        if initialized && existing.is_none() {
            return Err(invalid(
                "LiveWall library manifest is missing. Restore the original library before opening LiveWall.",
            ));
        }
        let creating_manifest = existing.is_none();
        if creating_manifest {
            // Before creating an owner, default manifest or ready marker,
            // establish actual absence of recognized prior profile evidence.
            self.require_empty_legacy_profile()?;
        }
        let legacy_uninitialized = protect_legacy_startup && !initialized && !creating_manifest;
        if legacy_uninitialized {
            self.require_legacy_recovery_evidence_absent()?;
        }
        let library = match existing {
            Some(bytes) => serde_json::from_slice::<Library>(&bytes)
                .map_err(|_| invalid("LiveWall library manifest is invalid. The original file has been retained; restore a valid backup."))?,
            None => Library::default(),
        };
        let owner_path = self.root.join(OWNER_FILE);
        let owner = if let Some(bytes) = read_owned(&owner_path, OWNER_LIMIT)? {
            serde_json::from_slice::<Owner>(&bytes)
                .map_err(|_| invalid("LiveWall storage owner record is invalid."))?
                .id
        } else {
            if library.media_root.is_some() || initialized {
                return Err(invalid("LiveWall storage owner record is missing. Restore the original control files."));
            }
            let id = Uuid::new_v4();
            if creating_manifest {
                commit_guarded_limit_phases(
                    &owner_path,
                    &Owner { id },
                    || self.require_empty_legacy_profile(),
                    || self.verify(),
                    true,
                    OWNER_LIMIT,
                )
                .map_err(|error| error.cause)?;
            } else if legacy_uninitialized {
                // Recheck before and after a create-once owner publication.
                // If evidence appears afterwards, retain the bookkeeping
                // and refuse; never delete the prior journal or owner file.
                commit_guarded_limit(
                    &owner_path,
                    &Owner { id },
                    || self.require_legacy_recovery_evidence_absent(),
                    true,
                    OWNER_LIMIT,
                )
                .map_err(|error| error.cause)?;
            } else {
                self.commit(&owner_path, &Owner { id }).map_err(|error| error.cause)?;
            }
            id
        };
        if owner.is_nil()
            || ready_owner.is_some_and(|id| id != owner)
            || library.media_root.as_ref().is_some_and(|media| media.owner != owner)
        {
            return Err(invalid("LiveWall configured media belongs to a different storage owner."));
        }
        self.require_initialized_legacy_authority(protect_legacy_startup, initialized, owner)?;
        // A new installation gets a durable manifest before a marker that says
        // one must exist. A crash between those writes is recoverable on startup.
        if creating_manifest {
            // Recheck the read-only proof immediately before create-once
            // publication. Never clobber a manifest that appeared meanwhile.
            commit_guarded_limit_phases(
                &manifest,
                &library,
                || self.require_empty_legacy_profile(),
                || self.verify(),
                true,
                MANIFEST_LIMIT,
            )
            .map_err(|error| error.cause)?;
        } else if !manifest.exists() {
            return Err(invalid("LiveWall library manifest disappeared during initialization."));
        }
        if !initialized {
            if legacy_uninitialized {
                commit_guarded_limit(
                    &ready,
                    &Owner { id: owner },
                    || self.require_legacy_recovery_evidence_absent(),
                    true,
                    OWNER_LIMIT,
                )
                .map_err(|error| error.cause)?;
            } else {
                self.commit(&ready, &Owner { id: owner }).map_err(|error| error.cause)?;
            }
        }
        self.verify()?;
        Ok((library, owner))
    }
}

/// Loaded once under the owner lock. App initialization must not reload the
/// manifest with fallback recovery or construct a different Paths base.
pub struct Startup {
    pub paths: Paths,
    pub(crate) library: Library,
    pub(crate) owner: Uuid,
    pub(crate) installation: Option<InstallMarker>,
    #[cfg(feature = "staging-support")]
    pub(crate) staging: Option<StagingBinding>,
}

impl Startup {
    /// A pending durable update must never trigger ordinary scratch cleanup.
    #[must_use]
    pub fn update_held(&self) -> bool {
        self.installation.is_some()
    }
}

/// Production-only audit phases. Neither the last phase nor any prior phase
/// proves a native reply was delivered, the helper stopped, or debt was absent
/// historically. All reopened production markers remain held for review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProductionInstallPhase {
    InitialConsentHeld,
    LateAttempted,
    LateEligibilityObserved,
    RefusedOrInterrupted,
}

impl ProductionInstallPhase {
    fn allows(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::InitialConsentHeld, Self::LateAttempted | Self::RefusedOrInterrupted)
                | (Self::LateAttempted, Self::LateEligibilityObserved | Self::RefusedOrInterrupted)
                | (Self::LateEligibilityObserved, Self::RefusedOrInterrupted)
        )
    }
}

/// Written before accepting Install. Same-build reopen (or even a newer
/// bundle) alone does not prove a previously prepared installer has settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstallMarker {
    schema: u8,
    pub(crate) owner: Uuid,
    pub(crate) generation: Uuid,
    pub(crate) from_build: u64,
    pub(crate) target_build: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) identity: Option<UpdateIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) staging: Option<StagingBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) production: Option<ProductionBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) documents: Option<UpdateDocuments>,
    // Legacy/schema-2 compatibility only. Schema 4 never uses this boolean.
    #[serde(default)]
    pub(crate) final_authorized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    production_phase: Option<ProductionInstallPhase>,
}

impl InstallMarker {
    #[cfg(test)]
    pub(crate) fn new(owner: Uuid, generation: Uuid, from_build: u64, target_build: u64) -> Self {
        Self {
            schema: 1,
            owner,
            generation,
            from_build,
            target_build,
            identity: None,
            staging: None,
            production: None,
            documents: None,
            final_authorized: false,
            production_phase: None,
        }
    }

    #[cfg(any(test, feature = "staging-support"))]
    pub(crate) fn with_staging(
        owner: Uuid,
        generation: Uuid,
        identity: UpdateIdentity,
        staging: StagingBinding,
        documents: UpdateDocuments,
    ) -> Self {
        Self {
            schema: 2,
            owner,
            generation,
            from_build: identity.from_build,
            target_build: identity.target_build,
            identity: Some(identity),
            staging: Some(staging),
            production: None,
            documents: Some(documents),
            final_authorized: false,
            production_phase: None,
        }
    }

    pub(crate) fn with_production(
        owner: Uuid,
        generation: Uuid,
        identity: UpdateIdentity,
        production: ProductionBinding,
        documents: UpdateDocuments,
    ) -> Self {
        Self {
            schema: 4,
            owner,
            generation,
            from_build: identity.from_build,
            target_build: identity.target_build,
            identity: Some(identity),
            staging: None,
            production: Some(production),
            documents: Some(documents),
            final_authorized: false,
            production_phase: Some(ProductionInstallPhase::InitialConsentHeld),
        }
    }

    fn valid_exact(self) -> bool {
        self.identity.is_some_and(|identity| {
            identity.valid() && identity.from_build == self.from_build && identity.target_build == self.target_build
        }) && self
            .documents
            .is_some_and(|docs| docs.library != [0; 32] && docs.settings.is_none_or(|digest| digest != [0; 32]))
    }

    pub(crate) fn valid_for(self, owner: Uuid) -> bool {
        !owner.is_nil()
            && self.owner == owner
            && !self.generation.is_nil()
            && self.from_build > 0
            && self.target_build > self.from_build
            && match self.schema {
                1 => {
                    self.identity.is_none()
                        && self.staging.is_none()
                        && self.production.is_none()
                        && self.documents.is_none()
                        && self.production_phase.is_none()
                        && !self.final_authorized
                }
                2 => {
                    self.valid_exact()
                        && self.production.is_none()
                        && self.production_phase.is_none()
                        && self.staging.is_some_and(StagingBinding::valid)
                }
                // Decode old production markers for a read-only hold only.
                3 => {
                    self.valid_exact()
                        && self.staging.is_none()
                        && self.production_phase.is_none()
                        && self.production.is_some_and(ProductionBinding::valid)
                }
                4 => {
                    self.valid_exact()
                        && self.staging.is_none()
                        && self.production.is_some_and(ProductionBinding::valid)
                        && self.production_phase.is_some()
                        && !self.final_authorized
                }
                _ => false,
            }
    }

    #[cfg(any(test, feature = "staging-support"))]
    pub(crate) fn matches_target(
        self,
        owner: Uuid,
        staging: StagingBinding,
        build: u64,
        cdhash: [u8; 20],
        executable: [u8; 32],
        documents: UpdateDocuments,
    ) -> bool {
        self.valid_for(owner)
            && self.final_authorized
            && self.staging == Some(staging)
            && self.documents == Some(documents)
            && self.identity.is_some_and(|id| {
                id.target_build == build && id.target_cdhash == cdhash && id.target_executable == executable
            })
    }

    pub(crate) fn matches_production_review_candidate(
        self,
        owner: Uuid,
        production: ProductionBinding,
        build: u64,
        cdhash: [u8; 20],
        executable: [u8; 32],
        documents: UpdateDocuments,
    ) -> bool {
        self.schema == 4
            && self.valid_for(owner)
            && self.production_phase == Some(ProductionInstallPhase::LateEligibilityObserved)
            && self.production == Some(production)
            && self.documents == Some(documents)
            && self.identity.is_some_and(|id| {
                id.target_build == build && id.target_cdhash == cdhash && id.target_executable == executable
            })
    }

    pub(crate) fn authorized(self) -> Option<Self> {
        (self.schema == 2 && self.valid_for(self.owner) && !self.final_authorized)
            .then_some(Self { final_authorized: true, ..self })
    }

    pub(crate) fn production_phase(self) -> Option<ProductionInstallPhase> {
        (self.schema == 4 && self.valid_for(self.owner)).then_some(self.production_phase).flatten()
    }

    pub(crate) fn advanced_production(self, next: ProductionInstallPhase) -> Option<Self> {
        self.production_phase()
            .is_some_and(|phase| phase.allows(next))
            .then_some(Self { production_phase: Some(next), ..self })
    }

    fn initial_recordable(self) -> bool {
        self.valid_for(self.owner)
            && match self.schema {
                1 => cfg!(test),
                2 => !self.final_authorized,
                4 => self.production_phase == Some(ProductionInstallPhase::InitialConsentHeld),
                _ => false,
            }
    }

    pub(crate) fn cancellation_phase(self) -> bool {
        self.schema != 1 && self.initial_recordable()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateIdentity {
    pub from_build: u64,
    pub target_build: u64,
    pub from_cdhash: [u8; 20],
    pub target_cdhash: [u8; 20],
    pub from_executable: [u8; 32],
    pub target_executable: [u8; 32],
}
impl UpdateIdentity {
    pub(crate) fn valid(self) -> bool {
        self.from_build > 0
            && self.target_build > self.from_build
            && self.from_cdhash != [0; 20]
            && self.target_cdhash != [0; 20]
            && self.from_cdhash != self.target_cdhash
            && self.from_executable != [0; 32]
            && self.target_executable != [0; 32]
            && self.from_executable != self.target_executable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StagingBinding {
    pub nonce: [u8; 16],
    pub root_dev: u64,
    pub root_ino: u64,
    pub data_dev: u64,
    pub data_ino: u64,
    pub sources_dev: u64,
    pub sources_ino: u64,
    pub key_sha256: [u8; 32],
    pub feed_sha256: [u8; 32],
}
impl StagingBinding {
    fn valid(self) -> bool {
        self.nonce != [0; 16]
            && self.root_dev != 0
            && self.root_dev == self.data_dev
            && self.root_dev == self.sources_dev
            && self.root_ino != 0
            && self.data_ino != 0
            && self.sources_ino != 0
            && self.root_ino != self.data_ino
            && self.root_ino != self.sources_ino
            && self.data_ino != self.sources_ino
            && self.key_sha256 != [0; 32]
            && self.feed_sha256 != [0; 32]
    }
    #[cfg(feature = "staging-support")]
    pub(crate) fn from_profile(profile: &crate::staging::VerifiedProfile) -> io::Result<Self> {
        use base64::Engine as _;
        let id = profile.identity();
        let nonce = decode_hex(&id.nonce).ok_or_else(|| invalid("Invalid staging nonce."))?;
        let key = base64::engine::general_purpose::STANDARD.decode(&id.public_key).map_err(io::Error::other)?;
        let binding = Self {
            nonce,
            root_dev: id.root_dev,
            root_ino: id.root_ino,
            data_dev: id.data_dev,
            data_ino: id.data_ino,
            sources_dev: id.sources_dev,
            sources_ino: id.sources_ino,
            key_sha256: Sha256::digest(key).into(),
            feed_sha256: Sha256::digest(id.feed.as_bytes()).into(),
        };
        if binding.valid() { Ok(binding) } else { Err(invalid("Invalid staging identity.")) }
    }
}

/// Production and isolated fixture bindings are deliberately disjoint schemas.
/// The application directory itself is replaced by Sparkle; bind its stable
/// canonical pathname and parent inode, plus the held control-directory inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProductionBinding {
    pub control_dev: u64,
    pub control_ino: u64,
    pub parent_dev: u64,
    pub parent_ino: u64,
    pub app_path_sha256: [u8; 32],
    pub bundle_id_sha256: [u8; 32],
    pub key_sha256: [u8; 32],
    pub feed_sha256: [u8; 32],
}
impl ProductionBinding {
    fn valid(self) -> bool {
        self.control_dev != 0
            && self.control_ino != 0
            && self.parent_dev != 0
            && self.parent_ino != 0
            && (self.control_dev, self.control_ino) != (self.parent_dev, self.parent_ino)
            && self.app_path_sha256 != [0; 32]
            && self.bundle_id_sha256 != [0; 32]
            && self.key_sha256 != [0; 32]
            && self.feed_sha256 != [0; 32]
    }
}

pub(crate) fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return None;
    }
    let mut result = [0; N];
    for (index, slot) in result.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDocuments {
    pub library: [u8; 32],
    pub settings: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct Owner {
    id: Uuid,
}

fn digest_owned(path: &Path, limit: u64) -> io::Result<Option<[u8; 32]>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let before = file.metadata()?;
    if !regular(&before) || before.mode() & 0o777 != MODE || before.len() > limit {
        return Err(invalid("Invalid update document proof."));
    }
    crate::storage::owner_only_acl(&file)?;
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += u64::try_from(count).map_err(io::Error::other)?;
        if bytes > limit {
            return Err(invalid("Update document exceeds size limit."));
        }
        hasher.update(&buffer[..count]);
    }
    let stamp = |m: &fs::Metadata| (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    if bytes != before.len()
        || stamp(&before) != stamp(&file.metadata()?)
        || stamp(&before) != stamp(&fs::symlink_metadata(path)?)
    {
        return Err(invalid("Update document changed."));
    }
    Ok(Some(hasher.finalize().into()))
}

fn read_owned(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    read_owned_mode(path, limit, None)
}

fn read_owned_mode(path: &Path, limit: u64, mode: Option<u32>) -> io::Result<Option<Vec<u8>>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return match fs::symlink_metadata(path) {
                Err(missing) if missing.kind() == io::ErrorKind::NotFound => Ok(None),
                _ => Err(error),
            };
        }
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !regular(&meta) || meta.len() > limit || mode.is_some_and(|mode| meta.mode() & 0o777 != mode) {
        return Err(invalid("Invalid LiveWall control file."));
    }
    if mode.is_some() {
        crate::storage::owner_only_acl(&file)?;
    }
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > limit) {
        return Err(invalid("LiveWall control file is too large."));
    }
    if identity(&fs::symlink_metadata(path)?) != identity(&meta) {
        return Err(invalid("LiveWall control file was replaced."));
    }
    Ok(Some(bytes))
}

fn read_settings_with(path: &Path, backup: impl FnOnce(&Path) -> io::Result<PathBuf>) -> (Settings, Option<Warning>) {
    match read_owned(path, SETTINGS_LIMIT) {
        Ok(None) => (Settings::default(), None),
        Ok(Some(bytes)) => {
            if let Ok(value) = serde_json::from_slice::<Settings>(&bytes) {
                (value, None)
            } else {
                let backup = backup(path).ok();
                (
                    Settings::default(),
                    Some(Warning {
                        message: "LiveWall settings are corrupt; restore a valid backup if needed.".into(),
                        backup,
                    }),
                )
            }
        }
        Err(_) => (
            Settings::default(),
            Some(Warning {
                message: "LiveWall settings cannot be safely read; the original was retained.".into(),
                backup: None,
            }),
        ),
    }
}

#[derive(Debug)]
pub(crate) struct CommitFailure {
    pub cause: io::Error,
    pub replaced: bool,
}

/// Atomic manifest commit. Sync the containing directory after rename.
pub(crate) fn commit_manifest<T: Serialize>(path: &Path, value: &T) -> Result<(), CommitFailure> {
    commit_guarded(path, value, || Ok(()))
}

fn commit_guarded<T: Serialize>(
    path: &Path,
    value: &T,
    verify: impl Fn() -> io::Result<()>,
) -> Result<(), CommitFailure> {
    commit_guarded_mode(path, value, verify, false)
}

fn commit_guarded_mode<T: Serialize>(
    path: &Path,
    value: &T,
    verify: impl Fn() -> io::Result<()>,
    exclusive: bool,
) -> Result<(), CommitFailure> {
    let limit = match path.file_name().and_then(std::ffi::OsStr::to_str) {
        Some("settings.json") => SETTINGS_LIMIT,
        Some(MEDIA_JOURNAL) => MEDIA_JOURNAL_LIMIT,
        Some(PRIVACY_JOURNAL) => PRIVACY_JOURNAL_LIMIT,
        Some(ARTIFACT_LEDGER | STATIC_SCREEN) => ARTIFACT_LEDGER_LIMIT,
        Some(OWNER_FILE | READY_FILE | ARTIFACT_MARKER | INSTALL_MARKER) => OWNER_LIMIT,
        _ => MANIFEST_LIMIT,
    };
    commit_guarded_limit(path, value, verify, exclusive, limit)
}

const WRITE_BUFFER: usize = 64 * 1024;

struct BoundedWriter<W> {
    inner: W,
    remaining: u64,
}
impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if u64::try_from(bytes.len()).map_or(true, |len| len > self.remaining) {
            return Err(invalid("LiveWall control file exceeds its recovery size limit."));
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= u64::try_from(written).map_err(io::Error::other)?;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// serde_json hands over every bracket and comma on its own. Without a buffer each of
// them becomes a system call, tens of thousands for a large library.
fn write_bounded<T: Serialize>(inner: impl Write, value: &T, limit: u64) -> io::Result<()> {
    let mut writer = io::BufWriter::with_capacity(WRITE_BUFFER, BoundedWriter { inner, remaining: limit });
    serde_json::to_writer_pretty(&mut writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn commit_guarded_limit<T: Serialize>(
    path: &Path,
    value: &T,
    verify: impl Fn() -> io::Result<()>,
    exclusive: bool,
    limit: u64,
) -> Result<(), CommitFailure> {
    commit_guarded_limit_phases(path, value, &verify, &verify, exclusive, limit)
}

fn commit_guarded_limit_phases<T: Serialize>(
    path: &Path,
    value: &T,
    verify_before: impl Fn() -> io::Result<()>,
    verify_after: impl Fn() -> io::Result<()>,
    exclusive: bool,
    limit: u64,
) -> Result<(), CommitFailure> {
    let before = |cause| CommitFailure { cause, replaced: false };
    let after = |cause| CommitFailure { cause, replaced: true };
    let parent = path.parent().ok_or_else(|| before(invalid("Invalid LiveWall control path.")))?;
    verify_before().map_err(before)?;
    let directory = open_directory(parent).map_err(before)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(before)?;
    if matches!(
        path.file_name().and_then(std::ffi::OsStr::to_str),
        Some(PRIVACY_JOURNAL | ARTIFACT_LEDGER | ARTIFACT_MARKER | INSTALL_MARKER | STATIC_SCREEN)
    ) {
        crate::storage::owner_only_acl(temporary.as_file()).map_err(before)?;
    }
    write_bounded(&mut temporary, value, limit).map_err(before)?;
    temporary.as_file_mut().sync_all().map_err(before)?;
    verify_before().map_err(before)?;
    if identity(&directory.metadata().map_err(before)?) != identity(&fs::symlink_metadata(parent).map_err(before)?) {
        return Err(before(invalid("LiveWall control directory changed during save.")));
    }
    if exclusive {
        temporary.persist_noclobber(path).map_err(|error| before(error.error))?;
    } else {
        temporary.persist(path).map_err(|error| before(error.error))?;
    }
    directory.sync_all().map_err(after)?;
    verify_after().map_err(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct CountingWriter {
        bytes: Vec<u8>,
        calls: usize,
    }
    impl Write for CountingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.calls += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_large_library_is_saved_in_a_few_writes_and_never_over_its_limit() {
        let items: Vec<_> =
            (0..2_000).map(|index| serde_json::json!({"id": index, "title": format!("Wallpaper {index}")})).collect();
        let mut writer = CountingWriter::default();
        write_bounded(&mut writer, &items, MANIFEST_LIMIT).unwrap();
        assert!(writer.bytes.len() > WRITE_BUFFER && writer.bytes.ends_with(b"]\n"));
        assert!(writer.calls <= writer.bytes.len() / WRITE_BUFFER + 1, "{} writes", writer.calls);
        assert_eq!(serde_json::from_slice::<Vec<serde_json::Value>>(&writer.bytes).unwrap(), items);
        let exact = u64::try_from(writer.bytes.len()).unwrap();
        write_bounded(io::sink(), &items, exact).unwrap();
        assert!(write_bounded(io::sink(), &items, exact - 1).is_err());
    }

    #[test]
    fn static_screen_journal_is_owner_only_bounded_exact_and_missing_ledger_never_reseeded() {
        let latch = RestoreDebtLatch::default();
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = lock.bootstrap(&paths).unwrap();
        let journal = serde_json::json!({"fixture":"opaque-local-proof"});
        let path = lock.root().join(STATIC_SCREEN);
        lock.save_static(&journal).unwrap();
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, MODE);
        assert_eq!(lock.load_static::<serde_json::Value>().unwrap(), Some(journal.clone()));
        let original = fs::read(&path).unwrap();
        assert!(lock.clear_static(&serde_json::json!({"fixture":"different"})).is_err());
        let oversized = "x".repeat(usize::try_from(ARTIFACT_LEDGER_LIMIT).unwrap());
        assert!(lock.save_static(&oversized).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        let update = InstallMarker::new(startup.owner, Uuid::new_v4(), 107, 108);
        assert!(lock.record_install_marker(&update, &latch).is_err());
        assert!(lock.install_marker().unwrap().is_none());
        let scratch = startup.paths.incoming_dir().join("sentinel");
        fs::write(&scratch, b"retained").unwrap();
        let owner_record = lock.root().join(OWNER_FILE);
        let ready_record = lock.root().join(READY_FILE);
        let parked_owner = lock.root().join("parked-owner");
        let parked_ready = lock.root().join("parked-ready");
        fs::rename(&owner_record, &parked_owner).unwrap();
        fs::rename(&ready_record, &parked_ready).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!owner_record.exists() && !ready_record.exists());
        fs::rename(parked_owner, owner_record).unwrap();
        fs::rename(parked_ready, ready_record).unwrap();
        let ledger = lock.root().join(ARTIFACT_LEDGER);
        let marker = lock.root().join(ARTIFACT_MARKER);
        let parked_ledger = lock.root().join("parked-ledger");
        let parked_marker = lock.root().join("parked-marker");
        fs::rename(&ledger, &parked_ledger).unwrap();
        fs::rename(&marker, &parked_marker).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!ledger.exists() && !marker.exists());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(scratch).unwrap(), b"retained");
        fs::rename(parked_ledger, ledger).unwrap();
        fs::rename(parked_marker, marker).unwrap();
        lock.clear_static(&journal).unwrap();
        assert!(lock.load_static::<serde_json::Value>().unwrap().is_none());
        let sentinel = temp.path().join("foreign");
        fs::write(&sentinel, b"untouched").unwrap();
        std::os::unix::fs::symlink(&sentinel, &path).unwrap();
        assert!(lock.load_static::<serde_json::Value>().is_err());
        assert!(lock.save_static(&journal).is_err());
        assert_eq!(fs::read(sentinel).unwrap(), b"untouched");
    }

    const FIXTURE_SWAP: &[u8] = br#"{"v":1,"mode":"per-space","surfaces":{"":{"space":"","display_id":17,"config":null,"url":"/fixture/original.png","taken_at":"1970-01-01T00:00:00Z"}}}"#;

    fn production_marker_fixture() -> (tempfile::TempDir, Paths, ControlLock, InstallMarker) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = lock.bootstrap(&paths).unwrap();
        let meta = lock.dir.metadata().unwrap();
        let binding = ProductionBinding {
            control_dev: meta.dev(),
            control_ino: meta.ino(),
            parent_dev: meta.dev(),
            parent_ino: meta.ino().wrapping_add(1).max(1),
            app_path_sha256: [1; 32],
            bundle_id_sha256: [2; 32],
            key_sha256: [3; 32],
            feed_sha256: [4; 32],
        };
        let identity = UpdateIdentity {
            from_build: 107,
            target_build: 108,
            from_cdhash: [5; 20],
            target_cdhash: [6; 20],
            from_executable: [7; 32],
            target_executable: [8; 32],
        };
        // This is a unit-test marker, not a proof of a running product image.
        let marker = InstallMarker::with_production(
            startup.owner,
            Uuid::new_v4(),
            identity,
            binding,
            lock.update_documents().unwrap(),
        );
        assert!(marker.valid_for(startup.owner));
        (temp, paths, lock, marker)
    }

    fn plant_swap_debt(lock: &ControlLock) {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(MODE)
            .open(lock.root().join("swap-state.json"))
            .unwrap();
        file.write_all(FIXTURE_SWAP).unwrap();
        file.sync_all().unwrap();
    }

    #[test]
    fn production_record_refuses_legacy_debt_and_latches_even_if_the_leaf_disappears() {
        let (_temp, _, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        plant_swap_debt(&lock);
        let error = lock.record_install_marker(&marker, &latch).unwrap_err();
        assert!(!error.replaced);
        assert!(lock.install_marker().unwrap().is_none());
        let swap = lock.root().join("swap-state.json");
        assert_eq!(fs::read(&swap).unwrap(), FIXTURE_SWAP);
        // Only a test fixture removes its own leaf. This is not a restoration.
        fs::remove_file(swap).unwrap();
        assert!(!lock.record_install_marker(&marker, &latch).unwrap_err().replaced);
        assert!(lock.install_marker().unwrap().is_none());
    }

    #[test]
    fn production_record_refuses_missing_ledger_without_creating_a_marker() {
        let (_temp, _, lock, marker) = production_marker_fixture();
        let ledger = lock.root().join(ARTIFACT_LEDGER);
        fs::remove_file(&ledger).unwrap();
        let error = lock.record_install_marker(&marker, &RestoreDebtLatch::default()).unwrap_err();
        assert!(!error.replaced);
        assert!(!ledger.exists());
        assert!(lock.install_marker().unwrap().is_none());
    }

    #[test]
    fn production_advance_and_cancel_refuse_new_pending_lease_and_preserve_debt() {
        let (_temp, _, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.record_install_marker(&marker, &latch).unwrap();
        let path = lock.root().join(INSTALL_MARKER);
        let prior = fs::read(&path).unwrap();
        // Valid synthetic ledger entry: even a pending foreign original
        // without an owned artifact is an outstanding native request.
        let token = Uuid::new_v4();
        let mut ledger: serde_json::Value = lock.artifact_ledger().unwrap().unwrap();
        ledger["leases"] = serde_json::json!([{
            "target": {"mode":"per-space","display_id":1,"display_uuid":"fixture-display","space":"fixture-space"},
            "confirmed":null,"uncertain":[],
            "pending":{"token":token,"artifact":null,"expected":"/fixture/original.png"},
            "latest":token,
        }]);
        lock.commit_artifact_ledger(&ledger).unwrap();
        let ledger_path = lock.root().join(ARTIFACT_LEDGER);
        let debt = fs::read(&ledger_path).unwrap();
        let next = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        assert!(!lock.transition_install_marker(&marker, &next, &latch).unwrap_err().replaced);
        assert_eq!(fs::read(&path).unwrap(), prior);
        assert_eq!(fs::read(&ledger_path).unwrap(), debt);
        // Cancellation must not release a live fence when current debt or a
        // prior ambiguous transition invalidates its admission.
        assert!(lock.clear_install_marker(&marker, &latch).is_err());
        assert_eq!(lock.install_marker().unwrap(), Some(marker));
        assert_eq!(fs::read(&ledger_path).unwrap(), debt);
        assert!(!latch.permits_update(false, true, || panic!("a cancellation is not a restoration")));
    }

    #[test]
    fn production_marker_guard_refuses_debt_at_each_atomic_write_boundary() {
        use std::cell::Cell;

        for authorizing in [false, true] {
            for after_rename in [false, true] {
                let (_temp, _, lock, marker) = production_marker_fixture();
                let latch = RestoreDebtLatch::default();
                if authorizing {
                    lock.record_install_marker(&marker, &latch).unwrap();
                }
                let path = lock.root().join(INSTALL_MARKER);
                let next = if authorizing {
                    marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap()
                } else {
                    marker
                };
                let calls = Cell::new(0);
                // Exercise the exact production verifier methods and atomic
                // write primitive with deterministic fixture-only interposition.
                let before = || {
                    let count = calls.get();
                    calls.set(count + 1);
                    if !after_rename && count == 1 {
                        plant_swap_debt(&lock);
                    }
                    if authorizing {
                        lock.verify_transition_install_marker(&marker, &latch)
                    } else {
                        lock.verify_record_install_marker(&marker, &latch)
                    }
                };
                let after = || {
                    if after_rename {
                        plant_swap_debt(&lock);
                    }
                    if authorizing {
                        lock.verify_transition_install_marker(&next, &latch)
                    } else {
                        lock.verify_record_install_marker(&next, &latch)
                    }
                };
                let error =
                    commit_guarded_limit_phases(&path, &next, before, after, !authorizing, OWNER_LIMIT).unwrap_err();
                assert_eq!(calls.get(), 2);
                assert_eq!(error.replaced, after_rename);
                let expected = if after_rename {
                    Some(next)
                } else if authorizing {
                    Some(marker)
                } else {
                    None
                };
                assert_eq!(lock.install_marker().unwrap(), expected);
                assert_eq!(fs::read(lock.root().join("swap-state.json")).unwrap(), FIXTURE_SWAP);
                assert!(!latch.permits_update(false, true, || Ok(true)));
            }
        }
    }

    #[test]
    fn production_reopened_observed_phase_remains_held_with_debt() {
        let (_temp, paths, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.record_install_marker(&marker, &latch).unwrap();
        let attempt = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        let observed = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
        lock.transition_install_marker(&marker, &attempt, &latch).unwrap();
        lock.transition_install_marker(&attempt, &observed, &latch).unwrap();
        let before = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        plant_swap_debt(&lock);
        drop(lock);
        let reopened = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = reopened.bootstrap(&paths).unwrap();
        assert_eq!(startup.installation, Some(observed));
        let latch = RestoreDebtLatch::default();
        let refused = observed.advanced_production(ProductionInstallPhase::RefusedOrInterrupted).unwrap();
        assert!(reopened.transition_install_marker(&observed, &refused, &latch).is_err());
        assert!(reopened.clear_install_marker(&observed, &latch).is_err());
        assert_eq!(fs::read(reopened.root().join(INSTALL_MARKER)).unwrap(), before);
        assert_eq!(fs::read(reopened.root().join("swap-state.json")).unwrap(), FIXTURE_SWAP);
    }

    #[test]
    fn legacy_production_marker_is_decoded_but_never_advanced_or_cleared() {
        let (_temp, paths, lock, marker) = production_marker_fixture();
        let legacy = InstallMarker { schema: 3, production_phase: None, final_authorized: true, ..marker };
        let latch = RestoreDebtLatch::default();
        assert!(legacy.valid_for(marker.owner));
        assert!(lock.record_install_marker(&legacy, &latch).is_err());
        // Construct a historical fixture only; the production record API
        // refuses this schema. The old bytes must remain intact on startup.
        commit_guarded_mode(
            &lock.root().join(INSTALL_MARKER),
            &legacy,
            || lock.verify_install_marker_owner(&legacy),
            true,
        )
        .unwrap();
        let prior = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        assert_eq!(lock.bootstrap(&paths).unwrap().installation, Some(legacy));
        assert!(legacy.authorized().is_none());
        assert!(legacy.advanced_production(ProductionInstallPhase::RefusedOrInterrupted).is_none());
        assert!(lock.clear_install_marker(&legacy, &latch).is_err());
        assert_eq!(fs::read(lock.root().join(INSTALL_MARKER)).unwrap(), prior);
    }

    #[test]
    fn production_owner_review_reader_and_absence_check_never_remove_fixture_marker() {
        let (_temp, paths, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.verify_install_marker_absent().unwrap();
        lock.record_install_marker(&marker, &latch).unwrap();
        assert!(lock.verify_install_marker_absent().is_err());
        assert!(lock.verify_production_recovery_candidate(&marker, &latch).is_err());
        let attempt = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        let observed = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
        lock.transition_install_marker(&marker, &attempt, &latch).unwrap();
        lock.transition_install_marker(&attempt, &observed, &latch).unwrap();
        assert!(lock.verify_production_recovery_candidate(&observed, &latch).is_err());
        let prior = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        drop(lock);
        let reopened = ControlLock::acquire(paths.control_dir()).unwrap();
        assert!(reopened.bootstrap(&paths).unwrap().update_held());
        // Unit tests cannot supply the actual running production image. An
        // exact synthetic identity/phase is therefore not a recovery grant.
        assert!(reopened.verify_production_recovery_candidate(&observed, &latch).is_err());
        let settings = reopened.root().join("settings.json");
        fs::write(&settings, b"{}\n").unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(reopened.verify_transition_install_marker(&observed, &latch).is_err());
        assert!(reopened.verify_install_marker_absent().is_err());
        assert_eq!(fs::read(reopened.root().join(INSTALL_MARKER)).unwrap(), prior);
        fs::remove_file(settings).unwrap();
        plant_swap_debt(&reopened);
        assert!(reopened.verify_transition_install_marker(&observed, &latch).is_err());
        assert!(reopened.verify_production_recovery_candidate(&observed, &latch).is_err());
        assert_eq!(fs::read(reopened.root().join(INSTALL_MARKER)).unwrap(), prior);
        assert_eq!(fs::read(reopened.root().join("swap-state.json")).unwrap(), FIXTURE_SWAP);
    }

    #[test]
    fn production_initial_cancel_and_phase_advance_require_live_creator() {
        let (_temp, paths, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.record_install_marker(&marker, &latch).unwrap();
        lock.clear_install_marker(&marker, &latch).unwrap();
        assert!(lock.install_marker().unwrap().is_none());
        let next_initial = InstallMarker { generation: Uuid::new_v4(), ..marker };
        lock.record_install_marker(&next_initial, &latch).unwrap();
        let attempt = next_initial.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        assert!(next_initial.advanced_production(ProductionInstallPhase::LateEligibilityObserved).is_none());
        assert!(
            lock.transition_install_marker(
                &next_initial,
                &InstallMarker { generation: marker.generation, ..attempt },
                &latch
            )
            .is_err()
        );
        let prior = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        drop(lock);
        let reopened = ControlLock::acquire(paths.control_dir()).unwrap();
        assert_eq!(reopened.bootstrap(&paths).unwrap().installation, Some(next_initial));
        assert!(reopened.transition_install_marker(&next_initial, &attempt, &latch).is_err());
        assert!(reopened.clear_install_marker(&next_initial, &latch).is_err());
        assert_eq!(fs::read(reopened.root().join(INSTALL_MARKER)).unwrap(), prior);
    }

    #[test]
    fn production_failed_advance_can_only_refuse_even_if_documents_are_restored() {
        let (_temp, _, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.record_install_marker(&marker, &latch).unwrap();
        let attempt = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        let refused = marker.advanced_production(ProductionInstallPhase::RefusedOrInterrupted).unwrap();
        let settings = lock.root().join("settings.json");
        assert!(!settings.exists());
        fs::write(&settings, b"{}\n").unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!lock.transition_install_marker(&marker, &attempt, &latch).unwrap_err().replaced);
        assert!(lock.transition_install_marker(&marker, &refused, &latch).is_err());
        assert_eq!(lock.install_marker().unwrap(), Some(marker));
        // Recreate the original fixture document observation, not a claim
        // that any real user data or restoration debt has been repaired.
        fs::remove_file(settings).unwrap();
        assert!(lock.transition_install_marker(&marker, &attempt, &latch).is_err());
        assert!(lock.clear_install_marker(&marker, &latch).is_err());
        lock.transition_install_marker(&marker, &refused, &latch).unwrap();
        assert_eq!(lock.install_marker().unwrap(), Some(refused));
    }

    #[test]
    fn production_refusal_is_monotone_and_never_cancellable() {
        let (_temp, _, lock, marker) = production_marker_fixture();
        let latch = RestoreDebtLatch::default();
        lock.record_install_marker(&marker, &latch).unwrap();
        let attempt = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        let observed = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
        let refused = observed.advanced_production(ProductionInstallPhase::RefusedOrInterrupted).unwrap();
        lock.transition_install_marker(&marker, &attempt, &latch).unwrap();
        lock.transition_install_marker(&attempt, &observed, &latch).unwrap();
        lock.transition_install_marker(&observed, &refused, &latch).unwrap();
        assert!(refused.advanced_production(ProductionInstallPhase::LateEligibilityObserved).is_none());
        assert!(lock.transition_install_marker(&observed, &refused, &latch).is_err());
        assert!(lock.clear_install_marker(&refused, &latch).is_err());
        assert_eq!(lock.install_marker().unwrap(), Some(refused));
    }

    #[test]
    fn production_update_hold_binds_control_inode_and_never_resets_existing_storage() {
        let latch = RestoreDebtLatch::default();
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let initial = lock.bootstrap(&paths).unwrap();
        let meta = lock.dir.metadata().unwrap();
        let binding = ProductionBinding {
            control_dev: meta.dev(),
            control_ino: meta.ino(),
            parent_dev: meta.dev(),
            parent_ino: meta.ino().wrapping_add(1).max(1),
            app_path_sha256: [1; 32],
            bundle_id_sha256: [2; 32],
            key_sha256: [3; 32],
            feed_sha256: [4; 32],
        };
        let id = UpdateIdentity {
            from_build: 107,
            target_build: 108,
            from_cdhash: [5; 20],
            target_cdhash: [6; 20],
            from_executable: [7; 32],
            target_executable: [8; 32],
        };
        let documents = lock.update_documents().unwrap();
        let marker = InstallMarker::with_production(initial.owner, Uuid::new_v4(), id, binding, documents);
        assert!(marker.valid_for(initial.owner));
        let wrong = InstallMarker {
            production: Some(ProductionBinding { control_ino: binding.control_ino.wrapping_add(2).max(1), ..binding }),
            ..marker
        };
        assert!(lock.record_install_marker(&wrong, &latch).is_err());
        assert!(lock.install_marker().unwrap().is_none());
        let scratch = initial.paths.incoming_dir().join("sentinel");
        fs::write(&scratch, b"retained").unwrap();
        lock.record_install_marker(&marker, &latch).unwrap();
        let attempt = marker.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        let after = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
        lock.transition_install_marker(&marker, &attempt, &latch).unwrap();
        lock.transition_install_marker(&attempt, &after, &latch).unwrap();
        assert!(!marker.matches_production_review_candidate(initial.owner, binding, 108, [6; 20], [8; 32], documents));
        assert!(after.matches_production_review_candidate(initial.owner, binding, 108, [6; 20], [8; 32], documents));
        assert!(!after.matches_production_review_candidate(initial.owner, binding, 107, [5; 20], [7; 32], documents));
        assert!(lock.clear_install_marker(&after, &latch).is_err());
        // Exact matching fixture values are only review evidence. There is
        // deliberately no production-completion deletion API.
        let marker_bytes = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        drop(lock);
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let reopened = lock.bootstrap(&paths).unwrap();
        assert!(reopened.update_held());
        assert_eq!(reopened.installation, Some(after));
        assert_eq!(fs::read(&scratch).unwrap(), b"retained");
        let incoming = reopened.paths.incoming_dir();
        let parked = lock.root().join("incoming-parked");
        fs::rename(&incoming, &parked).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!incoming.exists());
        assert_eq!(fs::read(parked.join("sentinel")).unwrap(), b"retained");
        assert_eq!(fs::read(lock.root().join(INSTALL_MARKER)).unwrap(), marker_bytes);
        assert_eq!(lock.update_documents().unwrap(), documents);
        fs::rename(parked, incoming).unwrap();
        assert!(lock.bootstrap(&paths).unwrap().update_held());
    }

    #[test]
    fn product_bootstrap_rejects_staging_schema_before_touching_scratch() {
        let latch = RestoreDebtLatch::default();
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = lock.bootstrap(&paths).unwrap();
        let id = UpdateIdentity {
            from_build: 9001,
            target_build: 9002,
            from_cdhash: [1; 20],
            target_cdhash: [2; 20],
            from_executable: [3; 32],
            target_executable: [4; 32],
        };
        let binding = StagingBinding {
            nonce: [1; 16],
            root_dev: 1,
            root_ino: 2,
            data_dev: 1,
            data_ino: 3,
            sources_dev: 1,
            sources_ino: 4,
            key_sha256: [5; 32],
            feed_sha256: [6; 32],
        };
        let docs = lock.update_documents().unwrap();
        let marker = InstallMarker::with_staging(startup.owner, Uuid::new_v4(), id, binding, docs);
        lock.record_install_marker(&marker, &latch).unwrap();
        let scratch = startup.paths.incoming_dir().join("sentinel");
        fs::write(&scratch, b"retained").unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert_eq!(lock.install_marker().unwrap(), Some(marker));
        assert_eq!(fs::read(scratch).unwrap(), b"retained");
        assert_eq!(lock.update_documents().unwrap(), docs);
    }

    #[test]
    fn final_authorized_marker_transition_is_atomic_exact_and_requires_target_recovery() {
        let latch = RestoreDebtLatch::default();
        let temp = tempfile::tempdir().unwrap();
        let lock = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let (_, owner) = lock.load().unwrap();
        let identity = UpdateIdentity {
            from_build: 9001,
            target_build: 9002,
            from_cdhash: [1; 20],
            target_cdhash: [2; 20],
            from_executable: [3; 32],
            target_executable: [4; 32],
        };
        let binding = StagingBinding {
            nonce: [7; 16],
            root_dev: 1,
            root_ino: 2,
            data_dev: 1,
            data_ino: 3,
            sources_dev: 1,
            sources_ino: 4,
            key_sha256: [5; 32],
            feed_sha256: [6; 32],
        };
        let documents = lock.update_documents().unwrap();
        assert_eq!(decode_hex::<2>("012f"), Some([1, 47]));
        assert_eq!(decode_hex::<2>("01AF"), None);
        let marker = InstallMarker::with_staging(owner, Uuid::new_v4(), identity, binding, documents);
        assert!(marker.valid_for(owner));
        let next = marker.authorized().unwrap();
        lock.record_install_marker(&marker, &latch).unwrap();
        let original = fs::read(lock.root().join(INSTALL_MARKER)).unwrap();
        assert!(
            lock.transition_install_marker(&marker, &InstallMarker { generation: Uuid::new_v4(), ..next }, &latch)
                .is_err()
        );
        let settings = lock.root().join("settings.json");
        // A changed document from outside the advisory owner lock is never
        // silently accepted as the old install's authority.
        fs::write(&settings, b"{}\n").unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(lock.transition_install_marker(&marker, &next, &latch).is_err());
        assert_eq!(fs::read(lock.root().join(INSTALL_MARKER)).unwrap(), original);
        fs::remove_file(settings).unwrap();
        lock.transition_install_marker(&marker, &next, &latch).unwrap();
        assert_eq!(lock.install_marker().unwrap(), Some(next));
        assert!(lock.transition_install_marker(&marker, &next, &latch).is_err());
        assert!(lock.clear_install_marker(&next, &latch).is_err());
        assert!(next.matches_target(owner, binding, 9002, [2; 20], [4; 32], documents));
        assert!(!next.matches_target(owner, binding, 9001, [1; 20], [3; 32], documents));
        assert_eq!(lock.install_marker().unwrap(), Some(next));
    }

    #[test]
    fn install_marker_is_owner_only_create_once_and_reopens_without_assuming_terminal_state() {
        let latch = RestoreDebtLatch::default();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let original = lock.bootstrap(&paths).unwrap();
        let marker = InstallMarker::new(original.owner, Uuid::new_v4(), 107, 112);
        let unrelated = InstallMarker::new(Uuid::new_v4(), marker.generation, 107, 112);
        let backwards = InstallMarker::new(original.owner, Uuid::new_v4(), 112, 107);
        assert!(lock.record_install_marker(&unrelated, &latch).is_err());
        assert!(lock.record_install_marker(&backwards, &latch).is_err());
        assert_eq!(lock.install_marker().unwrap(), None);
        lock.record_install_marker(&marker, &latch).unwrap();
        let path = lock.root().join(INSTALL_MARKER);
        let durable = fs::read(&path).unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(regular(&meta));
        assert_eq!(meta.mode() & 0o777, 0o600);
        let stale = InstallMarker::new(original.owner, Uuid::new_v4(), 107, 112);
        assert!(lock.record_install_marker(&stale, &latch).is_err());
        assert!(lock.clear_install_marker(&stale, &latch).is_err());
        assert_eq!(fs::read(&path).unwrap(), durable);
        let library_before = fs::read(lock.root().join(MANIFEST)).unwrap();
        assert!(lock.commit(&lock.root().join(MANIFEST), &Library::default()).is_err());
        assert!(lock.commit(&lock.root().join("settings.json"), &Settings::default()).is_err());
        assert!(lock.record_media_journal(&serde_json::json!({"fixture":true})).is_err());
        assert!(lock.record_privacy_journal(&serde_json::json!({"fixture":true})).is_err());
        assert_eq!(fs::read(lock.root().join(MANIFEST)).unwrap(), library_before);
        drop(lock);
        let reopened = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = reopened.bootstrap(&paths).unwrap();
        assert_eq!(startup.installation, Some(marker));
        assert_eq!(fs::read(reopened.root().join(MANIFEST)).unwrap(), library_before);
        assert_eq!(fs::read(&path).unwrap(), durable);
        // Old schema-1 holds cannot be retired even by the cancellation API.
        assert!(reopened.clear_install_marker(&marker, &latch).is_err());
        assert_eq!(reopened.install_marker().unwrap(), Some(marker));
        assert_eq!(fs::read(&path).unwrap(), durable);
    }

    #[test]
    fn malformed_aliased_or_conflicting_update_marker_never_initializes_or_overwrites_authority() {
        use std::os::unix::fs::symlink;
        let latch = RestoreDebtLatch::default();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let path = lock.root().join(INSTALL_MARKER);
        let sentinel = dir.path().join("sentinel");
        fs::write(&sentinel, b"unrelated").unwrap();
        symlink(&sentinel, &path).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!lock.root().join(MANIFEST).exists());
        assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"invalid marker").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!lock.root().join(MANIFEST).exists());
        assert_eq!(fs::read(&path).unwrap(), b"invalid marker");
        fs::remove_file(&path).unwrap();
        // A syntactically valid marker alone cannot invent a new control owner.
        let orphan = InstallMarker::new(Uuid::new_v4(), Uuid::new_v4(), 10, 11);
        lock.commit(&path, &orphan).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert!(!lock.root().join(MANIFEST).exists());
        fs::remove_file(&path).unwrap();
        let startup = lock.bootstrap(&paths).unwrap();
        let marker = InstallMarker::new(startup.owner, Uuid::new_v4(), 10, 11);
        lock.record_install_marker(&marker, &latch).unwrap();
        // The real API would never admit a concurrent journal. Simulate an
        // unexpected on-disk conflict and ensure startup doesn't resolve it.
        lock.commit(&lock.root().join(MEDIA_JOURNAL), &serde_json::json!({"fixture":true})).unwrap();
        let old = fs::read(lock.root().join(MANIFEST)).unwrap();
        assert!(lock.bootstrap(&paths).is_err());
        assert_eq!(lock.install_marker().unwrap(), Some(marker));
        assert_eq!(fs::read(lock.root().join(MANIFEST)).unwrap(), old);
        assert!(lock.root().join(MEDIA_JOURNAL).exists());
        assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
    }

    #[test]
    fn guarded_writer_refuses_snapshot_over_its_own_read_limit_without_replacing_authority() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        fs::write(&path, b"old authoritative bytes").unwrap();
        let error = commit_guarded_limit(&path, &"oversized fixture", || Ok(()), false, 5).unwrap_err();
        assert!(!error.replaced);
        assert_eq!(fs::read(&path).unwrap(), b"old authoritative bytes");
        commit_guarded_limit(&path, &"ok", || Ok(()), false, 5).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\"ok\"\n");
    }

    #[test]
    fn canonical_control_root_is_not_retargeted_by_a_parent_alias() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::create_dir_all(a.join("livewall")).unwrap();
        fs::create_dir_all(b.join("livewall")).unwrap();
        let alias = dir.path().join("alias");
        symlink(&a, &alias).unwrap();
        let logical = Paths::at(alias.join("livewall"));
        let lock = ControlLock::acquire(logical.control_dir()).unwrap();
        let startup = lock.bootstrap(&logical).unwrap();
        let sentinel = b.join("livewall/library.json");
        fs::write(&sentinel, b"unrelated").unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&b, &alias).unwrap();
        assert_eq!(startup.paths.control_dir(), lock.root());
        assert!(lock.commit(&logical.library_file(), &Library::default()).is_err());
        lock.commit(&startup.paths.library_file(), &Library::default()).unwrap();
        assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
        lock.verify().unwrap();
    }

    #[test]
    fn owner_lock_excludes_independent_openers_and_never_unlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("control");
        let first = ControlLock::acquire(&root).unwrap();
        assert_eq!(ControlLock::acquire(&root).err().unwrap().kind(), io::ErrorKind::WouldBlock);
        let inode = identity(&fs::metadata(root.join("owner.lock")).unwrap());
        drop(first);
        let second = ControlLock::acquire(&root).unwrap();
        assert_eq!(identity(&fs::metadata(root.join("owner.lock")).unwrap()), inode);
        second.verify().unwrap();
    }

    #[test]
    fn owner_lock_rejects_symlink_hardlink_and_replaced_inode() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("control");
        fs::create_dir(&root).unwrap();
        let sentinel = dir.path().join("sentinel");
        fs::write(&sentinel, b"untouched").unwrap();
        symlink(&sentinel, root.join("owner.lock")).unwrap();
        assert!(ControlLock::acquire(&root).is_err());
        fs::remove_file(root.join("owner.lock")).unwrap();
        fs::hard_link(&sentinel, root.join("owner.lock")).unwrap();
        assert!(ControlLock::acquire(&root).is_err());
        fs::remove_file(root.join("owner.lock")).unwrap();
        let guard = ControlLock::acquire(&root).unwrap();
        fs::rename(root.join("owner.lock"), root.join("renamed.lock")).unwrap();
        fs::write(root.join("owner.lock"), b"new").unwrap();
        assert!(guard.verify().is_err());
        let manifest = root.join("library.json");
        fs::write(&manifest, b"old authoritative data").unwrap();
        let failure = guard.commit(&manifest, &Library::default()).unwrap_err();
        assert!(!failure.replaced);
        assert_eq!(fs::read(&manifest).unwrap(), b"old authoritative data");
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
    }

    #[test]
    fn settings_corruption_backup_failure_and_special_paths_retain_originals() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert!(read_settings_with(&path, |_| panic!("missing is not corrupt")).1.is_none());
        fs::write(&path, b"not json").unwrap();
        let (_, warning) =
            read_settings_with(&path, |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected")));
        assert!(warning.unwrap().backup.is_none());
        assert_eq!(fs::read(&path).unwrap(), b"not json");
        let (_, warning) = read_settings_with(&path, crate::store::damaged_backup);
        let moved = warning.unwrap().backup.unwrap();
        assert_eq!(fs::read(moved).unwrap(), b"not json");
        assert!(!path.exists());
        let sentinel = dir.path().join("sentinel");
        fs::write(&sentinel, b"untouched").unwrap();
        symlink(&sentinel, &path).unwrap();
        let (_, warning) = read_settings_with(&path, |_| panic!("symlink must not be backed up"));
        assert!(warning.unwrap().backup.is_none());
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    }

    #[test]
    fn control_manifest_fifo_is_refused_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&dir.path().join("control")).unwrap();
        let path = guard.root().join(MANIFEST);
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(guard.load().is_err());
        assert!(std::fs::symlink_metadata(path).is_ok());
    }

    fn owned_fixture_dirs(root: &Path, relative: &str) -> PathBuf {
        let mut current = root.to_path_buf();
        for leaf in relative.split('/') {
            current.push(leaf);
            if !current.exists() {
                fs::DirBuilder::new().mode(ROOT_MODE).create(&current).unwrap();
            }
        }
        current
    }

    fn assert_no_manifest_initialization(root: &Path) {
        for leaf in [MANIFEST, OWNER_FILE, READY_FILE] {
            assert!(fs::symlink_metadata(root.join(leaf)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
        }
    }

    #[test]
    fn product_first_run_with_legacy_swap_preserves_profile_before_initialization() {
        use std::os::unix::fs::symlink;

        let legacy = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        let settings = br#"{"muted":true}"#;
        let empty_space = br#"{"v":1,"mode":"per-space","surfaces":{"":{"space":"","display_id":17,"config":"fixture-opaque","url":"/fixture/original.png","taken_at":"1970-01-01T00:00:00Z"}}}"#;
        for kind in ["legacy-empty-space", "empty", "malformed", "directory", "symlink", "dangling"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = Paths::at(temp.path().join("control"));
            let guard = ControlLock::acquire(paths.control_dir()).unwrap();
            let manifest = guard.root().join(MANIFEST);
            let settings_path = guard.root().join("settings.json");
            fs::write(&manifest, legacy).unwrap();
            fs::write(&settings_path, settings).unwrap();
            let media = owned_fixture_dirs(guard.root(), "Wallpapers").join("fixture.bin");
            fs::write(&media, b"preserve synthetic media").unwrap();
            let before = [&manifest, &settings_path, &media].map(|p| identity(&fs::symlink_metadata(p).unwrap()));
            let swap = guard.root().join("swap-state.json");
            let sentinel = temp.path().join("unrelated-sentinel");
            fs::write(&sentinel, b"untouched target").unwrap();
            match kind {
                "legacy-empty-space" => fs::write(&swap, empty_space).unwrap(),
                "empty" => fs::write(&swap, b"").unwrap(),
                "malformed" => fs::write(&swap, b"invalid recovery file").unwrap(),
                "directory" => {
                    fs::DirBuilder::new().mode(ROOT_MODE).create(&swap).unwrap();
                    fs::write(swap.join("retained"), b"retained").unwrap();
                }
                "symlink" => symlink(&sentinel, &swap).unwrap(),
                "dangling" => symlink(temp.path().join("absent"), &swap).unwrap(),
                _ => unreachable!(),
            }
            let swap_before = fs::symlink_metadata(&swap).unwrap();
            let raw = swap_before.is_file().then(|| fs::read(&swap).unwrap());
            let link = swap_before.file_type().is_symlink().then(|| fs::read_link(&swap).unwrap());

            let Err(error) = guard.bootstrap(&paths) else {
                panic!("unexpected legacy initialization: {kind}");
            };
            assert!(
                error
                    .get_ref()
                    .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>),
                "{kind}: {error}"
            );
            for leaf in [OWNER_FILE, READY_FILE, ARTIFACT_LEDGER, ARTIFACT_MARKER] {
                assert!(
                    fs::symlink_metadata(guard.root().join(leaf)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                );
            }
            assert_eq!(fs::read(&manifest).unwrap(), legacy);
            assert_eq!(fs::read(&settings_path).unwrap(), settings);
            assert_eq!(fs::read(&media).unwrap(), b"preserve synthetic media");
            assert_eq!(
                [&manifest, &settings_path, &media].map(|p| identity(&fs::symlink_metadata(p).unwrap())),
                before
            );
            assert_eq!(identity(&fs::symlink_metadata(&swap).unwrap()), identity(&swap_before));
            if let Some(raw) = raw {
                assert_eq!(fs::read(&swap).unwrap(), raw);
            }
            if let Some(link) = link {
                assert_eq!(fs::read_link(&swap).unwrap(), link);
            }
            if kind == "directory" {
                assert_eq!(fs::read(swap.join("retained")).unwrap(), b"retained");
            }
            assert_eq!(fs::read(&sentinel).unwrap(), b"untouched target");
        }
    }

    #[test]
    fn uninitialized_partial_owner_with_legacy_swap_is_retained_and_initialized_profiles_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let bytes = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        let manifest = guard.root().join(MANIFEST);
        fs::write(&manifest, bytes).unwrap();
        let owner = Uuid::new_v4();
        let owner_path = guard.root().join(OWNER_FILE);
        let owner_bytes = serde_json::to_vec(&Owner { id: owner }).unwrap();
        fs::write(&owner_path, &owner_bytes).unwrap();
        let swap = guard.root().join("swap-state.json");
        fs::write(&swap, b"unresolved original evidence").unwrap();
        let owner_stamp = identity(&fs::symlink_metadata(&owner_path).unwrap());

        let error = guard.load().unwrap_err();
        assert!(
            error.get_ref().is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert_eq!(fs::read(&owner_path).unwrap(), owner_bytes);
        assert_eq!(identity(&fs::symlink_metadata(&owner_path).unwrap()), owner_stamp);
        assert_eq!(fs::read(&manifest).unwrap(), bytes);
        assert_eq!(fs::read(&swap).unwrap(), b"unresolved original evidence");
        assert!(!guard.root().join(READY_FILE).exists());

        // Merely publishing READY does not establish artwork authority.
        fs::write(guard.root().join(READY_FILE), &owner_bytes).unwrap();
        let error = guard.load().unwrap_err();
        assert!(
            error.get_ref().is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert_eq!(fs::read(guard.root().join(READY_FILE)).unwrap(), owner_bytes);
        assert_eq!(fs::read(&owner_path).unwrap(), owner_bytes);
        assert_eq!(fs::read(&swap).unwrap(), b"unresolved original evidence");
        for leaf in [ARTIFACT_LEDGER, ARTIFACT_MARKER] {
            assert!(fs::symlink_metadata(guard.root().join(leaf)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
        }

        // A separate, truly initialized fixture has existing typed artwork
        // authority and keeps the ordinary initialized recovery path.
        let complete = tempfile::tempdir().unwrap();
        let paths = Paths::at(complete.path().join("control"));
        let guard = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = guard.bootstrap(&paths).unwrap();
        crate::engine::artifacts::verify_initialized(&guard, startup.owner).unwrap();
        let swap = guard.root().join("swap-state.json");
        fs::write(&swap, b"established initialized recovery evidence").unwrap();
        let before = [ARTIFACT_LEDGER, ARTIFACT_MARKER].map(|leaf| fs::read(guard.root().join(leaf)).unwrap());
        assert_eq!(guard.load().unwrap(), (Library::default(), startup.owner));
        assert_eq!(fs::read(&swap).unwrap(), b"established initialized recovery evidence");
        assert_eq!([ARTIFACT_LEDGER, ARTIFACT_MARKER].map(|leaf| fs::read(guard.root().join(leaf)).unwrap()), before);
    }

    #[test]
    fn legacy_swap_gate_rechecks_before_and_after_create_once_owner_publication() {
        use std::cell::Cell;

        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let manifest = guard.root().join(MANIFEST);
        fs::write(&manifest, br#"{"v":1,"items":[],"folders":[],"placement":{}}"#).unwrap();
        let swap = guard.root().join("swap-state.json");
        let owner_path = guard.root().join(OWNER_FILE);
        let value = Owner { id: Uuid::new_v4() };
        let calls = Cell::new(0);
        let verify_before = || {
            let call = calls.get();
            calls.set(call + 1);
            if call == 1 {
                fs::write(&swap, b"appeared before commit")?;
            }
            guard.require_legacy_recovery_evidence_absent()
        };
        let refused = commit_guarded_limit_phases(
            &owner_path,
            &value,
            verify_before,
            || guard.require_legacy_recovery_evidence_absent(),
            true,
            OWNER_LIMIT,
        )
        .unwrap_err();
        assert!(!refused.replaced);
        assert!(
            refused
                .cause
                .get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert!(!owner_path.exists());
        assert_eq!(fs::read(&swap).unwrap(), b"appeared before commit");
        // New isolated fixture for a late observation; no old evidence is
        // removed or reused as a false authorization.
        let later = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&later.path().join("control")).unwrap();
        fs::write(guard.root().join(MANIFEST), br#"{"v":1,"items":[],"folders":[],"placement":{}}"#).unwrap();
        let swap = guard.root().join("swap-state.json");
        let owner_path = guard.root().join(OWNER_FILE);
        let refused = commit_guarded_limit_phases(
            &owner_path,
            &value,
            || guard.require_legacy_recovery_evidence_absent(),
            || {
                fs::write(&swap, b"appeared after commit")?;
                guard.require_legacy_recovery_evidence_absent()
            },
            true,
            OWNER_LIMIT,
        )
        .unwrap_err();
        assert!(refused.replaced);
        assert!(
            refused
                .cause
                .get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        let written = fs::read(&owner_path).unwrap();
        assert_eq!(serde_json::from_slice::<Owner>(&written).unwrap().id, value.id);
        let error = guard.load().unwrap_err();
        assert!(
            error.get_ref().is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert_eq!(fs::read(&owner_path).unwrap(), written);
        assert_eq!(fs::read(&swap).unwrap(), b"appeared after commit");
        assert!(!guard.root().join(READY_FILE).exists());
    }

    #[test]
    fn late_ready_refusal_survives_reopen_without_artwork_authority() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let guard = ControlLock::acquire(paths.control_dir()).unwrap();
        let manifest = guard.root().join(MANIFEST);
        let bytes = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        fs::write(&manifest, bytes).unwrap();
        let owner = Owner { id: Uuid::new_v4() };
        let owner_path = guard.root().join(OWNER_FILE);
        guard.commit(&owner_path, &owner).unwrap();
        let ready_path = guard.root().join(READY_FILE);
        let swap = guard.root().join("swap-state.json");
        let refused = commit_guarded_limit_phases(
            &ready_path,
            &owner,
            || guard.require_legacy_recovery_evidence_absent(),
            || {
                fs::write(&swap, b"appeared after ready publication")?;
                guard.require_legacy_recovery_evidence_absent()
            },
            true,
            OWNER_LIMIT,
        )
        .unwrap_err();
        assert!(refused.replaced);
        assert!(
            refused
                .cause
                .get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        let written = fs::read(&ready_path).unwrap();
        let owner_bytes = fs::read(&owner_path).unwrap();
        assert_eq!(serde_json::from_slice::<Owner>(&written).unwrap().id, owner.id);
        let ready_identity = identity(&fs::symlink_metadata(&ready_path).unwrap());
        drop(guard);

        let reopened = ControlLock::acquire(paths.control_dir()).unwrap();
        let Err(error) = reopened.bootstrap(&paths) else {
            panic!("incomplete legacy authority bypassed the late READY refusal");
        };
        assert!(
            error.get_ref().is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert_eq!(fs::read(&ready_path).unwrap(), written);
        assert_eq!(identity(&fs::symlink_metadata(&ready_path).unwrap()), ready_identity);
        assert_eq!(fs::read(&owner_path).unwrap(), owner_bytes);
        assert_eq!(fs::read(&manifest).unwrap(), bytes);
        assert_eq!(fs::read(&swap).unwrap(), b"appeared after ready publication");
        for leaf in [ARTIFACT_LEDGER, ARTIFACT_MARKER] {
            assert!(
                fs::symlink_metadata(reopened.root().join(leaf)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            );
        }
    }

    #[test]
    fn initialized_profile_with_recovery_evidence_requires_full_existing_artwork_authority() {
        use std::os::unix::fs::symlink;

        for fault in
            ["missing-marker", "missing-ledger", "corrupt-marker", "foreign-marker", "corrupt-ledger", "linked-ledger"]
        {
            let temp = tempfile::tempdir().unwrap();
            let paths = Paths::at(temp.path().join("control"));
            let guard = ControlLock::acquire(paths.control_dir()).unwrap();
            let startup = guard.bootstrap(&paths).unwrap();
            crate::engine::artifacts::verify_initialized(&guard, startup.owner).unwrap();
            let marker = guard.root().join(ARTIFACT_MARKER);
            let ledger = guard.root().join(ARTIFACT_LEDGER);
            let parked = guard.root().join("parked-authority");
            match fault {
                "missing-marker" => fs::rename(&marker, &parked).unwrap(),
                "missing-ledger" => fs::rename(&ledger, &parked).unwrap(),
                "corrupt-marker" => fs::write(&marker, b"corrupt").unwrap(),
                "foreign-marker" => {
                    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
                    let foreign =
                        if startup.owner == Uuid::from_u128(1) { Uuid::from_u128(2) } else { Uuid::from_u128(1) };
                    value["owner"] = serde_json::json!(foreign);
                    guard.commit_artifact_ledger_marker(&value).unwrap();
                }
                "corrupt-ledger" => fs::write(&ledger, b"corrupt").unwrap(),
                "linked-ledger" => {
                    fs::rename(&ledger, &parked).unwrap();
                    symlink(&parked, &ledger).unwrap();
                }
                _ => unreachable!(),
            }
            // Capture only synthetic fixture identities/contents, never follow
            // the deliberately linked ledger after the failed initialization.
            let snapshot = |p: &PathBuf| match fs::symlink_metadata(p) {
                Ok(meta) => {
                    let bytes = meta.is_file().then(|| fs::read(p).unwrap());
                    let link = meta.file_type().is_symlink().then(|| fs::read_link(p).unwrap());
                    Some((identity(&meta), bytes, link))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => panic!("fixture metadata unavailable: {error}"),
            };
            let evidence = [&marker, &ledger, &parked].map(snapshot);
            let swap = guard.root().join("swap-state.json");
            fs::write(&swap, b"retained recovery evidence").unwrap();
            let Err(error) = guard.bootstrap(&paths) else {
                panic!("incomplete artwork authority accepted: {fault}");
            };
            assert!(
                error
                    .get_ref()
                    .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>),
                "{fault}: {error}"
            );
            let after = [&marker, &ledger, &parked].map(snapshot);
            assert_eq!(after, evidence);
            assert_eq!(fs::read(&swap).unwrap(), b"retained recovery evidence");
        }
    }

    #[test]
    fn recognized_legacy_swap_backup_refuses_initialization_without_opening_it() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let guard = ControlLock::acquire(paths.control_dir()).unwrap();
        let manifest = guard.root().join(MANIFEST);
        let bytes = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        fs::write(&manifest, bytes).unwrap();
        let swap = guard.root().join("swap-state.json");
        guard.require_legacy_recovery_evidence_absent().unwrap();
        // Nonmatching incidental names are not historical swap backups.
        fs::write(guard.root().join("unrelated-swap-state-damaged-0"), b"unrelated").unwrap();
        guard.require_legacy_recovery_evidence_absent().unwrap();
        fs::write(&swap, b"retained damaged original").unwrap();
        let backup = crate::store::damaged_backup(&swap).unwrap();
        assert!(!swap.exists());
        let meta = fs::symlink_metadata(&backup).unwrap();
        let Err(error) = guard.bootstrap(&paths) else {
            panic!("historical swap backup was ignored");
        };
        assert!(
            error.get_ref().is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
        );
        assert_eq!(fs::read(&backup).unwrap(), b"retained damaged original");
        assert_eq!(identity(&fs::symlink_metadata(&backup).unwrap()), identity(&meta));
        assert_eq!(fs::read(&manifest).unwrap(), bytes);
        for leaf in [OWNER_FILE, READY_FILE, ARTIFACT_LEDGER, ARTIFACT_MARKER] {
            assert!(fs::symlink_metadata(guard.root().join(leaf)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
        }
    }

    #[test]
    fn missing_uninitialized_manifest_can_initialize_only_proven_empty_profile() {
        for precreated in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
            if precreated {
                for relative in [
                    "Wallpapers",
                    "Incoming",
                    "Thumbs",
                    "Stills",
                    "Icons",
                    "Tools",
                    "private/Wallpapers",
                    "private/Incoming",
                    "private/Thumbs",
                    "private/Stills",
                ] {
                    owned_fixture_dirs(guard.root(), relative);
                }
                // The old layout's unindexed marker is not a user library.
                fs::write(guard.root().join("private/.metadata_never_index"), b"").unwrap();
            }
            guard.require_empty_legacy_profile().unwrap();
            let (library, owner) = guard.load().unwrap();
            assert_eq!(library, Library::default());
            assert!(!owner.is_nil());
            assert_eq!(guard.load().unwrap(), (library, owner));
            assert!(guard.root().join(MANIFEST).is_file() && guard.root().join(READY_FILE).is_file());
        }
    }

    #[test]
    fn missing_uninitialized_manifest_never_resets_nonempty_legacy_media() {
        for relative in [
            "Wallpapers",
            "private/Wallpapers",
            "Incoming",
            "private/Incoming",
            "Stills",
            "private/Stills",
            "Thumbs",
            "Icons",
            "Tools",
            "Wallpaper Engine",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
            let directory = owned_fixture_dirs(guard.root(), relative);
            let media = directory.join("fixture.bin");
            fs::write(&media, b"preserve synthetic media").unwrap();
            let before = fs::symlink_metadata(&media).unwrap();
            assert!(guard.load().is_err(), "legacy media must refuse initialization");
            assert_no_manifest_initialization(guard.root());
            assert_eq!(fs::read(&media).unwrap(), b"preserve synthetic media");
            assert_eq!(identity(&fs::symlink_metadata(&media).unwrap()), identity(&before));
        }
    }

    #[test]
    fn missing_uninitialized_manifest_never_interprets_settings_or_journal_as_empty() {
        let old_swap = br#"{"v":1,"mode":"per-space","surfaces":{"":{"space":"","display_id":17,"config":"fixture-opaque","url":"/fixture/original.png","taken_at":"1970-01-01T00:00:00Z"}}}"#;
        for (leaf, payload) in [
            ("settings.json", b"{}".as_slice()),
            (
                "settings.json",
                br#"{"copy_added_files":false,"scenes":{"engine_folder":"/fixture/externals"}}"#.as_slice(),
            ),
            ("settings.json", b"malformed".as_slice()),
            ("swap-state.json", old_swap.as_slice()),
            ("swap-state.json", b"".as_slice()),
            (ARTIFACT_LEDGER, b"opaque prior ledger".as_slice()),
            (ARTIFACT_MARKER, b"opaque prior marker".as_slice()),
            (MEDIA_JOURNAL, b"opaque prior conversion".as_slice()),
            (PRIVACY_JOURNAL, b"opaque prior privacy journal".as_slice()),
            (STATIC_SCREEN, b"opaque older desktop state".as_slice()),
            (INSTALL_MARKER, b"opaque older install state".as_slice()),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
            let path = guard.root().join(leaf);
            fs::write(&path, payload).unwrap();
            assert!(guard.load().is_err());
            assert_no_manifest_initialization(guard.root());
            assert_eq!(fs::read(&path).unwrap(), payload);
        }
    }

    #[test]
    fn missing_uninitialized_manifest_preserves_all_known_legacy_damaged_backups() {
        use std::os::unix::fs::symlink;

        for stem in ["library", "settings", "swap-state"] {
            for kind in ["directory", "file", "symlink"] {
                let temp = tempfile::tempdir().unwrap();
                let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
                let synthetic = b"preserve historical backup fixture";
                let path = guard.root().join(format!("{stem}-damaged-0-fixture"));
                let (backup, payload) = match kind {
                    "directory" => {
                        let source = guard.root().join(format!("{stem}.json"));
                        fs::write(&source, synthetic).unwrap();
                        let payload = crate::store::damaged_backup(&source).unwrap();
                        assert!(!source.exists());
                        (payload.parent().unwrap().to_path_buf(), payload)
                    }
                    "file" => {
                        fs::write(&path, synthetic).unwrap();
                        (path.clone(), path)
                    }
                    "symlink" => {
                        let sentinel = temp.path().join("foreign-sentinel");
                        fs::write(&sentinel, synthetic).unwrap();
                        symlink(&sentinel, &path).unwrap();
                        (path, sentinel)
                    }
                    _ => unreachable!(),
                };
                let original = fs::symlink_metadata(&backup).unwrap();
                assert!(guard.load().is_err());
                assert_no_manifest_initialization(guard.root());
                assert_eq!(identity(&fs::symlink_metadata(&backup).unwrap()), identity(&original));
                assert_eq!(fs::read(&payload).unwrap(), synthetic);
                if kind == "symlink" {
                    assert_eq!(fs::read_link(&backup).unwrap(), payload);
                }
            }
        }
    }

    #[test]
    fn legacy_damaged_backup_probe_rechecks_root_and_preserves_valid_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        // Nonmatching incidental names are not interpreted as backup evidence.
        fs::write(guard.root().join("unrelated-library-damaged-fixture"), b"unrelated").unwrap();
        fs::write(guard.root().join("library-damaged"), b"unrelated").unwrap();
        guard.require_empty_legacy_profile().unwrap();
        guard.require_empty_legacy_profile().unwrap();
        let backup = guard.root().join("settings-damaged-0-fixture");
        fs::write(&backup, b"preserve backup").unwrap();
        assert!(guard.load().is_err());
        assert_no_manifest_initialization(guard.root());

        // A separately supplied valid manifest remains authoritative; this
        // absence guard never consumes or rewrites backups on that route.
        let manifest = guard.root().join(MANIFEST);
        let original = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        fs::write(&manifest, original).unwrap();
        let (library, _) = guard.load().unwrap();
        assert_eq!(library, Library::default());
        assert_eq!(fs::read(manifest).unwrap(), original);
        assert_eq!(fs::read(backup).unwrap(), b"preserve backup");
    }

    #[test]
    fn legacy_inventory_refuses_aliases_wrong_types_and_non_owner_only_directories() {
        use std::os::unix::fs::symlink;

        for kind in [
            "media-link",
            "private-link",
            "dangling-link",
            "media-file",
            "wide-mode",
            "hardlinked-media",
            "settings-link",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
            let foreign = owned_fixture_dirs(temp.path(), "foreign");
            let sentinel = foreign.join("sentinel");
            fs::write(&sentinel, b"foreign sentinel").unwrap();
            let library_media = guard.root().join("Wallpapers");
            match kind {
                "media-link" => symlink(&foreign, &library_media).unwrap(),
                "private-link" => symlink(&foreign, guard.root().join("private")).unwrap(),
                "dangling-link" => symlink(temp.path().join("absent"), &library_media).unwrap(),
                "media-file" => fs::write(&library_media, b"unclassified").unwrap(),
                "wide-mode" => {
                    fs::DirBuilder::new().mode(0o700).create(&library_media).unwrap();
                    fs::set_permissions(&library_media, fs::Permissions::from_mode(0o755)).unwrap();
                }
                "hardlinked-media" => {
                    owned_fixture_dirs(guard.root(), "Wallpapers");
                    fs::hard_link(&sentinel, library_media.join("hardlink")).unwrap();
                }
                "settings-link" => symlink(&sentinel, guard.root().join("settings.json")).unwrap(),
                _ => unreachable!(),
            }
            assert!(guard.load().is_err());
            assert_no_manifest_initialization(guard.root());
            assert_eq!(fs::read(&sentinel).unwrap(), b"foreign sentinel");
            if kind == "media-file" {
                assert_eq!(fs::read(library_media).unwrap(), b"unclassified");
            }
        }
    }

    #[test]
    fn legacy_inventory_repeated_scans_never_reuse_a_directory_eof() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let directory = owned_fixture_dirs(guard.root(), "Wallpapers");
        let file = legacy_owned_dir(&guard.dir, c"Wallpapers").unwrap().unwrap();
        require_empty_legacy_directory(&file).unwrap();
        require_empty_legacy_directory(&file).unwrap();
        let media = directory.join("late-fixture.png");
        fs::write(&media, b"late synthetic media").unwrap();
        assert!(require_empty_legacy_directory(&file).is_err());
        assert_eq!(fs::read(media).unwrap(), b"late synthetic media");
        assert_no_manifest_initialization(guard.root());
    }

    #[test]
    fn legacy_inventory_directory_replacement_invalidates_held_proof() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let original = owned_fixture_dirs(guard.root(), "Wallpapers");
        let file = legacy_owned_dir(&guard.dir, c"Wallpapers").unwrap().unwrap();
        let before = file.metadata().unwrap();
        require_empty_legacy_directory(&file).unwrap();
        fs::rename(&original, guard.root().join("parked-wallpapers")).unwrap();
        owned_fixture_dirs(guard.root(), "Wallpapers");
        assert!(verify_legacy_dir(&guard.dir, c"Wallpapers", &file, &before).is_err());
        assert_no_manifest_initialization(guard.root());
    }

    #[test]
    fn legacy_manifest_probe_rechecks_exact_absence_and_root_identity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("control");
        let guard = ControlLock::acquire(&root).unwrap();
        guard.require_empty_legacy_profile().unwrap();
        let manifest = guard.root().join(MANIFEST);
        fs::write(&manifest, b"appeared during migration").unwrap();
        assert!(guard.require_empty_legacy_profile().is_err());
        assert_eq!(fs::read(&manifest).unwrap(), b"appeared during migration");
        let parked = temp.path().join("parked");
        fs::rename(guard.root(), &parked).unwrap();
        owned_fixture_dirs(temp.path(), "control");
        fs::write(root.join("sentinel"), b"replacement root").unwrap();
        assert!(guard.load().is_err());
        assert_no_manifest_initialization(&root);
        assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"replacement root");
        assert_eq!(fs::read(parked.join(MANIFEST)).unwrap(), b"appeared during migration");
    }

    #[test]
    fn valid_old_manifest_with_media_loads_without_rewriting_legacy_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let media_dir = owned_fixture_dirs(guard.root(), "Wallpapers");
        let id = Uuid::new_v4();
        let media = media_dir.join(format!("{id}.png"));
        fs::write(&media, b"synthetic path inventory").unwrap();
        let legacy = serde_json::json!({
            "v":1,"items":[{"id":id,"kind":"image","path":media,"title":"Fixture","added_at":"1970-01-01T00:00:00Z"}],
            "folders":[],"placement":{"spaces":{"":{"item":id}}}
        });
        let bytes = serde_json::to_vec(&legacy).unwrap();
        let manifest = guard.root().join(MANIFEST);
        fs::write(&manifest, &bytes).unwrap();
        let (library, owner) = guard.load().unwrap();
        assert_eq!(library.items.len(), 1);
        assert_eq!(library.items[0].id, id);
        assert_eq!(library.placement.spaces.get("").unwrap().item, Some(id));
        assert!(!owner.is_nil());
        assert_eq!(fs::read(manifest).unwrap(), bytes);
        assert_eq!(fs::read(media).unwrap(), b"synthetic path inventory");
    }

    #[test]
    fn initialized_manifest_cannot_silently_disappear_or_be_replaced_by_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&dir.path().join("control")).unwrap();
        let (_, owner) = guard.load().unwrap();
        assert_eq!(guard.load().unwrap().1, owner);
        let manifest = guard.root().join(MANIFEST);
        fs::write(&manifest, b"{bad").unwrap();
        assert!(guard.load().is_err());
        assert_eq!(fs::read(&manifest).unwrap(), b"{bad");
        fs::remove_file(&manifest).unwrap();
        assert!(guard.load().is_err());
        assert!(!manifest.exists());
    }
}
