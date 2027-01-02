//! Transactional media-only migration. The fixed control-root library manifest
//! is the only authority; a ready destination is never selected by discovery.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::macos::fs::MetadataExt as MacMetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use proto::{ErrorCode, Response};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::model::{ItemKind, Library, MediaRoot};
use crate::paths::{Paths, Visibility};

const MARKER: &str = ".livewall-storage.json";
const MARKER_LIMIT: u64 = 4096;
const MODE_DIR: u32 = 0o700;
const MODE_FILE: u32 = 0o600;
const MIB: u64 = 1024 * 1024;
const TIB: u64 = 1024 * 1024 * MIB;
const CHUNK: usize = 256 * 1024;
/// The formats of a disk the library can be on. The others, and network drives, do not keep the owner, the rights and
/// the number of a file, and a move there would fail half way.
const FORMATS: [&[u8]; 2] = [b"apfs", b"hfs"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    InvalidTarget,
    AlreadyThere,
    Format,
    ReadOnly,
    UnsafeSource,
    SourceChanged,
    TooLarge,
    NoSpace,
    UnsafeAccess,
    Cancelled,
    Io,
}

impl StorageError {
    pub fn response(self) -> Response {
        return match self {
            Self::InvalidTarget => {
                Response::err(ErrorCode::Invalid, "Choose an existing folder outside the library of LiveWall.")
            }
            Self::AlreadyThere => Response::err(ErrorCode::Invalid, "The library is already in this folder."),
            Self::Format => Response::err(
                ErrorCode::Invalid,
                "The library can only be on a disk formatted as APFS or Mac OS Extended, not on a network drive. Choose another folder.",
            ),
            Self::ReadOnly => {
                Response::err(ErrorCode::Invalid, "LiveWall cannot write to this folder. Choose another one.")
            }
            Self::UnsafeSource => {
                Response::err(ErrorCode::Invalid, "A wallpaper file is missing or cannot be moved safely.")
            }
            Self::SourceChanged => {
                Response::err(ErrorCode::Invalid, "The library has changed in the meantime. Choose the folder again.")
            }
            Self::TooLarge => Response::err(ErrorCode::Invalid, "The library is too large to be moved."),
            Self::UnsafeAccess => Response::err(
                ErrorCode::Invalid,
                "Other users could open this folder. Choose one that only you can use.",
            ),
            Self::NoSpace => {
                Response::err(ErrorCode::Invalid, "There is not enough free space for a copy of the library.")
            }
            Self::Cancelled => {
                Response::err(ErrorCode::Invalid, "The move was canceled. The library stays where it was.")
            }
            Self::Io => Response::err(
                ErrorCode::Internal,
                "The new folder could not be prepared or checked. The library stays where it was.",
            ),
        };
    }
}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::PermissionDenied { Self::UnsafeAccess } else { Self::Io }
    }
}

type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum MarkerState {
    Preparing,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    version: u8,
    owner: Uuid,
    generation: Uuid,
    state: MarkerState,
    files: u64,
    bytes: u64,
    digest: Option<String>,
}

fn owner_uid() -> u32 {
    // SAFETY: no parameters or side effects.
    unsafe { libc::geteuid() }
}

fn invalid(message: &'static str) -> io::Error {
    return io::Error::new(io::ErrorKind::InvalidData, message);
}

fn open_dir(path: &Path) -> io::Result<File> {
    return OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path);
}

fn open_regular(path: &Path) -> io::Result<File> {
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(invalid("not an owned single-link regular file"));
    }
    return Ok(file);
}

// Darwin sys/acl.h: ACL_TYPE_EXTENDED = 0x100. Inspect an already-opened
// no-follow object; never modify a selected parent or its access policy.
unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut libc::c_void;
    fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
}

pub(crate) fn owner_only_acl(file: &File) -> io::Result<()> {
    // SAFETY: fd is live for this call; a non-null owned ACL is released.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), 0x100) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        // Darwin reports ENOENT when an open, existing object has no ACL;
        // ENOATTR is also the absence of an extended ACL. Other results,
        // including unsupported inspection, are not proof of owner-only access.
        if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOATTR)) {
            return Ok(());
        }
    } else {
        // Even a deny-only ACL is not a storage policy we can safely infer.
        let _ = unsafe { acl_free(acl) };
    }
    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "extended ACL access cannot be verified owner-only"));
}

fn owned_dir(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != owner_uid() || meta.mode() & 0o777 != MODE_DIR {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid library storage directory ownership or permissions",
        ));
    }
    let directory = open_dir(path)?;
    if Identity::of(&directory.metadata()?) != Identity::of(&meta) {
        return Err(invalid("media storage directory changed"));
    }
    owner_only_acl(&directory)?;
    return Ok(meta);
}

fn read_marker(root: &Path) -> io::Result<Marker> {
    let file = open_regular(&root.join(MARKER))?;
    owner_only_acl(&file)?;
    let meta = file.metadata()?;
    if meta.uid() != owner_uid() || meta.mode() & 0o777 != MODE_FILE || meta.len() > MARKER_LIMIT {
        return Err(invalid("invalid library storage marker"));
    }
    let mut bytes = Vec::new();
    file.take(MARKER_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MARKER_LIMIT {
        return Err(invalid("oversized library storage marker"));
    }
    return serde_json::from_slice(&bytes).map_err(io::Error::other);
}

fn marker_matches(marker: &Marker, root: &MediaRoot) -> bool {
    return marker.version == 1 && marker.owner == root.owner && marker.generation == root.generation;
}

/// Startup must fail closed if the configured volume/marker is absent. This
/// validates the exact owner generation and *existing* private/public layout;
/// it never creates, merges or falls back to another directory.
pub fn validate_root(root: &MediaRoot) -> io::Result<()> {
    let path = Path::new(&root.path);
    if !path.is_absolute() || root.owner.is_nil() || root.generation.is_nil() || path.canonicalize()? != path {
        return Err(invalid("invalid configured media storage root"));
    }
    owned_dir(path)?;
    let marker = read_marker(path)?;
    if !marker_matches(&marker, root)
        || marker.state != MarkerState::Ready
        || marker
            .digest
            .as_ref()
            .is_none_or(|digest| digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(invalid("media storage owner/generation is not ready"));
    }
    let private = path.join("private");
    let meta = owned_dir(&private)?;
    if meta.st_flags() & libc::UF_HIDDEN == 0 {
        return Err(invalid("private media root is not hidden"));
    }
    let index = fs::symlink_metadata(private.join(".metadata_never_index"))?;
    if !index.is_file() || index.nlink() != 1 || index.uid() != owner_uid() {
        return Err(invalid("private media index marker is invalid"));
    }
    for dir in [path.join("Wallpapers"), private.join("Wallpapers")] {
        owned_dir(&dir)?;
    }
    let scratch = private.join("Incoming");
    match fs::symlink_metadata(&scratch) {
        Ok(_) => {
            owned_dir(&scratch)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    return Ok(());
}

/// Old relocation generations are retained as backups. Their marker (even an
/// incomplete marker) prevents treating them as unrelated external imports.
pub fn marked_ancestor(path: &Path) -> bool {
    return path.ancestors().take(128).any(|ancestor| fs::symlink_metadata(ancestor.join(MARKER)).is_ok());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}
impl Identity {
    fn of(meta: &fs::Metadata) -> Self {
        Self { device: meta.dev(), inode: meta.ino() }
    }
}

/// Absolute paths are used only to *verify* the pathname still names the
/// descriptor we hold. All new child creation is descriptor-relative and
/// opens every ancestor with `O_NOFOLLOW`. A swapped symlink can never redirect
/// a new private asset into an unrelated directory.
struct DestinationTree {
    root: PathBuf,
    fd: File,
    identity: Identity,
}

fn at_name(name: &std::ffi::OsStr) -> io::Result<CString> {
    return CString::new(name.as_bytes()).map_err(io::Error::other);
}

fn open_at(parent: &File, name: &CString, flags: libc::c_int, mode: libc::c_uint) -> io::Result<File> {
    // SAFETY: parent descriptor and NUL-terminated leaf name live for the call.
    let fd =
        unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returns a new descriptor owned by us.
    return Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }));
}

