use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt as UnixMetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::model::{Item, ItemKind, MediaRoot};
use crate::opening::Refusal;

const DIR_MODE: u32 = 0o700;
pub const CONVERTING: &str = ".optimize.";
pub const TURNING: &str = ".rotating.";
const UNFINISHED: [&str; 2] = [CONVERTING, TURNING];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Public,
    Private,
}

impl Visibility {
    pub fn opposite(self) -> Self {
        return match self {
            Self::Public => Self::Private,
            Self::Private => Self::Public,
        };
    }
}

impl From<bool> for Visibility {
    fn from(private: bool) -> Self {
        return if private { Self::Private } else { Self::Public };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirKind {
    Wallpapers,
    Thumbs,
    Stills,
}

#[derive(Debug, Clone)]
pub struct Paths {
    base: PathBuf,
    media: Option<MediaRoot>,
    /// How the folder is called when it is reached over a link. Earlier releases wrote paths down that way.
    linked: Option<PathBuf>,
}

impl Paths {
    pub fn detect() -> Self {
        return Self { base: data_dir(), media: None, linked: None };
    }

    #[cfg(feature = "staging-support")]
    pub fn for_staging(profile: &crate::staging::VerifiedProfile) -> io::Result<Self> {
        profile.verify_paths()?;
        Ok(Self { base: profile.data(), media: None, linked: None })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn at(base: PathBuf) -> Self {
        return Self { base, media: None, linked: None };
    }

    #[must_use]
    pub fn with_media_root(&self, media: Option<&MediaRoot>) -> Self {
        return Self { media: media.cloned(), ..self.clone() };
    }

    /// Use the canonical root held by the process owner lock for its whole lifetime.
    pub(crate) fn with_control_root(&self, base: &Path) -> Self {
        let linked = if base == self.base { self.linked.clone() } else { Some(self.base.clone()) };
        Self { base: base.to_path_buf(), media: self.media.clone(), linked }
    }

    /// The data folder may be a link to another disk. From here on the app works in the folder itself.
    pub fn follow_link(self) -> io::Result<Self> {
        if let Some(target) = crate::opening::missing_target(&self.base) {
            return Err(Refusal::FolderAway(target).into());
        }
        if !self.base.is_symlink() {
            return Ok(self);
        }
        let folder = self.base.canonicalize()?;
        Ok(self.with_control_root(&folder))
    }

    /// The folder of the pictures and wallpapers under the name earlier releases gave it.
    pub fn linked_dir(&self, kind: DirKind, visibility: Visibility) -> Option<PathBuf> {
        let linked = Self { base: self.linked.clone()?, media: None, linked: None };
        Some(linked.dir_for(kind, visibility))
    }

    pub fn control_dir(&self) -> &Path {
        return &self.base;
    }

    pub fn media_root(&self) -> Option<&MediaRoot> {
        return self.media.as_ref();
    }

    pub fn media_base(&self) -> &Path {
        return self.media.as_ref().map_or(self.base.as_path(), |media| Path::new(&media.path));
    }

    fn media_private_dir(&self) -> PathBuf {
        return self.media_base().join("private");
    }

    fn join(&self, name: &str) -> PathBuf {
        return self.base.join(name);
    }

    pub fn library_file(&self) -> PathBuf {
        return self.join("library.json");
    }

    pub fn settings_file(&self) -> PathBuf {
        return self.join("settings.json");
    }

    pub fn swap_state_file(&self) -> PathBuf {
        return self.join("swap-state.json");
    }

    pub fn wallpapers_dir(&self) -> PathBuf {
        return self.dir_for(DirKind::Wallpapers, Visibility::Public);
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        return self.dir_for(DirKind::Thumbs, Visibility::Public);
    }

    pub fn stills_dir(&self) -> PathBuf {
        return self.dir_for(DirKind::Stills, Visibility::Public);
    }

    fn private_dir(&self) -> PathBuf {
        return self.join("private");
    }

    pub fn dir_for(&self, kind: DirKind, visibility: Visibility) -> PathBuf {
        let name = match kind {
            DirKind::Wallpapers => "Wallpapers",
            DirKind::Thumbs => "Thumbs",
            DirKind::Stills => "Stills",
        };
        let base = if kind == DirKind::Wallpapers { self.media_base() } else { &self.base };
        return match visibility {
            Visibility::Public => base.join(name),
            Visibility::Private => base.join("private").join(name),
        };
    }

    pub fn incoming_dir(&self) -> PathBuf {
        return self.join("Incoming");
    }

    /// User-selected imports are staged under the hidden, unindexed private
    /// tree until their source and exact destination are revalidated.
    pub fn private_incoming_dir(&self) -> PathBuf {
        return self.private_dir().join("Incoming");
    }

    /// Same-volume scratch for managed media; caches stay at the control root.
    pub fn media_incoming_dir(&self) -> PathBuf {
        return self.media_private_dir().join("Incoming");
    }

    /// Guard both active and default retained storage. A marked old relocation
    /// root is also rejected by the source importer, even after another move.
    pub fn protected_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![
            self.join("Wallpapers"),
            self.private_dir(),
            self.thumbs_dir(),
            self.stills_dir(),
            self.incoming_dir(),
            self.private_incoming_dir(),
            self.wallpapers_dir(),
            self.media_private_dir(),
            self.dir_for(DirKind::Wallpapers, Visibility::Private),
            self.dir_for(DirKind::Thumbs, Visibility::Private),
            self.dir_for(DirKind::Stills, Visibility::Private),
            self.media_incoming_dir(),
        ];
        if self.media.is_some() {
            roots.push(self.media_base().to_path_buf());
            roots.push(self.private_dir().join("Wallpapers"));
        }
        roots.sort();
        roots.dedup();
        return roots;
    }

    /// A legacy absolute path is never, by itself, authority to mutate media.
    /// Reject external references, aliases, a stale owner marker, unexpected
    /// filename, kind or multiply-linked file before destructive operations.
    pub(crate) fn managed_stem(item: &Item) -> io::Result<String> {
        if item.is_external() {
            return Err(io::Error::other("external reference is not managed media"));
        }
        match item.media_revision {
            None => Ok(item.id.to_string()),
            Some(revision) if !revision.is_nil() && item.kind.supports_reference() => {
                Ok(format!("{}--{revision}", item.id))
            }
            Some(_) => Err(io::Error::other("invalid managed media revision")),
        }
    }

    /// Canonical existing owned media/scratch leaf. Refuse an alias at any
    /// media-private ancestor; configured generations must still validate.
    fn owned_media_leaf(&self, name: &str, visibility: Visibility) -> io::Result<PathBuf> {
        if let Some(media) = &self.media {
            crate::storage::validate_root(media)?;
        }
        let base = self.media_base().canonicalize()?;
        let named = self.media_base();
        let root = open_real_directory(named)?;
        let opened = open_real_directory(&base)?;
        if directory_identity(&root.metadata()?) != directory_identity(&opened.metadata()?)
            || root.metadata()?.mode() & 0o777 != DIR_MODE
        {
            return Err(io::Error::other("managed media base changed"));
        }
        let parent = match visibility {
            Visibility::Public => base,
            Visibility::Private => {
                let private = base.join("private");
                let fd = open_real_directory(&private)?;
                if fd.metadata()?.mode() & 0o777 != DIR_MODE || private.canonicalize()? != private {
                    return Err(io::Error::other("invalid private media root"));
                }
                private
            }
        };
        let path = parent.join(name);
        let leaf = open_real_directory(&path)?;
        if leaf.metadata()?.mode() & 0o777 != DIR_MODE || path.canonicalize()? != path {
            return Err(io::Error::other("invalid owned media directory"));
        }
        Ok(path)
    }

    pub(crate) fn owned_media_dir(&self, visibility: Visibility) -> io::Result<PathBuf> {
        self.owned_media_leaf("Wallpapers", visibility)
    }

    pub(crate) fn owned_media_scratch(&self) -> io::Result<PathBuf> {
        self.owned_media_leaf("Incoming", Visibility::Private)
    }

    pub(crate) fn managed_item_location(&self, item: &Item, visibility: Visibility) -> io::Result<PathBuf> {
        if item.is_external() {
            return Err(io::Error::other("external reference is not managed media"));
        }
        let root = self.owned_media_dir(visibility)?;
        let path = Path::new(&item.path);
        let name = path.file_name().ok_or_else(|| io::Error::other("managed wallpaper has no name"))?;
        let id = Self::managed_stem(item)?;
        if !path.is_absolute()
            || path.file_stem().and_then(std::ffi::OsStr::to_str) != Some(id.as_str())
            || path.parent().and_then(|parent| parent.canonicalize().ok()).as_ref() != Some(&root)
        {
            return Err(io::Error::other("wallpaper is outside its owned UUID path"));
        }
        Ok(root.join(name))
    }

    pub fn managed_item_path(&self, item: &Item, visibility: Visibility) -> io::Result<PathBuf> {
        let expected = self.managed_item_location(item, visibility)?;
        let path = Path::new(&item.path);
        let owner = unsafe { libc::geteuid() };
        let metadata = fs::symlink_metadata(path)?;
        let valid_kind =
            if item.kind == ItemKind::Web { metadata.is_dir() } else { metadata.is_file() && metadata.nlink() == 1 };
        let canonical = path.canonicalize()?;
        if !valid_kind || metadata.uid() != owner || canonical != expected {
            return Err(io::Error::other("invalid managed wallpaper file identity"));
        }
        return Ok(canonical);
    }

    /// Cache IO must never follow a replaced public/private leaf (or private
    /// parent) into user files. Return an existing canonical owned directory,
    /// without creating, chmodding or cleaning anything on failure.
    pub fn owned_cache_dir(&self, kind: DirKind, visibility: Visibility) -> io::Result<PathBuf> {
        let name = match kind {
            DirKind::Thumbs => "Thumbs",
            DirKind::Stills => "Stills",
            DirKind::Wallpapers => return Err(io::Error::other("managed media is not a cache")),
        };
        let base = open_real_directory(&self.base)?;
        let root = self.base.canonicalize()?;
        let verified_root = open_real_directory(&root)?;
        let check = |file: &fs::File| -> io::Result<()> {
            let metadata = file.metadata()?;
            if metadata.mode() & 0o777 != DIR_MODE {
                return Err(io::Error::other("invalid owned cache directory permissions"));
            }
            Ok(())
        };
        check(&base)?;
        check(&verified_root)?;
        if directory_identity(&base.metadata()?) != directory_identity(&verified_root.metadata()?) {
            return Err(io::Error::other("control root changed"));
        }
        let parent = match visibility {
            Visibility::Public => root,
            Visibility::Private => {
                let parent = root.join("private");
                let dir = open_real_directory(&parent)?;
                check(&dir)?;
                if parent.canonicalize()? != parent {
                    return Err(io::Error::other("private cache parent changed"));
                }
                parent
            }
        };
        let path = parent.join(name);
        let dir = open_real_directory(&path)?;
        check(&dir)?;
        if path.canonicalize()? != path || self.dir_for(kind, visibility).canonicalize()? != path {
            return Err(io::Error::other("cache directory is outside its owned path"));
        }
        Ok(path)
    }

    pub fn tools_dir(&self) -> PathBuf {
        return self.join("Tools");
    }

    pub fn icons_dir(&self) -> PathBuf {
        return self.join("Icons");
    }

    pub fn engine_dir(&self) -> PathBuf {
        return self.join("Wallpaper Engine");
    }

    pub fn ensure_control(&self) -> io::Result<()> {
        // Preflight every fixed leaf before any directory creation or chmod.
        // Parents appear before children, so an aliased private root cannot
        // hide a foreign cache directory behind an otherwise real leaf.
        let directories = [
            self.base.clone(),
            self.private_dir(),
            self.thumbs_dir(),
            self.stills_dir(),
            self.dir_for(DirKind::Thumbs, Visibility::Private),
            self.dir_for(DirKind::Stills, Visibility::Private),
            self.incoming_dir(),
            self.private_incoming_dir(),
            self.tools_dir(),
            self.icons_dir(),
        ];
        for dir in &directories {
            check_real_directory(dir)?;
        }
        if self.media.is_none() {
            // Legacy/default owned media are also fixed under the control root.
            for dir in [self.wallpapers_dir(), self.dir_for(DirKind::Wallpapers, Visibility::Private)] {
                check_real_directory(&dir)?;
            }
        }
        for dir in &directories {
            create_owned_leaf(dir)?;
        }
        protect_private(&self.private_dir())?;
        return Ok(());
    }

    pub fn ensure(&self) -> io::Result<()> {
        if let Some(root) = &self.media {
            // Never manufacture a missing configured volume or fall back to an
            // empty default library. Validate the existing generation first.
            crate::storage::validate_root(root)?;
        }
        self.ensure_control()?;
        if self.media.is_none() {
            for dir in [self.wallpapers_dir(), self.dir_for(DirKind::Wallpapers, Visibility::Private)] {
                check_real_directory(&dir)?;
                create_owned_leaf(&dir)?;
            }
        } else if !check_real_directory(&self.media_incoming_dir())? {
            // Only a missing dedicated scratch leaf may be recreated under an
            // already verified owner/generation; never recreate media roots.
            create_owned_leaf(&self.media_incoming_dir())?;
        }
        return Ok(());
    }

    // Left when LiveWall stopped in the middle of converting or turning a wallpaper.
    pub fn discard_unfinished(&self) {
        for visibility in [Visibility::Public, Visibility::Private] {
            let Ok(root) = self.owned_media_dir(visibility) else {
                continue;
            };
            for entry in fs::read_dir(root).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if UNFINISHED.iter().any(|mark| {
                    name.split_once(mark).is_some_and(|(stem, ext)| {
                        uuid::Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem)
                            && !ext.is_empty()
                            && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
                }) && let Err(error) = fs::remove_file(entry.path())
                {
                    tracing::warn!(%error, %name, "cannot remove an unfinished file");
                }
            }
        }
    }

    pub fn reset_incoming(&self) -> io::Result<()> {
        if let Some(root) = &self.media {
            crate::storage::validate_root(root)?;
        }
        check_real_directory(&self.private_dir())?;
        check_real_directory(&self.media_private_dir())?;
        let mut scratch = vec![self.incoming_dir(), self.private_incoming_dir(), self.media_incoming_dir()];
        scratch.sort();
        scratch.dedup();
        for dir in &scratch {
            check_real_directory(dir)?;
        }
        for dir in scratch {
            if check_real_directory(&dir)? {
                // Leave the authoritative generation's scratch root in place;
                // interruption during cleanup cannot make its layout disappear.
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        fs::remove_dir_all(entry.path())?;
                    } else {
                        fs::remove_file(entry.path())?;
                    }
                }
            } else {
                create_owned_leaf(&dir)?;
            }
        }
        return Ok(());
    }
}

