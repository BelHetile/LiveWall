//! Same-volume staged conversion. A unique version path leaves the original
//! untouched until the authoritative manifest is durable. A bounded owner
//! journal makes interruption/ambiguous cleanup recoverable before scratch reset.
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use crate::control::ControlLock;
use crate::media::{probe::Probe, thumb};
use crate::model::{Item, ItemId, ItemKind, Library, MediaRoot};
use crate::paths::{Paths, Visibility};

const VERSION: u8 = 1;
fn invalid(message: &'static str) -> io::Error {
    io::Error::other(message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    nanos: i64,
    birth: Option<(u64, u32)>,
    mode: u32,
}

fn stamp(meta: &fs::Metadata) -> io::Result<Stamp> {
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(invalid("media conversion requires an owned regular file"));
    }
    let birth = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs(), duration.subsec_nanos()));
    Ok(Stamp {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.len(),
        modified: meta.mtime(),
        nanos: meta.mtime_nsec(),
        birth,
        mode: meta.mode() & 0o777,
    })
}

fn opened(path: &Path) -> io::Result<(File, Stamp)> {
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK).open(path)?;
    let proof = stamp(&file.metadata()?)?;
    if path.canonicalize()? != path || stamp(&fs::symlink_metadata(path)?)? != proof {
        return Err(invalid("media conversion file identity changed"));
    }
    Ok((file, proof))
}

fn proof(path: &Path) -> io::Result<Stamp> {
    opened(path).map(|(_, stamp)| stamp)
}
fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
fn sync_directory(path: &Path) -> io::Result<()> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let opened = dir.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if !opened.is_dir()
        || opened.uid() != unsafe { libc::geteuid() }
        || opened.dev() != named.dev()
        || opened.ino() != named.ino()
        || path.canonicalize()? != path
    {
        return Err(invalid("media conversion directory changed"));
    }
    dir.sync_all()
}

fn exclusive_rename(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(io::Error::other)?;
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn signature(library: &Library) -> io::Result<[u8; 32]> {
    struct HashWriter(Sha256);
    impl io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut hash = HashWriter(Sha256::new());
    serde_json::to_writer(&mut hash, library).map_err(io::Error::other)?;
    Ok(hash.0.finalize().into())
}

fn one_item(library: &Library, id: ItemId) -> io::Result<&Item> {
    let mut found = library.items.iter().filter(|item| item.id == id);
    let first = found.next().ok_or_else(|| invalid("media conversion item missing"))?;
    if found.next().is_some() {
        return Err(invalid("media conversion item identity ambiguous"));
    }
    Ok(first)
}

fn extension(path: &Path) -> io::Result<&str> {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|ext| !ext.is_empty() && ext.len() <= 16 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or_else(|| invalid("invalid media conversion extension"))
}

#[derive(Clone)]
pub(crate) struct Intent {
    paths: Paths,
    source: PathBuf,
    original: Stamp,
    item: ItemId,
    old_revision: Option<Uuid>,
    old_kind: ItemKind,
    visibility: Visibility,
    revision: Uuid,
    epoch: Option<u64>,
}

impl Intent {
    pub(crate) fn capture(paths: &Paths, item: &Item, visibility: Visibility, epoch: Option<u64>) -> io::Result<Self> {
        if item.is_external() || !item.kind.supports_reference() {
            return Err(invalid("wallpaper cannot be converted as owned media"));
        }
        let source = paths.managed_item_path(item, visibility)?;
        let original = proof(&source)?;
        Ok(Self {
            paths: paths.clone(),
            source,
            original,
            item: item.id,
            old_revision: item.media_revision,
            old_kind: item.kind,
            visibility,
            revision: Uuid::new_v4(),
            epoch,
        })
    }
    pub(crate) fn source(&self) -> &Path {
        &self.source
    }
    pub(crate) fn item(&self) -> ItemId {
        self.item
    }
    pub(crate) fn kind(&self) -> ItemKind {
        self.old_kind
    }
    pub(crate) fn authorized(&self, paths: &Paths, library: &Library, unlocked: bool, epoch: u64) -> bool {
        self.paths.control_dir() == paths.control_dir()
            && self.paths.media_root() == paths.media_root()
            && self.epoch.is_none_or(|old| unlocked && old == epoch)
            && one_item(library, self.item).is_ok_and(|item| {
                item.media_revision == self.old_revision
                    && item.kind == self.old_kind
                    && library.visibility(item) == self.visibility
                    && paths.managed_item_path(item, self.visibility).is_ok_and(|path| path == self.source)
            })
            && self.current()
    }
    fn current(&self) -> bool {
        proof(&self.source).is_ok_and(|current| current == self.original)
    }
    pub(crate) fn stage(self, ext: &str, kind: ItemKind) -> io::Result<Stage> {
        if !self.current() {
            return Err(invalid("source changed before conversion"));
        }
        let scratch = self.paths.owned_media_scratch()?;
        if ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(invalid("invalid media output extension"));
        }
        let directory = tempfile::Builder::new().prefix("conversion-").tempdir_in(&scratch)?;
        let canonical = directory.path().canonicalize()?;
        if canonical.parent() != Some(scratch.as_path()) {
            return Err(invalid("conversion scratch directory escaped"));
        }
        let output = canonical.join(format!("output.{ext}"));
        Ok(Stage { intent: self, directory, output, kind })
    }
}