fn verify_fd_path(file: &File, path: &Path) -> io::Result<fs::Metadata> {
    let descriptor = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if Identity::of(&descriptor) != Identity::of(&named) || path.canonicalize()? != path {
        return Err(invalid("migration destination path changed"));
    }
    return Ok(descriptor);
}

fn verify_owned_directory(file: &File, path: &Path) -> io::Result<fs::Metadata> {
    let metadata = verify_fd_path(file, path)?;
    if !metadata.is_dir() || metadata.uid() != owner_uid() || metadata.mode() & 0o777 != MODE_DIR {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "invalid migration destination directory"));
    }
    owner_only_acl(file)?;
    return Ok(metadata);
}

impl DestinationTree {
    fn open(root: PathBuf, identity: Identity) -> io::Result<Self> {
        let fd = open_dir(&root)?;
        let tree = Self { root, fd, identity };
        tree.verify_root()?;
        return Ok(tree);
    }
    fn verify_root(&self) -> io::Result<()> {
        if Identity::of(&verify_owned_directory(&self.fd, &self.root)?) != self.identity {
            return Err(invalid("migration root identity changed"));
        }
        return Ok(());
    }
    fn directory(&self, relative: &Path) -> io::Result<File> {
        self.verify_root()?;
        let mut current = self.fd.try_clone()?;
        let mut expected = self.root.clone();
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(invalid("invalid migration relative path"));
            };
            current = open_at(&current, &at_name(name)?, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
            expected.push(name);
            verify_owned_directory(&current, &expected)?;
        }
        self.verify_root()?;
        return Ok(current);
    }
    fn parent(&self, relative: &Path) -> io::Result<(File, CString)> {
        let parent = relative.parent().ok_or_else(|| invalid("missing migration destination parent"))?;
        let name = relative.file_name().ok_or_else(|| invalid("missing migration destination name"))?;
        return Ok((self.directory(parent)?, at_name(name)?));
    }
    fn create_directory(&self, relative: &Path) -> io::Result<File> {
        let (parent, name) = self.parent(relative)?;
        // SAFETY: descriptor and NUL-terminated leaf live for the call.
        let mode = libc::mode_t::try_from(MODE_DIR).map_err(io::Error::other)?;
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), mode) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let directory = open_at(&parent, &name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
        verify_owned_directory(&directory, &self.root.join(relative))?;
        return Ok(directory);
    }
    fn create_file(&self, relative: &Path) -> io::Result<File> {
        let (parent, name) = self.parent(relative)?;
        let file = open_at(&parent, &name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, MODE_FILE)?;
        let meta = verify_fd_path(&file, &self.root.join(relative))?;
        if !meta.is_file() || meta.nlink() != 1 || meta.uid() != owner_uid() || meta.mode() & 0o777 != MODE_FILE {
            return Err(invalid("invalid migration destination file"));
        }
        owner_only_acl(&file)?;
        return Ok(file);
    }
    fn regular(&self, relative: &Path) -> io::Result<File> {
        let (parent, name) = self.parent(relative)?;
        let file = open_at(&parent, &name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
        let meta = verify_fd_path(&file, &self.root.join(relative))?;
        if !meta.is_file() || meta.nlink() != 1 || meta.uid() != owner_uid() {
            return Err(invalid("invalid migrated regular file"));
        }
        owner_only_acl(&file)?;
        return Ok(file);
    }
    fn replace_marker(&self, relative: &Path) -> io::Result<()> {
        self.verify_root()?;
        let source = at_name(relative.as_os_str())?;
        let destination = at_name(std::ffi::OsStr::new(MARKER))?;
        // SAFETY: both names are owned single leaf strings, descriptor is the exact marked root.
        if unsafe { libc::renameat(self.fd.as_raw_fd(), source.as_ptr(), self.fd.as_raw_fd(), destination.as_ptr()) }
            != 0
        {
            return Err(io::Error::last_os_error());
        }
        return self.fd.sync_all();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    identity: Identity,
    mode: u32,
    length: u64,
    modified: SystemTime,
    directory: bool,
}
impl Stamp {
    fn of(meta: &fs::Metadata) -> Result<Self> {
        if !(meta.is_dir() || (meta.is_file() && meta.nlink() == 1)) || meta.uid() != owner_uid() {
            return Err(StorageError::UnsafeSource);
        }
        return Ok(Self {
            identity: Identity::of(meta),
            mode: meta.mode(),
            length: meta.len(),
            modified: meta.modified()?,
            directory: meta.is_dir(),
        });
    }
    fn capture(path: &Path) -> Result<Self> {
        return Self::of(&fs::symlink_metadata(path).map_err(|_| StorageError::UnsafeSource)?);
    }
    fn verify(&self, path: &Path) -> Result<()> {
        if Self::capture(path).map_err(|_| StorageError::SourceChanged)? != *self
            || path.canonicalize().map_err(|_| StorageError::SourceChanged)? != path
        {
            return Err(StorageError::SourceChanged);
        }
        return Ok(());
    }
}

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    depth: usize,
    total: u64,
    file: u64,
}
const LIMITS: Limits = Limits { entries: 100_000, depth: 64, total: 8 * TIB, file: TIB };