fn protect_private(dir: &Path) -> io::Result<()> {
    hide(dir)?;
    let marker = dir.join(".metadata_never_index");
    match fs::OpenOptions::new().write(true).create_new(true).open(&marker) {
        Ok(file) => file.sync_all()?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(marker)?.is_file() {
                return Err(io::Error::other("invalid private index marker"));
            }
        }
        Err(error) => return Err(error),
    }
    return Ok(());
}

/// The updater only supports the real logged-in account's default control
/// directory, never a `HOME`/`LIVEWALL_DATA_DIR` override or a staging profile.
pub(crate) fn verify_production_control_root(root: &Path) -> io::Result<()> {
    if crate::update_identity::production_overrides() {
        return Err(io::Error::other("The production control root could not be verified."));
    }
    // The user may keep this very folder on another disk behind a link.
    let expected = account_home()?.join("Library/Application Support/LiveWall").canonicalize()?;
    if root != expected {
        return Err(io::Error::other("The update control root is not the canonical account profile."));
    }
    Ok(())
}

/// The home folder of the account, whatever `HOME` says.
pub(crate) fn account_home() -> io::Result<PathBuf> {
    use std::ffi::CStr;
    // SAFETY: all pointers refer to owned storage for the duration of the
    // call; pw_dir is consumed within that storage only on success.
    let mut record: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(libc::geteuid(), &raw mut record, buffer.as_mut_ptr().cast(), buffer.len(), &raw mut result)
    };
    if status != 0 || result.is_null() || record.pw_dir.is_null() {
        return Err(io::Error::other("The home folder of the account is unknown."));
    }
    let home = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(record.pw_dir) }.to_bytes()));
    if !home.is_absolute() {
        return Err(io::Error::other("The home folder of the account is unknown."));
    }
    home.canonicalize()
}

