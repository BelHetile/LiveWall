//! The control root owns the authoritative manifest independently of the IPC socket.
//! Keep the lock inode for the process lifetime; unlinking it permits split-brain writers.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::model::{Library, Settings};
use crate::opening::{Notice, Refusal};
use crate::paths::Paths;
use crate::store::Warning;
use crate::update_plan::{InstallMarker, LastUpdate};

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
// Metadata is bounded separately from media bytes. Existing library JSON can be
// large, but an invalid or oversized manifest is never replaced with an empty one.
const MANIFEST_LIMIT: u64 = 256 * 1024 * 1024;
const SETTINGS_LIMIT: u64 = 32 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DocumentStamp {
    identity: (u64, u64),
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// Held until all workers are shut down, not just until the socket is removed.
pub struct ControlLock {
    root: PathBuf,
    dir: File,
    lock: File,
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
        let guard = Self { root, dir, lock };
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

    /// The caller holds this lock through shutdown. Only after reading the
    /// authoritative manifest may Paths validate the configured media volume.
    pub fn bootstrap(&self, paths: &Paths) -> io::Result<Startup> {
        self.bootstrap_checked(paths, true, |_| Ok(()))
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
        let mut startup = self.bootstrap_checked(paths, false, |library| {
            profile.verify_paths()?;
            check_settings()?;
            crate::app::staging_guard::validate_library(paths, library)
        })?;
        startup.staging = Some(binding);
        Ok(startup)
    }

    fn bootstrap_checked(
        &self,
        paths: &Paths,
        repair: bool,
        preflight: impl FnOnce(&Library) -> io::Result<()>,
    ) -> io::Result<Startup> {
        if paths.control_dir().canonicalize()? != self.root {
            return Err(invalid("LiveWall control root does not match the locked directory."));
        }
        if self.load_static::<serde_json::Value>()?.is_some() {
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
        let (library, owner, notice) = self.load_checked(repair)?;
        preflight(&library)?;
        let conversion = self.media_journal::<serde_json::Value>()?.is_some();
        let privacy = self.privacy_journal::<serde_json::Value>()?.is_some();
        if conversion && privacy {
            return Err(invalid("Conflicting media transactions require recovery."));
        }
        let paths = paths.with_control_root(self.root()).with_media_root(library.media_root.as_ref());
        if let Some(root) = paths.media_root()
            && !Path::new(&root.path).exists()
        {
            return Err(Refusal::MediaAway((&root.path).into()).into());
        }
        paths.ensure()?;
        if privacy
            && (self.artifact_ledger::<serde_json::Value>()?.is_none()
                || self.artifact_ledger_marker::<serde_json::Value>()?.is_none())
        {
            return Err(invalid("Privacy relocation artwork authority is missing. Media has been retained."));
        }
        crate::engine::artifacts::initialize(self, &paths, &library, owner)?;
        crate::media::transaction::recover(self, &paths, &library, owner)?;
        crate::media::privacy_transaction::recover(self, &paths, &library, owner)?;
        self.verify()?;
        Ok(Startup {
            paths,
            library,
            owner,
            notice,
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
        if self.privacy_journal::<serde_json::Value>().map_or(true, |value| value.is_some()) {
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
        if self.media_journal::<serde_json::Value>().map_or(true, |value| value.is_some()) {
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

    /// The update that was being installed when `LiveWall` ended.
    pub(crate) fn last_update(&self) -> LastUpdate {
        match self.private_control_document(INSTALL_MARKER, OWNER_LIMIT) {
            Ok(marker) => marker.map_or(LastUpdate::None, LastUpdate::Recorded),
            Err(error) => {
                tracing::warn!(%error, "cannot read the record of the last update");
                LastUpdate::Unreadable
            }
        }
    }

    pub(crate) fn record_install_marker(&self, marker: &InstallMarker) -> Result<(), CommitFailure> {
        self.commit(&self.root.join(INSTALL_MARKER), marker)
    }

    pub(crate) fn clear_install_marker(&self) -> io::Result<()> {
        self.verify()?;
        // SAFETY: the root descriptor held with the lock and a fixed name.
        if unsafe { libc::unlinkat(self.dir.as_raw_fd(), c"update-installation.json".as_ptr(), 0) } != 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) };
        }
        self.dir.sync_all()
    }

    pub(crate) fn load_static<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        self.private_control_document(STATIC_SCREEN, ARTIFACT_LEDGER_LIMIT)
    }

    pub(crate) fn save_static<T: Serialize>(&self, value: &T) -> Result<(), CommitFailure> {
        self.commit_checked(&self.root.join(STATIC_SCREEN), value, || {
            // The named parent is still held by the control lock. Before any
            // replacement, refuse unreadable/aliased/non-owner-only old proof.
            self.load_static::<serde_json::Value>()?;
            if self.artifact_ledger::<serde_json::Value>()?.is_none()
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

    pub(crate) fn artifact_stamps(&self) -> io::Result<[DocumentStamp; 2]> {
        self.verify()?;
        let verified = |name, limit| {
            let path = self.root.join(name);
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
                .open(&path)?;
            let m = file.metadata()?;
            if !regular(&m)
                || m.mode() & 0o777 != MODE
                || m.len() > limit
                || identity(&m) != identity(&fs::symlink_metadata(path)?)
            {
                return Err(invalid("Invalid artwork control file."));
            }
            crate::storage::owner_only_acl(&file)?;
            Ok(DocumentStamp {
                identity: identity(&m),
                size: m.len(),
                modified: (m.mtime(), m.mtime_nsec()),
                changed: (m.ctime(), m.ctime_nsec()),
            })
        };
        Ok([verified(ARTIFACT_MARKER, OWNER_LIMIT)?, verified(ARTIFACT_LEDGER, ARTIFACT_LEDGER_LIMIT)?])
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

    #[cfg(test)]
    pub(crate) fn load(&self) -> io::Result<(Library, Uuid)> {
        self.load_checked(true).map(|(library, owner, _)| (library, owner))
    }

    // An unfinished transaction is about the library it was started with. Its files are safe only as long as nobody
    // puts another library in place.
    fn require_no_transaction(&self) -> io::Result<()> {
        if self.media_journal::<serde_json::Value>()?.is_some()
            || self.privacy_journal::<serde_json::Value>()?.is_some()
            || self.load_static::<serde_json::Value>()?.is_some()
        {
            return Err(invalid("library.json is missing or damaged, and a change of the library was not finished"));
        }
        Ok(())
    }

    fn has_media(&self) -> bool {
        ["Wallpapers", "private/Wallpapers"].iter().any(|folder| {
            let mut entries = fs::read_dir(self.root.join(folder)).into_iter().flatten().flatten();
            entries.any(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        })
    }

    /// Reads the library before anything is cleaned up. With `repair` a damaged one is put aside, never written over,
    /// and the user is told where it is.
    fn load_checked(&self, repair: bool) -> io::Result<(Library, Uuid, Option<Notice>)> {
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
        let missing = existing.is_none();
        let library = existing.and_then(|bytes| {
            serde_json::from_slice::<Library>(&bytes)
                .inspect_err(|error| tracing::error!(%error, "the library is damaged"))
                .ok()
        });
        if library.is_none() {
            if !repair && (initialized || !missing) {
                return Err(invalid("LiveWall library manifest is missing or invalid."));
            }
            self.require_no_transaction()?;
        }
        let owner_path = self.root.join(OWNER_FILE);
        let owner = if let Some(bytes) = read_owned(&owner_path, OWNER_LIMIT)? {
            serde_json::from_slice::<Owner>(&bytes)
                .map_err(|_| invalid("LiveWall storage owner record is invalid."))?
                .id
        } else {
            if initialized || library.as_ref().is_some_and(|library| library.media_root.is_some()) {
                return Err(invalid("LiveWall storage owner record is missing. Restore the original control files."));
            }
            let id = Uuid::new_v4();
            commit_guarded_mode(&owner_path, &Owner { id }, || self.verify(), true).map_err(|error| error.cause)?;
            id
        };
        if owner.is_nil()
            || ready_owner.is_some_and(|id| id != owner)
            || library
                .as_ref()
                .and_then(|library| library.media_root.as_ref())
                .is_some_and(|media| media.owner != owner)
        {
            return Err(invalid("LiveWall configured media belongs to a different storage owner."));
        }
        let (library, notice) = if let Some(library) = library {
            (library, None)
        } else {
            // A start that stopped between the two steps leaves no library, only the copy.
            let copy = if missing {
                crate::store::last_damaged(&manifest)
            } else {
                let copy = crate::store::damaged_backup(&manifest)?;
                self.dir.sync_all()?;
                Some(copy)
            };
            let empty = Library::default();
            commit_guarded_mode(&manifest, &empty, || self.verify(), true).map_err(|error| error.cause)?;
            (empty, Notice::library(copy, initialized || self.has_media(), &self.root))
        };
        // A new installation gets a durable manifest before a marker that says
        // one must exist. A crash between those writes is recoverable on startup.
        if !initialized {
            self.commit(&ready, &Owner { id: owner }).map_err(|error| error.cause)?;
        }
        self.verify()?;
        Ok((library, owner, notice))
    }
}

/// Loaded once under the owner lock. App initialization must not reload the
/// manifest with fallback recovery or construct a different Paths base.
pub struct Startup {
    pub paths: Paths,
    pub(crate) library: Library,
    pub(crate) owner: Uuid,
    pub notice: Option<Notice>,
    #[cfg(feature = "staging-support")]
    pub(crate) staging: Option<StagingBinding>,
}

#[cfg(feature = "staging-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[cfg(feature = "staging-support")]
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
    pub(crate) fn from_profile(profile: &crate::staging::VerifiedProfile) -> io::Result<Self> {
        use base64::Engine as _;
        use sha2::{Digest as _, Sha256};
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

#[derive(Serialize, Deserialize)]
struct Owner {
    id: Uuid,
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
        // The next save would write over a file that may be fine, so it is put aside first.
        Err(_) => (
            Settings::default(),
            Some(Warning { message: "LiveWall settings cannot be safely read.".into(), backup: backup(path).ok() }),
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

    fn marker() -> InstallMarker {
        InstallMarker {
            identity: crate::update_plan::UpdateIdentity {
                from_build: 400,
                target_build: 401,
                from_cdhash: [1; 20],
                target_cdhash: [2; 20],
                from_executable: [3; 32],
                target_executable: [4; 32],
            },
        }
    }

    #[test]
    fn an_interrupted_update_never_stops_a_start_or_a_change() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        lock.bootstrap(&paths).unwrap();
        assert_eq!(lock.last_update(), LastUpdate::None);
        lock.record_install_marker(&marker()).unwrap();
        let path = lock.root().join(INSTALL_MARKER);
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, MODE);
        drop(lock);

        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        lock.bootstrap(&paths).unwrap();
        assert_eq!(lock.last_update(), LastUpdate::Recorded(marker()));
        lock.commit(&lock.root().join(MANIFEST), &Library::default()).unwrap();
        lock.commit(&lock.root().join("settings.json"), &Settings::default()).unwrap();
        lock.clear_install_marker().unwrap();
        lock.clear_install_marker().unwrap();
        assert_eq!(lock.last_update(), LastUpdate::None);
    }

    #[test]
    fn a_damaged_or_aliased_update_record_is_removed_like_any_other() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        lock.bootstrap(&paths).unwrap();
        let path = lock.root().join(INSTALL_MARKER);
        let sentinel = temp.path().join("sentinel");
        fs::write(&sentinel, b"unrelated").unwrap();
        for alias in [false, true] {
            if alias {
                std::os::unix::fs::symlink(&sentinel, &path).unwrap();
            } else {
                fs::write(&path, b"damaged").unwrap();
            }
            lock.bootstrap(&paths).unwrap();
            assert_eq!(lock.last_update(), LastUpdate::Unreadable);
            lock.clear_install_marker().unwrap();
            assert_eq!(lock.last_update(), LastUpdate::None);
        }
        assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
    }

    #[test]
    fn what_is_known_about_the_original_desktop_pictures_survives_an_update() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        lock.bootstrap(&paths).unwrap();
        let swap = br#"{"v":1,"mode":"per-space","surfaces":{"a":{"space":"a","display_id":17,"config":null,"url":"/fixture/original.png","taken_at":"1970-01-01T00:00:00Z"}}}"#;
        fs::write(paths.swap_state_file(), swap).unwrap();
        let token = Uuid::new_v4();
        let mut ledger: serde_json::Value = lock.artifact_ledger().unwrap().unwrap();
        ledger["leases"] = serde_json::json!([{
            "target": {"mode":"per-space","display_id":1,"display_uuid":"fixture-display","space":"fixture-space"},
            "confirmed":null,"uncertain":[],
            "pending":{"token":token,"artifact":null,"expected":"/fixture/original.png"},
            "latest":token,
        }]);
        lock.commit_artifact_ledger(&ledger).unwrap();
        let recorded = fs::read(lock.root().join(ARTIFACT_LEDGER)).unwrap();
        lock.record_install_marker(&marker()).unwrap();
        drop(lock);

        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        lock.bootstrap(&paths).unwrap();
        lock.clear_install_marker().unwrap();
        assert_eq!(fs::read(paths.swap_state_file()).unwrap(), swap);
        assert_eq!(fs::read(lock.root().join(ARTIFACT_LEDGER)).unwrap(), recorded);
    }

    #[test]
    fn hex_digests_are_lowercase_and_exact() {
        assert_eq!(decode_hex::<2>("012f"), Some([1, 47]));
        assert_eq!(decode_hex::<2>("01AF"), None);
        assert_eq!(decode_hex::<2>("012"), None);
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
        let (_, warning) = read_settings_with(&path, crate::store::damaged_backup);
        assert_eq!(fs::read_link(warning.unwrap().backup.unwrap()).unwrap(), sentinel);
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert!(fs::symlink_metadata(&path).is_err());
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

    const EMPTY_LIBRARY: &[u8] = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;

    fn profile(files: &[(&str, &[u8])]) -> (tempfile::TempDir, Paths, ControlLock) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let guard = ControlLock::acquire(paths.control_dir()).unwrap();
        for (name, bytes) in files {
            let path = guard.root().join(name);
            fs::DirBuilder::new().recursive(true).mode(ROOT_MODE).create(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        (temp, paths, guard)
    }

    #[test]
    fn a_crash_of_an_older_release_does_not_keep_livewall_from_starting() {
        let desktops = br#"{"v":1,"mode":"per-space","surfaces":{"":{"space":"","display_id":17,"config":"fixture-opaque","url":"/fixture/original.png","taken_at":"1970-01-01T00:00:00Z"}}}"#;
        for swap in [desktops.as_slice(), b"", b"damaged"] {
            let files: [(&str, &[u8]); 4] = [
                (MANIFEST, EMPTY_LIBRARY),
                ("settings.json", br#"{"muted":true}"#),
                ("Wallpapers/fixture.bin", b"media"),
                ("swap-state.json", swap),
            ];
            let (_temp, paths, guard) = profile(&files);
            for _ in 0..2 {
                assert_eq!(guard.bootstrap(&paths).unwrap().notice, None);
                for (name, bytes) in files {
                    assert_eq!(fs::read(guard.root().join(name)).unwrap(), bytes, "{name}");
                }
            }
        }
    }

    #[test]
    fn a_start_that_was_interrupted_goes_on() {
        let id = Uuid::new_v4();
        let owner = serde_json::to_vec(&Owner { id }).unwrap();
        let swap: (&str, &[u8]) = ("swap-state.json", b"originals");
        for files in [
            vec![(MANIFEST, EMPTY_LIBRARY), (OWNER_FILE, &owner), swap],
            vec![(MANIFEST, EMPTY_LIBRARY), (OWNER_FILE, &owner), (READY_FILE, &owner), swap],
            vec![(OWNER_FILE, &owner)],
        ] {
            let (_temp, paths, guard) = profile(&files);
            let startup = guard.bootstrap(&paths).unwrap();
            assert_eq!((startup.owner, startup.notice), (id, None));
            crate::engine::artifacts::verify_initialized(&guard, id).unwrap();
        }
    }

    #[test]
    fn a_profile_without_a_library_gets_an_empty_one_and_keeps_its_settings() {
        for name in ["Thumbs/a.jpg", "Icons/a.png", "Tools/yt-dlp", "Stills/a.png", "settings-damaged-1/settings.json"]
        {
            let (_temp, paths, guard) = profile(&[("settings.json", br#"{"muted":true}"#), (name, b"kept")]);
            let startup = guard.bootstrap(&paths).unwrap();
            assert_eq!((startup.library, startup.notice), (Library::default(), None));
            assert!(guard.load_settings(&startup.paths.settings_file(), false).0.muted);
            assert_eq!(fs::read(guard.root().join(name)).unwrap(), b"kept");
            assert!(guard.root().join(MANIFEST).is_file() && guard.root().join(READY_FILE).is_file());
        }
    }

    #[test]
    fn a_lost_library_is_told_to_the_user_and_the_wallpapers_stay() {
        for name in ["Wallpapers/a.mp4", "private/Wallpapers/a.mp4"] {
            let (_temp, paths, guard) = profile(&[(name, b"media")]);
            let lost = Notice::LibraryLost { copy: None, folder: guard.root().to_path_buf() };
            assert_eq!(guard.bootstrap(&paths).unwrap().notice, Some(lost.clone()));
            assert_eq!(guard.bootstrap(&paths).unwrap().notice, None, "once");
            fs::remove_file(guard.root().join(MANIFEST)).unwrap();
            assert_eq!(guard.bootstrap(&paths).unwrap().notice, Some(lost));
            assert_eq!(fs::read(guard.root().join(name)).unwrap(), b"media");
        }
    }

    #[test]
    fn a_damaged_library_is_kept_next_to_the_new_one() {
        for bytes in [b"{bad".as_slice(), b""] {
            for started_before in [false, true] {
                let (_temp, paths, guard) = profile(&[("Wallpapers/a.mp4", b"media")]);
                if started_before {
                    guard.bootstrap(&paths).unwrap();
                }
                fs::write(guard.root().join(MANIFEST), bytes).unwrap();
                let startup = guard.bootstrap(&paths).unwrap();
                assert_eq!(startup.library, Library::default());
                let Some(Notice::LibraryLost { copy: Some(copy), folder }) = startup.notice else {
                    panic!("nobody is told");
                };
                assert_eq!(folder, guard.root());
                assert_eq!(copy.parent().unwrap().parent(), Some(guard.root()));
                assert_eq!(fs::read(&copy).unwrap(), bytes);
                assert_eq!(guard.bootstrap(&paths).unwrap().notice, None, "once");
                // The same when the start before stopped after the file was put aside.
                fs::remove_file(guard.root().join(MANIFEST)).unwrap();
                let again = guard.bootstrap(&paths).unwrap().notice;
                assert_eq!(again, Some(Notice::LibraryLost { copy: Some(copy), folder }));
                assert_eq!(fs::read(guard.root().join("Wallpapers/a.mp4")).unwrap(), b"media");
            }
        }
    }

    #[test]
    fn a_damaged_library_is_not_replaced_while_a_change_is_unfinished() {
        for name in [MEDIA_JOURNAL, PRIVACY_JOURNAL, STATIC_SCREEN] {
            for bytes in [Some(b"{bad".as_slice()), None] {
                let (_temp, paths, guard) = profile(&[(name, b"{}")]);
                fs::set_permissions(guard.root().join(name), fs::Permissions::from_mode(MODE)).unwrap();
                if let Some(bytes) = bytes {
                    fs::write(guard.root().join(MANIFEST), bytes).unwrap();
                }
                assert!(guard.bootstrap(&paths).is_err(), "{name}");
                assert!(guard.load().is_err(), "{name}");
                assert_eq!(fs::read(guard.root().join(MANIFEST)).ok().as_deref(), bytes);
                assert_eq!(fs::read(guard.root().join(name)).unwrap(), b"{}");
            }
        }
    }

    #[test]
    fn a_media_folder_that_is_away_is_named() {
        let (temp, paths, guard) = profile(&[]);
        let startup = guard.bootstrap(&paths).unwrap();
        let away = temp.path().join("Disk/LiveWall Library");
        let media_root = crate::model::MediaRoot {
            path: away.to_string_lossy().into_owned(),
            owner: startup.owner,
            generation: Uuid::new_v4(),
        };
        let library = Library { media_root: Some(media_root), ..Library::default() };
        guard.commit(&startup.paths.library_file(), &library).unwrap();
        let Err(error) = guard.bootstrap(&paths) else { panic!("started without the media") };
        assert_eq!(Refusal::storage(guard.root(), error), Refusal::MediaAway(away.clone()));
        assert!(!away.exists());
    }

    #[test]
    fn a_linked_data_folder_starts_with_the_library_behind_it() {
        let (temp, _, guard) = profile(&[]);
        let name = Uuid::new_v4();
        let link = temp.path().join("LiveWall");
        std::os::unix::fs::symlink(guard.root(), &link).unwrap();
        let library = serde_json::json!({"items": [{
            "id": name, "kind": "image", "path": link.join(format!("Wallpapers/{name}.png")),
            "title": "Fixture", "added_at": "1970-01-01T00:00:00Z"
        }]});
        let root = guard.root().to_path_buf();
        fs::DirBuilder::new().mode(ROOT_MODE).create(root.join("Wallpapers")).unwrap();
        fs::write(root.join(format!("Wallpapers/{name}.png")), b"media").unwrap();
        fs::write(root.join(MANIFEST), serde_json::to_vec(&library).unwrap()).unwrap();
        drop(guard);
        let paths = Paths::at(link).follow_link().unwrap();
        let guard = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = guard.bootstrap(&paths).unwrap();
        assert_eq!(guard.root(), root);
        let place = startup.paths.managed_item_path(&startup.library.items[0], crate::paths::Visibility::Public);
        assert_eq!(place.unwrap(), root.join(format!("Wallpapers/{name}.png")));
    }

    #[test]
    fn valid_old_manifest_with_media_loads_without_rewriting_legacy_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let guard = ControlLock::acquire(&temp.path().join("control")).unwrap();
        let media_dir = guard.root().join("Wallpapers");
        fs::DirBuilder::new().mode(ROOT_MODE).create(&media_dir).unwrap();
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
}