pub(crate) struct Stage {
    intent: Intent,
    directory: TempDir,
    output: PathBuf,
    kind: ItemKind,
}
impl Stage {
    pub(crate) fn output(&self) -> &Path {
        &self.output
    }
    pub(crate) fn finish(self, inspect: impl FnOnce(&Path, ItemKind) -> Probe) -> io::Result<Staged> {
        if !self.intent.current() {
            return Err(invalid("original conversion source changed"));
        }
        let (file, _) = opened(&self.output)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.sync_all()?;
        let new = stamp(&file.metadata()?)?;
        if new.size == 0 || proof(&self.output)? != new {
            return Err(invalid("empty or replaced conversion output"));
        }
        // Keep the output descriptor alive and bind the actual media probe to
        // that exact candidate; a replacement cannot inherit decoded metadata.
        let probe = inspect(&self.output, self.kind);
        if !valid_probe(&probe, self.kind)
            || !self.intent.current()
            || stamp(&file.metadata()?)? != new
            || proof(&self.output)? != new
        {
            return Err(invalid("invalid or changed conversion output"));
        }
        Ok(Staged { intent: self.intent, directory: self.directory, output: self.output, probe, new })
    }
}

fn valid_probe(probe: &Probe, kind: ItemKind) -> bool {
    probe.decodable
        && probe.kind == kind
        && probe.width > 0
        && probe.height > 0
        && probe.fps.is_finite()
        && probe.fps >= 0.0
        && probe.duration.is_finite()
        && probe.duration >= 0.0
        && (kind != ItemKind::Video || probe.duration > 0.0)
        && probe.bit_rate.is_none_or(|rate| rate.is_finite() && rate >= 0.0)
}