/// The app was opened by the user, not by a test or with a folder of its own.
pub fn ordinary_start() -> bool {
    // SAFETY: no parameters or side effects.
    let (effective, real) = unsafe { (libc::geteuid(), libc::getuid()) };
    effective != 0 && effective == real && !crate::update_identity::production_overrides()
}

fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LIVEWALL_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let mut base = std::env::home_dir().unwrap_or_default();
    base.push("Library/Application Support/LiveWall");
    return base;
}

fn directory_identity(metadata: &fs::Metadata) -> (u64, u64) {
    return (metadata.dev(), metadata.ino());
}

fn owned_directory(metadata: &fs::Metadata) -> bool {
    // SAFETY: no parameters or side effects.
    return metadata.is_dir() && metadata.uid() == unsafe { libc::geteuid() };
}

fn not_ours(dir: &Path) -> io::Error {
    io::Error::other(format!("{} is a link or belongs to somebody else", dir.display()))
}

fn verify_real_directory(file: &fs::File, dir: &Path) -> io::Result<()> {
    let named = fs::symlink_metadata(dir)?;
    let opened = file.metadata()?;
    if !owned_directory(&named)
        || !owned_directory(&opened)
        || directory_identity(&named) != directory_identity(&opened)
    {
        return Err(not_ours(dir));
    }
    return Ok(());
}

