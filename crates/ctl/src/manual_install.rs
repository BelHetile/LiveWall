//! Read-only, default-account metadata preflight for the fresh-only installer.
//! No history, restoration, backup or cross-account certificate is produced.
use std::ffi::{CStr, CString, OsStr};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

const PROFILE_LEAVES: &[&str] = &[
    "Library/Application Support/LiveWall",
    "Applications/LiveWall.app",
    "Library/Preferences/io.github.belhetile.livewall.plist",
    "Library/Caches/io.github.belhetile.livewall",
    "Library/HTTPStorages/io.github.belhetile.livewall",
    "Library/WebKit/io.github.belhetile.livewall",
    "Library/Saved Application State/io.github.belhetile.livewall.savedState",
];
const BUNDLE: &CStr = c"LiveWall.app";
pub(super) const INSTALL_LOCK: &CStr = c".LiveWall.install.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    NoRecognizedLocalEvidence,
    PriorEvidence,
    Unknown,
}

impl State {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NoRecognizedLocalEvidence => "NO_RECOGNIZED_LOCAL_EVIDENCE",
            Self::PriorEvidence => "PRIOR_EVIDENCE_REQUIRES_REVIEW",
            Self::Unknown => "UNKNOWN_REQUIRES_REVIEW",
        }
    }
}

fn invalid() -> io::Error {
    io::Error::other("Manual installation state could not be verified.")
}

fn names(path: &Path) -> io::Result<Vec<CString>> {
    let normal = |component| match component {
        Component::Normal(name) => CString::new(name.as_bytes()).map_err(|_| invalid()),
        _ => Err(invalid()),
    };
    path.components().map(normal).collect()
}

pub(super) fn canonical_absolute_home(path: &Path) -> io::Result<Vec<CString>> {
    let relative = path.strip_prefix("/").map_err(|_| invalid())?;
    let parts = names(relative)?;
    if parts.is_empty() || parts.len() > 64 {
        return Err(invalid());
    }
    let mut rebuilt = PathBuf::from("/");
    for name in &parts {
        rebuilt.push(OsStr::from_bytes(name.to_bytes()));
    }
    if rebuilt.as_os_str() != path.as_os_str() {
        return Err(invalid());
    }
    Ok(parts)
}

