use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::{MetadataExt as UnixMetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::model::{Item, ItemKind, MediaRoot};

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
}

impl Paths {
    pub fn detect() -> Self {
        return Self { base: data_dir(), media: None };
    }

    #[cfg(test)]
    pub fn at(base: PathBuf) -> Self {
        return Self { base, media: None };
    }

    #[must_use]
    pub fn with_media_root(&self, media: Option<&MediaRoot>) -> Self {
        return Self { base: self.base.clone(), media: media.cloned() };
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
    pub fn managed_item_path(&self, item: &Item, visibility: Visibility) -> io::Result<PathBuf> {
        if item.is_external() {
            return Err(io::Error::other("external reference is not managed media"));
        }
        if let Some(media) = &self.media {
            crate::storage::validate_root(media)?;
        }
        let root = self.dir_for(DirKind::Wallpapers, visibility);
        let root_meta = fs::symlink_metadata(&root)?;
        // SAFETY: no parameters or side effects.
        let owner = unsafe { libc::geteuid() };
        if !root_meta.is_dir() || root_meta.uid() != owner || root_meta.mode() & 0o777 != DIR_MODE {
            return Err(io::Error::other("managed media root is not an owned real directory"));
        }
        let root = root.canonicalize()?;
        let path = Path::new(&item.path);
        let name = path.file_name().ok_or_else(|| io::Error::other("managed wallpaper has no name"))?;
        let id = item.id.to_string();
        if !path.is_absolute()
            || path.file_stem().and_then(std::ffi::OsStr::to_str) != Some(id.as_str())
            || path.parent().and_then(|parent| parent.canonicalize().ok()).as_ref() != Some(&root)
        {
            return Err(io::Error::other("wallpaper is outside its owned UUID path"));
        }
        let metadata = fs::symlink_metadata(path)?;
        let valid_kind =
            if item.kind == ItemKind::Web { metadata.is_dir() } else { metadata.is_file() && metadata.nlink() == 1 };
        let canonical = path.canonicalize()?;
        if !valid_kind || metadata.uid() != owner || canonical != root.join(name) {
            return Err(io::Error::other("invalid managed wallpaper file identity"));
        }
        return Ok(canonical);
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
        let guarded = [self.private_dir(), self.incoming_dir(), self.private_incoming_dir()];
        for dir in &guarded {
            check_real_directory(dir)?;
        }
        for dir in [
            self.base.clone(),
            self.thumbs_dir(),
            self.stills_dir(),
            self.private_dir(),
            self.dir_for(DirKind::Thumbs, Visibility::Private),
            self.dir_for(DirKind::Stills, Visibility::Private),
            self.incoming_dir(),
            self.private_incoming_dir(),
            self.tools_dir(),
            self.icons_dir(),
        ] {
            if guarded.contains(&dir) {
                create_owned_leaf(&dir)?;
            } else {
                create_private_dir(&dir)?;
            }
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
            for entry in fs::read_dir(self.dir_for(DirKind::Wallpapers, visibility)).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if UNFINISHED.iter().any(|mark| name.contains(mark))
                    && let Err(error) = fs::remove_file(entry.path())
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

fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LIVEWALL_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let mut base = std::env::home_dir().unwrap_or_default();
    base.push("Library/Application Support/LiveWall");
    return base;
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(DIR_MODE))?;
    return Ok(());
}

fn check_real_directory(dir: &Path) -> io::Result<bool> {
    return match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other("private or scratch storage is not a real directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
}

fn open_real_directory(dir: &Path) -> io::Result<fs::File> {
    return fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(dir);
}

fn create_owned_leaf(dir: &Path) -> io::Result<()> {
    if !check_real_directory(dir)? {
        fs::create_dir(dir)?;
    }
    // Set permissions on the opened no-follow directory, not an alias path.
    return open_real_directory(dir)?.set_permissions(fs::Permissions::from_mode(DIR_MODE));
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
        let paths = Paths { base: dir.path().join("data"), media: None };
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
    fn unfinished_files_go_and_wallpapers_stay() {
        let (_guard, paths) = paths();
        paths.ensure().expect("ensure");
        let place = |name: &str| paths.dir_for(DirKind::Wallpapers, Visibility::Private).join(name);
        for name in ["a.optimize.mp4", "a.rotating.mov", "a.mp4", "b.web/x.rotating.png"] {
            fs::create_dir_all(place(name).parent().expect("parent")).expect("folder");
            fs::write(place(name), b"x").expect("write");
        }
        paths.discard_unfinished();
        assert!(!place("a.optimize.mp4").exists() && !place("a.rotating.mov").exists());
        assert!(place("a.mp4").exists() && place("b.web/x.rotating.png").exists());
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
