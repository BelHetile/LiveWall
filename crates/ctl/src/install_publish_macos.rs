//! Fresh-only, nonprivileged installer publication. The only write destination
//! is a newly created own stage under /Applications, then one exclusive rename.
//! No process termination, profile write, rollback, overwrite or fallback.
#[path = "manual_install.rs"]
mod manual_install;

use manual_install::{
    HeldChain, INSTALL_LOCK, OwnInstallLock, State, account, canonical_absolute_home, same_directory, stat_at, stat_fd,
    unchanged,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, OsStr};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const APP: &CStr = c"LiveWall.app";
const PUBLISHER: &str = "lwinstall-publish";
const MAX_ENTRIES: usize = 1024;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_LINK: usize = 4096;

fn refuse() -> io::Error {
    io::Error::other("Fresh-only installer state is not verified.")
}

fn own_uid() -> io::Result<libc::uid_t> {
    account().map(|(uid, _)| uid)
}

fn same_stat(a: &libc::stat, b: &libc::stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_uid == b.st_uid
        && a.st_gid == b.st_gid
        && a.st_mode == b.st_mode
        && a.st_size == b.st_size
        && a.st_nlink == b.st_nlink
        && a.st_mtime == b.st_mtime
        && a.st_mtime_nsec == b.st_mtime_nsec
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
        && a.st_flags == b.st_flags
}

fn current_leaf(parent: &File, name: &CStr, expected: &libc::stat) -> io::Result<()> {
    if stat_at(parent, name)?.is_some_and(|named| same_stat(&named, expected)) { Ok(()) } else { Err(refuse()) }
}

fn open_at(parent: &File, name: &CStr, directory: bool, expected: &libc::stat) -> io::Result<File> {
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | if directory { libc::O_DIRECTORY } else { 0 };
    // SAFETY: held parent and one terminated component. No links followed.
    let raw = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openat returned a new descriptor.
    let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    if !same_stat(expected, &stat_fd(&file)?) {
        return Err(refuse());
    }
    Ok(file)
}

// Darwin sys/acl.h: ACL_TYPE_EXTENDED = 0x100. Refuse all extended ACLs
// on the new own stage, as well as unknown inspection. Never rewrite ACLs.
unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut libc::c_void;
    fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
}

fn owner_only_acl(file: &File) -> io::Result<()> {
    // SAFETY: live descriptor; a non-null owned ACL is released.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), 0x100) };
    if acl.is_null() {
        if matches!(io::Error::last_os_error().raw_os_error(), Some(libc::ENOENT | libc::ENOATTR)) {
            return Ok(());
        }
    } else {
        // SAFETY: ACL ownership was returned for this call.
        let _ = unsafe { acl_free(acl) };
    }
    Err(refuse())
}

fn owned_private_stage(stage: &File, uid: libc::uid_t, dev: libc::dev_t) -> io::Result<libc::stat> {
    let info = stat_fd(stage)?;
    if info.st_mode & libc::S_IFMT != libc::S_IFDIR
        || info.st_mode & 0o7777 != 0o700
        || info.st_uid != uid
        || info.st_dev != dev
    {
        return Err(refuse());
    }
    owner_only_acl(stage)?;
    Ok(info)
}