#[derive(Debug)]
struct Entry {
    source: PathBuf,
    relative: PathBuf,
    stamp: Stamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mapping {
    original: String,
    missing: Option<(PathBuf, Identity)>,
    relative: PathBuf,
    visibility: Visibility,
    kind: ItemKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct MigrationReport {
    pub id: Uuid,
    pub parent: String,
    pub target: String,
    pub old_root: String,
    pub files: u64,
    pub bytes: u64,
    pub free_bytes: u64,
    pub missing: Vec<String>,
}

pub struct MigrationPlan {
    report: MigrationReport,
    root: MediaRoot,
    previous: Option<MediaRoot>,
    parent: PathBuf,
    parent_id: Identity,
    map: BTreeMap<Uuid, Mapping>,
    entries: Vec<Entry>,
}

fn absent_leaf(path: &Path) -> bool {
    path.parent().is_some_and(|parent| parent.canonicalize().is_ok_and(|actual| actual == parent))
        && fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

impl MigrationPlan {
    fn verify_missing(&self, destination: bool) -> Result<()> {
        for entry in self.map.values() {
            let Some((source, expected_parent)) = &entry.missing else { continue };
            let parent = source.parent().ok_or(StorageError::SourceChanged)?;
            if Path::new(&entry.original).parent().and_then(|path| path.canonicalize().ok()).as_deref() != Some(parent)
                || !fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir() && Identity::of(&m) == *expected_parent)
                || !absent_leaf(source)
                || (destination && !absent_leaf(&Path::new(&self.root.path).join(&entry.relative)))
            {
                return Err(StorageError::SourceChanged);
            }
        }
        Ok(())
    }

    pub fn id(&self) -> Uuid {
        self.root.generation
    }
    pub fn report(&self) -> &MigrationReport {
        &self.report
    }
}

fn check_capacity(bytes: u64, free: u64) -> Result<()> {
    let reserve = (bytes / 20).clamp(64 * MIB, 1024 * MIB);
    if bytes.checked_add(reserve).is_none_or(|required| required > free) {
        return Err(StorageError::NoSpace);
    }
    return Ok(());
}

fn free_bytes(path: &Path) -> io::Result<u64> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is a NUL-terminated string; statvfs initializes output on success.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    return Ok(u64::from(stat.f_bavail).saturating_mul(stat.f_frsize));
}

fn known_format(path: &CStr) -> io::Result<bool> {
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: path is a NUL-terminated string; statfs initializes output on success.
    if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    // SAFETY: the system ends the name with a NUL.
    let name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    return Ok(FORMATS.contains(&name.to_bytes()));
}

fn writable(path: &CStr) -> bool {
    // SAFETY: path is a NUL-terminated string.
    return unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } == 0;
}

fn target_parent(paths: &Paths, parent: &Path) -> Result<(PathBuf, Identity)> {
    let meta = fs::symlink_metadata(parent).map_err(|_| StorageError::InvalidTarget)?;
    if !meta.is_dir() || !parent.is_absolute() {
        return Err(StorageError::InvalidTarget);
    }
    let parent = parent.canonicalize().map_err(|_| StorageError::InvalidTarget)?;
    let control = paths.control_dir().canonicalize().map_err(|_| StorageError::InvalidTarget)?;
    let media = paths.media_base().canonicalize().map_err(|_| StorageError::InvalidTarget)?;
    if parent.starts_with(&control)
        || parent.starts_with(&media)
        || marked_ancestor(&parent)
        || parent.to_str().is_none()
    {
        return Err(StorageError::InvalidTarget);
    }
    if paths.media_root().is_some() && media.parent() == Some(&parent) {
        return Err(StorageError::AlreadyThere);
    }
    let name = CString::new(parent.as_os_str().as_bytes()).map_err(|_| StorageError::InvalidTarget)?;
    if !known_format(&name)? {
        return Err(StorageError::Format);
    }
    if !writable(&name) {
        return Err(StorageError::ReadOnly);
    }
    return Ok((parent, Identity::of(&meta)));
}

struct Inventory {
    entries: Vec<Entry>,
    files: u64,
    bytes: u64,
    limits: Limits,
}
impl Inventory {
    fn add(&mut self, source: &Path, relative: &Path, depth: usize) -> Result<()> {
        if self.entries.len() >= self.limits.entries || depth > self.limits.depth {
            return Err(StorageError::TooLarge);
        }
        let stamp = Stamp::capture(source)?;
        if source.canonicalize().map_err(|_| StorageError::UnsafeSource)? != source {
            return Err(StorageError::UnsafeSource);
        }
        let directory = stamp.directory;
        if !directory {
            if stamp.length > self.limits.file {
                return Err(StorageError::TooLarge);
            }
            self.bytes = self
                .bytes
                .checked_add(stamp.length)
                .filter(|bytes| *bytes <= self.limits.total)
                .ok_or(StorageError::TooLarge)?;
            self.files += 1;
        }
        self.entries.push(Entry { source: source.to_path_buf(), relative: relative.to_path_buf(), stamp });
        if directory {
            let mut children = Vec::new();
            for entry in fs::read_dir(source)? {
                if children.len() >= self.limits.entries.saturating_sub(self.entries.len()) {
                    return Err(StorageError::TooLarge);
                }
                children.push(entry?.file_name());
            }
            children.sort();
            for name in children {
                self.add(&source.join(&name), &relative.join(name), depth + 1)?;
            }
        }
        return Ok(());
    }
}

pub fn plan(paths: &Paths, library: &Library, parent: &Path, owner: Uuid) -> Result<MigrationPlan> {
    return plan_with_limits(paths, library, parent, owner, LIMITS);
}

fn unique_item_ids(library: &Library) -> bool {
    let mut ids = std::collections::HashSet::with_capacity(library.items.len());
    library.items.iter().all(|item| ids.insert(item.id))
}

fn plan_with_limits(
    paths: &Paths,
    library: &Library,
    parent: &Path,
    owner: Uuid,
    limits: Limits,
) -> Result<MigrationPlan> {
    if !unique_item_ids(library) {
        return Err(StorageError::UnsafeSource);
    }
    if owner.is_nil()
        || paths.media_root() != library.media_root.as_ref()
        || library.media_root.as_ref().is_some_and(|root| root.owner != owner)
    {
        return Err(StorageError::SourceChanged);
    }
    let (parent, parent_id) = target_parent(paths, parent)?;
    let generation = Uuid::new_v4();
    let target = parent.join(format!("LiveWall Library-{generation}"));
    if !matches!(fs::symlink_metadata(&target), Err(error) if error.kind() == io::ErrorKind::NotFound) {
        return Err(StorageError::InvalidTarget);
    }
    let mut inventory = Inventory { entries: Vec::new(), files: 0, bytes: 0, limits };
    let mut map = BTreeMap::new();
    let mut targets = BTreeSet::new();
    let mut missing_titles = Vec::new();
    for item in &library.items {
        if item.is_external() {
            continue;
        }
        let visibility = library.visibility(item);
        let (source, missing) = match paths.managed_item_path(item, visibility) {
            Ok(source) => (source, None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let source = paths.managed_item_location(item, visibility).map_err(|_| StorageError::UnsafeSource)?;
                if !absent_leaf(&source) {
                    return Err(StorageError::UnsafeSource);
                }
                let parent = source.parent().ok_or(StorageError::UnsafeSource)?;
                let identity = Identity::of(&owned_dir(parent)?);
                (source.clone(), Some((source, identity)))
            }
            Err(_) => return Err(StorageError::UnsafeSource),
        };
        let name = source.file_name().ok_or(StorageError::UnsafeSource)?;
        let relative = match visibility {
            Visibility::Public => PathBuf::from("Wallpapers").join(name),
            Visibility::Private => PathBuf::from("private/Wallpapers").join(name),
        };
        let is_missing = missing.is_some();
        if !targets.insert(relative.clone())
            || map
                .insert(
                    item.id,
                    Mapping {
                        original: item.path.clone(),
                        missing,
                        relative: relative.clone(),
                        visibility,
                        kind: item.kind,
                    },
                )
                .is_some()
        {
            return Err(StorageError::UnsafeSource);
        }
        if is_missing {
            if missing_titles.len() >= limits.entries {
                return Err(StorageError::TooLarge);
            }
            missing_titles.push(item.title.clone());
        } else {
            inventory.add(&source, &relative, 0)?;
        }
    }
    let free = free_bytes(&parent)?;
    check_capacity(inventory.bytes, free)?;
    let target = target.to_str().ok_or(StorageError::InvalidTarget)?.to_string();
    let root = MediaRoot { path: target.clone(), owner, generation };
    let report = MigrationReport {
        id: generation,
        parent: parent.to_str().ok_or(StorageError::InvalidTarget)?.into(),
        target,
        old_root: paths.media_base().to_str().ok_or(StorageError::UnsafeSource)?.into(),
        files: inventory.files,
        bytes: inventory.bytes,
        free_bytes: free,
        missing: missing_titles,
    };
    return Ok(MigrationPlan {
        report,
        root,
        previous: library.media_root.clone(),
        parent,
        parent_id,
        map,
        entries: inventory.entries,
    });
}