pub struct Staged {
    intent: Intent,
    directory: TempDir,
    output: PathBuf,
    pub probe: Probe,
    new: Stamp,
}
impl Staged {
    pub(crate) fn intent(&self) -> &Intent {
        &self.intent
    }
    #[cfg(test)]
    pub(crate) fn output(&self) -> &Path {
        &self.output
    }
    pub(crate) fn revision(&self) -> Uuid {
        self.intent.revision
    }
    pub(crate) fn destination(&self) -> io::Result<PathBuf> {
        let ext = extension(&self.output)?;
        Ok(self
            .intent
            .paths
            .owned_media_dir(self.intent.visibility)?
            .join(format!("{}--{}.{}", self.intent.item, self.intent.revision, ext)))
    }
    fn current(&self) -> bool {
        self.intent.current()
            && proof(&self.output).is_ok_and(|current| current == self.new)
            && self.intent.paths.owned_media_scratch().is_ok_and(|root| {
                self.directory.path().canonicalize().is_ok_and(|dir| {
                    dir.parent() == Some(root.as_path()) && self.output.parent() == Some(dir.as_path())
                })
            })
    }
    pub(crate) fn publish(
        &self,
        control: &ControlLock,
        owner: Uuid,
        before: &Library,
        after: &Library,
    ) -> Result<Published, PublishError> {
        let result = || -> io::Result<Journal> {
            control.verify()?;
            if control.media_journal::<Journal>()?.is_some() {
                return Err(invalid("another media conversion requires recovery"));
            }
            if !self.current() {
                return Err(invalid("conversion source or staged output changed"));
            }
            let dest = self.destination()?;
            if exists(&dest)? {
                return Err(invalid("conversion destination already occupied"));
            }
            let old = one_item(before, self.intent.item)?;
            let new = one_item(after, self.intent.item)?;
            let journal = Journal {
                version: VERSION,
                owner,
                media_root: self.intent.paths.media_root().cloned(),
                id: self.intent.item,
                private: self.intent.visibility == Visibility::Private,
                before: signature(before)?,
                after: signature(after)?,
                old: Side::from_item(old, &self.intent.source, self.intent.original)?,
                new: Side::from_item(new, &dest, self.new)?,
            };
            if journal.before == journal.after
                || signature(&control.transaction_manifest()?)? != journal.before
                || new.media_revision != Some(self.intent.revision)
                || Path::new(&new.path) != dest
            {
                return Err(invalid("conversion manifest changed before publication"));
            }
            journal.validate(&self.intent.paths, owner)?;
            journal.validate_authority(&self.intent.paths, before, &journal.old)?;
            Ok(journal)
        };
        let journal = result().map_err(|error| {
            PublishError::new(
                error,
                control.media_journal::<Journal>().map_or(true, |journal| journal.is_some())
                    || control.verify().is_err(),
            )
        })?;
        if let Err(error) = control.record_media_journal(&journal) {
            let recovery =
                control.media_journal::<Journal>().map_or(true, |value| value.is_some()) || control.verify().is_err();
            return Err(PublishError::new(error.cause, recovery));
        }
        let result = (|| -> io::Result<()> {
            control.verify()?;
            if !self.current() {
                return Err(invalid("conversion proof changed before rename"));
            }
            let dest = self.destination()?;
            exclusive_rename(&self.output, &dest)?;
            sync_directory(dest.parent().ok_or_else(|| invalid("conversion directory missing"))?)?;
            sync_directory(self.output.parent().ok_or_else(|| invalid("conversion scratch missing"))?)?;
            control.verify()?;
            if proof(&dest)? != self.new || !self.intent.current() {
                return Err(invalid("conversion source or output changed before commit"));
            }
            journal.validate_authority(&self.intent.paths, after, &journal.new)?;
            Ok(())
        })();
        if let Err(error) = result {
            // Old manifest is still authoritative. Delete only a proven new
            // candidate; if anything is uncertain retain both and the journal.
            let recovery = recover(control, &self.intent.paths, before, owner).is_err();
            return Err(PublishError::new(error, recovery));
        }
        Ok(Published { journal })
    }
}

pub(crate) struct Published {
    journal: Journal,
}
impl Published {
    /// Recheck the journal and both media identities during the guarded
    /// manifest writer, including immediately before rename and after sync.
    pub(crate) fn verify(
        &self,
        control: &ControlLock,
        paths: &Paths,
        before: &Library,
        after: &Library,
        owner: Uuid,
    ) -> io::Result<()> {
        if control.media_journal::<Journal>()?.as_ref() != Some(&self.journal) {
            return Err(invalid("conversion journal changed before commit"));
        }
        self.journal.validate(paths, owner)?;
        self.journal.validate_authority(paths, before, &self.journal.old)?;
        self.journal.validate_authority(paths, after, &self.journal.new)?;
        Ok(())
    }
}