// Bounded enumeration ONLY of an already verified product bundle or own stage.
// A separate open file description prevents readdir EOF reuse.
fn names(file: &File) -> io::Result<Vec<CString>> {
    let original = stat_fd(file)?;
    let scan = open_at(file, c".", true, &original)?;
    let raw = scan.into_raw_fd();
    // SAFETY: owned directory descriptor; fdopendir takes ownership on success.
    let stream = unsafe { libc::fdopendir(raw) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir failed; descriptor still belongs to this function.
        drop(unsafe { OwnedFd::from_raw_fd(raw) });
        return Err(error);
    }
    let mut result = Vec::new();
    let status = loop {
        // SAFETY: Darwin errno is thread-local and stream is still live.
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let error = unsafe { *libc::__error() };
            break if error == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(error)) };
        }
        // SAFETY: returned record's fixed header is live until next readdir.
        let (length, record) = unsafe { (usize::from((*entry).d_namlen), usize::from((*entry).d_reclen)) };
        if length == 0 || length >= 1024 || record < std::mem::offset_of!(libc::dirent, d_name) + length + 1 {
            break Err(refuse());
        }
        // SAFETY: this bounded name and NUL fit the live record.
        let raw_name = unsafe { std::slice::from_raw_parts((&raw const (*entry).d_name).cast::<u8>(), length + 1) };
        let Ok(name) = CStr::from_bytes_with_nul(raw_name) else { break Err(refuse()) };
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if result.len() >= MAX_ENTRIES || name.to_bytes().contains(&b'/') {
            break Err(refuse());
        }
        result.push(name.to_owned());
    };
    // SAFETY: closedir consumes this owned live stream and descriptor.
    let close = unsafe { libc::closedir(stream) };
    status?;
    if close != 0 || !same_stat(&original, &stat_fd(file)?) {
        return Err(refuse());
    }
    result.sort_unstable();
    if result.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(refuse());
    }
    Ok(result)
}