pub(super) fn account() -> io::Result<(libc::uid_t, Vec<CString>)> {
    // SAFETY: identity queries have no parameters.
    let (uid, effective) = unsafe { (libc::getuid(), libc::geteuid()) };
    if uid == 0
        || uid != effective
        || std::env::vars_os().any(|(name, _)| {
            let name = name.as_encoded_bytes();
            [b"LIVEWALL_".as_slice(), b"LW_", b"DYLD_", b"LD_", b"SUDO_", b"DOAS_"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
    {
        return Err(invalid());
    }
    // SAFETY: all pointers refer to owned storage, and pw_dir is consumed
    // within that storage only on a successful account lookup.
    let mut record: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut result = std::ptr::null_mut();
    let code =
        unsafe { libc::getpwuid_r(uid, &raw mut record, buffer.as_mut_ptr().cast(), buffer.len(), &raw mut result) };
    if code != 0 || result.is_null() || record.pw_dir.is_null() || record.pw_uid != uid {
        return Err(invalid());
    }
    // SAFETY: getpwuid_r succeeded, and pw_dir is valid within the live buffer.
    let home = OsStr::from_bytes(unsafe { CStr::from_ptr(record.pw_dir) }.to_bytes());
    if std::env::var_os("HOME").as_deref() != Some(home) {
        return Err(invalid());
    }
    Ok((uid, canonical_absolute_home(Path::new(home))?))
}

pub(super) fn stat_at(parent: &File, name: &CStr) -> io::Result<Option<libc::stat>> {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: live descriptor and one fixed terminated component. No links followed.
    if unsafe { libc::fstatat(parent.as_raw_fd(), name.as_ptr(), info.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) } == 0 {
        // SAFETY: successful fstatat initialized the value.
        return Ok(Some(unsafe { info.assume_init() }));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENOENT) { Ok(None) } else { Err(error) }
}

pub(super) fn stat_fd(file: &File) -> io::Result<libc::stat> {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: a live descriptor initializes the supplied stat on success.
    if unsafe { libc::fstat(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful fstat initialized the value.
    Ok(unsafe { info.assume_init() })
}

fn trusted_directory(info: &libc::stat, uid: libc::uid_t) -> bool {
    info.st_mode & libc::S_IFMT == libc::S_IFDIR
        && info.st_mode & 0o002 == 0
        && (info.st_uid == uid || info.st_uid == 0)
}

pub(super) fn same_directory(a: &libc::stat, b: &libc::stat, uid: libc::uid_t) -> bool {
    trusted_directory(a, uid)
        && trusted_directory(b, uid)
        && a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_uid == b.st_uid
        && a.st_gid == b.st_gid
        && a.st_mode == b.st_mode
}

pub(super) fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.uid() == b.uid()
        && a.gid() == b.gid()
        && a.mode() == b.mode()
        && a.nlink() == b.nlink()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

pub(super) struct HeldChain {
    root: File,
    directories: Vec<(CString, File)>,
    uid: libc::uid_t,
}

impl HeldChain {
    pub(super) fn new(root: &File, uid: libc::uid_t) -> io::Result<Self> {
        if !trusted_directory(&stat_fd(root)?, uid) {
            return Err(invalid());
        }
        Ok(Self { root: root.try_clone()?, directories: Vec::new(), uid })
    }

    pub(super) fn last(&self) -> &File {
        self.directories.last().map_or(&self.root, |(_, file)| file)
    }

    fn push(&mut self, name: &CStr, named: &libc::stat) -> io::Result<()> {
        if !trusted_directory(named, self.uid) {
            return Err(invalid());
        }
        // SAFETY: live parent, single terminated name. Never follow a symlink.
        let raw = unsafe {
            libc::openat(
                self.last().as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful openat returned a new descriptor.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
        if !same_directory(named, &stat_fd(&file)?, self.uid) {
            return Err(invalid());
        }
        self.directories.push((name.to_owned(), file));
        Ok(())
    }

    pub(super) fn descend(&mut self, name: &CStr) -> io::Result<()> {
        let named = stat_at(self.last(), name)?.ok_or_else(invalid)?;
        self.push(name, &named)
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        if !trusted_directory(&stat_fd(&self.root)?, self.uid) {
            return Err(invalid());
        }
        let mut parent = &self.root;
        for (name, child) in &self.directories {
            let named = stat_at(parent, name)?.ok_or_else(invalid)?;
            if !same_directory(&named, &stat_fd(child)?, self.uid) {
                return Err(invalid());
            }
            parent = child;
        }
        Ok(())
    }
}

// A missing ancestor also means the exact leaf is absent at this observation;
// preserve the verified chain and absence-parent stamp during both checks.
// This is not atomic exclusion of a later independent launch or same-UID write.
fn absent(anchor: &HeldChain, components: &[CString], between: impl FnOnce()) -> io::Result<bool> {
    if components.is_empty() {
        return Err(invalid());
    }
    anchor.verify()?;
    let mut chain = HeldChain::new(anchor.last(), anchor.uid)?;
    for (index, name) in components.iter().enumerate() {
        let before = chain.last().metadata()?;
        if let Some(named) = stat_at(chain.last(), name)? {
            if index + 1 == components.len() {
                return Ok(false); // Any type is existing evidence; never open it.
            }
            chain.push(name, &named)?;
        } else {
            between();
            chain.verify()?;
            anchor.verify()?;
            if stat_at(chain.last(), name)?.is_some() || !unchanged(&before, &chain.last().metadata()?) {
                return Err(invalid());
            }
            chain.verify()?;
            anchor.verify()?;
            return Ok(true);
        }
    }
    Err(invalid())
}

/// Internal witness produced only by the nonprivileged publisher after an
/// exclusive private mkdir. Public CLI never supplies this exemption.
pub(super) struct OwnInstallLock<'a> {
    pub(super) file: &'a File,
    pub(super) stamp: &'a Metadata,
}

fn verify_own_lock(applications: &HeldChain, lock: &OwnInstallLock<'_>) -> io::Result<()> {
    applications.verify()?;
    let held = stat_fd(lock.file)?;
    let named = stat_at(applications.last(), INSTALL_LOCK)?.ok_or_else(invalid)?;
    if held.st_uid != applications.uid
        || held.st_mode & 0o7777 != 0o700
        || !same_directory(&held, &named, applications.uid)
        || !unchanged(lock.stamp, &lock.file.metadata()?)
    {
        return Err(invalid());
    }
    Ok(())
}

fn inspect(own_lock: Option<&OwnInstallLock<'_>>) -> io::Result<State> {
    let (uid, home_parts) = account()?;
    let root =
        OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC).open("/")?;
    if stat_fd(&root)?.st_uid != 0 {
        return Err(invalid());
    }
    let mut home = HeldChain::new(&root, uid)?;
    for part in home_parts {
        home.descend(&part)?;
    }
    if stat_fd(home.last())?.st_uid != uid {
        return Err(invalid());
    }
    let mut applications = HeldChain::new(&root, uid)?;
    applications.descend(c"Applications")?;
    if stat_fd(applications.last())?.st_uid != 0 {
        return Err(invalid());
    }
    inspect_held(&home, &applications, own_lock)
}

fn inspect_held(
    home: &HeldChain,
    applications: &HeldChain,
    own_lock: Option<&OwnInstallLock<'_>>,
) -> io::Result<State> {
    // Two full observations of every exact known leaf. Never enumerate the
    // user's directories, open a profile, query defaults or connect to IPC.
    for _ in 0..2 {
        if let Some(lock) = own_lock {
            verify_own_lock(applications, lock)?;
        } else if !absent(applications, &[INSTALL_LOCK.to_owned()], || {})? {
            return Ok(State::PriorEvidence);
        }
        if !absent(applications, &[BUNDLE.to_owned()], || {})? {
            return Ok(State::PriorEvidence);
        }
        for leaf in PROFILE_LEAVES {
            if !absent(home, &names(Path::new(leaf))?, || {})? {
                return Ok(State::PriorEvidence);
            }
        }
    }
    home.verify()?;
    applications.verify()?;
    if let Some(lock) = own_lock {
        verify_own_lock(applications, lock)?;
    } else if !absent(applications, &[INSTALL_LOCK.to_owned()], || {})? {
        return Ok(State::PriorEvidence);
    }
    Ok(State::NoRecognizedLocalEvidence)
}

pub(super) fn state(own_lock: Option<&OwnInstallLock<'_>>) -> State {
    inspect(own_lock).unwrap_or(State::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn fixture() -> (tempfile::TempDir, HeldChain) {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let file =
            OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(temp.path()).unwrap();
        // SAFETY: identity query has no parameters. Only a fresh test directory is accessed.
        let chain = HeldChain::new(&file, unsafe { libc::geteuid() }).unwrap();
        (temp, chain)
    }

    #[test]
    fn canonical_home_requires_unaliased_absolute_spelling() {
        assert_eq!(canonical_absolute_home(Path::new("/Users/Test Name")).unwrap().len(), 2);
        for value in ["", "/", "Users/Test", "/Users//Test", "/Users/./Test", "/Users/../Test", "/Users/Test/"] {
            assert!(canonical_absolute_home(Path::new(value)).is_err(), "{value}");
        }
    }

    #[test]
    fn evidence_absent_only_at_verified_chain_and_any_exact_leaf_counts() {
        let (temp, chain) = fixture();
        let path = names(Path::new("Library/Application Support/LiveWall")).unwrap();
        assert!(absent(&chain, &path, || {}).unwrap());
        let parent = temp.path().join("Library/Application Support");
        fs::create_dir_all(&parent).unwrap();
        assert!(absent(&chain, &path, || {}).unwrap());
        let leaf = parent.join("LiveWall");
        fs::write(&leaf, b"synthetic recovery evidence").unwrap();
        assert!(!absent(&chain, &path, || {}).unwrap());
        assert_eq!(fs::read(&leaf).unwrap(), b"synthetic recovery evidence");
        fs::remove_file(&leaf).unwrap();
        fs::create_dir(&leaf).unwrap();
        assert!(!absent(&chain, &path, || {}).unwrap());
        fs::remove_dir(&leaf).unwrap();
        symlink(parent.join("missing"), &leaf).unwrap();
        assert!(!absent(&chain, &path, || {}).unwrap());
        assert!(fs::symlink_metadata(&leaf).unwrap().is_symlink());
    }

    #[test]
    fn alias_and_wrong_type_ancestors_refuse_without_following() {
        let (temp, chain) = fixture();
        let path = names(Path::new("Library/Application Support/LiveWall")).unwrap();
        let other = temp.path().join("other");
        fs::create_dir(&other).unwrap();
        symlink(&other, temp.path().join("Library")).unwrap();
        assert!(absent(&chain, &path, || {}).is_err());
        fs::remove_file(temp.path().join("Library")).unwrap();
        fs::write(temp.path().join("Library"), b"not directory").unwrap();
        assert!(absent(&chain, &path, || {}).is_err());
    }

    #[test]
    fn late_evidence_or_replacement_invalidates_absence() {
        let (temp, chain) = fixture();
        let path = names(Path::new("parent/LiveWall")).unwrap();
        let parent = temp.path().join("parent");
        fs::create_dir(&parent).unwrap();
        assert!(absent(&chain, &path, || fs::write(parent.join("LiveWall"), b"late").unwrap()).is_err());
        assert_eq!(fs::read(parent.join("LiveWall")).unwrap(), b"late");
        fs::remove_file(parent.join("LiveWall")).unwrap();
        assert!(
            absent(&chain, &path, || {
                fs::rename(&parent, temp.path().join("retained")).unwrap();
                fs::create_dir(&parent).unwrap();
            })
            .is_err()
        );
        assert!(temp.path().join("retained").is_dir());
    }

    #[test]
    fn every_fixed_evidence_leaf_refuses_using_only_synthetic_anchors() {
        let (_home_temp, home) = fixture();
        let (applications_temp, applications) = fixture();
        assert_eq!(inspect_held(&home, &applications, None).unwrap(), State::NoRecognizedLocalEvidence);
        let destination = applications_temp.path().join("LiveWall.app");
        fs::create_dir(&destination).unwrap();
        assert_eq!(inspect_held(&home, &applications, None).unwrap(), State::PriorEvidence);
        assert!(destination.is_dir());
        fs::remove_dir(&destination).unwrap();
        for leaf in PROFILE_LEAVES {
            let (temp, home) = fixture();
            let path = temp.path().join(leaf);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"synthetic existing evidence").unwrap();
            assert_eq!(inspect_held(&home, &applications, None).unwrap(), State::PriorEvidence);
            assert_eq!(fs::read(path).unwrap(), b"synthetic existing evidence");
        }
    }

    #[test]
    fn fixed_prior_install_lock_blocks_public_admission_and_only_exact_own_witness_is_exempt() {
        let (_home_temp, home) = fixture();
        let (temp, applications) = fixture();
        let path = temp.path().join(".LiveWall.install.lock");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let file =
            OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&path).unwrap();
        let stamp = file.metadata().unwrap();
        let witness = OwnInstallLock { file: &file, stamp: &stamp };
        assert_eq!(inspect_held(&home, &applications, None).unwrap(), State::PriorEvidence);
        assert_eq!(inspect_held(&home, &applications, Some(&witness)).unwrap(), State::NoRecognizedLocalEvidence);
        fs::write(path.join("unexpected"), b"retain").unwrap();
        assert!(inspect_held(&home, &applications, Some(&witness)).is_err());
        assert_eq!(fs::read(path.join("unexpected")).unwrap(), b"retain");
        fs::rename(&path, temp.path().join("retained-lock")).unwrap();
        symlink("retained-lock", &path).unwrap();
        assert_eq!(inspect_held(&home, &applications, None).unwrap(), State::PriorEvidence);
        assert!(inspect_held(&home, &applications, Some(&witness)).is_err());
    }

    #[test]
    fn labels_are_fixed_informational_and_not_restoration_certificates() {
        assert_eq!(State::NoRecognizedLocalEvidence.label(), "NO_RECOGNIZED_LOCAL_EVIDENCE");
        assert_eq!(State::PriorEvidence.label(), "PRIOR_EVIDENCE_REQUIRES_REVIEW");
        assert_eq!(State::Unknown.label(), "UNKNOWN_REQUIRES_REVIEW");
    }
}