pub(crate) struct PublishError {
    pub cause: io::Error,
    pub recovery: bool,
}
impl PublishError {
    fn new(cause: io::Error, recovery: bool) -> Self {
        Self { cause, recovery }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Side {
    leaf: String,
    revision: Option<Uuid>,
    kind: ItemKind,
    stamp: Stamp,
}
impl Side {
    fn from_item(item: &Item, canonical: &Path, stamp: Stamp) -> io::Result<Self> {
        let leaf = canonical
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| invalid("conversion filename missing"))?
            .to_owned();
        if Path::new(&item.path).file_name() != canonical.file_name() {
            return Err(invalid("conversion filename differs from item"));
        }
        Ok(Self { leaf, revision: item.media_revision, kind: item.kind, stamp })
    }
    fn path(&self, root: &Path, id: ItemId) -> io::Result<PathBuf> {
        let leaf = Path::new(&self.leaf);
        let expected = match self.revision {
            None => id.to_string(),
            Some(revision) if !revision.is_nil() => format!("{id}--{revision}"),
            Some(_) => return Err(invalid("invalid conversion revision")),
        };
        if leaf.file_name() != Some(leaf.as_os_str())
            || leaf.file_stem().and_then(std::ffi::OsStr::to_str) != Some(expected.as_str())
            || !self.kind.supports_reference()
        {
            return Err(invalid("invalid media conversion journal filename"));
        }
        extension(leaf)?;
        Ok(root.join(leaf))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Journal {
    version: u8,
    owner: Uuid,
    media_root: Option<MediaRoot>,
    id: ItemId,
    private: bool,
    before: [u8; 32],
    after: [u8; 32],
    old: Side,
    new: Side,
}
impl Journal {
    fn visibility(&self) -> Visibility {
        Visibility::from(self.private)
    }
    /// A volume has another number after a restart, or when its disk was connected again.
    fn on_this_volume(&self, paths: &Paths) -> io::Result<Self> {
        let mut journal = self.clone();
        if journal.old.stamp.device == journal.new.stamp.device {
            let device = fs::symlink_metadata(paths.owned_media_dir(self.visibility())?)?.dev();
            (journal.old.stamp.device, journal.new.stamp.device) = (device, device);
        }
        Ok(journal)
    }
    fn validate(&self, paths: &Paths, owner: Uuid) -> io::Result<()> {
        if self.version != VERSION
            || self.owner != owner
            || owner.is_nil()
            || self.id.is_nil()
            || self.media_root.as_ref() != paths.media_root()
            || self.before == self.after
            || self.new.revision.is_none()
            || self.old.revision == self.new.revision
            || self.old.leaf == self.new.leaf
            || self.old.stamp == self.new.stamp
        {
            return Err(invalid("invalid media conversion journal authority"));
        }
        let root = paths.owned_media_dir(self.visibility())?;
        self.old.path(&root, self.id)?;
        self.new.path(&root, self.id)?;
        Ok(())
    }
    fn validate_authority(&self, paths: &Paths, library: &Library, side: &Side) -> io::Result<PathBuf> {
        let item = one_item(library, self.id)?;
        if item.is_external()
            || item.kind != side.kind
            || item.media_revision != side.revision
            || library.visibility(item) != self.visibility()
        {
            return Err(invalid("media conversion manifest side changed"));
        }
        let root = paths.owned_media_dir(self.visibility())?;
        let path = side.path(&root, self.id)?;
        if paths.managed_item_path(item, self.visibility())? != path || proof(&path)? != side.stamp {
            return Err(invalid("authoritative converted media could not be verified"));
        }
        Ok(path)
    }
}

/// Shared by the immediate commit/rollback path and startup before Incoming
/// cleanup. Do not infer the result from file existence or a guessed phase.
pub(crate) fn recover(control: &ControlLock, paths: &Paths, library: &Library, owner: Uuid) -> io::Result<()> {
    let Some(written) = control.media_journal::<Journal>()? else {
        return Ok(());
    };
    let journal = written.on_this_volume(paths)?;
    journal.validate(paths, owner)?;
    let current = signature(library)?;
    if signature(&control.transaction_manifest()?)? != current {
        return Err(invalid("media recovery manifest changed"));
    }
    // Another version may write the same library differently. Then the wallpaper itself tells which file it has.
    let committed = current == journal.after
        || (current != journal.before && journal.validate_authority(paths, library, &journal.new).is_ok());
    let (winner, loser) = if committed { (&journal.new, &journal.old) } else { (&journal.old, &journal.new) };
    let won = journal.validate_authority(paths, library, winner)?;
    let root = paths.owned_media_dir(journal.visibility())?;
    let lost = loser.path(&root, journal.id)?;
    if won == lost || library.items.iter().any(|item| item.id != journal.id && Path::new(&item.path) == lost) {
        return Err(invalid("media conversion recovery aliases authoritative media"));
    }
    control.verify()?;
    // Managed thumbnail names are stable by item UUID. Retire old artwork
    // before removing the losing bytes, even after a crash/restart.
    if committed {
        thumb::discard_owned(paths, journal.visibility(), journal.id)?;
    }
    if exists(&lost)? {
        if proof(&lost)? != loser.stamp {
            return Err(invalid("unverified media conversion leftover retained"));
        }
        if committed {
            // Durable retirement may retain a source that macOS could still
            // use directly; the ledger owns proof and subsequent cleanup.
            crate::engine::artifacts::retire_media(
                control,
                paths,
                owner,
                journal.id,
                loser.revision,
                journal.visibility(),
                &lost,
            )?;
        } else {
            fs::remove_file(&lost)?;
        }
    }
    sync_directory(&root)?;
    journal.validate_authority(paths, library, winner)?;
    control.clear_media_journal(&written)
}

/// What a journal says when its volume has got another number in the meantime.
#[cfg(test)]
pub(super) fn renumber(journal: &Path) {
    use serde_json::Value;
    fn change(value: &mut Value) {
        match value {
            Value::Object(fields) => fields.iter_mut().for_each(|(name, field)| match field.as_u64() {
                Some(number) if name == "device" => *field = (number + 1).into(),
                _ => change(field),
            }),
            Value::Array(entries) => entries.iter_mut().for_each(change),
            _ => {}
        }
    }
    let mut value = serde_json::from_slice(&fs::read(journal).unwrap()).unwrap();
    change(&mut value);
    fs::write(journal, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temp: TempDir,
        lock: ControlLock,
        paths: Paths,
        owner: Uuid,
        library: Library,
        id: ItemId,
        original: PathBuf,
    }
    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let lock = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = lock.bootstrap(&paths).unwrap();
        let paths = startup.paths;
        let owner = startup.owner;
        let id = Uuid::new_v4();
        let original = paths.wallpapers_dir().join(format!("{id}.png"));
        fs::write(&original, b"old original bytes").unwrap();
        let item:Item=serde_json::from_value(serde_json::json!({"id":id,"kind":"image","path":original,"title":"fixture","added_at":"1970-01-01T00:00:00Z"})).unwrap();
        let library = Library { items: vec![item], ..Library::default() };
        lock.commit(&paths.library_file(), &library).unwrap();
        Fixture { _temp: temp, lock, paths, owner, library, id, original }
    }
    fn probe() -> Probe {
        Probe {
            kind: ItemKind::Image,
            container: None,
            width: 1,
            height: 2,
            fps: 0.0,
            codec: None,
            bit_depth: None,
            color_primaries: None,
            transfer: None,
            hdr: false,
            audio: false,
            audio_codec: None,
            duration: 0.0,
            frames: None,
            decodable: true,
            decode_error: None,
            av1_hw: false,
            bit_rate: None,
        }
    }
    // Synthetic proof bytes deliberately avoid depending on a codec in the
    // transaction state machine test; native rotate/optimize tests decode.
    fn stage(f: &Fixture) -> (Staged, Library, PathBuf) {
        let intent = Intent::capture(&f.paths, &f.library.items[0], Visibility::Public, None).unwrap();
        let stage = intent.stage("png", ItemKind::Image).unwrap();
        fs::write(stage.output(), b"new candidate bytes").unwrap();
        let staged = stage.finish(|_, _| probe()).unwrap();
        let path = staged.destination().unwrap();
        let mut next = f.library.clone();
        next.items[0].path = path.to_string_lossy().into_owned();
        next.items[0].media_revision = Some(staged.revision());
        next.items[0].width = 1;
        next.items[0].height = 2;
        (staged, next, path)
    }
    #[test]
    fn candidate_replaced_during_probe_cannot_inherit_decoded_metadata() {
        let f = fixture();
        let old = proof(&f.original).unwrap();
        let intent = Intent::capture(&f.paths, &f.library.items[0], Visibility::Public, None).unwrap();
        let stage = intent.stage("png", ItemKind::Image).unwrap();
        fs::write(stage.output(), b"original staged candidate").unwrap();
        let error = stage.finish(|path, _| {
            // Same length, distinct inode: even an otherwise valid probe for
            // the former output cannot authorize a different file.
            let parked = path.with_extension("parked");
            fs::rename(path, parked).unwrap();
            fs::write(path, b"replaced staged payload!!").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            probe()
        });
        assert!(error.is_err());
        assert_eq!(proof(&f.original).unwrap(), old);
        assert_eq!(f.lock.transaction_manifest().unwrap(), f.library);
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
    }

    #[test]
    fn invalid_candidate_metadata_is_rejected_before_publication() {
        let f = fixture();
        let old = proof(&f.original).unwrap();
        let variants = [
            Probe { fps: f64::NAN, ..probe() },
            Probe { fps: f64::INFINITY, ..probe() },
            Probe { fps: -1.0, ..probe() },
            Probe { duration: f64::NEG_INFINITY, ..probe() },
            Probe { duration: f64::NAN, ..probe() },
            Probe { duration: -1.0, ..probe() },
            Probe { width: 0, ..probe() },
            Probe { height: 0, ..probe() },
            Probe { bit_rate: Some(f64::NAN), ..probe() },
            Probe { decodable: false, ..probe() },
            Probe { kind: ItemKind::Gif, ..probe() },
        ];
        for invalid in variants {
            let intent = Intent::capture(&f.paths, &f.library.items[0], Visibility::Public, None).unwrap();
            let stage = intent.stage("png", ItemKind::Image).unwrap();
            fs::write(stage.output(), b"candidate bytes").unwrap();
            assert!(stage.finish(|_, _| invalid).is_err());
        }
        let intent = Intent::capture(&f.paths, &f.library.items[0], Visibility::Public, None).unwrap();
        let stage = intent.stage("mp4", ItemKind::Video).unwrap();
        fs::write(stage.output(), b"candidate video bytes").unwrap();
        assert!(stage.finish(|_, _| Probe { kind: ItemKind::Video, ..probe() }).is_err());
        assert!(valid_probe(&Probe { kind: ItemKind::Video, duration: 1.0, ..probe() }, ItemKind::Video));
        assert_eq!(proof(&f.original).unwrap(), old);
        assert_eq!(f.lock.transaction_manifest().unwrap(), f.library);
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
    }

    #[test]
    fn pre_manifest_interruption_keeps_original_and_recovery_only_removes_proven_candidate() {
        let f = fixture();
        let old = proof(&f.original).unwrap();
        let (staged, next, target) = stage(&f);
        assert!(!target.exists());
        assert_eq!(proof(&f.original).unwrap(), old);
        assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_ok());
        assert_eq!(proof(&f.original).unwrap(), old);
        assert_eq!(fs::read(&target).unwrap(), b"new candidate bytes");
        assert!(f.lock.media_journal::<Journal>().unwrap().is_some());
        recover(&f.lock, &f.paths, &f.library, f.owner).unwrap();
        assert!(!target.exists());
        assert_eq!(proof(&f.original).unwrap(), old);
        assert_eq!(f.lock.transaction_manifest().unwrap(), f.library);
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        recover(&f.lock, &f.paths, &f.library, f.owner).unwrap();
    }
    #[test]
    fn durable_next_manifest_reopens_and_removes_only_verified_original() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        let sentinel = f.paths.wallpapers_dir().join("sentinel.png");
        fs::write(&sentinel, b"untouched").unwrap();
        let published = staged.publish(&f.lock, f.owner, &f.library, &next).ok().unwrap();
        f.lock
            .commit_checked(&f.paths.library_file(), &next, || {
                published.verify(&f.lock, &f.paths, &f.library, &next, f.owner)
            })
            .unwrap();
        assert!(target.exists() && f.original.exists());
        assert!(f.lock.media_journal::<Journal>().unwrap().is_some());
        let recovered = f.lock.bootstrap(&f.paths).unwrap();
        assert_eq!(recovered.library, next);
        assert!(!f.original.exists());
        assert_eq!(fs::read(&target).unwrap(), b"new candidate bytes");
        assert_eq!(f.lock.transaction_manifest().unwrap(), next);
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        assert_eq!(fs::read(sentinel).unwrap(), b"untouched");
        // Startup uses the same logic before scratch reset; another reopen is idempotent.
        let startup = f.lock.bootstrap(&f.paths).unwrap();
        assert_eq!(startup.library, next);
    }
    #[test]
    fn every_length_of_a_video_is_read_back_exactly_as_it_was_saved() {
        for rate in [24_000.0 / 1001.0, 24.0, 25.0, 30_000.0 / 1001.0, 30.0, 50.0, 60.0, 600.0, 90_000.0, 44_100.0] {
            let lengths: Vec<f64> = (1..20_000).map(|frames| f64::from(frames) / rate).collect();
            let read: Vec<f64> = serde_json::from_slice(&serde_json::to_vec(&lengths).unwrap()).unwrap();
            let changed = lengths.iter().zip(&read).filter(|(one, other)| one.to_bits() != other.to_bits()).count();
            assert_eq!(changed, 0, "{rate}");
        }
    }
    #[test]
    fn a_converted_video_of_any_length_opens_again() {
        // These lengths change in their last digit when a number is only read back almost exactly.
        for frames in 260..300 {
            let mut f = fixture();
            f.library.items[0].duration = f64::from(frames) / 30.0;
            f.lock.commit(&f.paths.library_file(), &f.library).unwrap();
            let (staged, mut next, target) = stage(&f);
            next.items[0].duration = f64::from(frames) * 1001.0 / 30_000.0;
            next.items[0].fps = 30_000.0 / 1001.0;
            let published = staged.publish(&f.lock, f.owner, &f.library, &next).ok().expect("published");
            f.lock
                .commit_checked(&f.paths.library_file(), &next, || {
                    published.verify(&f.lock, &f.paths, &f.library, &next, f.owner)
                })
                .unwrap();
            if frames % 2 == 0 {
                recover(&f.lock, &f.paths, &next, f.owner).unwrap();
            }
            assert_eq!(f.lock.bootstrap(&f.paths).unwrap().library, next, "{frames} frames");
            assert!(target.exists() && !f.original.exists() && f.lock.media_journal::<Journal>().unwrap().is_none());
        }
    }
    #[test]
    fn a_library_written_differently_still_tells_which_file_won() {
        for committed in [false, true] {
            let f = fixture();
            let (staged, next, target) = stage(&f);
            assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_ok());
            let mut library = if committed { next } else { f.library.clone() };
            library.items[0].title = "a name only another version writes".into();
            f.lock.commit(&f.paths.library_file(), &library).unwrap();
            assert_eq!(f.lock.bootstrap(&f.paths).unwrap().library, library);
            assert_eq!((f.original.exists(), target.exists()), (!committed, committed));
            assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        }
    }
    #[test]
    fn a_conversion_nobody_can_check_any_more_never_stops_the_start() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_ok());
        // As after a restored backup: the same bytes, but another file.
        fs::copy(&f.original, f.original.with_extension("copy")).unwrap();
        fs::rename(f.original.with_extension("copy"), &f.original).unwrap();
        assert!(recover(&f.lock, &f.paths, &f.library, f.owner).is_err());
        assert_eq!(f.lock.bootstrap(&f.paths).unwrap().library, f.library);
        assert_eq!(fs::read(&f.original).unwrap(), b"old original bytes");
        assert_eq!(fs::read(&target).unwrap(), b"new candidate bytes");
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        assert!(crate::store::last_damaged(&f.lock.root().join("media-conversion.json")).is_some());
        assert_eq!(f.lock.bootstrap(&f.paths).unwrap().library, f.library);
    }
    #[test]
    fn an_interrupted_conversion_is_finished_when_the_volume_has_another_number() {
        for committed in [false, true] {
            let f = fixture();
            let (staged, next, target) = stage(&f);
            assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_ok());
            if committed {
                f.lock.commit(&f.paths.library_file(), &next).unwrap();
            }
            renumber(&f.lock.root().join("media-conversion.json"));
            let startup = f.lock.bootstrap(&f.paths).unwrap();
            assert_eq!(startup.library, if committed { next } else { f.library });
            assert_eq!((f.original.exists(), target.exists()), (!committed, committed));
            assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        }
    }
    #[test]
    fn mismatched_media_during_manifest_writer_aborts_before_rename_and_keeps_journal() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        let published = staged.publish(&f.lock, f.owner, &f.library, &next).ok().unwrap();
        let checks = std::cell::Cell::new(0);
        let failure = f
            .lock
            .commit_checked(&f.paths.library_file(), &next, || {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    fs::write(&target, b"foreign changed candidate longer")?;
                }
                published.verify(&f.lock, &f.paths, &f.library, &next, f.owner)
            })
            .unwrap_err();
        assert!(!failure.replaced);
        assert_eq!(f.lock.transaction_manifest().unwrap(), f.library);
        assert!(recover(&f.lock, &f.paths, &f.library, f.owner).is_err());
        assert!(f.lock.media_journal::<Journal>().unwrap().is_some());
        assert_eq!(fs::read(&target).unwrap(), b"foreign changed candidate longer");
        assert_eq!(fs::read(&f.original).unwrap(), b"old original bytes");
    }

    #[test]
    fn journal_before_publication_and_missing_candidate_recover_to_old_authority() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        let journal = Journal {
            version: VERSION,
            owner: f.owner,
            media_root: None,
            id: f.id,
            private: false,
            before: signature(&f.library).unwrap(),
            after: signature(&next).unwrap(),
            old: Side::from_item(&f.library.items[0], &f.original, proof(&f.original).unwrap()).unwrap(),
            new: Side::from_item(&next.items[0], &target, staged.new).unwrap(),
        };
        f.lock.record_media_journal(&journal).unwrap();
        assert!(!target.exists());
        let startup = f.lock.bootstrap(&f.paths).unwrap();
        assert_eq!(startup.library, f.library);
        assert!(f.original.exists());
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        drop(staged);
        assert!(!target.exists());
    }
    #[test]
    fn unexpected_rollback_inode_owner_or_root_retains_journal_and_never_touches_sentinel() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_ok());
        assert!(recover(&f.lock, &f.paths, &f.library, Uuid::new_v4()).is_err());
        let unrelated_root =
            MediaRoot { path: "/unused-fixture-root".into(), owner: f.owner, generation: Uuid::new_v4() };
        let wrong = f.paths.with_media_root(Some(&unrelated_root));
        assert!(recover(&f.lock, &wrong, &f.library, f.owner).is_err());
        assert!(f.original.exists() && target.exists());
        let parked = f.paths.wallpapers_dir().join("parked-new.png");
        fs::rename(&target, &parked).unwrap();
        let sentinel = f.paths.wallpapers_dir().join("foreign.png");
        fs::write(&sentinel, b"foreign unchanged").unwrap();
        std::os::unix::fs::symlink(&sentinel, &target).unwrap();
        assert!(recover(&f.lock, &f.paths, &f.library, f.owner).is_err());
        assert!(f.lock.media_journal::<Journal>().unwrap().is_some());
        assert_eq!(fs::read(&sentinel).unwrap(), b"foreign unchanged");
        assert_eq!(fs::read(&f.original).unwrap(), b"old original bytes");
        fs::remove_file(&target).unwrap();
        fs::rename(&parked, &target).unwrap();
        recover(&f.lock, &f.paths, &f.library, f.owner).unwrap();
        assert!(!target.exists());
    }
    #[test]
    fn late_source_edit_and_occupied_destination_are_refused_before_journal() {
        let f = fixture();
        let (staged, next, target) = stage(&f);
        fs::write(&target, b"occupied").unwrap();
        assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_err());
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
        assert_eq!(fs::read(&target).unwrap(), b"occupied");
        fs::remove_file(&target).unwrap();
        fs::write(&f.original, b"changed original longer").unwrap();
        assert!(staged.publish(&f.lock, f.owner, &f.library, &next).is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(&f.original).unwrap(), b"changed original longer");
        assert!(f.lock.media_journal::<Journal>().unwrap().is_none());
    }
    #[test]
    fn private_source_epoch_and_revision_path_must_match_exactly() {
        let mut f = fixture();
        let vault = f.library.create_folder("Vault".into());
        f.library.set_folder_flags(vault, Some(true), Some(true));
        f.library.items[0].folder = Some(vault);
        let private =
            f.paths.dir_for(crate::paths::DirKind::Wallpapers, Visibility::Private).join(format!("{}.png", f.id));
        fs::rename(&f.original, &private).unwrap();
        f.library.items[0].path = private.to_string_lossy().into_owned();
        let intent = Intent::capture(&f.paths, &f.library.items[0], Visibility::Private, Some(7)).unwrap();
        assert!(intent.authorized(&f.paths, &f.library, true, 7));
        assert!(!intent.authorized(&f.paths, &f.library, false, 7));
        assert!(!intent.authorized(&f.paths, &f.library, true, 8));
        let mut forged = f.library.items[0].clone();
        forged.media_revision = Some(Uuid::new_v4());
        assert!(f.paths.managed_item_path(&forged, Visibility::Private).is_err());
    }
}