fn link_target(parent: &File, name: &CStr) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0_u8; MAX_LINK + 1];
    // SAFETY: held parent, terminated leaf and writable bounded buffer.
    let length =
        unsafe { libc::readlinkat(parent.as_raw_fd(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
    let length = usize::try_from(length).map_err(|_| refuse())?;
    if length == 0 || length > MAX_LINK {
        return Err(refuse());
    }
    buffer.truncate(length);
    let path = Path::new(OsStr::from_bytes(&buffer));
    let mut rebuilt = PathBuf::new();
    for component in path.components() {
        let Component::Normal(name) = component else { return Err(refuse()) };
        rebuilt.push(name);
    }
    if rebuilt.as_os_str().as_bytes() != buffer {
        return Err(refuse());
    }
    Ok(buffer)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Directory(u16),
    Regular(u16, u64, [u8; 32]),
    Symlink(u16, Vec<u8>),
}

type Manifest = BTreeMap<Vec<u8>, Entry>;

struct Inventory {
    entries: Manifest,
    bytes: u64,
    uid: libc::uid_t,
    dev: libc::dev_t,
}

impl Inventory {
    fn insert(&mut self, path: Vec<u8>, entry: Entry) -> io::Result<()> {
        if self.entries.len() >= MAX_ENTRIES || self.entries.insert(path, entry).is_some() {
            return Err(refuse());
        }
        Ok(())
    }

    fn regular(&mut self, parent: &File, name: &CStr, info: &libc::stat) -> io::Result<Entry> {
        let size = u64::try_from(info.st_size).map_err(|_| refuse())?;
        self.bytes = self.bytes.checked_add(size).filter(|bytes| *bytes <= MAX_BYTES).ok_or_else(refuse)?;
        if info.st_nlink != 1 {
            return Err(refuse());
        }
        let mut file = open_at(parent, name, false, info)?;
        let mut digest = Sha256::new();
        let mut remaining = size;
        let mut buffer = vec![0_u8; 64 * 1024];
        while remaining != 0 {
            let count = usize::try_from(remaining.min(buffer.len() as u64)).map_err(|_| refuse())?;
            file.read_exact(&mut buffer[..count])?;
            digest.update(&buffer[..count]);
            remaining -= count as u64;
        }
        if file.read(&mut buffer[..1])? != 0 || !same_stat(info, &stat_fd(&file)?) {
            return Err(refuse());
        }
        Ok(Entry::Regular(info.st_mode & 0o7777, size, digest.finalize().into()))
    }

    fn directory(&mut self, dir: &File, prefix: &[u8], depth: usize) -> io::Result<()> {
        let original = stat_fd(dir)?;
        if depth > MAX_DEPTH
            || original.st_dev != self.dev
            || original.st_uid != self.uid
            || original.st_mode & libc::S_IFMT != libc::S_IFDIR
            || original.st_mode & 0o7022 != 0
        {
            return Err(refuse());
        }
        for name in names(dir)? {
            let info = stat_at(dir, &name)?.ok_or_else(refuse)?;
            if info.st_dev != self.dev || info.st_uid != self.uid {
                return Err(refuse());
            }
            let mut path = prefix.to_vec();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(name.to_bytes());
            if path.len() > MAX_LINK {
                return Err(refuse());
            }
            let entry = match info.st_mode & libc::S_IFMT {
                libc::S_IFDIR => {
                    let child = open_at(dir, &name, true, &info)?;
                    self.insert(path.clone(), Entry::Directory(info.st_mode & 0o7777))?;
                    self.directory(&child, &path, depth + 1)?;
                    if !same_stat(&info, &stat_fd(&child)?) {
                        return Err(refuse());
                    }
                    current_leaf(dir, &name, &info)?;
                    continue;
                }
                libc::S_IFREG if info.st_mode & 0o7022 == 0 => self.regular(dir, &name, &info)?,
                libc::S_IFLNK => Entry::Symlink(info.st_mode & 0o7777, link_target(dir, &name)?),
                _ => return Err(refuse()),
            };
            current_leaf(dir, &name, &info)?;
            self.insert(path, entry)?;
        }
        if !same_stat(&original, &stat_fd(dir)?) {
            return Err(refuse());
        }
        Ok(())
    }
}

fn inventory(dir: &File, uid: libc::uid_t) -> io::Result<Manifest> {
    let info = stat_fd(dir)?;
    let mut inventory = Inventory { entries: BTreeMap::new(), bytes: 0, uid, dev: info.st_dev };
    inventory.insert(Vec::new(), Entry::Directory(info.st_mode & 0o7777))?;
    inventory.directory(dir, b"", 0)?;
    Ok(inventory.entries)
}

fn tool(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env_clear().env("PATH", "/usr/bin:/bin").env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null());
    command
}

fn stopped() -> io::Result<()> {
    let status = tool("/usr/bin/pgrep").args(["-x", "LiveWall"]).stdout(Stdio::null()).status()?;
    if status.code() == Some(1) { Ok(()) } else { Err(refuse()) }
}

fn fresh(own_lock: Option<&OwnInstallLock<'_>>) -> io::Result<()> {
    if manual_install::state(own_lock) != State::NoRecognizedLocalEvidence {
        return Err(refuse());
    }
    stopped()
}

fn output_is(command: &mut Command, expected: &[u8]) -> io::Result<()> {
    let result = command.output()?;
    if result.status.success() && (result.stdout == expected || result.stdout.strip_suffix(b"\n") == Some(expected)) {
        Ok(())
    } else {
        Err(refuse())
    }
}

fn verify_bundle(path: &Path, manifest: &Manifest) -> io::Result<()> {
    let info = path.join("Contents/Info.plist");
    if !matches!(manifest.get(b"Contents/Info.plist".as_slice()), Some(Entry::Regular(_, 1..=131_072, _))) {
        return Err(refuse());
    }
    for (key, value) in [
        ("CFBundleIdentifier", b"io.github.belhetile.livewall".as_slice()),
        ("CFBundleExecutable", b"LiveWall".as_slice()),
    ] {
        output_is(tool("/usr/bin/plutil").args(["-extract", key, "raw", "-o", "-"]).arg(&info), value)?;
    }
    for name in ["LiveWall", "lwctl", PUBLISHER] {
        let relative = format!("Contents/MacOS/{name}");
        if !matches!(manifest.get(relative.as_bytes()), Some(Entry::Regular(mode, size, _)) if mode & 0o100 != 0 && *size > 0)
        {
            return Err(refuse());
        }
        output_is(tool("/usr/bin/lipo").arg("-archs").arg(path.join(relative)), b"arm64")?;
    }
    if !tool("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(path)
        .stdout(Stdio::null())
        .status()?
        .success()
    {
        return Err(refuse());
    }
    Ok(())
}

fn candidate(root: &File, uid: libc::uid_t, applications: &libc::stat) -> io::Result<(PathBuf, HeldChain)> {
    let executable = std::env::current_exe()?;
    if !executable.ends_with("LiveWall.app/Contents/MacOS/lwinstall-publish") {
        return Err(refuse());
    }
    let app = executable.ancestors().nth(3).ok_or_else(refuse)?.to_path_buf();
    let expected = app.join("Contents/MacOS/lwinstall-publish");
    if executable.as_os_str() != expected.as_os_str() {
        return Err(refuse());
    }
    let mut held = HeldChain::new(root, uid)?;
    for part in canonical_absolute_home(&app)? {
        held.descend(&part)?;
        let component = stat_fd(held.last())?;
        // Never run an installation from an installed app or retained stage,
        // including an alternate spelling of the same Applications inode.
        if (component.st_dev, component.st_ino) == (applications.st_dev, applications.st_ino) {
            return Err(refuse());
        }
    }
    let info = stat_fd(held.last())?;
    if info.st_uid != uid || info.st_mode & 0o022 != 0 {
        return Err(refuse());
    }
    let mut image = HeldChain::new(held.last(), uid)?;
    image.descend(c"Contents")?;
    image.descend(c"MacOS")?;
    let leaf = stat_at(image.last(), c"lwinstall-publish")?.ok_or_else(refuse)?;
    if leaf.st_uid != uid
        || leaf.st_mode & libc::S_IFMT != libc::S_IFREG
        || leaf.st_mode & 0o122 != 0o100
        || leaf.st_nlink != 1
    {
        return Err(refuse());
    }
    let opened = open_at(image.last(), c"lwinstall-publish", false, &leaf)?;
    image.verify()?;
    current_leaf(image.last(), c"lwinstall-publish", &stat_fd(&opened)?)?;
    held.verify()?;
    Ok((app, held))
}

fn stage_name() -> io::Result<CString> {
    let mut bytes = [0_u8; 16];
    // SAFETY: arc4random_buf fills exactly the supplied owned buffer.
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
    if bytes == [0; 16] {
        return Err(refuse());
    }
    let mut name = String::from(".LiveWall.install.");
    for byte in bytes {
        write!(name, "{byte:02x}").map_err(|_| refuse())?;
    }
    CString::new(name).map_err(|_| refuse())
}

fn publish_once(stage: &File, applications: &File) -> io::Result<()> {
    // SAFETY: both owned directory descriptors are live, and fixed leaf names
    // have no path separators. On supported filesystems RENAME_EXCL refuses an
    // existing target; unsupported/error paths never fall back to rename/mv.
    let status = unsafe {
        libc::renameatx_np(stage.as_raw_fd(), APP.as_ptr(), applications.as_raw_fd(), APP.as_ptr(), libc::RENAME_EXCL)
    };
    if status == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn remove_empty_stage(
    applications: &HeldChain,
    stage: &HeldChain,
    name: &CStr,
    expected: &libc::stat,
    uid: libc::uid_t,
) -> io::Result<()> {
    applications.verify()?;
    stage.verify()?;
    let now = owned_private_stage(stage.last(), uid, expected.st_dev)?;
    if !same_directory(expected, &now, uid) || !names(stage.last())?.is_empty() {
        return Err(refuse());
    }
    let named = stat_at(applications.last(), name)?.ok_or_else(refuse)?;
    if !same_stat(&now, &named) {
        return Err(refuse());
    }
    // SAFETY: exact verified own empty stage only. No recursive deletion.
    if unsafe { libc::unlinkat(applications.last().as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Err(io::Error::last_os_error());
    }
    applications.last().sync_all()?;
    applications.verify()?;
    if stat_at(applications.last(), name)?.is_some() {
        return Err(refuse());
    }
    Ok(())
}

struct PrivateDirectory {
    chain: HeldChain,
    name: CString,
    info: libc::stat,
}

fn create_private(
    applications: &HeldChain,
    name: CString,
    uid: libc::uid_t,
    dev: libc::dev_t,
) -> io::Result<PrivateDirectory> {
    applications.verify()?;
    // SAFETY: held parent, one fixed name or generated nonce leaf. Exclusive
    // create; no chmod, reuse or retry. Any uncertainty retains the name.
    if unsafe { libc::mkdirat(applications.last().as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    eprintln!("Installer evidence leaf (retain on refusal/uncertainty): {}", name.to_string_lossy());
    let mut chain = HeldChain::new(applications.last(), uid)?;
    chain.descend(&name)?;
    let info = owned_private_stage(chain.last(), uid, dev)?;
    if !names(chain.last())?.is_empty() {
        return Err(refuse());
    }
    // Request persistence of the exact newly created directory entry before
    // any further writes. Unsupported/error => retain and refuse. This is
    // not a guarantee of persistence through all storage/power failures.
    chain.last().sync_all()?;
    applications.last().sync_all()?;
    chain.verify()?;
    applications.verify()?;
    if !same_directory(&info, &owned_private_stage(chain.last(), uid, dev)?, uid) {
        return Err(refuse());
    }
    Ok(PrivateDirectory { chain, name, info })
}

impl PrivateDirectory {
    fn verify(&self, applications: &HeldChain, uid: libc::uid_t) -> io::Result<()> {
        applications.verify()?;
        self.chain.verify()?;
        let now = owned_private_stage(self.chain.last(), uid, self.info.st_dev)?;
        if !same_directory(&self.info, &now, uid) {
            return Err(refuse());
        }
        Ok(())
    }
    fn remove_empty(&self, applications: &HeldChain, uid: libc::uid_t) -> io::Result<()> {
        remove_empty_stage(applications, &self.chain, &self.name, &self.info, uid)
    }
}

fn check_lock(
    lock: &PrivateDirectory,
    apps: &HeldChain,
    witness: &OwnInstallLock<'_>,
    uid: libc::uid_t,
) -> io::Result<()> {
    lock.verify(apps, uid)?;
    if !unchanged(witness.stamp, &witness.file.metadata()?) || !names(lock.chain.last())?.is_empty() {
        return Err(refuse());
    }
    Ok(())
}

struct SourceBundle {
    path: PathBuf,
    chain: HeldChain,
    manifest: Manifest,
}

impl SourceBundle {
    fn prepare(root: &File, uid: libc::uid_t, apps: &libc::stat) -> io::Result<Self> {
        let (path, chain) = candidate(root, uid, apps)?;
        let manifest = inventory(chain.last(), uid)?;
        verify_bundle(&path, &manifest)?;
        chain.verify()?;
        let source = Self { path, chain, manifest };
        source.recheck(uid)?;
        Ok(source)
    }
    fn recheck(&self, uid: libc::uid_t) -> io::Result<()> {
        self.chain.verify()?;
        if inventory(self.chain.last(), uid)? != self.manifest {
            return Err(refuse());
        }
        self.chain.verify()
    }
}

struct StagedBundle {
    file: File,
    stamp: libc::stat,
}

fn copy_verified(
    source: &SourceBundle,
    applications: &HeldChain,
    stage: &PrivateDirectory,
    uid: libc::uid_t,
) -> io::Result<StagedBundle> {
    stage.verify(applications, uid)?;
    source.recheck(uid)?;
    if !names(stage.chain.last())?.is_empty() {
        return Err(refuse());
    }
    let staged_path = Path::new("/Applications").join(OsStr::from_bytes(stage.name.to_bytes())).join("LiveWall.app");
    // Only trusted ditto and these derived verified source/stage paths. Do not
    // strip quarantine, ACLs, extended attributes or modify original bytes.
    // Its child-only umask is set to match the verified source metadata. The
    // parent process and private stage retain their restrictive mode.
    let mut copy = tool("/usr/bin/ditto");
    copy.arg(&source.path).arg(&staged_path).stdout(Stdio::null());
    // SAFETY: in the child before exec, only the async-signal-safe umask is
    // called. This changes neither the parent mask nor an existing object.
    unsafe {
        copy.pre_exec(|| {
            libc::umask(0o022);
            Ok(())
        });
    }
    if !copy.status()?.success() {
        return Err(refuse());
    }
    stage.verify(applications, uid)?;
    source.chain.verify()?;
    let named = stat_at(stage.chain.last(), APP)?.ok_or_else(refuse)?;
    if named.st_dev != stage.info.st_dev || named.st_uid != uid || named.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(refuse());
    }
    let staged = open_at(stage.chain.last(), APP, true, &named)?;
    if names(stage.chain.last())? != vec![APP.to_owned()] || inventory(&staged, uid)? != source.manifest {
        return Err(refuse());
    }
    verify_bundle(&staged_path, &source.manifest)?;
    verify_bundle(&source.path, &source.manifest)?;
    source.recheck(uid)?;
    if inventory(&staged, uid)? != source.manifest {
        return Err(refuse());
    }
    stage.verify(applications, uid)?;
    current_leaf(stage.chain.last(), APP, &named)?;
    Ok(StagedBundle { file: staged, stamp: named })
}

fn publish_and_confirm(
    source: &SourceBundle,
    applications: &HeldChain,
    stage: &PrivateDirectory,
    staged: &StagedBundle,
    lock: &PrivateDirectory,
    witness: &OwnInstallLock<'_>,
    uid: libc::uid_t,
) -> io::Result<()> {
    check_lock(lock, applications, witness, uid)?;
    stage.verify(applications, uid)?;
    current_leaf(stage.chain.last(), APP, &staged.stamp)?;
    if stat_at(applications.last(), APP)?.is_some() {
        return Err(refuse());
    }
    // Immediately before publication recheck local recognized evidence and
    // process query. EXCL is destination-only, not an atomic profile/launch lock.
    fresh(Some(witness))?;
    check_lock(lock, applications, witness, uid)?;
    stage.verify(applications, uid)?;
    current_leaf(stage.chain.last(), APP, &staged.stamp)?;
    if stat_at(applications.last(), APP)?.is_some() {
        return Err(refuse());
    }
    publish_once(stage.chain.last(), applications.last())?;
    // From here a failed check is uncertain, not permission to roll back or
    // delete either named application. Retain the stage/lock and report refusal.
    check_lock(lock, applications, witness, uid)?;
    stage.verify(applications, uid)?;
    if stat_at(stage.chain.last(), APP)?.is_some() {
        return Err(refuse());
    }
    let destination = stat_at(applications.last(), APP)?.ok_or_else(refuse)?;
    if !same_directory(&staged.stamp, &destination, uid) || !same_directory(&destination, &stat_fd(&staged.file)?, uid)
    {
        return Err(refuse());
    }
    verify_bundle(Path::new("/Applications/LiveWall.app"), &source.manifest)?;
    if inventory(&staged.file, uid)? != source.manifest {
        return Err(refuse());
    }
    source.recheck(uid)?;
    check_lock(lock, applications, witness, uid)?;
    current_leaf(applications.last(), APP, &destination)?;
    if !same_stat(&destination, &stat_fd(&staged.file)?) {
        return Err(refuse());
    }
    // Request persistence of both rename directory entries before releasing
    // the durable attempt lock. Failure leaves stage/lock evidence; no
    // assertion of complete bundle-data or storage power-loss durability.
    stage.chain.last().sync_all()?;
    applications.last().sync_all()?;
    check_lock(lock, applications, witness, uid)?;
    current_leaf(applications.last(), APP, &destination)?;
    if stat_at(stage.chain.last(), APP)?.is_some() {
        return Err(refuse());
    }
    stage.remove_empty(applications, uid)?;
    check_lock(lock, applications, witness, uid)?;
    lock.remove_empty(applications, uid)?;
    Ok(())
}

fn install() -> io::Result<()> {
    let uid = own_uid()?;
    fresh(None)?;
    let root =
        OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC).open("/")?;
    if stat_fd(&root)?.st_uid != 0 {
        return Err(refuse());
    }
    let mut applications = HeldChain::new(&root, uid)?;
    applications.descend(c"Applications")?;
    let apps_info = stat_fd(applications.last())?;
    if apps_info.st_uid != 0 || stat_at(applications.last(), APP)?.is_some() {
        return Err(refuse());
    }
    let source = SourceBundle::prepare(&root, uid, &apps_info)?;
    fresh(None)?;
    // Fixed durable create-once lock: prior or unknown lock refuses admission;
    // only this independently held own empty lock can exempt its exact leaf.
    // Failures retain it and any stage, preventing a new automatic attempt.
    let lock = create_private(&applications, INSTALL_LOCK.to_owned(), uid, apps_info.st_dev)?;
    let lock_stamp = lock.chain.last().metadata()?;
    let witness = OwnInstallLock { file: lock.chain.last(), stamp: &lock_stamp };
    check_lock(&lock, &applications, &witness, uid)?;
    fresh(Some(&witness))?;
    let stage = create_private(&applications, stage_name()?, uid, apps_info.st_dev)?;
    let staged = copy_verified(&source, &applications, &stage, uid)?;
    publish_and_confirm(&source, &applications, &stage, &staged, &lock, &witness, uid)
}

pub(super) fn run() -> ExitCode {
    if std::env::args_os().count() != 1 || !cfg!(target_arch = "aarch64") {
        return ExitCode::from(64);
    }
    if install().is_ok() {
        println!("FRESH_INSTALL_PUBLISHED");
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "Fresh installation refused or publication uncertain. Do not replace, delete or retry against an existing app; preserve any indicated stage and seek guidance."
        );
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn fixture_dir(path: &Path) -> File {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path).unwrap()
    }

    #[test]
    fn exclusive_publication_refuses_existing_destination_and_then_moves_exact_inode() {
        let root = tempfile::tempdir().unwrap();
        let stage = fixture_dir(&root.path().join("stage"));
        let apps = fixture_dir(&root.path().join("apps"));
        let staged = fixture_dir(&root.path().join("stage/LiveWall.app"));
        let expected = stat_fd(&staged).unwrap();
        let old = root.path().join("apps/LiveWall.app");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("sentinel"), b"prior bundle").unwrap();
        assert_eq!(publish_once(&stage, &apps).unwrap_err().raw_os_error(), Some(libc::EEXIST));
        assert_eq!(fs::read(old.join("sentinel")).unwrap(), b"prior bundle");
        assert_eq!(stat_at(&stage, APP).unwrap().unwrap().st_ino, expected.st_ino);
        fs::remove_file(old.join("sentinel")).unwrap();
        fs::remove_dir(&old).unwrap();
        publish_once(&stage, &apps).unwrap();
        assert!(stat_at(&stage, APP).unwrap().is_none());
        let actual = stat_at(&apps, APP).unwrap().unwrap();
        assert_eq!((actual.st_dev, actual.st_ino), (expected.st_dev, expected.st_ino));
    }

    #[test]
    fn full_inventory_compares_all_bytes_modes_and_literal_relative_links() {
        let root = tempfile::tempdir().unwrap();
        let first = fixture_dir(&root.path().join("first"));
        let second = fixture_dir(&root.path().join("second"));
        // SAFETY: identity query; only fresh synthetic paths are inspected.
        let uid = unsafe { libc::geteuid() };
        for leaf in ["first", "second"] {
            fs::write(root.path().join(leaf).join("binary"), b"synthetic content").unwrap();
            fs::set_permissions(root.path().join(leaf).join("binary"), fs::Permissions::from_mode(0o700)).unwrap();
            symlink("binary", root.path().join(leaf).join("link")).unwrap();
        }
        let expected = inventory(&first, uid).unwrap();
        assert_eq!(inventory(&second, uid).unwrap(), expected);
        fs::write(root.path().join("second/binary"), b"synthetic contenX").unwrap();
        assert_ne!(inventory(&second, uid).unwrap(), expected);
        fs::write(root.path().join("second/binary"), b"synthetic content").unwrap();
        fs::set_permissions(root.path().join("second/binary"), fs::Permissions::from_mode(0o600)).unwrap();
        assert_ne!(inventory(&second, uid).unwrap(), expected);
        fs::remove_file(root.path().join("second/link")).unwrap();
        symlink("../first/binary", root.path().join("second/link")).unwrap();
        assert!(inventory(&second, uid).is_err());
        // Manifest comparison includes literal link mode even on systems
        // where lchmod is unavailable or refused for synthetic symlinks.
        assert_ne!(Entry::Symlink(0o755, b"binary".to_vec()), Entry::Symlink(0o777, b"binary".to_vec()));
    }

    #[test]
    fn create_once_lock_refuses_repeated_attempt_and_preserves_alias_or_retained_evidence() {
        let root = tempfile::tempdir().unwrap();
        let apps = fixture_dir(&root.path().join("apps"));
        // SAFETY: identity query; the anchor is a fresh synthetic directory.
        let uid = unsafe { libc::geteuid() };
        let dev = stat_fd(&apps).unwrap().st_dev;
        let parent = HeldChain::new(&apps, uid).unwrap();
        let lock = create_private(&parent, INSTALL_LOCK.to_owned(), uid, dev).unwrap();
        let path = root.path().join("apps/.LiveWall.install.lock");
        assert_eq!(
            create_private(&parent, INSTALL_LOCK.to_owned(), uid, dev).err().unwrap().raw_os_error(),
            Some(libc::EEXIST)
        );
        fs::write(path.join("retain"), b"uncertain prior stage").unwrap();
        assert!(lock.remove_empty(&parent, uid).is_err());
        assert_eq!(fs::read(path.join("retain")).unwrap(), b"uncertain prior stage");
        assert!(create_private(&parent, INSTALL_LOCK.to_owned(), uid, dev).is_err());
        fs::rename(&path, root.path().join("apps/retained")).unwrap();
        symlink("retained", &path).unwrap();
        assert!(create_private(&parent, INSTALL_LOCK.to_owned(), uid, dev).is_err());
        assert_eq!(fs::read_link(path).unwrap(), Path::new("retained"));
    }

    #[test]
    fn exact_existing_directory_symlink_or_file_is_never_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let stage = fixture_dir(&root.path().join("stage"));
        let apps = fixture_dir(&root.path().join("apps"));
        let staged = fixture_dir(&root.path().join("stage/LiveWall.app"));
        let expected = stat_fd(&staged).unwrap();
        let old = root.path().join("apps/LiveWall.app");
        fs::write(&old, b"existing file").unwrap();
        assert!(publish_once(&stage, &apps).is_err());
        assert_eq!(fs::read(&old).unwrap(), b"existing file");
        fs::remove_file(&old).unwrap();
        symlink("missing", &old).unwrap();
        assert!(publish_once(&stage, &apps).is_err());
        assert_eq!(fs::read_link(&old).unwrap(), Path::new("missing"));
        assert_eq!(stat_at(&stage, APP).unwrap().unwrap().st_ino, expected.st_ino);
    }
}
