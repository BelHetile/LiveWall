//! A cross-visibility operation never publishes a private source into public
//! storage before the new manifest is durable. Stage each exact owned inode in
//! a protected same-volume directory; the manifest digest decides recovery.
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::control::ControlLock;
use crate::media::transaction::signature;
use crate::model::{Item, ItemId, ItemKind, Library, MediaRoot};
use crate::paths::{Paths, Visibility};

const VERSION: u8 = 1;
pub(crate) const MAX_MOVES: usize = 65_536;
fn invalid(message: &'static str) -> io::Error {
    io::Error::other(message)
}

fn owner_uid() -> u32 {
    // SAFETY: this process query takes no parameters and has no side effects.
    unsafe { libc::geteuid() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    device: u64,
    inode: u64,
}
impl Identity {
    fn of(meta: &fs::Metadata) -> Self {
        Self { device: meta.dev(), inode: meta.ino() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    identity: Identity,
    size: u64,
    modified: i64,
    nanos: i64,
    birth: Option<(u64, u32)>,
    mode: u32,
}
impl Stamp {
    fn of(meta: &fs::Metadata, kind: ItemKind) -> io::Result<Self> {
        let proper = if kind == ItemKind::Web { meta.is_dir() } else { meta.is_file() && meta.nlink() == 1 };
        if !proper || meta.uid() != owner_uid() {
            return Err(invalid("privacy relocation requires exact owned media"));
        }
        let birth = meta
            .created()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| (duration.as_secs(), duration.subsec_nanos()));
        Ok(Self {
            identity: Identity::of(meta),
            size: meta.len(),
            modified: meta.mtime(),
            nanos: meta.mtime_nsec(),
            birth,
            mode: meta.mode() & 0o777,
        })
    }
}

struct Directory {
    path: PathBuf,
    file: File,
    id: Identity,
}
impl Directory {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let id = Identity::of(&file.metadata()?);
        let dir = Self { path, file, id };
        dir.verify()?;
        Ok(dir)
    }
    fn verify(&self) -> io::Result<()> {
        let named = fs::symlink_metadata(&self.path)?;
        if !named.is_dir()
            || named.uid() != owner_uid()
            || named.mode() & 0o777 != 0o700
            || Identity::of(&named) != self.id
            || Identity::of(&self.file.metadata()?) != self.id
            || self.path.canonicalize()? != self.path
        {
            return Err(invalid("privacy relocation directory changed"));
        }
        crate::storage::owner_only_acl(&self.file)
    }
    fn child(&self, name: &CStr, kind: ItemKind) -> io::Result<Option<Stamp>> {
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | libc::O_CLOEXEC
            | if kind == ItemKind::Web { libc::O_DIRECTORY } else { 0 };
        let raw = unsafe { libc::openat(self.file.as_raw_fd(), name.as_ptr(), flags) };
        if raw < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::NotFound { Ok(None) } else { Err(error) };
        }
        let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
        Stamp::of(&file.metadata()?, kind).map(Some)
    }
    fn absent(&self, name: &CStr, kind: ItemKind) -> io::Result<bool> {
        Ok(self.child(name, kind)?.is_none())
    }
    fn sync(&self) -> io::Result<()> {
        self.verify()?;
        self.file.sync_all()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Roots {
    public: Identity,
    private: Identity,
    stage_parent: Identity,
}
struct Directories {
    public: Directory,
    private: Directory,
    parent: Directory,
}
impl Directories {
    fn open(paths: &Paths) -> io::Result<Self> {
        let public = Directory::open(paths.owned_media_dir(Visibility::Public)?)?;
        let private = Directory::open(paths.owned_media_dir(Visibility::Private)?)?;
        let parent = Directory::open(
            paths.owned_media_scratch()?.parent().ok_or_else(|| invalid("missing private media root"))?.to_path_buf(),
        )?;
        if public.id.device != private.id.device
            || public.id.device != parent.id.device
            || public.id == private.id
            || private.id == parent.id
            || public.id == parent.id
        {
            return Err(invalid("privacy relocation requires one owned media volume"));
        }
        Ok(Self { public, private, parent })
    }
    fn identities(&self) -> Roots {
        Roots { public: self.public.id, private: self.private.id, stage_parent: self.parent.id }
    }
    fn verify(&self, expected: Roots) -> io::Result<()> {
        if self.identities() != expected {
            return Err(invalid("privacy relocation media root changed"));
        }
        self.public.verify()?;
        self.private.verify()?;
        self.parent.verify()
    }
    fn side(&self, private: bool) -> &Directory {
        if private { &self.private } else { &self.public }
    }
    fn stage_path(&self, operation: Uuid) -> PathBuf {
        self.parent.path.join(format!(".privacy-relocation-{operation}"))
    }
    fn create_stage(&self, operation: Uuid) -> io::Result<Directory> {
        let name = stage_name(operation)?;
        self.parent.verify()?;
        if unsafe { libc::mkdirat(self.parent.file.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let stage = Directory::open(self.stage_path(operation))?;
        self.parent.sync()?;
        stage.sync()?;
        Ok(stage)
    }
    fn open_stage(&self, operation: Uuid, expected: Identity) -> io::Result<Option<Directory>> {
        self.parent.verify()?;
        let path = self.stage_path(operation);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(_) => {
                let stage = Directory::open(path)?;
                if stage.id != expected || stage.id.device != self.parent.id.device {
                    return Err(invalid("privacy relocation staging directory changed"));
                }
                Ok(Some(stage))
            }
        }
    }
    fn remove_stage(&self, operation: Uuid, stage: &Directory) -> io::Result<()> {
        self.parent.verify()?;
        stage.verify()?;
        let name = stage_name(operation)?;
        // Never recursively delete a staging directory. Any unexpected entry
        // retains the journal and the evidence for explicit recovery.
        if unsafe { libc::unlinkat(self.parent.file.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.parent.sync()
    }
    fn sync(&self, stage: Option<&Directory>) -> io::Result<()> {
        self.public.sync()?;
        self.private.sync()?;
        if let Some(stage) = stage {
            stage.sync()?;
        }
        self.parent.sync()
    }
}

fn stage_name(operation: Uuid) -> io::Result<CString> {
    CString::new(format!(".privacy-relocation-{operation}")).map_err(io::Error::other)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Move {
    id: ItemId,
    revision: Option<Uuid>,
    kind: ItemKind,
    leaf: String,
    from_private: bool,
    #[serde(deserialize_with = "present_stamp_field")]
    stamp: Option<Stamp>,
}

// An explicit null records verified absence. A truncated older journal without
// this field must never turn lost evidence into permission to skip a file.
fn present_stamp_field<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Stamp>, D::Error> {
    Option::<Stamp>::deserialize(d)
}

impl Move {
    fn name(&self) -> io::Result<CString> {
        let leaf = Path::new(&self.leaf);
        let stem = match self.revision {
            None => self.id.to_string(),
            Some(revision) if !revision.is_nil() && self.kind.supports_reference() => {
                format!("{}--{revision}", self.id)
            }
            _ => return Err(invalid("invalid privacy relocation revision")),
        };
        if self.id.is_nil()
            || self.leaf.len() > 255
            || leaf.file_name() != Some(leaf.as_os_str())
            || leaf.file_stem().and_then(std::ffi::OsStr::to_str) != Some(stem.as_str())
        {
            return Err(invalid("invalid privacy relocation filename"));
        }
        CString::new(self.leaf.as_str()).map_err(io::Error::other)
    }
    fn private(&self, committed: bool) -> bool {
        self.from_private != committed
    }
    fn validate_entry(&self, item: &Item, private: bool, dirs: &Directories) -> io::Result<()> {
        let path = Path::new(&item.path);
        if item.is_external()
            || item.kind != self.kind
            || item.media_revision != self.revision
            || path.file_name().and_then(std::ffi::OsStr::to_str) != Some(self.leaf.as_str())
            || !path.is_absolute()
            || path.parent().and_then(|parent| parent.canonicalize().ok()).as_ref() != Some(&dirs.side(private).path)
        {
            return Err(invalid("privacy relocation manifest entry changed"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Plan {
    version: u8,
    owner: Uuid,
    root: Option<MediaRoot>,
    operation: Uuid,
    roots: Roots,
    before: [u8; 32],
    after: [u8; 32],
    moves: Vec<Move>,
}
impl Plan {
    /// Validate every source and destination first; only the proposed clone's
    /// paths are rewritten. No file or live library is changed by planning.
    pub(crate) fn prepare(
        paths: &Paths,
        before: &Library,
        next: &mut Library,
        owner: Uuid,
    ) -> io::Result<Option<Self>> {
        if owner.is_nil() || before.media_root != next.media_root || before.media_root.as_ref() != paths.media_root() {
            return Err(invalid("privacy relocation storage authority changed"));
        }
        let old: HashMap<_, _> = before.items.iter().map(|item| (item.id, item)).collect();
        if old.len() != before.items.len() || before.items.len() != next.items.len() {
            return Err(invalid("ambiguous privacy relocation items"));
        }
        let old_locked: HashSet<_> =
            before.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        let new_locked: HashSet<_> =
            next.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        let mut changes = Vec::new();
        let mut seen = HashSet::new();
        for (index, item) in next.items.iter().enumerate() {
            let previous = old.get(&item.id).ok_or_else(|| invalid("privacy relocation item missing"))?;
            if !seen.insert(item.id)
                || item.path != previous.path
                || item.kind != previous.kind
                || item.media_revision != previous.media_revision
                || item.storage != previous.storage
            {
                return Err(invalid("privacy relocation item changed during planning"));
            }
            let from_private = previous.folder.is_some_and(|id| old_locked.contains(&id));
            let to_private = item.folder.is_some_and(|id| new_locked.contains(&id));
            if from_private != to_private {
                changes.push((index, from_private));
            }
        }
        if changes.is_empty() {
            return Ok(None);
        }
        if changes.len() > MAX_MOVES {
            return Err(invalid("too many wallpapers in one privacy relocation"));
        }
        let dirs = Directories::open(paths)?;
        let mut moves = Vec::with_capacity(changes.len());
        for &(index, from_private) in &changes {
            let item = &next.items[index];
            let source = paths.managed_item_location(item, Visibility::from(from_private))?;
            let leaf = source
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or_else(|| invalid("privacy relocation filename missing"))?
                .to_owned();
            let name = CString::new(leaf.as_str()).map_err(io::Error::other)?;
            let stamp = dirs.side(from_private).child(&name, item.kind)?;
            if stamp.is_some() && paths.managed_item_path(item, Visibility::from(from_private))? != source {
                return Err(invalid("privacy relocation source changed"));
            }
            if !dirs.side(!from_private).absent(&name, item.kind)? {
                return Err(invalid("privacy relocation destination occupied"));
            }
            moves.push(Move { id: item.id, revision: item.media_revision, kind: item.kind, leaf, from_private, stamp });
        }
        for ((index, from_private), entry) in changes.into_iter().zip(&moves) {
            dirs.side(!from_private)
                .path
                .join(&entry.leaf)
                .to_str()
                .ok_or_else(|| invalid("invalid privacy relocation destination"))?
                .clone_into(&mut next.items[index].path);
            if entry.stamp.is_none() {
                next.items[index].availability = crate::model::Availability::Unavailable;
            }
        }
        let plan = Self {
            version: VERSION,
            owner,
            root: paths.media_root().cloned(),
            operation: Uuid::new_v4(),
            roots: dirs.identities(),
            before: signature(before)?,
            after: signature(next)?,
            moves,
        };
        plan.validate(paths, owner, &dirs)?;
        plan.validate_manifest(before, false, &dirs)?;
        plan.validate_manifest(next, true, &dirs)?;
        Ok(Some(plan))
    }
    pub(crate) fn missing(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.moves.iter().filter(|entry| entry.stamp.is_none()).map(|entry| entry.id)
    }
    pub(crate) fn ids(&self) -> Vec<ItemId> {
        self.moves.iter().map(|entry| entry.id).collect()
    }
    fn validate(&self, paths: &Paths, owner: Uuid, dirs: &Directories) -> io::Result<()> {
        if self.version != VERSION
            || self.owner != owner
            || owner.is_nil()
            || self.operation.is_nil()
            || self.root.as_ref() != paths.media_root()
            || self.before == self.after
            || self.moves.is_empty()
            || self.moves.len() > MAX_MOVES
        {
            return Err(invalid("invalid privacy relocation journal authority"));
        }
        dirs.verify(self.roots)?;
        let mut ids = HashSet::new();
        let mut leaves = HashSet::new();
        for entry in &self.moves {
            entry.name()?;
            if !ids.insert(entry.id)
                || !leaves.insert(&entry.leaf)
                || entry.stamp.is_some_and(|stamp| stamp.identity.device != dirs.public.id.device)
            {
                return Err(invalid("ambiguous privacy relocation journal entries"));
            }
        }
        Ok(())
    }
    fn validate_manifest(&self, library: &Library, committed: bool, dirs: &Directories) -> io::Result<()> {
        if library.media_root != self.root {
            return Err(invalid("privacy relocation manifest root changed"));
        }
        let by_id: HashMap<_, _> = self.moves.iter().map(|entry| (entry.id, entry)).collect();
        let by_leaf: HashMap<_, _> = self.moves.iter().map(|entry| (entry.leaf.as_str(), entry.id)).collect();
        let mut found = HashSet::new();
        let locked: HashSet<_> =
            library.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        for item in &library.items {
            if let Some(entry) = by_id.get(&item.id) {
                if !found.insert(item.id)
                    || item.folder.is_some_and(|id| locked.contains(&id)) != entry.private(committed)
                {
                    return Err(invalid("privacy relocation visibility differs from manifest"));
                }
                entry.validate_entry(item, entry.private(committed), dirs)?;
            } else if Path::new(&item.path)
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .and_then(|leaf| by_leaf.get(leaf))
                .is_some()
            {
                // A forged second row must never lose a referenced inode.
                return Err(invalid("privacy relocation aliases another library entry"));
            }
        }
        if found.len() != self.moves.len() {
            return Err(invalid("privacy relocation manifest item missing"));
        }
        Ok(())
    }
    pub(crate) fn begin(
        &self,
        control: &ControlLock,
        paths: &Paths,
        before: &Library,
        after: &Library,
        owner: Uuid,
    ) -> Result<Prepared, BeginFailure> {
        let setup = (|| -> io::Result<(Directories, Directory)> {
            control.verify()?;
            if control.privacy_journal::<Journal>()?.is_some()
                || control.media_journal::<serde_json::Value>()?.is_some()
            {
                return Err(invalid("another media transaction requires recovery"));
            }
            if signature(&control.transaction_manifest()?)? != self.before
                || signature(before)? != self.before
                || signature(after)? != self.after
            {
                return Err(invalid("privacy relocation manifest changed before staging"));
            }
            let dirs = Directories::open(paths)?;
            self.validate(paths, owner, &dirs)?;
            self.validate_manifest(before, false, &dirs)?;
            self.validate_manifest(after, true, &dirs)?;
            for entry in &self.moves {
                let name = entry.name()?;
                if dirs.side(entry.from_private).child(&name, entry.kind)? != entry.stamp
                    || !dirs.side(!entry.from_private).absent(&name, entry.kind)?
                {
                    return Err(invalid("privacy relocation proof changed before staging"));
                }
            }
            let stage = dirs.create_stage(self.operation)?;
            Ok((dirs, stage))
        })();
        let (dirs, stage) = setup.map_err(|cause| BeginFailure {
            cause,
            recovery: control.privacy_journal::<Journal>().map_or(true, |v| v.is_some())
                || control.media_journal::<serde_json::Value>().map_or(true, |v| v.is_some())
                || control.verify().is_err(),
        })?;
        let journal = Journal { plan: self.clone(), stage: stage.id };
        if let Err(error) = control.record_privacy_journal(&journal) {
            let recovery =
                control.privacy_journal::<Journal>().map_or(true, |v| v.is_some()) || control.verify().is_err();
            if !recovery {
                let _ = dirs.remove_stage(self.operation, &stage);
            }
            return Err(BeginFailure { cause: error.cause, recovery });
        }
        let outcome = (|| -> io::Result<()> {
            for entry in &self.moves {
                move_exact(dirs.side(entry.from_private), &stage, entry)?;
            }
            dirs.sync(Some(&stage))?;
            verify_staged(&journal, &dirs, &stage)
        })();
        if let Err(cause) = outcome {
            // No manifest replacement occurred; exact recovery either restores
            // all original paths or retains evidence and requires reopening.
            let recovery = recover(control, paths, before, owner).is_err();
            return Err(BeginFailure { cause, recovery });
        }
        Ok(Prepared { journal })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Journal {
    plan: Plan,
    stage: Identity,
}
impl Journal {
    /// A volume has another number after a restart, or when its disk was connected again.
    fn on_volume(&self, device: u64) -> Self {
        let mut journal = self.clone();
        let Self { plan, stage } = &mut journal;
        let written = plan.roots.public.device;
        let media = plan.moves.iter_mut().filter_map(|entry| entry.stamp.as_mut()).map(|stamp| &mut stamp.identity);
        let Roots { public, private, stage_parent } = &mut plan.roots;
        for one in [public, private, stage_parent, stage].into_iter().chain(media) {
            if one.device == written {
                one.device = device;
            }
        }
        journal
    }
}

#[derive(Debug)]
pub(crate) struct BeginFailure {
    pub cause: io::Error,
    pub recovery: bool,
}
pub(crate) struct Prepared {
    journal: Journal,
}
impl Prepared {
    pub(crate) fn verify(
        &self,
        control: &ControlLock,
        paths: &Paths,
        before: &Library,
        after: &Library,
        owner: Uuid,
    ) -> io::Result<()> {
        if control.privacy_journal::<Journal>()?.as_ref() != Some(&self.journal) {
            return Err(invalid("privacy relocation journal changed before commit"));
        }
        let dirs = Directories::open(paths)?;
        let plan = &self.journal.plan;
        plan.validate(paths, owner, &dirs)?;
        plan.validate_manifest(before, false, &dirs)?;
        plan.validate_manifest(after, true, &dirs)?;
        let stage = dirs
            .open_stage(plan.operation, self.journal.stage)?
            .ok_or_else(|| invalid("privacy relocation stage missing"))?;
        verify_staged(&self.journal, &dirs, &stage)
    }
}

fn move_exact(from: &Directory, to: &Directory, entry: &Move) -> io::Result<()> {
    from.verify()?;
    to.verify()?;
    let name = entry.name()?;
    if from.id == to.id || from.child(&name, entry.kind)? != entry.stamp || !to.absent(&name, entry.kind)? {
        return Err(invalid("privacy relocation source or destination changed"));
    }
    if entry.stamp.is_none() {
        // Metadata-only relocation: both exact owned leaves were verified absent.
        return Ok(());
    }
    if unsafe {
        libc::renameatx_np(from.file.as_raw_fd(), name.as_ptr(), to.file.as_raw_fd(), name.as_ptr(), libc::RENAME_EXCL)
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    from.verify()?;
    to.verify()?;
    if !from.absent(&name, entry.kind)? || to.child(&name, entry.kind)? != entry.stamp {
        return Err(invalid("privacy relocation inode changed during rename"));
    }
    Ok(())
}

fn verify_stage_contents(plan: &Plan, stage: &Directory) -> io::Result<()> {
    stage.verify()?;
    let allowed: HashSet<_> = plan.moves.iter().map(|entry| entry.leaf.as_str()).collect();
    for (index, entry) in fs::read_dir(&stage.path)?.enumerate() {
        let name = entry?.file_name();
        if index >= allowed.len() || !name.to_str().is_some_and(|name| allowed.contains(name)) {
            return Err(invalid("unexpected privacy relocation staging entry retained"));
        }
    }
    stage.verify()
}

fn verify_staged(journal: &Journal, dirs: &Directories, stage: &Directory) -> io::Result<()> {
    dirs.verify(journal.plan.roots)?;
    verify_stage_contents(&journal.plan, stage)?;
    for entry in &journal.plan.moves {
        let name = entry.name()?;
        if stage.child(&name, entry.kind)? != entry.stamp
            || !dirs.public.absent(&name, entry.kind)?
            || !dirs.private.absent(&name, entry.kind)?
        {
            return Err(invalid("privacy relocation staged proof changed"));
        }
    }
    Ok(())
}

/// Resolve exclusively from the authoritative manifest. A partial batch is
/// reconciled only if every row has exactly one proven inode; collisions or
/// missing/replaced evidence fail before moving any row.
pub(crate) fn recover(control: &ControlLock, paths: &Paths, library: &Library, owner: Uuid) -> io::Result<()> {
    let Some(written) = control.privacy_journal::<Journal>()? else { return Ok(()) };
    let current = signature(library)?;
    if signature(&control.transaction_manifest()?)? != current {
        return Err(invalid("privacy relocation journal does not match authoritative manifest"));
    }
    let dirs = Directories::open(paths)?;
    let journal = written.on_volume(dirs.public.id.device);
    let plan = &journal.plan;
    plan.validate(paths, owner, &dirs)?;
    // Another version may write the same library differently. Then the wallpapers themselves tell where they belong.
    let committed =
        current == plan.after || (current != plan.before && plan.validate_manifest(library, true, &dirs).is_ok());
    plan.validate_manifest(library, committed, &dirs)?;
    let stage = dirs.open_stage(plan.operation, journal.stage)?;
    if let Some(stage) = &stage {
        verify_stage_contents(plan, stage)?;
    }
    let mut work = Vec::new();
    for entry in &plan.moves {
        let name = entry.name()?;
        let wanted = dirs.side(entry.private(committed));
        let other = dirs.side(!entry.private(committed));
        let mut found = None;
        for dir in [Some(wanted), Some(other), stage.as_ref()].into_iter().flatten() {
            if let Some(stamp) = dir.child(&name, entry.kind)?
                && (Some(stamp) != entry.stamp || found.replace(dir).is_some())
            {
                return Err(invalid("ambiguous privacy relocation media retained"));
            }
        }
        if entry.stamp.is_none() {
            continue;
        }
        let found = found.ok_or_else(|| invalid("privacy relocation authoritative media missing"))?;
        if found.id != wanted.id {
            if stage.is_none() {
                return Err(invalid("privacy relocation staging evidence missing"));
            }
            work.push((found, wanted, entry));
        }
    }
    control.verify()?;
    for (from, to, entry) in work {
        move_exact(from, to, entry)?;
    }
    dirs.sync(stage.as_ref())?;
    for entry in &plan.moves {
        let name = entry.name()?;
        if dirs.side(entry.private(committed)).child(&name, entry.kind)? != entry.stamp
            || !dirs.side(!entry.private(committed)).absent(&name, entry.kind)?
            || stage.as_ref().is_some_and(|stage| !stage.absent(&name, entry.kind).unwrap_or(false))
        {
            return Err(invalid("privacy relocation authoritative proof changed"));
        }
    }
    if let Some(stage) = &stage {
        dirs.remove_stage(plan.operation, stage)?;
    }
    control.clear_privacy_journal(&written)
}

/// The way out when `recover` cannot prove the move any more: every file goes to the place the library names. Nothing is
/// deleted or written over, and what the library does not know stays in the staging folder.
pub(crate) fn hand_back(control: &ControlLock, paths: &Paths, library: &Library) -> io::Result<()> {
    // Nobody knows what was to be moved when another version has written that down in its own way.
    let Ok(Some(written)) = control.privacy_journal::<Journal>() else { return Ok(()) };
    let dirs = Directories::open(paths)?;
    let stage = dirs.stage_path(written.plan.operation);
    let staged = Directory::open(stage.clone()).ok();
    for entry in &written.plan.moves {
        let Some(item) = library.items.iter().find(|item| item.id == entry.id) else { continue };
        let private = library.visibility(item) == Visibility::Private;
        let (wanted, other) = (dirs.side(private), dirs.side(!private));
        let Ok(name) = entry.name() else { continue };
        if entry.validate_entry(item, private, &dirs).is_err() || !wanted.absent(&name, entry.kind).unwrap_or(false) {
            continue;
        }
        for from in [staged.as_ref(), Some(other)].into_iter().flatten() {
            let Ok(stamp @ Some(_)) = from.child(&name, entry.kind) else { continue };
            move_exact(from, wanted, &Move { stamp, ..entry.clone() })?;
            break;
        }
    }
    drop(staged);
    // Only an empty one goes.
    let _ = fs::remove_dir(&stage);
    dirs.sync(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        control: ControlLock,
        paths: Paths,
        owner: Uuid,
        library: Library,
        id: ItemId,
        source: PathBuf,
    }
    fn fixture(private: bool) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let control = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = control.bootstrap(&paths).unwrap();
        let paths = startup.paths;
        let owner = startup.owner;
        let id = Uuid::new_v4();
        let source = paths.owned_media_dir(Visibility::from(private)).unwrap().join(format!("{id}.png"));
        fs::write(&source, b"owned source bytes").unwrap();
        let mut library = startup.library;
        let folder = private.then(|| {
            let id = library.create_folder("Vault".into());
            library.set_folder_flags(id, Some(true), Some(true));
            id
        });
        let item: Item = serde_json::from_value(serde_json::json!({"id": id,"kind":"image","path":source,"title":"fixture","folder":folder,"added_at":"1970-01-01T00:00:00Z"})).unwrap();
        library.items.push(item);
        library.placement.default.item = Some(id);
        control.commit(&paths.library_file(), &library).unwrap();
        Fixture { _temp: temp, control, paths, owner, library, id, source }
    }

    #[test]
    fn initially_missing_private_media_can_finish_without_creating_a_public_file() {
        let f = fixture(true);
        fs::remove_file(&f.source).unwrap();
        let mut next = f.library.clone();
        assert_eq!(next.move_items(&[f.id], None), 1);
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        f.control
            .commit_checked(&f.paths.library_file(), &next, || {
                prepared.verify(&f.control, &f.paths, &f.library, &next, f.owner)
            })
            .unwrap();
        recover(&f.control, &f.paths, &next, f.owner).unwrap();
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
        assert_eq!(f.control.transaction_manifest().unwrap().items[0].id, f.id);
        assert!(f.library.is_private_id(f.id) && !next.is_private_id(f.id));
        assert!(!f.source.exists() && !Path::new(&next.items[0].path).exists());
    }

    #[test]
    fn missing_media_can_move_as_a_record_but_reappearing_bytes_are_never_claimed() {
        let f = fixture(false);
        fs::remove_file(&f.source).unwrap();
        let mut next = f.library.clone();
        let folder = next.create_folder("Vault".into());
        next.set_folder_flags(folder, Some(true), Some(true));
        next.move_items(&[f.id], Some(folder));
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        assert_eq!(plan.missing().collect::<Vec<_>>(), vec![f.id]);
        let mut incomplete = serde_json::to_value(&plan.moves[0]).unwrap();
        incomplete.as_object_mut().unwrap().remove("stamp");
        assert!(serde_json::from_value::<Move>(incomplete).is_err());
        let prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        prepared.verify(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        fs::write(&f.source, b"returned").unwrap();
        assert!(prepared.verify(&f.control, &f.paths, &f.library, &next, f.owner).is_err());
        assert!(recover(&f.control, &f.paths, &f.library, f.owner).is_err());
        assert_eq!(fs::read(&f.source).unwrap(), b"returned");
        assert!(!Path::new(&next.items[0].path).exists());
    }

    #[test]
    fn create_private_folder_and_move_member_is_one_authority_or_rolls_back() {
        use crate::model::{
            Assignment,
            scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey, VerifiedTarget},
        };
        let mut f = fixture(false);
        let display = DisplayKey::parse(&Uuid::from_u128(11).to_string()).unwrap();
        let space = VerifiedSpaceKey::parse(&Uuid::from_u128(12).to_string()).unwrap();
        let target = ScopedTarget::Space { display: display.clone(), space: space.clone() };
        f.library
            .placement
            .display_targets
            .set_assignment(&target, Assignment { item: Some(f.id), ..Default::default() })
            .unwrap();
        f.library.placement.display_targets.remember_public(&target, f.id, true);
        f.control.commit(&f.paths.library_file(), &f.library).unwrap();
        let old_bytes = fs::read(f.paths.library_file()).unwrap();
        let old_stamp = fs::symlink_metadata(&f.source).unwrap();
        let mut next = f.library.clone();
        let folder = next.create_folder("New vault".into());
        assert!(next.set_folder_flags(folder, Some(true), Some(true)));
        assert_eq!(next.move_items(&[f.id], Some(folder)), 1);
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        prepared.verify(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        let destination = PathBuf::from(&next.items[0].path);
        assert!(!f.source.exists() && !destination.exists());
        let stage = Directories::open(&f.paths).unwrap().stage_path(plan.operation);
        assert_eq!(fs::read(stage.join(f.source.file_name().unwrap())).unwrap(), b"owned source bytes");
        // Simulate interruption/pre-rename failure without changing the manifest.
        let startup = f.control.bootstrap(&f.paths).unwrap();
        assert_eq!(startup.library, f.library);
        assert!(!startup.library.has_folder(folder));
        assert_eq!(fs::read(f.paths.library_file()).unwrap(), old_bytes);
        assert_eq!(Identity::of(&fs::symlink_metadata(&f.source).unwrap()), Identity::of(&old_stamp));
        assert!(!destination.exists() && !stage.exists());
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
        // Retry the same proposal from the restored old authority.
        let mut retry = next.clone();
        retry.items[0].path.clone_from(&f.library.items[0].path);
        let plan = Plan::prepare(&f.paths, &f.library, &mut retry, f.owner).unwrap().unwrap();
        let p = plan.begin(&f.control, &f.paths, &f.library, &retry, f.owner).unwrap();
        f.control
            .commit_checked(&f.paths.library_file(), &retry, || {
                p.verify(&f.control, &f.paths, &f.library, &retry, f.owner)
            })
            .unwrap();
        recover(&f.control, &f.paths, &retry, f.owner).unwrap();
        assert_eq!(f.control.transaction_manifest().unwrap(), retry);
        assert!(retry.is_private_id(f.id));
        assert_eq!(retry.placement.default.item, Some(f.id));
        assert_eq!(retry.placement.display_targets, f.library.placement.display_targets);
        let observed = VerifiedTarget { display: &display, space: Some(&space), raw_space: Some(space.as_str()) };
        // The journal retains the logical binding, never declassifies a safe
        // history when the same owned item becomes private.
        assert_eq!(retry.effective_wallpaper_for_scope(Some(observed), false, false), None);
        assert_eq!(retry.raw_scoped_binding(Some(observed)).assignment.item, Some(f.id));
        assert_eq!(Identity::of(&fs::symlink_metadata(destination).unwrap()), Identity::of(&old_stamp));
    }

    #[test]
    fn private_folder_deletion_publishes_no_public_path_until_new_manifest() {
        let f = fixture(true);
        let folder = f.library.items[0].folder.unwrap();
        let mut next = f.library.clone();
        assert_eq!(next.delete_folder(folder), Some(1));
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        let public = PathBuf::from(&next.items[0].path);
        assert!(!public.exists());
        f.control
            .commit_checked(&f.paths.library_file(), &next, || {
                prepared.verify(&f.control, &f.paths, &f.library, &next, f.owner)
            })
            .unwrap();
        // A post-save interruption has a durable new manifest, but the staged
        // private object is still not public until verified recovery resumes.
        assert!(!public.exists());
        assert_eq!(f.control.transaction_manifest().unwrap(), next);
        let startup = f.control.bootstrap(&f.paths).unwrap();
        assert_eq!(startup.library, next);
        assert!(!startup.library.has_folder(folder));
        assert_eq!(fs::read(&public).unwrap(), b"owned source bytes");
        assert!(!f.source.exists());
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
    }

    #[test]
    fn an_interrupted_move_is_finished_when_the_volume_has_another_number() {
        for committed in [false, true] {
            let f = fixture(false);
            let mut next = f.library.clone();
            let folder = next.create_folder("Vault".into());
            next.set_folder_flags(folder, Some(true), Some(true));
            next.move_items(&[f.id], Some(folder));
            let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
            plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).ok().unwrap();
            if committed {
                f.control.commit(&f.paths.library_file(), &next).unwrap();
            }
            crate::media::transaction::renumber(&f.control.root().join("privacy-relocation.json"));
            let hidden = PathBuf::from(&next.items[0].path);
            assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, if committed { next } else { f.library });
            assert_eq!((f.source.exists(), hidden.exists()), (!committed, committed));
            assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
        }
    }

    #[test]
    fn the_journal_has_room_for_the_largest_move() {
        let most = u64::MAX;
        let stamp = Stamp {
            identity: Identity { device: most, inode: most },
            size: most,
            modified: i64::MIN,
            nanos: 999_999_999,
            birth: Some((most, 999_999_999)),
            mode: 0o777,
        };
        let one = Move {
            id: Uuid::max(),
            revision: Some(Uuid::max()),
            kind: ItemKind::Image,
            leaf: format!("{}--{}.{}", Uuid::max(), Uuid::max(), "w".repeat(16)),
            from_private: false,
            stamp: Some(stamp),
        };
        let size =
            |moves: Vec<Move>| serde_json::to_vec_pretty(&serde_json::json!({"plan": {"moves": moves}})).unwrap().len();
        let each = size(vec![one.clone(), one.clone()]) - size(vec![one]);
        assert!(
            (each as u64 + 1) * MAX_MOVES as u64 <= crate::control::PRIVACY_JOURNAL_LIMIT - 4096,
            "{each} bytes each"
        );
    }

    #[test]
    fn a_library_written_differently_still_tells_where_the_files_belong() {
        for committed in [false, true] {
            let f = fixture(false);
            let mut next = f.library.clone();
            let folder = next.create_folder("Vault".into());
            next.set_folder_flags(folder, Some(true), Some(true));
            next.move_items(&[f.id], Some(folder));
            let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
            plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).ok().unwrap();
            let hidden = PathBuf::from(&next.items[0].path);
            let mut library = if committed { next } else { f.library.clone() };
            library.items[0].title = "a name only another version writes".into();
            f.control.commit(&f.paths.library_file(), &library).unwrap();
            assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, library);
            assert_eq!((f.source.exists(), hidden.exists()), (!committed, committed));
            assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
        }
    }

    #[test]
    fn a_move_nobody_can_check_any_more_never_stops_the_start() {
        for committed in [false, true] {
            let f = fixture(false);
            let mut next = f.library.clone();
            let folder = next.create_folder("Vault".into());
            next.set_folder_flags(folder, Some(true), Some(true));
            next.move_items(&[f.id], Some(folder));
            let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
            plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).ok().unwrap();
            let stage = Directories::open(&f.paths).unwrap().stage_path(plan.operation);
            let foreign = stage.join("unrelated.txt");
            fs::write(&foreign, b"of somebody else").unwrap();
            let hidden = PathBuf::from(&next.items[0].path);
            let library = if committed { next } else { f.library.clone() };
            f.control.commit(&f.paths.library_file(), &library).unwrap();
            assert!(recover(&f.control, &f.paths, &library, f.owner).is_err());
            assert!(!f.source.exists() && !hidden.exists());
            assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, library);
            let (here, gone) = if committed { (&hidden, &f.source) } else { (&f.source, &hidden) };
            assert_eq!(fs::read(here).unwrap(), b"owned source bytes");
            assert!(!gone.exists() && f.control.privacy_journal::<Journal>().unwrap().is_none());
            assert_eq!(fs::read(&foreign).unwrap(), b"of somebody else");
            assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, library);
        }
    }

    #[test]
    fn a_move_written_down_by_another_version_never_stops_the_start() {
        let f = fixture(false);
        let journal = f.control.root().join("privacy-relocation.json");
        f.control.commit(&journal, &serde_json::json!({"plan": {"moves": []}})).unwrap();
        assert!(recover(&f.control, &f.paths, &f.library, f.owner).is_err());
        assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, f.library);
        assert_eq!(fs::read(&f.source).unwrap(), b"owned source bytes");
        assert!(!journal.exists() && crate::store::last_damaged(&journal).is_some());
    }

    #[test]
    fn lost_artwork_authority_blocks_privacy_recovery_without_moving_source() {
        let f = fixture(false);
        let mut next = f.library.clone();
        let folder = next.create_folder("Vault".into());
        next.set_folder_flags(folder, Some(true), Some(true));
        next.move_items(&[f.id], Some(folder));
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let _prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        let marker = f.control.root().join("artifacts.initialized");
        let saved = f.control.root().join("marker.fixture-backup");
        fs::rename(&marker, &saved).unwrap();
        let stage = Directories::open(&f.paths).unwrap().stage_path(plan.operation);
        assert!(f.control.bootstrap(&f.paths).is_err());
        assert!(!f.source.exists());
        assert_eq!(fs::read(stage.join(f.source.file_name().unwrap())).unwrap(), b"owned source bytes");
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_some());
        fs::rename(saved, marker).unwrap();
        assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, f.library);
        assert_eq!(fs::read(&f.source).unwrap(), b"owned source bytes");
    }

    #[test]
    fn unexpected_stage_entry_preserves_entire_batch_before_rollback() {
        let f = fixture(false);
        let mut next = f.library.clone();
        let folder = next.create_folder("Vault".into());
        next.set_folder_flags(folder, Some(true), Some(true));
        next.move_items(&[f.id], Some(folder));
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let _prepared = plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).unwrap();
        let stage = Directories::open(&f.paths).unwrap().stage_path(plan.operation);
        let foreign = stage.join("unrelated.txt");
        fs::write(&foreign, b"unrelated sentinel").unwrap();
        assert!(recover(&f.control, &f.paths, &f.library, f.owner).is_err());
        assert!(!f.source.exists());
        assert_eq!(fs::read(&foreign).unwrap(), b"unrelated sentinel");
        assert_eq!(fs::read(stage.join(f.source.file_name().unwrap())).unwrap(), b"owned source bytes");
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_some());
        fs::remove_file(&foreign).unwrap();
        recover(&f.control, &f.paths, &f.library, f.owner).unwrap();
        assert_eq!(fs::read(&f.source).unwrap(), b"owned source bytes");
        assert!(!stage.exists());
    }

    #[test]
    fn destination_collision_after_plan_and_unrelated_manifest_are_not_overwritten() {
        let f = fixture(false);
        let mut next = f.library.clone();
        let folder = next.create_folder("Vault".into());
        next.set_folder_flags(folder, Some(true), Some(true));
        next.move_items(&[f.id], Some(folder));
        let plan = Plan::prepare(&f.paths, &f.library, &mut next, f.owner).unwrap().unwrap();
        let destination = PathBuf::from(&next.items[0].path);
        fs::write(&destination, b"foreign collision").unwrap();
        assert!(plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).is_err());
        assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
        assert_eq!(fs::read(&destination).unwrap(), b"foreign collision");
        assert_eq!(fs::read(&f.source).unwrap(), b"owned source bytes");
        fs::remove_file(&destination).unwrap();
        let mut unrelated = f.library.clone();
        unrelated.items[0].title = "unrelated edit".into();
        f.control.commit(&f.paths.library_file(), &unrelated).unwrap();
        assert!(plan.begin(&f.control, &f.paths, &f.library, &next, f.owner).is_err());
        assert_eq!(f.control.transaction_manifest().unwrap(), unrelated);
        assert_eq!(fs::read(&f.source).unwrap(), b"owned source bytes");
    }
}

#[cfg(test)]
#[path = "privacy_transaction_stress.rs"]
mod privacy_transaction_stress;