struct Cleanup {
    path: PathBuf,
    identity: Identity,
    root: MediaRoot,
    owned: BTreeMap<PathBuf, Identity>,
    ready: Option<Marker>,
    keep: bool,
}

impl Cleanup {
    fn record(&mut self, relative: &Path, file: &File) -> io::Result<()> {
        self.owned.insert(relative.to_path_buf(), Identity::of(&file.metadata()?));
        return Ok(());
    }
    fn remove_known_children(&self) -> io::Result<()> {
        let tree = DestinationTree::open(self.path.clone(), self.identity)?;
        // Children precede their parents in reverse path order. Never recursively
        // remove a directory: a newly arrived unrecorded child must survive.
        for (relative, expected) in self
            .owned
            .iter()
            .rev()
            .filter(|(path, _)| path.as_os_str() != MARKER)
            .chain(self.owned.get_key_value(Path::new(MARKER)))
        {
            let path = self.path.join(relative);
            let meta = fs::symlink_metadata(&path)?;
            if Identity::of(&meta) != *expected || (!meta.is_dir() && (!meta.is_file() || meta.nlink() != 1)) {
                return Err(invalid("staging entry changed before cleanup"));
            }
            let (parent, name) = tree.parent(relative)?;
            let fd = if meta.is_dir() { tree.directory(relative)? } else { tree.regular(relative)? };
            if Identity::of(&verify_fd_path(&fd, &path)?) != *expected {
                return Err(invalid("staging path changed before cleanup"));
            }
            let flags = if meta.is_dir() { libc::AT_REMOVEDIR } else { 0 };
            // SAFETY: held verified parent descriptor, single leaf name and no recursive removal.
            if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        tree.verify_root()?;
        fs::remove_dir(&self.path)
    }

    fn tree_still_owned(&self, relative: &Path, depth: usize) -> bool {
        if depth > LIMITS.depth + 4 {
            return false;
        }
        let Ok(entries) = fs::read_dir(self.path.join(relative)) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let child = relative.join(entry.file_name());
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                return false;
            };
            if self.owned.get(&child) != Some(&Identity::of(&meta)) || !(meta.is_dir() || meta.is_file()) {
                return false;
            }
            if meta.is_dir() && !self.tree_still_owned(&child, depth + 1) {
                return false;
            }
        }
        return true;
    }
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        let owned = fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| meta.is_dir() && Identity::of(&meta) == self.identity)
            && self.path.canonicalize().is_ok_and(|path| path == self.path);
        if !owned {
            return;
        }
        // A Ready copy is removed only after the owner has ruled out a manifest replacement.
        match read_marker(&self.path) {
            Ok(marker)
                if marker_matches(&marker, &self.root)
                    && self.ready.as_ref().map_or(marker.state == MarkerState::Preparing, |ready| ready == &marker)
                    && self.tree_still_owned(Path::new(""), 0) =>
            {
                if let Err(error) = self.remove_known_children() {
                    tracing::warn!(%error, "retained an unverified migration staging entry");
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_dir(&self.path);
            }
            _ => {}
        }
    }
}

fn create_marker(tree: &DestinationTree, cleanup: &mut Cleanup, marker: &Marker) -> io::Result<()> {
    let relative = Path::new(MARKER);
    let mut file = tree.create_file(relative)?;
    cleanup.record(relative, &file)?;
    serde_json::to_writer(&mut file, marker).map_err(io::Error::other)?;
    file.sync_all()?;
    return tree.fd.sync_all();
}

fn finish_marker(tree: &DestinationTree, cleanup: &mut Cleanup, root: &MediaRoot, marker: &Marker) -> io::Result<()> {
    let previous = read_marker(&tree.root)?;
    if !marker_matches(&previous, root) || previous.state != MarkerState::Preparing {
        return Err(invalid("migration marker changed"));
    }
    let relative = PathBuf::from(format!(".marker-{}", Uuid::new_v4()));
    let mut file = tree.create_file(&relative)?;
    cleanup.record(&relative, &file)?;
    serde_json::to_writer(&mut file, marker).map_err(io::Error::other)?;
    file.sync_all()?;
    verify_fd_path(&file, &tree.root.join(&relative))?;
    tree.replace_marker(&relative)?;
    cleanup.owned.remove(&relative);
    cleanup.record(Path::new(MARKER), &file)?;
    cleanup.ready = Some(marker.clone());
    Ok(())
}