fn check_real_directory(dir: &Path) -> io::Result<bool> {
    return match fs::symlink_metadata(dir) {
        Ok(metadata) if owned_directory(&metadata) => {
            open_real_directory(dir)?;
            Ok(true)
        }
        Ok(_) => Err(not_ours(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
}

fn open_real_directory(dir: &Path) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    verify_real_directory(&file, dir)?;
    return Ok(file);
}

fn create_owned_leaf(dir: &Path) -> io::Result<()> {
    let directory = if check_real_directory(dir)? {
        open_real_directory(dir)?
    } else {
        // Production has a canonical, locked control root; tests can also
        // create a fresh root below their own temporary directory. Anchor
        // leaf creation to an existing verified parent descriptor, not to an
        // attacker-substituted leaf or a path-following recursive mkdir.
        let parent = dir.parent().ok_or_else(|| io::Error::other("missing LiveWall directory parent"))?;
        let name = dir.file_name().ok_or_else(|| io::Error::other("missing LiveWall directory name"))?;
        let name = CString::new(name.as_bytes()).map_err(io::Error::other)?;
        let parent = open_real_directory(parent)?;
        let mode = libc::mode_t::try_from(DIR_MODE).map_err(io::Error::other)?;
        // SAFETY: live parent descriptor and NUL-terminated leaf name.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), mode) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful openat returns an owned descriptor.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) })
    };
    verify_real_directory(&directory, dir)?;
    // Set permissions on the verified opened directory, never an alias path.
    directory.set_permissions(fs::Permissions::from_mode(DIR_MODE))?;
    return Ok(());
}

fn hide(dir: &Path) -> io::Result<()> {
    let directory = open_real_directory(dir)?;
    let flags = directory.metadata()?.st_flags();
    if flags & libc::UF_HIDDEN != 0 {
        return Ok(());
    }
    // SAFETY: the live directory descriptor belongs to this function.
    if unsafe { libc::fchflags(directory.as_raw_fd(), flags | libc::UF_HIDDEN) } != 0 {
        return Err(io::Error::last_os_error());
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths { base: dir.path().join("data"), media: None, linked: None };
        return (dir, paths);
    }

    #[test]
    fn ensure_builds_the_private_tree_hidden_and_unindexed() {
        let (_guard, paths) = paths();
        paths.ensure().expect("ensure");
        for visibility in [Visibility::Public, Visibility::Private] {
            for kind in [DirKind::Wallpapers, DirKind::Thumbs, DirKind::Stills] {
                assert!(paths.dir_for(kind, visibility).is_dir());
            }
        }
        assert!(paths.private_dir().join(".metadata_never_index").is_file());
        let flags = fs::metadata(paths.private_dir()).expect("metadata").st_flags();
        assert_ne!(flags & libc::UF_HIDDEN, 0);
        let mode = fs::metadata(paths.private_dir()).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, DIR_MODE);
    }

    #[test]
    fn ensure_is_idempotent_and_keeps_existing_files() {
        let (_guard, paths) = paths();
        paths.ensure().expect("first");
        let kept = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join("a.bin");
        fs::write(&kept, b"x").expect("write");
        paths.ensure().expect("second");
        assert!(kept.exists());
        assert_ne!(fs::metadata(paths.private_dir()).expect("metadata").st_flags() & libc::UF_HIDDEN, 0);
    }

    #[test]
    fn startup_resets_only_dedicated_scratch_and_keeps_private_media() {
        let (_guard, paths) = paths();
        paths.ensure().unwrap();
        let kept = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join("kept.png");
        fs::write(&kept, b"owned wallpaper").unwrap();
        fs::write(paths.incoming_dir().join("unfinished"), b"temporary").unwrap();
        fs::write(paths.private_incoming_dir().join("unfinished"), b"temporary private").unwrap();
        paths.reset_incoming().unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"owned wallpaper");
        for scratch in [paths.incoming_dir(), paths.private_incoming_dir()] {
            assert!(fs::read_dir(&scratch).unwrap().next().is_none());
            assert_eq!(fs::metadata(scratch).unwrap().permissions().mode() & 0o777, DIR_MODE);
        }
    }

    #[test]
    fn private_and_scratch_aliases_fail_before_chmod_or_cleanup() {
        for leaf in ["private", "Incoming", "private/Incoming"] {
            let (temp, paths) = paths();
            // Construct a preexisting alias to an unrelated, disposable folder.
            let alias = paths.base.join(leaf);
            fs::create_dir_all(alias.parent().unwrap()).unwrap();
            let unrelated = temp.path().join("unrelated");
            fs::create_dir(&unrelated).unwrap();
            fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o755)).unwrap();
            let sentinel = unrelated.join("keep.txt");
            fs::write(&sentinel, b"unrelated").unwrap();
            std::os::unix::fs::symlink(&unrelated, &alias).unwrap();
            assert!(paths.ensure().is_err());
            assert!(paths.reset_incoming().is_err());
            assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_symlink());
            assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
            assert_eq!(fs::metadata(&unrelated).unwrap().permissions().mode() & 0o777, 0o755);
        }
    }

    #[test]
    fn fixed_cache_tool_icon_and_media_aliases_fail_before_any_other_leaf_change() {
        for leaf in [
            "Thumbs",
            "Stills",
            "private/Thumbs",
            "private/Stills",
            "Tools",
            "Icons",
            "Wallpapers",
            "private/Wallpapers",
        ] {
            let (temp, paths) = paths();
            let alias = paths.base.join(leaf);
            fs::create_dir_all(alias.parent().unwrap()).unwrap();
            fs::set_permissions(&paths.base, fs::Permissions::from_mode(0o755)).unwrap();
            let unrelated = temp.path().join("unrelated");
            fs::create_dir(&unrelated).unwrap();
            fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o755)).unwrap();
            let sentinel = unrelated.join("keep.txt");
            fs::write(&sentinel, b"unrelated").unwrap();
            std::os::unix::fs::symlink(&unrelated, &alias).unwrap();
            assert!(paths.ensure().is_err(), "{leaf}");
            assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_symlink());
            assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
            assert_eq!(fs::metadata(&unrelated).unwrap().permissions().mode() & 0o777, 0o755);
            assert_eq!(fs::metadata(&paths.base).unwrap().permissions().mode() & 0o777, 0o755);
            assert!(!paths.incoming_dir().exists());
        }
    }

    #[test]
    fn regular_file_at_fixed_directory_leaf_is_retained_and_refused() {
        let (_guard, paths) = paths();
        fs::create_dir(&paths.base).unwrap();
        fs::write(paths.icons_dir(), b"not an owned directory").unwrap();
        assert!(paths.ensure().is_err());
        assert_eq!(fs::read(paths.icons_dir()).unwrap(), b"not an owned directory");
        assert!(!paths.thumbs_dir().exists());
    }

    #[test]
    fn unfinished_files_go_and_wallpapers_stay() {
        let (_guard, paths) = paths();
        paths.ensure().expect("ensure");
        let place = |name: &str| paths.dir_for(DirKind::Wallpapers, Visibility::Private).join(name);
        let id = uuid::Uuid::new_v4();
        let optimize = format!("{id}.optimize.mp4");
        let rotate = format!("{id}.rotating.mov");
        for name in [&optimize, &rotate, "a.optimize.mp4", "a.mp4", "b.web/x.rotating.png"] {
            fs::create_dir_all(place(name).parent().expect("parent")).expect("folder");
            fs::write(place(name), b"x").expect("write");
        }
        paths.discard_unfinished();
        assert!(!place(&optimize).exists() && !place(&rotate).exists());
        assert!(place("a.optimize.mp4").exists() && place("a.mp4").exists() && place("b.web/x.rotating.png").exists());
    }

    #[test]
    fn a_linked_data_folder_is_followed_once_and_a_missing_one_is_never_made() {
        let (temp, _) = paths();
        let link = temp.path().join("LiveWall");
        let disk = temp.path().join("disk");
        std::os::unix::fs::symlink(disk.join("LiveWall"), &link).unwrap();
        let error = Paths::at(link.clone()).follow_link().unwrap_err();
        assert_eq!(Refusal::storage(&link, error), Refusal::FolderAway(disk.join("LiveWall")));
        assert!(!disk.exists());

        fs::create_dir_all(disk.join("LiveWall")).unwrap();
        let old = |paths: &Paths| paths.linked_dir(DirKind::Stills, Visibility::Public);
        let followed = Paths::at(link.clone()).follow_link().unwrap();
        assert_eq!(followed.control_dir(), disk.join("LiveWall").canonicalize().unwrap());
        followed.ensure().unwrap();
        assert_eq!(old(&followed), Some(link.join("Stills")));
        assert_eq!(old(&followed.with_media_root(None)), Some(link.join("Stills")));
        assert_eq!(old(&Paths::at(disk.join("new")).follow_link().unwrap()), None);
    }

    #[test]
    fn dir_for_picks_by_visibility() {
        let (_guard, paths) = paths();
        assert_eq!(paths.dir_for(DirKind::Wallpapers, Visibility::Public), paths.wallpapers_dir());
        assert_eq!(paths.dir_for(DirKind::Thumbs, Visibility::Public), paths.thumbs_dir());
        assert_eq!(paths.dir_for(DirKind::Stills, Visibility::Public), paths.stills_dir());
        for kind in [DirKind::Wallpapers, DirKind::Thumbs, DirKind::Stills] {
            assert!(paths.dir_for(kind, Visibility::Private).starts_with(paths.private_dir()));
        }
    }

    #[test]
    fn visibility_converts_from_the_private_flag_and_flips() {
        assert_eq!(Visibility::from(true), Visibility::Private);
        assert_eq!(Visibility::from(false), Visibility::Public);
        assert_eq!(Visibility::Public.opposite(), Visibility::Private);
        assert_eq!(Visibility::Private.opposite(), Visibility::Public);
    }
}

#[cfg(test)]
#[path = "paths_stress.rs"]
mod paths_stress;
