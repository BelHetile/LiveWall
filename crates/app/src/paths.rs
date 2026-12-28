use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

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
}

impl Paths {
    pub fn detect() -> Self {
        return Self { base: data_dir() };
    }

    #[cfg(test)]
    pub fn at(base: PathBuf) -> Self {
        return Self { base };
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
        return match visibility {
            Visibility::Public => self.join(name),
            Visibility::Private => self.private_dir().join(name),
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

    pub fn tools_dir(&self) -> PathBuf {
        return self.join("Tools");
    }

    pub fn icons_dir(&self) -> PathBuf {
        return self.join("Icons");
    }

    pub fn engine_dir(&self) -> PathBuf {
        return self.join("Wallpaper Engine");
    }

    pub fn ensure(&self) -> io::Result<()> {
        // Preflight exact private/scratch leaves before *any* chmod or create.
        // An existing symlink is never treated as application-owned storage.
        let guarded = [self.private_dir(), self.incoming_dir(), self.private_incoming_dir()];
        for dir in &guarded {
            check_real_directory(dir)?;
        }
        for dir in [
            self.base.clone(),
            self.wallpapers_dir(),
            self.thumbs_dir(),
            self.stills_dir(),
            self.private_dir(),
            self.dir_for(DirKind::Wallpapers, Visibility::Private),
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
        hide(&self.private_dir())?;
        let marker = self.private_dir().join(".metadata_never_index");
        if !marker.exists() {
            fs::write(marker, b"")?;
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
        // Validate *both* scratch leaves and their private parent before any
        // cleanup. Never reset a directory alias or traverse a private alias.
        check_real_directory(&self.private_dir())?;
        let scratch = [self.incoming_dir(), self.private_incoming_dir()];
        for dir in &scratch {
            check_real_directory(dir)?;
        }
        for dir in scratch {
            if check_real_directory(&dir)? {
                fs::remove_dir_all(&dir)?;
            }
            create_owned_leaf(&dir)?;
        }
        return Ok(());
    }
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
        let paths = Paths { base: dir.path().join("data") };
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