fn initialize_destination(tree: &DestinationTree, cleanup: &mut Cleanup) -> io::Result<()> {
    for name in ["Wallpapers", "private", "private/Wallpapers", "private/Incoming"] {
        let relative = Path::new(name);
        let directory = tree.create_directory(relative)?;
        cleanup.record(relative, &directory)?;
        if name == "private" {
            let flags = directory.metadata()?.st_flags();
            // SAFETY: live, verified descriptor for our private directory.
            if unsafe { libc::fchflags(directory.as_raw_fd(), flags | libc::UF_HIDDEN) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    let relative = Path::new("private/.metadata_never_index");
    let marker = tree.create_file(relative)?;
    cleanup.record(relative, &marker)?;
    marker.sync_all()?;
    return Ok(());
}

fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(StorageError::Cancelled);
    }
    return Ok(());
}

// Keep only a handful of open descriptors. Each wave lets the filesystem coalesce
// outstanding writes while still propagating every individual durability error.
#[derive(Default)]
struct SyncBatch(Vec<File>);

impl SyncBatch {
    const WIDTH: usize = 16;

    fn add(&mut self, file: File) -> io::Result<()> {
        self.0.push(file);
        if self.0.len() == Self::WIDTH {
            self.finish()?;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        let files = std::mem::take(&mut self.0);
        let (first, second) = files.split_at(files.len() / 2);
        if first.is_empty() {
            return second.iter().try_for_each(File::sync_all);
        }
        // Two lanes per wave rather than one new thread per file.
        std::thread::scope(|scope| {
            let helper =
                std::thread::Builder::new().spawn_scoped(scope, || first.iter().try_for_each(File::sync_all))?;
            let result = second.iter().try_for_each(File::sync_all);
            helper.join().map_err(|_| invalid("file synchronization interrupted"))??;
            result
        })
    }
}

struct Progress<F> {
    update: F,
    files: u64,
    bytes: u64,
    last: Instant,
}
impl<F: Fn(u64, u64)> Progress<F> {
    fn emit(&mut self, force: bool) {
        if force || self.last.elapsed() >= Duration::from_millis(100) {
            (self.update)(self.files, self.bytes);
            self.last = Instant::now();
        }
    }
}

fn copied_file_stamp(source: &Stamp, identity: Identity, target: &fs::Metadata) -> Result<Stamp> {
    let stamp = Stamp::of(target)?;
    if stamp.identity != identity {
        return Err(StorageError::SourceChanged);
    }
    // A copy may have a coarser clock. Hash and length establish the copied bytes;
    // subsequent edit checks use the destination's actual timestamp.
    if stamp.directory || stamp.length != source.length || stamp.mode & 0o777 != MODE_FILE {
        return Err(StorageError::Io);
    }
    Ok(stamp)
}

fn copy_file<F: Fn(u64, u64)>(
    entry: &Entry,
    tree: &DestinationTree,
    cleanup: &mut Cleanup,
    cancel: &AtomicBool,
    progress: &mut Progress<F>,
    sync: &mut SyncBatch,
) -> Result<([u8; 32], Stamp)> {
    entry.stamp.verify(&entry.source)?;
    let mut input = open_regular(&entry.source)?;
    if Stamp::of(&input.metadata()?)? != entry.stamp {
        return Err(StorageError::SourceChanged);
    }
    let mut output = tree.create_file(&entry.relative)?;
    cleanup.record(&entry.relative, &output)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; CHUNK];
    let mut copied = 0_u64;
    loop {
        cancelled(cancel)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        copied = copied
            .checked_add(count as u64)
            .filter(|value| *value <= entry.stamp.length)
            .ok_or(StorageError::SourceChanged)?;
        output.write_all(&buffer[..count])?;
        digest.update(&buffer[..count]);
        progress.bytes += count as u64;
        progress.emit(false);
    }
    if copied != entry.stamp.length || Stamp::of(&input.metadata()?)? != entry.stamp {
        return Err(StorageError::SourceChanged);
    }
    output.set_times(FileTimes::new().set_modified(entry.stamp.modified))?;
    let copied_identity = Identity::of(&verify_fd_path(&output, &tree.root.join(&entry.relative))?);
    sync.add(output)?;
    let expected: [u8; 32] = digest.finalize().into();
    let mut verify = tree.regular(&entry.relative)?;
    let target = verify.metadata()?;
    let target_stamp = copied_file_stamp(&entry.stamp, copied_identity, &target)?;
    let mut digest = Sha256::new();
    let mut read = 0_u64;
    loop {
        cancelled(cancel)?;
        let count = verify.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        if read > copied {
            return Err(StorageError::Io);
        }
        digest.update(&buffer[..count]);
    }
    let actual: [u8; 32] = digest.finalize().into();
    if read != copied || actual != expected {
        return Err(StorageError::Io);
    }
    // Capture proof from the verified descriptor before sending progress;
    // a later file edit must never become the accepted destination baseline.
    let verified = Stamp::of(&verify_fd_path(&verify, &tree.root.join(&entry.relative))?)?;
    if verified != target_stamp {
        return Err(StorageError::SourceChanged);
    }
    progress.files += 1;
    progress.emit(false);
    return Ok((expected, verified));
}

pub struct StagedMigration {
    plan: MigrationPlan,
    destinations: Vec<Stamp>,
    cleanup: Cleanup,
    control: Option<std::sync::Arc<crate::control::ControlLock>>,
}

impl Drop for StagedMigration {
    fn drop(&mut self) {
        if let Some(lock) = self.control.take()
            && lock.transaction_manifest().is_ok_and(|manifest| manifest.media_root == self.plan.previous)
            && lock.verify().is_ok()
        {
            self.allow_discard();
        }
    }
}

impl StagedMigration {
    pub(crate) fn held_by(mut self, lock: std::sync::Arc<crate::control::ControlLock>) -> Self {
        self.control = Some(lock);
        self
    }

    pub(crate) fn retain_after_replacement(&mut self) {
        self.control = None;
    }

    #[cfg(test)]
    fn discard_before_commit(mut self) {
        self.allow_discard();
    }

    fn allow_discard(&mut self) {
        let no_index = self.cleanup.path.join("private/.metadata_never_index");
        if fs::symlink_metadata(no_index).is_ok_and(|meta| meta.is_file() && meta.nlink() == 1 && meta.len() == 0)
            && self
                .plan
                .entries
                .iter()
                .zip(&self.destinations)
                .all(|(entry, stamp)| stamp.verify(&self.cleanup.path.join(&entry.relative)).is_ok())
        {
            self.cleanup.keep = false;
        }
    }

    pub fn root(&self) -> &MediaRoot {
        &self.plan.root
    }
    /// No source cleanup. Return the new manifest only if the caller's frozen
    /// library still agrees with the exact dry-run inventory. The caller must
    /// durably/atomically commit this snapshot under its fixed control lock.
    pub fn apply_to(&self, library: &Library) -> Result<Library> {
        if library.media_root != self.plan.previous || !unique_item_ids(library) {
            return Err(StorageError::SourceChanged);
        }
        validate_root(&self.plan.root)?;
        self.plan.verify_missing(true)?;
        // The Ready copy and frozen source must still match the exact worker
        // snapshots immediately before the authoritative manifest is changed.
        for (entry, destination) in self.plan.entries.iter().zip(&self.destinations) {
            entry.stamp.verify(&entry.source)?;
            destination.verify(&Path::new(&self.plan.root.path).join(&entry.relative))?;
        }
        let mut next = library.clone();
        let mut managed = 0;
        for item in &mut next.items {
            if item.is_external() {
                continue;
            }
            let mapping = self.plan.map.get(&item.id).ok_or(StorageError::SourceChanged)?;
            if item.path != mapping.original
                || item.kind != mapping.kind
                || library.visibility(item) != mapping.visibility
            {
                return Err(StorageError::SourceChanged);
            }
            managed += 1;
            let path = Path::new(&self.plan.root.path).join(&mapping.relative);
            item.path = path.to_str().ok_or(StorageError::UnsafeSource)?.into();
            if mapping.missing.is_some() {
                item.availability = crate::model::Availability::Unavailable;
            }
        }
        if managed != self.plan.map.len() {
            return Err(StorageError::SourceChanged);
        }
        next.media_root = Some(self.plan.root.clone());
        return Ok(next);
    }
}

/// Blocking worker, never called on `AppKit`'s main thread. A successful result
/// retains both old and Ready new storage so an uncertain commit is recoverable.
pub fn stage<F: Fn(u64, u64) + Send + 'static>(
    plan: MigrationPlan,
    cancel: &AtomicBool,
    update: F,
) -> Result<StagedMigration> {
    cancelled(cancel)?;
    let meta = fs::symlink_metadata(&plan.parent).map_err(|_| StorageError::InvalidTarget)?;
    if !meta.is_dir() || Identity::of(&meta) != plan.parent_id || plan.parent.canonicalize()? != plan.parent {
        return Err(StorageError::InvalidTarget);
    }
    check_capacity(plan.report.bytes, free_bytes(&plan.parent)?)?;
    for entry in &plan.entries {
        cancelled(cancel)?;
        entry.stamp.verify(&entry.source)?;
    }
    plan.verify_missing(false)?;
    let path = PathBuf::from(&plan.root.path);
    fs::DirBuilder::new().mode(MODE_DIR).create(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists { StorageError::InvalidTarget } else { StorageError::Io }
    })?;
    let mut cleanup = Cleanup {
        path: path.clone(),
        identity: Identity::of(&fs::symlink_metadata(&path)?),
        root: plan.root.clone(),
        owned: BTreeMap::new(),
        ready: None,
        keep: false,
    };
    let tree = DestinationTree::open(path.clone(), cleanup.identity)?;
    let mut marker = Marker {
        version: 1,
        owner: plan.root.owner,
        generation: plan.root.generation,
        state: MarkerState::Preparing,
        files: plan.report.files,
        bytes: plan.report.bytes,
        digest: None,
    };
    create_marker(&tree, &mut cleanup, &marker)?;
    open_dir(&plan.parent)?.sync_all()?;
    initialize_destination(&tree, &mut cleanup)?;
    let mut aggregate = Sha256::new();
    let mut proofs = BTreeMap::new();
    let mut sync = SyncBatch::default();
    let mut progress = Progress { update, files: 0, bytes: 0, last: Instant::now() };
    progress.emit(true);
    for entry in &plan.entries {
        cancelled(cancel)?;
        if entry.stamp.directory {
            entry.stamp.verify(&entry.source)?;
            let directory = tree.create_directory(&entry.relative)?;
            cleanup.record(&entry.relative, &directory)?;
        } else {
            let (digest, stamp) = copy_file(entry, &tree, &mut cleanup, cancel, &mut progress, &mut sync)?;
            proofs.insert(entry.relative.clone(), stamp);
            aggregate.update(entry.relative.as_os_str().as_bytes());
            aggregate.update([0]);
            aggregate.update(digest);
        }
    }
    sync.finish()?;
    // Detect source edits during copying, including added/removed package files.
    for entry in plan.entries.iter().rev() {
        cancelled(cancel)?;
        entry.stamp.verify(&entry.source)?;
        if entry.stamp.directory {
            let directory = tree.directory(&entry.relative)?;
            directory.sync_all()?;
            let stamp = Stamp::of(&directory.metadata()?)?;
            if cleanup.owned.get(&entry.relative) != Some(&stamp.identity) {
                return Err(StorageError::SourceChanged);
            }
            proofs.insert(entry.relative.clone(), stamp);
        }
        proofs.get(&entry.relative).ok_or(StorageError::SourceChanged)?.verify(&path.join(&entry.relative))?;
    }
    for dir in ["Wallpapers", "private/Wallpapers", "private/Incoming", "private", ""] {
        tree.directory(Path::new(dir))?.sync_all()?;
    }
    cancelled(cancel)?;
    plan.verify_missing(true)?;
    marker.state = MarkerState::Ready;
    marker.digest = Some(format!("{:x}", aggregate.finalize()));
    finish_marker(&tree, &mut cleanup, &plan.root, &marker)?;
    // From here on only an exact verified, definitely uncommitted Ready tree may be removed.
    cleanup.keep = true;
    open_dir(&plan.parent)?.sync_all()?;
    validate_root(&plan.root)?;
    let destinations = plan
        .entries
        .iter()
        .map(|entry| {
            let proof = proofs.remove(&entry.relative).ok_or(StorageError::SourceChanged)?;
            proof.verify(&path.join(&entry.relative))?;
            return Ok(proof);
        })
        .collect::<Result<Vec<_>>>()?;
    progress.emit(true);
    return Ok(StagedMigration { plan, destinations, cleanup, control: None });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::{Availability, FileTime, Item, MediaStorage, SourceFingerprint, SourceIdentity};
    use crate::paths::DirKind;

    fn fixture() -> (tempfile::TempDir, Paths, PathBuf, Library, Uuid) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().unwrap();
        let parent = temp.path().join("destination");
        fs::create_dir(&parent).unwrap();
        return (temp, paths, parent, Library::default(), Uuid::new_v4());
    }

    fn add(paths: &Paths, library: &mut Library, visibility: Visibility, kind: ItemKind, bytes: &[u8]) -> PathBuf {
        let id = Uuid::new_v4();
        let extension = if kind == ItemKind::Web { "web" } else { "png" };
        let path = paths.dir_for(DirKind::Wallpapers, visibility).join(format!("{id}.{extension}"));
        if kind == ItemKind::Web {
            fs::create_dir(&path).unwrap();
            fs::write(path.join("asset.png"), bytes).unwrap();
        } else {
            fs::write(&path, bytes).unwrap();
        }
        let folder = if visibility == Visibility::Private {
            let id = library.create_folder("hidden fixture".into());
            library.set_folder_flags(id, Some(true), Some(true));
            Some(id)
        } else {
            None
        };
        let item:Item=serde_json::from_value(serde_json::json!({"id":id,"kind":kind,"path":path,"title":"fixture","added_at":"2026-01-01T00:00:00Z","folder":folder})).unwrap();
        library.items.push(item);
        return path;
    }

    fn run(plan: MigrationPlan) -> Result<StagedMigration> {
        return stage(plan, &AtomicBool::new(false), |_, _| {});
    }

    #[test]
    fn migration_preserves_dormant_typed_legacy_placement_and_safe_history() {
        use crate::model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey};
        use crate::model::{Assignment, LockAssignment, PlaylistEdit};
        let (_temp, paths, parent, mut library, owner) = fixture();
        let public = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"public typed");
        let private = add(&paths, &mut library, Visibility::Private, ItemKind::Image, b"private typed");
        let open = library.items[0].id;
        let hidden = library.items[1].id;
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("fixture".into()),
                items: Some(vec![open, hidden]),
                ..Default::default()
            })
            .unwrap();
        let display = |n| DisplayKey::parse(&Uuid::from_u128(n).to_string()).unwrap();
        let first = ScopedTarget::Display(display(11));
        let detached = ScopedTarget::Space {
            display: display(21),
            space: VerifiedSpaceKey::parse(&Uuid::from_u128(22).to_string()).unwrap(),
        };
        library
            .placement
            .display_targets
            .set_assignment(&first, Assignment { item: Some(open), ..Default::default() })
            .unwrap();
        library
            .placement
            .display_targets
            .set_assignment(&detached, Assignment { item: Some(hidden), playlist: Some(list), ..Default::default() })
            .unwrap();
        library.placement.display_targets.remember_public(&detached, open, true);
        library.placement.default.item = Some(open);
        library
            .placement
            .spaces
            .insert("old raw spelling".into(), Assignment { item: Some(hidden), ..Default::default() });
        library.placement.lock = Some(LockAssignment { item: hidden, time: 0.0 });
        let before = library.clone();
        let placement_bytes = serde_json::to_vec(&library.placement).unwrap();
        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let next = staged.apply_to(&library).unwrap();
        assert_eq!(library, before);
        assert_eq!(next.placement, before.placement);
        assert_eq!(serde_json::to_vec(&next.placement).unwrap(), placement_bytes);
        let reopened: Library = serde_json::from_slice(&serde_json::to_vec(&next).unwrap()).unwrap();
        assert_eq!(reopened.placement, before.placement);
        assert_eq!(next.placement.display_targets.assignment(&detached).unwrap().playlist, Some(list));
        assert_eq!(fs::read(&next.items[0].path).unwrap(), b"public typed");
        assert_eq!(fs::read(&next.items[1].path).unwrap(), b"private typed");
        assert_eq!(fs::read(public).unwrap(), b"public typed");
        assert_eq!(fs::read(private).unwrap(), b"private typed");
    }

    #[test]
    fn migration_copies_only_managed_inventory_retains_old_and_keeps_control_root() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let public = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"public");
        let private = add(&paths, &mut library, Visibility::Private, ItemKind::Web, b"secret");
        let reference = temp.path().join("external.png");
        fs::write(&reference, b"external").unwrap();
        let mut external = library.items[0].clone();
        external.id = Uuid::new_v4();
        external.path = reference.to_string_lossy().into_owned();
        external.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { volume: None, device: 1, inode: 1, birth: None },
                size: 8,
                modified: FileTime { seconds: 0, nanoseconds: 0 },
            },
        };
        external.availability = Availability::Available;
        library.items.push(external.clone());
        fs::write(paths.thumbs_dir().join("cache.jpg"), b"cache").unwrap();
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        assert_eq!(planned.report().files, 2);
        assert_eq!(planned.report().bytes, 12);
        assert!(fs::read_dir(&parent).unwrap().next().is_none());
        let staged = run(planned).unwrap();
        let next = staged.apply_to(&library).unwrap();
        assert_eq!(next.items[2], external);
        assert_eq!(next.media_root.as_ref(), Some(staged.root()));
        let relocated = paths.with_media_root(next.media_root.as_ref());
        relocated.ensure().unwrap();
        assert_eq!(relocated.library_file(), paths.library_file());
        assert_eq!(relocated.thumbs_dir(), paths.thumbs_dir());
        let first = Path::new(&next.items[0].path);
        let second = Path::new(&next.items[1].path);
        assert!(first.starts_with(relocated.wallpapers_dir()));
        assert!(second.starts_with(relocated.dir_for(DirKind::Wallpapers, Visibility::Private)));
        assert_eq!(fs::read(first).unwrap(), b"public");
        assert_eq!(fs::read(second.join("asset.png")).unwrap(), b"secret");
        assert_eq!(fs::read(&public).unwrap(), b"public");
        assert_eq!(fs::read(private.join("asset.png")).unwrap(), b"secret");
        assert_eq!(fs::read(&reference).unwrap(), b"external");
        let root = Path::new(&staged.root().path);
        assert!(marked_ancestor(first));
        assert!(root.join("private/.metadata_never_index").is_file());
        assert_eq!(read_marker(root).unwrap().state, MarkerState::Ready);
        assert!(!root.join("Thumbs").exists());
        assert!(paths.thumbs_dir().join("cache.jpg").is_file());
        // An unavailable selected volume is an explicit error, never a new empty default library.
        let detached = parent.join("detached");
        fs::rename(root, &detached).unwrap();
        assert!(relocated.ensure().is_err());
        assert!(!root.exists());
        assert!(public.exists());
    }

    #[test]
    fn a_duplicate_id_cannot_turn_an_external_reference_into_a_migrated_path() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let original = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"managed");
        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let source = temp.path().join("referenced.png");
        fs::write(&source, b"external").unwrap();
        let mut reference = library.items[0].clone();
        reference.path = source.to_str().unwrap().into();
        reference.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { volume: None, device: 1, inode: 1, birth: None },
                size: 8,
                modified: FileTime { seconds: 0, nanoseconds: 0 },
            },
        };
        library.items.push(reference);
        for _ in 0..2 {
            assert!(matches!(plan(&paths, &library, &parent, owner), Err(StorageError::UnsafeSource)));
            assert!(matches!(staged.apply_to(&library), Err(StorageError::SourceChanged)));
            library.items.reverse();
        }
        assert_eq!(fs::read(original).unwrap(), b"managed");
        assert_eq!(fs::read(source).unwrap(), b"external");
    }

    #[test]
    fn overlapping_symlink_and_existing_collision_targets_never_mutate_original() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"source");
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&parent, &alias).unwrap();
        for directory in [paths.control_dir(), paths.wallpapers_dir().as_path(), alias.as_path()] {
            assert!(matches!(plan(&paths, &library, directory, owner), Err(StorageError::InvalidTarget)));
        }
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        let target = PathBuf::from(&planned.report().target);
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), b"unrelated").unwrap();
        assert!(matches!(run(planned), Err(StorageError::InvalidTarget)));
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"unrelated");
        assert_eq!(fs::read(source).unwrap(), b"source");
    }

    #[test]
    fn a_folder_around_the_library_is_fine_and_the_reason_of_a_refusal_is_told_before_the_move() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"source");
        // Like the home folder, which the library is somewhere in.
        let staged = run(plan(&paths, &library, temp.path(), owner).unwrap()).unwrap();
        let next = staged.apply_to(&library).unwrap();
        assert_eq!(fs::read(&next.items[0].path).unwrap(), b"source");
        assert_eq!(fs::read(&source).unwrap(), b"source");
        let moved = paths.with_media_root(next.media_root.as_ref());
        let refused = |paths: &Paths, library: &Library, folder: &Path| plan(paths, library, folder, owner).err();
        assert_eq!(refused(&moved, &next, temp.path()), Some(StorageError::AlreadyThere));
        assert_eq!(refused(&moved, &next, Path::new(&staged.root().path)), Some(StorageError::InvalidTarget));
        assert!(plan(&moved, &next, &parent, owner).is_ok());
        assert_eq!(refused(&paths, &library, Path::new("/dev")), Some(StorageError::Format));
        fs::set_permissions(&parent, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
        assert_eq!(refused(&paths, &library, &parent), Some(StorageError::ReadOnly));
    }

    #[test]
    fn source_edits_cancel_and_manifest_changes_fail_closed() {
        let (_temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"before");
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        let target = PathBuf::from(&planned.report().target);
        fs::write(&source, b"modified source").unwrap();
        assert!(matches!(run(planned), Err(StorageError::SourceChanged)));
        assert!(!target.exists());
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        let target = PathBuf::from(&planned.report().target);
        let cancel = Arc::new(AtomicBool::new(false));
        let announce = cancel.clone();
        assert!(matches!(
            stage(planned, &cancel, move |_, _| {
                announce.store(true, Ordering::Release);
            }),
            Err(StorageError::Cancelled)
        ));
        assert!(!target.exists());
        assert_eq!(fs::read(&source).unwrap(), b"modified source");
        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let root = PathBuf::from(&staged.root().path);
        library.items[0].path.push_str(".changed");
        assert!(matches!(staged.apply_to(&library), Err(StorageError::SourceChanged)));
        assert!(root.exists());
        assert!(source.exists());
    }

    #[test]
    fn copy_verification_uses_the_destinations_actual_timestamp() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rounded");
        let file = OpenOptions::new().write(true).create_new(true).mode(MODE_FILE).open(&path).unwrap();
        let meta = file.metadata().unwrap();
        let actual = Stamp::of(&meta).unwrap();
        let mut source = actual.clone();
        source.modified += Duration::from_nanos(123_456_789);
        assert_eq!(copied_file_stamp(&source, actual.identity, &meta).unwrap(), actual);
        source.length += 1;
        assert!(copied_file_stamp(&source, actual.identity, &meta).is_err());
    }

    #[test]
    fn queued_files_flush_in_bounded_groups_and_flush_the_last_partial_group() {
        let tmp = tempfile::tempdir().unwrap();
        let mut batch = SyncBatch::default();
        for n in 0..=SyncBatch::WIDTH {
            let mut file = File::create(tmp.path().join(n.to_string())).unwrap();
            file.write_all(b"payload").unwrap();
            batch.add(file).unwrap();
            assert_eq!(batch.0.len(), (n + 1) % SyncBatch::WIDTH);
        }
        batch.finish().unwrap();
        assert!(batch.0.is_empty());
    }

    #[test]
    fn a_missing_owned_leaf_is_named_and_does_not_discard_its_library_record() {
        let (_temp, paths, parent, mut library, owner) = fixture();
        let original = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"gone");
        add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"still here");
        fs::remove_file(&original).unwrap();
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        assert_eq!(planned.report().missing, vec![library.items[0].title.clone()]);
        assert_eq!(planned.report().files, 1);
        let staged = run(planned).unwrap();
        let next = staged.apply_to(&library).unwrap();
        assert_eq!(next.items[0].id, library.items[0].id);
        assert!(!Path::new(&next.items[0].path).exists());
        assert_eq!(fs::read(&next.items[1].path).unwrap(), b"still here");
        fs::write(original, b"returned").unwrap();
        assert!(matches!(staged.apply_to(&library), Err(StorageError::SourceChanged)));
        staged.discard_before_commit();
    }

    #[test]
    fn discarded_ready_copy_is_removed_only_while_unaltered() {
        let (_temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"original");
        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let root = PathBuf::from(&staged.root().path);
        staged.discard_before_commit();
        assert!(!root.exists());
        assert_eq!(fs::read(&source).unwrap(), b"original");

        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let next = staged.apply_to(&library).unwrap();
        fs::write(&next.items[0].path, b"changed outside LiveWall").unwrap();
        staged.discard_before_commit();
        assert_eq!(fs::read(&next.items[0].path).unwrap(), b"changed outside LiveWall");
    }

    #[test]
    fn lost_completion_cleans_only_a_verified_unpublished_generation() {
        let (_temp, paths, parent, mut library, _) = fixture();
        let lock = Arc::new(crate::control::ControlLock::acquire(paths.control_dir()).unwrap());
        let startup = lock.bootstrap(&paths).unwrap();
        let source = add(&startup.paths, &mut library, Visibility::Public, ItemKind::Image, b"source");
        lock.commit(&startup.paths.library_file(), &library).unwrap();
        let staged =
            run(plan(&startup.paths, &library, &parent, startup.owner).unwrap()).unwrap().held_by(lock.clone());
        let abandoned = PathBuf::from(&staged.root().path);
        drop(staged);
        assert!(!abandoned.exists() && source.exists());
        let staged =
            run(plan(&startup.paths, &library, &parent, startup.owner).unwrap()).unwrap().held_by(lock.clone());
        let next = staged.apply_to(&library).unwrap();
        lock.commit(&startup.paths.library_file(), &next).unwrap();
        drop(staged);
        assert_eq!(fs::read(&next.items[0].path).unwrap(), b"source");
        assert!(source.exists());
    }

    #[test]
    fn edited_ready_destination_cannot_replace_the_original_manifest() {
        let (_temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Public, ItemKind::Image, b"original");
        let staged = run(plan(&paths, &library, &parent, owner).unwrap()).unwrap();
        let current = staged.apply_to(&library).unwrap();
        fs::write(&current.items[0].path, b"modified ready file").unwrap();
        assert!(matches!(staged.apply_to(&library), Err(StorageError::SourceChanged)));
        assert_eq!(library.items[0].path, source.to_string_lossy());
        assert!(library.media_root.is_none());
        assert_eq!(fs::read(&source).unwrap(), b"original");
        assert_eq!(fs::read(&current.items[0].path).unwrap(), b"modified ready file");
    }

    #[test]
    fn swapped_destination_directory_alias_cannot_escape_the_marked_root() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Private, ItemKind::Image, b"private fixture");
        let outside = temp.path().join("unrelated");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"keep").unwrap();
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        let root = PathBuf::from(&planned.report().target);
        let alias = root.join("private/Wallpapers");
        let moved = root.join("private/stashed");
        let outside_copy = outside.clone();
        let swapped = Arc::new(AtomicBool::new(false));
        let flag = swapped.clone();
        let result = stage(planned, &AtomicBool::new(false), move |_, _| {
            if !flag.swap(true, Ordering::AcqRel) {
                fs::rename(&alias, &moved).unwrap();
                std::os::unix::fs::symlink(&outside_copy, &alias).unwrap();
            }
        });
        assert!(result.is_err());
        assert!(swapped.load(Ordering::Acquire));
        assert_eq!(fs::read(&source).unwrap(), b"private fixture");
        assert_eq!(fs::read(outside.join("sentinel")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(outside).unwrap().count(), 1, "no copied file escaped");
        assert!(root.exists(), "uncertain altered staging tree is retained, not recursively deleted");
    }

    #[test]
    fn inherited_acl_on_destination_refuses_private_migration_without_touching_parent_or_source() {
        let (_temp, paths, parent, mut library, owner) = fixture();
        let source = add(&paths, &mut library, Visibility::Private, ItemKind::Image, b"private fixture");
        let sentinel = parent.join("keep.txt");
        fs::write(&sentinel, b"untouched").unwrap();
        let status = std::process::Command::new("/bin/chmod")
            .arg("+a")
            .arg("everyone allow list,search,file_inherit,directory_inherit")
            .arg(&parent)
            .status()
            .unwrap();
        if !status.success() {
            return;
        } // Some temporary filesystems do not support ACL fixtures.
        let planned = plan(&paths, &library, &parent, owner).unwrap();
        let target = PathBuf::from(&planned.report().target);
        assert!(matches!(run(planned), Err(StorageError::UnsafeAccess)));
        assert!(!target.exists());
        assert_eq!(fs::read(&source).unwrap(), b"private fixture");
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert!(owner_only_acl(&open_dir(&parent).unwrap()).is_err());
    }

    #[test]
    fn inventory_rejects_nested_symlink_hardlink_and_small_injected_limits() {
        let (temp, paths, parent, mut library, owner) = fixture();
        let web = add(&paths, &mut library, Visibility::Public, ItemKind::Web, b"asset");
        let outside = temp.path().join("outside");
        fs::write(&outside, b"keep").unwrap();
        let alias = web.join("alias");
        std::os::unix::fs::symlink(&outside, &alias).unwrap();
        assert!(matches!(plan(&paths, &library, &parent, owner), Err(StorageError::UnsafeSource)));
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&outside, &alias).unwrap();
        assert!(matches!(plan(&paths, &library, &parent, owner), Err(StorageError::UnsafeSource)));
        fs::remove_file(&alias).unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        let limits = Limits { entries: 1, depth: 4, total: 100, file: 100 };
        assert!(matches!(plan_with_limits(&paths, &library, &parent, owner, limits), Err(StorageError::TooLarge)));
        let limits = Limits { entries: 4, depth: 4, total: 3, file: 3 };
        assert!(matches!(plan_with_limits(&paths, &library, &parent, owner, limits), Err(StorageError::TooLarge)));
        assert_eq!(check_capacity(20, 19), Err(StorageError::NoSpace));
        assert_eq!(check_capacity(20, 64 * MIB + 20), Ok(()));
        assert!(fs::read_dir(parent).unwrap().next().is_none());
    }
}
