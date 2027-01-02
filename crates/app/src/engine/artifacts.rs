//! Durable attribution and conservative desktop leases for app-owned artwork.
//! No timeout or disappearance is proof that macOS has released a file.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::retired_lease::{RetiredTarget, retain_current_rows};
use crate::control::ControlLock;
use crate::engine::{
    desktop::{Mode, names_desktop, setter_space},
    old_stills::{self, Fate},
    still,
};
use crate::model::{Item, ItemId, ItemKind, Library, MediaRoot};
use crate::paths::{DirKind, Paths, Visibility};

const VERSION: u8 = 1;
const MAX_LEDGER_BYTES: usize = 16 * 1024 * 1024;
const MAX_TARGETS: usize = 2048;

fn invalid(message: &'static str) -> io::Error {
    io::Error::other(message)
}

// The inert staging product never publishes native wallpaper artwork or
// acquires a desktop lease. Reject even an apparently valid historical record
// before it can grant authority over an unrelated real managed media root.
fn require_native_artifact(staging: bool) -> io::Result<()> {
    if staging {
        return Err(invalid("Native desktop artwork authority is unavailable in staging."));
    }
    Ok(())
}

fn busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "Wallpaper artwork may still be in use by macOS; change the desktop and lock-screen wallpaper, wait for confirmation, then retry. No privacy change was made.",
    )
}

/// Tells the file of a path from another one that was put there. The numbers of the file and of its volume are others
/// after a restart, on a disk that was connected again and in a library that came from a backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileProof {
    length: u64,
    modified: i64,
    nanos: i64,
}

fn proof(path: &Path) -> io::Result<FileProof> {
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    let owner = unsafe { libc::geteuid() };
    let valid = |m: &fs::Metadata| m.is_file() && m.uid() == owner && m.nlink() == 1;
    if !valid(&meta)
        || !valid(&named)
        || meta.dev() != named.dev()
        || meta.ino() != named.ino()
        || meta.len() != named.len()
        || meta.mtime() != named.mtime()
        || meta.mtime_nsec() != named.mtime_nsec()
        || path.canonicalize()? != path
    {
        return Err(invalid("Artwork file identity is not verified."));
    }
    Ok(FileProof { length: meta.len(), modified: meta.mtime(), nanos: meta.mtime_nsec() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Still,
    Media,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Artifact {
    item: ItemId,
    revision: Option<Uuid>,
    kind: Kind,
    private: bool,
    media_root: Option<MediaRoot>,
    proof: FileProof,
    retired: bool,
    // Legacy files may have been used by an earlier release with no leases.
    legacy_uncertain: bool,
}

impl Artifact {
    fn owned_path(&self, paths: &Paths, path: &Path) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let visibility = Visibility::from(self.private);
        let root = match self.kind {
            Kind::Still => paths.owned_cache_dir(DirKind::Stills, visibility)?,
            Kind::Media => paths.with_media_root(self.media_root.as_ref()).owned_media_dir(visibility)?,
        };
        let name =
            path.file_name().and_then(std::ffi::OsStr::to_str).ok_or_else(|| invalid("Artwork filename missing."))?;
        if path.parent() != Some(root.as_path()) {
            return Err(invalid("Artwork path is outside its verified owned directory."));
        }
        match self.kind {
            Kind::Still => {
                if !old_stills::is_still(name) {
                    return Err(invalid("Unrecognized owned still filename."));
                }
            }
            Kind::Media => {
                let stem = match self.revision {
                    None => self.item.to_string(),
                    Some(revision) if !revision.is_nil() => format!("{}--{revision}", self.item),
                    Some(_) => return Err(invalid("Invalid media revision.")),
                };
                if path.file_stem().and_then(std::ffi::OsStr::to_str) != Some(stem.as_str()) {
                    return Err(invalid("Retired media does not match its UUID/revision."));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct LeaseTarget {
    // Read only for the one-time retirement of leases from prerelease profiles.
    #[serde(default, rename = "default_authority", skip_serializing)]
    pub(super) retired: Option<RetiredTarget>,
    pub mode: Mode,
    pub display_id: u32,
    pub display_uuid: String,
    pub space: String,
}

impl LeaseTarget {
    pub(super) fn valid(&self) -> bool {
        self.display_id != 0 && !self.display_uuid.is_empty() && setter_space(self.mode, &self.space)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PendingLease {
    pub token: Uuid,
    pub artifact: Option<String>,
    pub expected: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Lease {
    target: LeaseTarget,
    confirmed: Option<String>,
    // A superseded, unconfirmed setter may still take effect. The system
    // carries them out in order, so the next confirmed one ends them all.
    uncertain: BTreeSet<String>,
    pending: Option<PendingLease>,
    latest: Uuid,
}

impl Lease {
    /// The files the desktop may show.
    fn files(&self) -> impl Iterator<Item = &String> {
        let pending = self.pending.iter().filter_map(|pending| pending.artifact.as_ref());
        self.confirmed.iter().chain(&self.uncertain).chain(pending)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Ledger {
    version: u8,
    owner: Uuid,
    artifacts: BTreeMap<String, Artifact>,
    leases: Vec<Lease>,
    legacy_ids: BTreeSet<ItemId>,
    legacy_direct: BTreeMap<ItemId, String>,
}

impl Ledger {
    pub(super) fn new(owner: Uuid, library: &Library) -> Self {
        // Pre-ledger sources lack historical OS handoff proof. A new item
        // UUID never belongs to an opaque legacy cache entry.
        let legacy_ids = library.items.iter().map(|item| item.id).collect();
        let legacy_direct = library
            .items
            .iter()
            .filter(|item| !item.is_external() && item.kind == ItemKind::Image && still::accepts(&item.path))
            .map(|item| (item.id, item.path.clone()))
            .collect();
        Self { version: VERSION, owner, artifacts: BTreeMap::new(), leases: Vec::new(), legacy_ids, legacy_direct }
    }

    fn validate(&self, owner: Uuid) -> io::Result<()> {
        self.validate_for(owner, crate::staging_active())
    }

    fn validate_for(&self, owner: Uuid, staging: bool) -> io::Result<()> {
        if staging && (!self.artifacts.is_empty() || !self.leases.is_empty()) {
            return Err(invalid("Staging refuses nonempty native artwork or desktop lease records."));
        }
        if self.version != VERSION || self.owner != owner || owner.is_nil() || self.leases.len() > MAX_TARGETS {
            return Err(invalid("Invalid artwork ledger authority."));
        }
        let mut targets = HashSet::new();
        for lease in &self.leases {
            let target = &lease.target;
            if !target.valid()
                || !targets.insert(target)
                || lease.latest.is_nil()
                || lease.pending.as_ref().is_some_and(|pending| pending.token != lease.latest)
                || lease.files().any(|path| !self.artifacts.contains_key(path))
            {
                return Err(invalid("Invalid artwork lease."));
            }
        }
        Ok(())
    }

    /// Persist before any OS call. A tracked desired path and its confirmed
    /// predecessor remain possible uses until affirmative matching readback.
    pub(super) fn begin(
        &mut self,
        target: LeaseTarget,
        token: Uuid,
        artifact: Option<String>,
        expected: Option<String>,
    ) -> bool {
        if token.is_nil() || !target.valid() || artifact.as_ref().is_some_and(|path| expected.as_ref() != Some(path)) {
            return false;
        }
        let pending = PendingLease { token, artifact, expected };
        if let Some(lease) = self.leases.iter_mut().find(|lease| lease.target == target) {
            if lease.latest == token {
                return lease.pending.as_ref() == Some(&pending);
            }
            if let Some(previous) = lease.pending.take().and_then(|previous| previous.artifact) {
                lease.uncertain.insert(previous);
            }
            lease.latest = token;
            lease.pending = Some(pending);
        } else {
            if self.leases.len() >= MAX_TARGETS {
                return false;
            }
            self.leases.push(Lease {
                target,
                confirmed: None,
                uncertain: BTreeSet::new(),
                pending: Some(pending),
                latest: token,
            });
        }
        true
    }

    /// Caller supplies an independently observed exact path for this physical
    /// display/Space and the same generation. Fallback `*` cannot establish
    /// a particular Space, so it never proves a release.
    pub(super) fn confirm(&mut self, target: &LeaseTarget, token: Uuid, observed: &str) -> bool {
        if !names_desktop(&target.space) {
            return false;
        }
        self.confirm_observed(target, token, observed)
    }

    fn confirm_observed(&mut self, target: &LeaseTarget, token: Uuid, observed: &str) -> bool {
        let Some(lease) = self.leases.iter_mut().find(|lease| &lease.target == target) else {
            return false;
        };
        if lease
            .pending
            .as_ref()
            .is_none_or(|pending| pending.token != token || pending.expected.as_deref() != Some(observed))
        {
            return false;
        }
        lease.confirmed = lease.pending.take().and_then(|pending| pending.artifact);
        lease.uncertain.clear();
        true
    }

    /// Lets go of desktops that show somebody else's picture or do not exist any more.
    pub(super) fn settle(&mut self, over: impl Fn(&LeaseTarget) -> bool) -> bool {
        let before = self.leases.len();
        self.leases.retain(|lease| !over(&lease.target));
        self.leases.len() != before
    }

    pub(super) fn leased(&self, path: &str) -> bool {
        self.leases.iter().any(|lease| lease.files().any(|file| file == path))
    }

    #[cfg(test)]
    pub(super) fn pending(&self) -> Vec<(LeaseTarget, PendingLease)> {
        self.leases.iter().filter_map(|lease| Some((lease.target.clone(), lease.pending.clone()?))).collect()
    }

    /// Desktops that may show one of these files, and what was sent to them last.
    fn held(&self) -> Vec<(LeaseTarget, Option<PendingLease>)> {
        self.leases
            .iter()
            .filter(|lease| lease.confirmed.is_some() || lease.pending.is_some() || !lease.uncertain.is_empty())
            .map(|lease| (lease.target.clone(), lease.pending.clone()))
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct Marker {
    version: u8,
    owner: Uuid,
}

#[cfg(test)]
thread_local! {
    static WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn write_count() -> usize {
    WRITES.get()
}

fn save(control: &ControlLock, ledger: &Ledger) -> io::Result<()> {
    ledger.validate(ledger.owner)?;
    #[cfg(test)]
    WRITES.set(WRITES.get() + 1);
    control.commit_artifact_ledger(ledger).map_err(|error| error.cause)
}

/// Reads the ledger of the last run. There is none yet at the first start.
fn opened(control: &ControlLock, owner: Uuid) -> io::Result<bool> {
    let marker = control.artifact_ledger_marker::<Marker>()?;
    if marker.as_ref().is_some_and(|marker| marker.owner != owner || marker.version != VERSION) {
        return Err(invalid("Invalid artwork ledger marker."));
    }
    let Some(mut ledger) = control.artifact_ledger::<Ledger>()? else {
        return if marker.is_some() { Err(invalid("The artwork lease ledger is missing.")) } else { Ok(false) };
    };
    if ledger.leases.iter().any(|lease| lease.target.retired.is_some()) {
        // Refuse ambiguous data; only drop the exact retired target, never its media.
        for lease in &ledger.leases {
            let target = &lease.target;
            if let Some(old) = &target.retired
                && (target.mode != Mode::Screen
                    || !target.space.is_empty()
                    || old.display_number == 0
                    || old.display_number != target.display_id
                    || old.physical_display.is_empty()
                    || old.physical_display != target.display_uuid)
            {
                return Err(invalid("Invalid retired desktop lease."));
            }
        }
        ledger.validate(owner)?;
        // Rewrite only the obsolete rows. Unknown fields in unrelated test-build records must survive.
        let mut raw = control.artifact_ledger::<serde_json::Value>()?.ok_or_else(|| invalid("Missing ledger."))?;
        if Ledger::deserialize(&raw).map_err(io::Error::other)? != ledger {
            return Err(invalid("Artwork ledger changed during migration."));
        }
        let rows = raw["leases"].as_array_mut().ok_or_else(|| invalid("Invalid artwork lease collection."))?;
        retain_current_rows(rows);
        ledger.leases.retain(|lease| lease.target.retired.is_none());
        ledger.validate(owner)?;
        control.commit_artifact_ledger(&raw).map_err(|error| error.cause)?;
    } else {
        ledger.validate(owner)?;
    }
    if marker.is_none() {
        control.commit_artifact_ledger_marker(&Marker { version: VERSION, owner }).map_err(|error| error.cause)?;
    }
    Ok(true)
}

/// With `repair` a damaged ledger is put aside. The new one knows as little about the library as after 2.3.0, so every
/// file stays until the desktops have told what they show. A ledger that cannot be read now may be fine.
pub(crate) fn initialize(control: &ControlLock, library: &Library, owner: Uuid, repair: bool) -> io::Result<()> {
    let found = opened(control, owner);
    if matches!(found, Ok(true)) {
        return Ok(());
    }
    if control.privacy_journal::<serde_json::Value>()?.is_some() {
        return Err(invalid("Privacy transaction has missing artwork lease authority."));
    }
    if let Err(error) = found {
        if !repair || error.raw_os_error().is_some() {
            return Err(error);
        }
        let copy = control.set_artifact_ledger_aside()?;
        tracing::warn!(%error, ?copy, "the record of the pictures in use is damaged, a new one begins");
    }
    save(control, &Ledger::new(owner, library))?;
    control.commit_artifact_ledger_marker(&Marker { version: VERSION, owner }).map_err(|error| error.cause)
}
#[cfg(test)]
pub(crate) fn verify_initialized(control: &ControlLock, owner: Uuid) -> io::Result<()> {
    load(control, owner).map(|_| ())
}

fn load(control: &ControlLock, owner: Uuid) -> io::Result<Ledger> {
    let marker = control.artifact_ledger_marker::<Marker>()?.ok_or_else(|| invalid("Artwork lease marker missing."))?;
    if marker.owner != owner || marker.version != VERSION {
        return Err(invalid("Invalid artwork lease marker."));
    }
    let ledger = control.artifact_ledger::<Ledger>()?.ok_or_else(|| invalid("Artwork lease ledger missing."))?;
    ledger.validate(owner)?;
    Ok(ledger)
}

struct CachedLedger {
    stamps: [crate::control::DocumentStamp; 2],
    ledger: Arc<Ledger>,
}

#[derive(Clone)]
pub(super) struct Store {
    cache: Arc<std::sync::Mutex<Option<CachedLedger>>>,
    control: Arc<ControlLock>,
    paths: Paths,
    owner: Uuid,
}

impl Store {
    pub(super) fn new(control: Arc<ControlLock>, paths: &Paths, owner: Uuid) -> Self {
        Self { control, paths: paths.clone(), owner, cache: Arc::default() }
    }

    fn snapshot(&self) -> io::Result<Arc<Ledger>> {
        let stamps = self.control.artifact_stamps()?;
        let mut cache = self.cache.lock().map_err(|_| invalid("Artwork cache is unavailable."))?;
        if let Some(prior) = cache.as_ref()
            && prior.stamps == stamps
        {
            return Ok(Arc::clone(&prior.ledger));
        }
        let ledger = Arc::new(load(&self.control, self.owner)?);
        if self.control.artifact_stamps()? != stamps {
            return Err(invalid("Artwork files changed while being read."));
        }
        *cache = Some(CachedLedger { stamps, ledger: Arc::clone(&ledger) });
        Ok(ledger)
    }

    pub(super) fn load_swap<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        require_native_artifact(crate::staging_active())?;
        self.control.verify()?;
        let path = self.paths.swap_state_file();
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let stamp = proof(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&path)?;
        if file.metadata()?.mode() & 0o777 != 0o600 || stamp.length > MAX_LEDGER_BYTES as u64 {
            return Err(invalid("Invalid desktop original manifest."));
        }
        let mut bytes = Vec::new();
        file.take(MAX_LEDGER_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_LEDGER_BYTES || proof(&path)? != stamp {
            return Err(invalid("Desktop original manifest changed."));
        }
        self.control.verify()?;
        serde_json::from_slice(&bytes).map(Some).map_err(io::Error::other)
    }

    /// Puts originals nobody can read aside, so that they do not hold up the desktop. A file that was not read at all
    /// may be fine and stays.
    pub(super) fn set_swap_aside(&self, error: Option<&io::Error>) -> io::Result<PathBuf> {
        require_native_artifact(crate::staging_active())?;
        if let Some(code) = error.and_then(io::Error::raw_os_error) {
            return Err(io::Error::from_raw_os_error(code));
        }
        self.control.verify()?;
        let copy = crate::store::damaged_backup(&self.paths.swap_state_file())?;
        sync_directory(self.control.root())?;
        Ok(copy)
    }

    pub(super) fn save_swap<T: Serialize>(&self, value: &T) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        self.control.verify()?;
        let path = self.paths.swap_state_file();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.mode() & 0o777 == 0o600 => {
                proof(&path)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(invalid("Desktop original manifest is not an owned file.")),
        }
        if serde_json::to_vec(value).map_err(io::Error::other)?.len() > MAX_LEDGER_BYTES {
            return Err(invalid("Desktop original manifest exceeds its limit."));
        }
        #[cfg(test)]
        WRITES.set(WRITES.get() + 1);
        self.control.commit(&path, value).map_err(|error| error.cause)
    }

    pub(super) fn clear_swap(&self) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        self.control.verify()?;
        let path = self.paths.swap_state_file();
        let directory = owned_directory(self.control.root())?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.mode() & 0o777 == 0o600 => {
                proof(&path)?;
                if unsafe { libc::unlinkat(directory.as_raw_fd(), c"swap-state.json".as_ptr(), 0) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(invalid("Desktop original manifest is not an owned file.")),
        }
        directory.sync_all()?;
        self.control.verify()
    }

    pub(super) fn record(
        &self,
        item: &Item,
        visibility: Visibility,
        path: &Path,
        stage: Option<&Path>,
        direct: bool,
    ) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let current = self.snapshot()?;
        if let Some((path, value)) = self.new_record(&current, item, visibility, path, (stage, direct))? {
            let mut next = current.as_ref().clone();
            next.artifacts.insert(path, value);
            save(&self.control, &next)?;
        }
        Ok(())
    }

    fn new_record(
        &self,
        ledger: &Ledger,
        item: &Item,
        visibility: Visibility,
        path: &Path,
        placement: (Option<&Path>, bool),
    ) -> io::Result<Option<(String, Artifact)>> {
        require_native_artifact(crate::staging_active())?;
        let (stage, direct) = placement;
        let path_text = path.to_str().ok_or_else(|| invalid("Artwork path is not representable."))?.to_owned();
        let existing = ledger.artifacts.get(&path_text);
        let actual = stage.unwrap_or(path);
        if stage.is_some()
            && actual.parent() != Some(self.paths.owned_cache_dir(DirKind::Stills, Visibility::Private)?.as_path())
        {
            return Err(invalid("Still staging path changed."));
        }
        let record = Artifact {
            item: item.id,
            revision: item.media_revision,
            kind: if direct { Kind::Media } else { Kind::Still },
            private: visibility == Visibility::Private,
            media_root: if direct { self.paths.media_root().cloned() } else { None },
            proof: proof(actual)?,
            retired: false,
            legacy_uncertain: existing.map_or_else(
                || {
                    stage.is_none()
                        && if direct {
                            ledger.legacy_direct.get(&item.id) == Some(&path_text)
                        } else {
                            ledger.legacy_ids.contains(&item.id)
                        }
                },
                |prior| prior.legacy_uncertain,
            ),
        };
        record.owned_path(&self.paths, path)?;
        if direct && self.paths.managed_item_path(item, visibility)? != path {
            return Err(invalid("Direct desktop image path changed."));
        }
        // The name can have got another file: it was missing and was drawn again, or the library came from a backup.
        Ok((existing != Some(&record)).then_some((path_text, record)))
    }

    pub(super) fn begin(
        &self,
        target: LeaseTarget,
        token: Uuid,
        artifact: Option<String>,
        expected: Option<String>,
    ) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        self.begin_in(&mut ledger, target, token, artifact, expected)
    }

    fn begin_in(
        &self,
        ledger: &mut Ledger,
        target: LeaseTarget,
        token: Uuid,
        artifact: Option<String>,
        expected: Option<String>,
    ) -> io::Result<()> {
        if let Some(path) = &artifact {
            let record =
                ledger.artifacts.get(path).ok_or_else(|| invalid("Desktop artwork has no durable identity."))?;
            let path = Path::new(path);
            record.owned_path(&self.paths, path)?;
            if proof(path)? != record.proof || record.retired || record.private {
                return Err(invalid("Desktop artwork changed before handoff."));
            }
        }
        if !ledger.begin(target, token, artifact, expected) {
            return Err(invalid("Cannot record desktop lease."));
        }
        save(&self.control, ledger)
    }

    pub(super) fn confirm(&self, target: &LeaseTarget, token: Uuid, observed: &str) -> io::Result<bool> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        if !ledger.confirm(target, token, observed) {
            return Ok(false);
        }
        save(&self.control, &ledger)?;
        Ok(true)
    }

    pub(super) fn confirmed(&self, target: &LeaseTarget, path: &str) -> bool {
        self.snapshot().is_ok_and(|ledger| {
            ledger.leases.iter().any(|lease| {
                &lease.target == target && lease.confirmed.as_deref() == Some(path) && lease.pending.is_none()
            })
        })
    }

    pub(super) fn held(&self) -> io::Result<Vec<(LeaseTarget, Option<PendingLease>)>> {
        Ok(self.snapshot()?.held())
    }

    pub(super) fn settle(&self, over: impl Fn(&LeaseTarget) -> bool) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        if ledger.settle(over) { save(&self.control, &ledger) } else { Ok(()) }
    }

    /// Whether the file belongs to the library, also in a folder it was moved out of.
    pub(super) fn knows(&self, path: &str) -> bool {
        self.snapshot().is_ok_and(|ledger| ledger.artifacts.contains_key(path))
    }

    pub(super) fn private_targets(&self) -> io::Result<Vec<LeaseTarget>> {
        let ledger = self.snapshot()?;
        let private = |path: &String| ledger.artifacts.get(path).is_some_and(|record| record.private);
        Ok(ledger.leases.iter().filter(|lease| lease.files().any(private)).map(|lease| lease.target.clone()).collect())
    }

    pub(super) fn safe_target_already_requested(&self, target: &LeaseTarget) -> bool {
        self.snapshot().is_ok_and(|ledger| {
            ledger.leases.iter().any(|lease| {
                if lease.target.mode != target.mode
                    || lease.target.display_id != target.display_id
                    || lease.target.space != target.space
                    || crate::model::scoped_assignment::DisplayKey::parse(&lease.target.display_uuid)
                        .zip(crate::model::scoped_assignment::DisplayKey::parse(&target.display_uuid))
                        .is_none_or(|(a, b)| a != b)
                {
                    return false;
                }
                let private = |path: &String| ledger.artifacts.get(path).is_some_and(|record| record.private);
                let candidate =
                    lease.pending.as_ref().map_or(lease.confirmed.as_ref(), |pending| pending.artifact.as_ref());
                !candidate.is_some_and(private)
            })
        })
    }

    pub(super) fn clear_known_legacy(&self, ids: &[ItemId], observed: &HashSet<String>) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        let visible = |path: &str| {
            observed.contains(path)
                || Path::new(path)
                    .canonicalize()
                    .ok()
                    .and_then(|path| path.to_str().map(str::to_owned))
                    .is_some_and(|path| observed.contains(&path))
        };
        let mut changed = false;
        // A complete exact readback can settle a known legacy pathname, but
        // never an opaque unknown cache or a superseded/unconfirmed command.
        for id in ids {
            if ledger.legacy_direct.get(id).is_some_and(|path| !visible(path) && !ledger.leased(path)) {
                ledger.legacy_direct.remove(id);
                changed = true;
            }
        }
        let releasable: Vec<_> = ledger
            .artifacts
            .iter()
            .filter(|(path, record)| {
                ids.contains(&record.item) && record.legacy_uncertain && !visible(path) && !ledger.leased(path)
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in releasable {
            if let Some(record) = ledger.artifacts.get_mut(&path) {
                record.legacy_uncertain = false;
                changed = true;
            }
        }
        if changed {
            save(&self.control, &ledger)?;
        }
        Ok(())
    }

    /// Wallpapers whose replaced file stays only because a release without a ledger may have put it on a desktop.
    pub(super) fn waiting(&self) -> Vec<ItemId> {
        self.snapshot().map_or_else(
            |_| Vec::new(),
            |ledger| {
                let waits = |record: &&Artifact| record.retired && record.legacy_uncertain;
                ledger.artifacts.values().filter(waits).map(|record| record.item).collect()
            },
        )
    }

    /// Lets go of the files of these wallpapers on some desktops.
    pub(super) fn release(&self, ids: &[ItemId], over: impl Fn(&LeaseTarget) -> bool) -> io::Result<()> {
        let ledger = self.snapshot()?;
        let theirs = |path: &String| ledger.artifacts.get(path).is_some_and(|record| ids.contains(&record.item));
        let held = ledger.leases.iter().filter(|lease| lease.files().any(theirs));
        let free: Vec<_> = held.map(|lease| &lease.target).filter(|target| over(target)).collect();
        self.settle(|target| free.contains(&target))
    }

    /// The wallpapers have left the library. Their files go with the next sweep, but one that a desktop may still show
    /// waits until it shows something else. `pictures` are the files macOS was given as they are.
    pub(super) fn dismiss(&self, ids: &[ItemId], pictures: &[(&Item, Visibility)]) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        for record in ledger.artifacts.values_mut().filter(|record| ids.contains(&record.item)) {
            record.retired = true;
        }
        for &(item, visibility) in pictures {
            let path = self.paths.managed_item_path(item, visibility)?;
            let (path, record) = retired(&ledger, &self.paths, item.id, item.media_revision, visibility, &path)?;
            ledger.artifacts.insert(path, record);
        }
        save(&self.control, &ledger)
    }

    /// Deletes the pictures of 2.3.0 that no desktop shows.
    pub(super) fn sweep_old(&self, shown: &HashSet<String>) -> io::Result<()> {
        let ledger = self.snapshot()?;
        for (path, _) in self.old_stills(&ledger, &Library::default(), &[], Some(shown))? {
            remove_old_still(&path)?;
        }
        Ok(())
    }

    pub(super) fn is_neutral(&self, path: &str) -> bool {
        self.paths
            .owned_cache_dir(DirKind::Stills, Visibility::Public)
            .is_ok_and(|directory| directory.join("privacy-hold.png") == Path::new(path))
            && neutral_valid(Path::new(path))
    }

    pub(super) fn sweep(&self, keep: &HashSet<String>) -> io::Result<()> {
        let mut ledger = self.snapshot()?.as_ref().clone();
        let candidates: Vec<_> = ledger
            .artifacts
            .iter()
            .filter(|(path, record)| {
                !record.legacy_uncertain
                    && !ledger.leased(path)
                    && !keep.contains(*path)
                    && (record.kind == Kind::Still || record.retired)
            })
            .map(|(path, record)| (path.clone(), record.clone()))
            .collect();
        let mut changed = false;
        for (path, record) in candidates {
            match remove_verified(&self.paths, &path, &record) {
                Ok(()) => {
                    ledger.artifacts.remove(&path);
                    changed = true;
                }
                Err(error) => tracing::warn!(%error,"retaining unresolved artwork retirement"),
            }
        }
        if changed {
            save(&self.control, &ledger)?;
        }
        Ok(())
    }

    /// `shown` are the files the desktops have now, if that is known for all of them.
    pub(super) fn prepare_privacy(&self, ids: &[ItemId], shown: Option<&HashSet<String>>) -> io::Result<()> {
        let mut ledger = self.snapshot()?.as_ref().clone();
        if ids.iter().any(|id| ledger.legacy_direct.contains_key(id))
            || ledger
                .artifacts
                .iter()
                .any(|(path, record)| ids.contains(&record.item) && (record.legacy_uncertain || ledger.leased(path)))
        {
            return Err(busy());
        }
        // An older release may have left an extra exact UUID or versioned
        // media file. It cannot be made private by only moving today's path.
        // Never delete an untracked historical revision by guessing.
        let library = self.control.transaction_manifest()?;
        let old = if ids.iter().any(|id| ledger.legacy_ids.contains(id)) {
            self.old_stills(&ledger, &library, ids, shown)?
        } else {
            Vec::new()
        };
        let current: HashSet<_> = library
            .items
            .iter()
            .filter(|item| ids.contains(&item.id) && !item.is_external())
            // A file that is gone must not keep the others where they are.
            .map(|item| self.paths.managed_item_location(item, library.visibility(item)))
            .collect::<io::Result<_>>()?;
        for visibility in [Visibility::Public, Visibility::Private] {
            for entry in fs::read_dir(self.paths.owned_media_dir(visibility)?)? {
                let path = entry?.path();
                let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
                    continue;
                };
                let owner = stem.split_once("--").map_or_else(
                    || Uuid::parse_str(stem).ok(),
                    |(id, revision)| {
                        Uuid::parse_str(revision)
                            .ok()
                            .filter(|revision| !revision.is_nil())
                            .and_then(|_| Uuid::parse_str(id).ok())
                    },
                );
                if owner.is_some_and(|id| ids.contains(&id))
                    && !current.contains(&path)
                    && !ledger.artifacts.get(path.to_str().unwrap_or_default()).is_some_and(|record| {
                        Some(record.item) == owner && record.kind == Kind::Media && record.retired
                    })
                {
                    return Err(busy());
                }
            }
        }
        let candidates: Vec<_> = ledger
            .artifacts
            .iter()
            .filter(|(_, record)| ids.contains(&record.item) && (record.kind == Kind::Still || record.retired))
            .map(|(path, record)| (path.clone(), record.clone()))
            .collect();
        // Check every candidate before deleting anything. Never guess a path
        // from the item UUID or remove a replaced cache file.
        for (path, record) in &candidates {
            verify_removal(&self.paths, path, record)?;
        }
        for (path, record) in &candidates {
            remove_verified(&self.paths, path, record)?;
            ledger.artifacts.remove(path);
        }
        if !candidates.is_empty() {
            save(&self.control, &ledger)?;
        }
        for (path, leaving) in old {
            if let Err(error) = remove_old_still(&path) {
                tracing::warn!(%error, "cannot remove an old desktop picture");
                if leaving {
                    return Err(busy());
                }
            }
        }
        Ok(())
    }

    /// The pictures of 2.3.0 that no desktop shows, and whether one of these wallpapers is on them.
    fn old_stills(
        &self,
        ledger: &Ledger,
        library: &Library,
        ids: &[ItemId],
        shown: Option<&HashSet<String>>,
    ) -> io::Result<Vec<(PathBuf, bool)>> {
        let leaving: HashSet<_> = library
            .items
            .iter()
            .filter(|item| ids.contains(&item.id) && !item.is_external())
            .flat_map(|item| old_still_names(item, library))
            .collect();
        let mut old = Vec::new();
        for visibility in [Visibility::Public, Visibility::Private] {
            for entry in fs::read_dir(self.paths.owned_cache_dir(DirKind::Stills, visibility)?)? {
                let entry = entry?;
                let path = entry.path();
                let (Ok(name), Some(text)) = (entry.file_name().into_string(), path.to_str()) else { continue };
                if !old_stills::is_still(&name) || ledger.artifacts.contains_key(text) {
                    continue;
                }
                let leaving = leaving.contains(&name);
                match old_stills::fate(shown.map(|shown| shown.contains(text)), leaving) {
                    Fate::Remove => old.push((path, leaving)),
                    Fate::Wait => return Err(busy()),
                    Fate::LeaveAlone => {}
                }
            }
        }
        Ok(old)
    }
}

/// Every name 2.3.0 can have given to a picture of this wallpaper: at the moment chosen for the desktop, at the one
/// chosen for the lock screen, and a page as it was drawn or as its author shows it.
fn old_still_names(item: &Item, library: &Library) -> Vec<String> {
    let modified = fs::metadata(&item.path).map_or(0, |metadata| metadata.mtime());
    let source = if item.properties.is_empty() {
        item.path.clone()
    } else {
        format!("{}\n{}", item.path, serde_json::to_string(&item.properties).unwrap_or_default())
    };
    let lock = library.placement.lock.iter().filter(|lock| lock.item == item.id).map(|lock| f64::from(lock.time));
    [f64::from(item.still_time), 0.0, still::PAGE_COVER_TIME]
        .into_iter()
        .chain(lock)
        .map(|time| format!("{}.png", still::cache_key(&source, modified, time)))
        .collect()
}

fn verify_removal(paths: &Paths, path: &str, record: &Artifact) -> io::Result<bool> {
    let path = Path::new(path);
    record.owned_path(paths, path)?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        // A picture this app has drawn is known by its name.
        Ok(_) if proof(path)? == record.proof || record.kind == Kind::Still => Ok(true),
        Ok(_) => Err(invalid("Retired artwork identity changed; preserving the file.")),
        Err(error) => Err(error),
    }
}

fn neutral_valid(path: &Path) -> bool {
    let Ok(before) = proof(path) else {
        return false;
    };
    let expected = super::stills::PRIVACY_HOLD_PNG;
    if before.length != expected.len() as u64 {
        return false;
    }
    let Ok(file) =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK).open(path)
    else {
        return false;
    };
    let mut bytes = Vec::new();
    file.take(expected.len() as u64 + 1).read_to_end(&mut bytes).is_ok()
        && bytes == expected
        && proof(path).ok() == Some(before)
}

fn owned_directory(path: &Path) -> io::Result<std::fs::File> {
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
        return Err(invalid("Artwork directory identity changed."));
    }
    Ok(dir)
}

pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
    owned_directory(path)?.sync_all()
}

fn remove_verified(paths: &Paths, path: &str, record: &Artifact) -> io::Result<()> {
    // Refuse the staging capability before even opening a parent from a
    // serialized retired record, not only before unlinking its leaf.
    require_native_artifact(crate::staging_active())?;
    let parent = Path::new(path).parent().ok_or_else(|| invalid("Artifact directory missing."))?;
    let directory = owned_directory(parent)?;
    if verify_removal(paths, path, record)? {
        remove_leaf(&directory, Path::new(path))?;
    }
    // Even a previously missing leaf needs durable directory settlement before
    // forgetting attribution; a crash must not resurrect public artwork.
    directory.sync_all()
}

fn remove_old_still(path: &Path) -> io::Result<()> {
    require_native_artifact(crate::staging_active())?;
    let directory = owned_directory(path.parent().ok_or_else(|| invalid("Artifact directory missing."))?)?;
    proof(path)?;
    remove_leaf(&directory, path)?;
    directory.sync_all()
}

fn remove_leaf(directory: &fs::File, path: &Path) -> io::Result<()> {
    let leaf = path.file_name().ok_or_else(|| invalid("Artifact leaf missing."))?;
    let leaf = std::ffi::CString::new(leaf.as_bytes()).map_err(io::Error::other)?;
    // Anchor deletion to the verified opened parent; never follow a
    // replaced directory. Same-UID concurrent leaf tampering is not a sandbox.
    if unsafe { libc::unlinkat(directory.as_raw_fd(), leaf.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What is written down about a file that is no longer the one of its wallpaper.
fn retired(
    ledger: &Ledger,
    paths: &Paths,
    item: ItemId,
    revision: Option<Uuid>,
    visibility: Visibility,
    path: &Path,
) -> io::Result<(String, Artifact)> {
    let text = path.to_str().ok_or_else(|| invalid("Retired media path is not representable."))?.to_owned();
    // A journal can name a picture the ledger has never seen, while 2.3.0 may have given it to a desktop.
    let unknown = || ledger.legacy_direct.contains_key(&item) && still::accepts(&text);
    let record = Artifact {
        item,
        revision,
        kind: Kind::Media,
        private: visibility == Visibility::Private,
        media_root: paths.media_root().cloned(),
        proof: proof(path)?,
        retired: true,
        legacy_uncertain: ledger.artifacts.get(&text).map_or_else(unknown, |before| before.legacy_uncertain),
    };
    record.owned_path(paths, path)?;
    Ok((text, record))
}

/// Conversion authority has already committed the new manifest. Transfer the
/// exact losing source into durable retirement before clearing its journal.
/// If no lease/legacy ambiguity exists, delete immediately; otherwise keep it.
pub(crate) fn retire_media(
    control: &ControlLock,
    paths: &Paths,
    owner: Uuid,
    id: ItemId,
    revision: Option<Uuid>,
    visibility: Visibility,
    path: &Path,
) -> io::Result<()> {
    require_native_artifact(crate::staging_active())?;
    let mut ledger = load(control, owner)?;
    let (path, record) = retired(&ledger, paths, id, revision, visibility, path)?;
    ledger.artifacts.insert(path.clone(), record.clone());
    save(control, &ledger)?;
    if !record.legacy_uncertain && !ledger.leased(&path) {
        if let Err(error) = remove_verified(paths, &path, &record) {
            tracing::warn!(%error,"retaining verified retirement for later cleanup");
            return Ok(());
        }
        ledger.artifacts.remove(&path);
        save(control, &ledger)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "artifact_stress.rs"]
mod artifact_stress;

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Arc<ControlLock>, Paths, Uuid) {
        let temp = tempfile::tempdir().expect("fixture");
        let requested = Paths::at(temp.path().join("control"));
        let control = Arc::new(ControlLock::acquire(requested.control_dir()).expect("owner"));
        let startup = control.bootstrap(&requested).expect("ledger initialized");
        (temp, control, startup.paths, startup.owner)
    }

    fn media(paths: &Paths) -> Item {
        let id = Uuid::new_v4();
        let path = paths.wallpapers_dir().join(format!("{id}.png"));
        fs::write(&path, b"owned media fixture").unwrap();
        serde_json::from_value(
            serde_json::json!({"id":id,"kind":"image","path":path,"title":"fixture","added_at":"1970-01-01T00:00:00Z"}),
        )
        .unwrap()
    }

    fn target() -> LeaseTarget {
        LeaseTarget {
            retired: None,
            mode: Mode::PerSpace,
            display_id: 12,
            display_uuid: "physical-display-a".into(),
            space: "space-1".into(),
        }
    }

    /// Gives macOS the picture of a wallpaper as it is.
    fn show(store: &Store, item: &Item) -> Uuid {
        let token = Uuid::new_v4();
        store.record(item, Visibility::Public, Path::new(&item.path), None, true).unwrap();
        store.begin(target(), token, Some(item.path.clone()), Some(item.path.clone())).unwrap();
        token
    }

    /// The desktop has a picture of the user again.
    fn leave(store: &Store) {
        let token = Uuid::new_v4();
        store.begin(target(), token, None, Some("/own.jpg".into())).unwrap();
        assert!(store.confirm(&target(), token, "/own.jpg").unwrap());
    }

    /// The same file with other numbers, as after a restart, on another Mac or from a backup.
    fn restore_from_backup(path: &Path) {
        let (bytes, modified) = (fs::read(path).unwrap(), fs::metadata(path).unwrap().modified().unwrap());
        let copy = path.with_extension("copy");
        fs::write(&copy, bytes).unwrap();
        fs::File::options().write(true).open(&copy).unwrap().set_modified(modified).unwrap();
        let before = fs::metadata(path).unwrap().ino();
        fs::rename(&copy, path).unwrap();
        assert_ne!(fs::metadata(path).unwrap().ino(), before);
    }

    fn drawn(store: &Store, paths: &Paths, item: &Item, name: &str) -> PathBuf {
        let path = paths.stills_dir().join(format!("{}.png", name.repeat(64)));
        fs::write(&path, b"a still").unwrap();
        store.record(item, Visibility::Public, &path, None, false).unwrap();
        path
    }

    #[test]
    fn opening_prerelease_profile_drops_only_the_obsolete_lease() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        let store = Store::new(Arc::clone(&control), &paths, owner);
        show(&store, &item);
        let mut original = control.artifact_ledger::<serde_json::Value>().unwrap().unwrap();
        original["leases"][0]["other_build_metadata"] = "untouched".into();
        original["other_schema_note"] = serde_json::json!({"retained":true});
        let mut mixed = original.clone();
        let mut old = original["leases"][0].clone();
        old["target"]["mode"] = "screen".into();
        old["target"]["space"] = "".into();
        old["target"]["default_authority"] =
            serde_json::json!({"physical_display":"physical-display-a","display_number":12});
        let mut later = old.clone();
        old["target"]["default_authority"]["boot"] = "previous-session".into();
        later["target"]["default_authority"]["boot"] = "next-session".into();
        mixed["leases"].as_array_mut().unwrap().extend([old, later]);
        control.commit_artifact_ledger(&mixed).unwrap();
        let abandoned = control.root().join("default-screen-static.json");
        fs::write(&abandoned, b"opaque old file").unwrap();
        for _ in 0..2 {
            control.bootstrap(&paths).unwrap();
            assert_eq!(control.artifact_ledger::<serde_json::Value>().unwrap().unwrap(), original);
            assert_eq!(fs::read(&abandoned).unwrap(), b"opaque old file");
            assert_eq!(fs::read(&item.path).unwrap(), b"owned media fixture");
        }
    }

    #[test]
    fn unreadable_original_pictures_are_kept_aside_and_do_not_hold_up_the_desktop() {
        use std::os::unix::fs::PermissionsExt;
        let (_temp, control, paths, owner) = fixture();
        let store = Store::new(Arc::clone(&control), &paths, owner);
        fs::write(paths.swap_state_file(), b"{bad").unwrap();
        fs::set_permissions(paths.swap_state_file(), fs::Permissions::from_mode(0o600)).unwrap();
        let error = store.load_swap::<serde_json::Value>().unwrap_err();
        assert!(store.set_swap_aside(Some(&io::Error::from_raw_os_error(libc::EIO))).is_err());
        assert!(paths.swap_state_file().is_file());
        assert_eq!(fs::read(store.set_swap_aside(Some(&error)).unwrap()).unwrap(), b"{bad");
        assert!(store.load_swap::<serde_json::Value>().unwrap().is_none());
        store.save_swap(&serde_json::json!({"fixture": true})).unwrap();
    }

    #[test]
    fn staging_ledger_rejects_all_native_artifacts_and_leases_before_any_owned_path_access() {
        let owner = Uuid::new_v4();
        let mut ledger = Ledger::new(owner, &Library::default());
        assert!(ledger.validate_for(owner, true).is_ok());
        assert!(require_native_artifact(true).is_err());
        assert!(require_native_artifact(false).is_ok());
        let item = Uuid::new_v4();
        let revision = Uuid::new_v4();
        let path = format!("/synthetic-outside-fixture/Wallpapers/{item}--{revision}.png");
        ledger.artifacts.insert(
            path.clone(),
            Artifact {
                item,
                revision: Some(revision),
                kind: Kind::Media,
                private: false,
                media_root: Some(MediaRoot {
                    path: "/synthetic-outside-fixture".into(),
                    owner: Uuid::new_v4(),
                    generation: Uuid::new_v4(),
                }),
                proof: FileProof { length: 3, modified: 4, nanos: 5 },
                retired: true,
                legacy_uncertain: false,
            },
        );
        // The ordinary shape is valid; staging's explicit policy, rather than
        // a guessed path or inode, rejects the entire native authority.
        assert!(ledger.validate_for(owner, false).is_ok());
        assert!(ledger.validate_for(owner, true).is_err());
        assert!(ledger.artifacts.contains_key(&path));
        ledger.artifacts.clear();
        // Even a pending setter with no owned artifact is forbidden.
        assert!(ledger.begin(target(), Uuid::new_v4(), None, Some("/synthetic-foreign.png".into())));
        assert!(ledger.validate_for(owner, false).is_ok());
        assert!(ledger.validate_for(owner, true).is_err());
        assert_eq!(ledger.leases.len(), 1);
    }

    #[test]
    fn opaque_space_never_authorizes_perspace_setter_or_lease_release() {
        let mut ledger = Ledger::new(Uuid::new_v4(), &Library::default());
        let opaque = LeaseTarget { space: "*".into(), ..target() };
        let generation = Uuid::new_v4();
        assert!(!ledger.begin(opaque.clone(), generation, Some("/owned.png".into()), Some("/owned.png".into())));
        assert!(!ledger.confirm(&opaque, generation, "/owned.png"));
        let screen = LeaseTarget { mode: Mode::Screen, ..opaque };
        assert!(ledger.begin(screen.clone(), generation, Some("/owned.png".into()), Some("/owned.png".into())));
        assert!(!ledger.confirm(&screen, generation, "/owned.png"));
        assert!(ledger.leased("/owned.png"));
    }

    #[test]
    fn the_first_desktop_has_a_lease_of_its_own() {
        let mut ledger = Ledger::new(Uuid::new_v4(), &Library::default());
        let first = LeaseTarget { space: String::new(), ..target() };
        let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(ledger.begin(first.clone(), one, Some("/first.png".into()), Some("/first.png".into())));
        assert!(ledger.begin(target(), two, Some("/second.png".into()), Some("/second.png".into())));
        assert!(!ledger.confirm(&target(), one, "/first.png"), "of the other desktop");
        assert!(ledger.confirm(&first, one, "/first.png"));
        assert!(ledger.settle(|target| *target == first));
        assert!(!ledger.leased("/first.png") && ledger.leased("/second.png"));
    }

    #[test]
    fn durable_retired_media_waits_for_exact_latest_handoff_across_reopen() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        let path = Path::new(&item.path);
        let store = Store::new(control.clone(), &paths, owner);
        let first = show(&store, &item);
        assert!(store.confirm(&target(), first, &item.path).unwrap());
        retire_media(&control, &paths, owner, item.id, None, Visibility::Public, path).unwrap();
        assert!(path.exists());
        let reopened = Store::new(control.clone(), &paths, owner);
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(path.exists());
        let next = Uuid::new_v4();
        reopened.begin(target(), next, None, Some("/foreign-safe.png".into())).unwrap();
        assert!(!reopened.confirm(&target(), first, "/foreign-safe.png").unwrap());
        assert!(!reopened.confirm(&target(), next, &item.path).unwrap());
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(path.exists());
        assert!(reopened.confirm(&target(), next, "/foreign-safe.png").unwrap());
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(!path.exists());
        assert!(!load(&control, owner).unwrap().artifacts.contains_key(&item.path));
    }

    #[test]
    fn exact_unleased_new_retirement_and_privacy_preflight_preserve_originals() {
        let (temp, control, paths, owner) = fixture();
        let active = media(&paths);
        let retired = media(&paths);
        let foreign = temp.path().join("foreign.png");
        fs::write(&foreign, b"foreign sentinel").unwrap();
        let mut library = Library::default();
        library.items.push(active.clone());
        control.commit(&paths.library_file(), &library).unwrap();
        retire_media(&control, &paths, owner, retired.id, None, Visibility::Public, Path::new(&retired.path)).unwrap();
        assert!(!Path::new(&retired.path).exists());
        let store = Store::new(control.clone(), &paths, owner);
        let first = show(&store, &active);
        assert_eq!(store.prepare_privacy(&[active.id], None).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(&active.path).unwrap(), b"owned media fixture");
        assert!(store.confirm(&target(), first, &active.path).unwrap());
        let next = Uuid::new_v4();
        store.begin(target(), next, None, Some("/foreign-safe.png".into())).unwrap();
        assert!(store.confirm(&target(), next, "/foreign-safe.png").unwrap());
        store.prepare_privacy(&[active.id], None).unwrap();
        assert_eq!(fs::read(&active.path).unwrap(), b"owned media fixture");
        assert_eq!(fs::read(foreign).unwrap(), b"foreign sentinel");
    }

    #[test]
    fn a_missing_file_never_holds_up_the_privacy_of_the_others() {
        let (_temp, control, paths, owner) = fixture();
        let (here, gone) = (media(&paths), media(&paths));
        fs::remove_file(&gone.path).unwrap();
        let library = Library { items: vec![here.clone(), gone.clone()], ..Library::default() };
        control.commit(&paths.library_file(), &library).unwrap();
        let store = Store::new(control, &paths, owner);
        store.prepare_privacy(&[here.id, gone.id], None).unwrap();
        show(&store, &here);
        assert_eq!(store.prepare_privacy(&[here.id, gone.id], None).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(Path::new(&here.path).exists() && !Path::new(&gone.path).exists());
    }

    /// A profile with wallpapers of a release that kept no ledger.
    fn upgraded(control: &ControlLock, paths: &Paths, owner: Uuid, items: &[&Item]) -> Library {
        let mut library = Library::default();
        library.items.extend(items.iter().map(|item| (*item).clone()));
        save(control, &Ledger::new(owner, &library)).unwrap();
        control.commit(&paths.library_file(), &library).unwrap();
        library
    }

    fn old_still(paths: &Paths, name: &str) -> PathBuf {
        let path = paths.stills_dir().join(name);
        fs::write(&path, b"picture of 2.3.0").unwrap();
        path
    }

    #[test]
    fn a_picture_left_by_an_older_release_never_blocks_other_wallpapers() {
        let (_temp, control, paths, owner) = fixture();
        let (first, second) = (media(&paths), media(&paths));
        let library = upgraded(&control, &paths, owner, &[&first, &second]);
        let store = Store::new(control.clone(), &paths, owner);
        store.clear_known_legacy(&[first.id, second.id], &HashSet::new()).unwrap();
        let picture = old_still(&paths, &old_still_names(&first, &library)[0]);
        let shown = HashSet::from([picture.to_string_lossy().into_owned()]);
        for known in [None, Some(&shown)] {
            store.prepare_privacy(&[second.id], known).unwrap();
            assert_eq!(store.prepare_privacy(&[first.id], known).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert!(picture.exists());
        }
        let foreign = old_still(&paths, "holiday.png");
        store.prepare_privacy(&[first.id], Some(&HashSet::new())).unwrap();
        assert!(!picture.exists() && foreign.exists());
        assert!(Path::new(&first.path).exists() && Path::new(&second.path).exists());
    }

    #[test]
    fn a_picture_nobody_can_name_lets_every_wallpaper_go() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        upgraded(&control, &paths, owner, &[&item]);
        let store = Store::new(control.clone(), &paths, owner);
        store.clear_known_legacy(&[item.id], &HashSet::new()).unwrap();
        let picture = old_still(&paths, &format!("{}.png", "a".repeat(64)));
        let shown = HashSet::from([picture.to_string_lossy().into_owned()]);
        store.prepare_privacy(&[item.id], Some(&shown)).unwrap();
        assert!(picture.exists(), "it is on a desktop");
        store.prepare_privacy(&[item.id], Some(&HashSet::new())).unwrap();
        assert!(!picture.exists());
    }

    #[test]
    fn unknown_revisions_of_a_wallpaper_are_never_guessed_away() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        upgraded(&control, &paths, owner, &[&item]);
        let store = Store::new(control.clone(), &paths, owner);
        store.clear_known_legacy(&[item.id], &HashSet::new()).unwrap();
        let orphan = paths.wallpapers_dir().join(format!("{}--{}.png", item.id, Uuid::new_v4()));
        fs::write(&orphan, b"unknown prior revision").unwrap();
        let refused = store.prepare_privacy(&[item.id], Some(&HashSet::new())).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(orphan).unwrap(), b"unknown prior revision");
    }

    #[test]
    fn a_rotated_old_picture_goes_once_no_desktop_shows_it() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        upgraded(&control, &paths, owner, &[&item]);
        let path = Path::new(&item.path);
        retire_media(&control, &paths, owner, item.id, None, Visibility::Public, path).unwrap();
        let store = Store::new(control.clone(), &paths, owner);
        assert!(path.exists(), "a desktop may still show it");
        assert_eq!(store.waiting(), [item.id]);
        store.clear_known_legacy(&store.waiting(), &HashSet::from([item.path.clone()])).unwrap();
        store.sweep(&HashSet::new()).unwrap();
        assert!(path.exists() && !store.waiting().is_empty());
        store.clear_known_legacy(&store.waiting(), &HashSet::new()).unwrap();
        store.sweep(&HashSet::new()).unwrap();
        assert!(!path.exists() && store.waiting().is_empty());
    }

    #[test]
    fn a_removed_wallpaper_stays_only_as_long_as_a_desktop_shows_it() {
        let (_temp, control, paths, owner) = fixture();
        let (old, here, gone) = (media(&paths), media(&paths), media(&paths));
        upgraded(&control, &paths, owner, &[&old]);
        let store = Store::new(control.clone(), &paths, owner);
        let (mine, other) = (drawn(&store, &paths, &here, "a"), drawn(&store, &paths, &gone, "b"));
        show(&store, &here);
        let all = [&old, &here, &gone].map(|item| (item, Visibility::Public));
        store.dismiss(&[old.id, here.id, gone.id], &all).unwrap();
        store.sweep(&HashSet::from([other.to_str().unwrap().to_owned()])).unwrap();
        let exists = |item: &Item| Path::new(&item.path).exists();
        assert!(exists(&here), "it is on a desktop");
        assert!(exists(&old), "2.3.0 may have left it on one");
        assert!(!exists(&gone) && !mine.exists() && other.exists());
        leave(&store);
        store.clear_known_legacy(&store.waiting(), &HashSet::new()).unwrap();
        store.sweep(&HashSet::new()).unwrap();
        assert!(!exists(&here) && !exists(&old) && !other.exists());
        assert!(load(&control, owner).unwrap().artifacts.is_empty());
    }

    #[test]
    fn a_library_from_a_backup_or_another_mac_works_like_before() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        control.commit(&paths.library_file(), &Library { items: vec![item.clone()], ..Library::default() }).unwrap();
        let store = Store::new(control.clone(), &paths, owner);
        let still = drawn(&store, &paths, &item, "a");
        show(&store, &item);
        restore_from_backup(Path::new(&item.path));
        fs::write(&still, b"drawn again").unwrap();
        store.record(&item, Visibility::Public, Path::new(&item.path), None, true).unwrap();
        store.record(&item, Visibility::Public, &still, None, false).unwrap();
        show(&store, &item);
        leave(&store);
        fs::write(&still, b"and again").unwrap();
        store.prepare_privacy(&[item.id], None).unwrap();
        assert!(!still.exists() && Path::new(&item.path).exists());
        let (path, revision) = (paths.wallpapers_dir().join(format!("{}--{}.png", item.id, owner)), Some(owner));
        fs::write(&path, b"rotated, then rotated again").unwrap();
        show(&store, &Item { path: path.to_str().unwrap().to_owned(), media_revision: revision, ..item.clone() });
        retire_media(&control, &paths, owner, item.id, revision, Visibility::Public, &path).unwrap();
        restore_from_backup(&path);
        leave(&store);
        store.sweep(&HashSet::new()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_picture_that_went_missing_under_a_desktop_is_drawn_again() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        let store = Store::new(control, &paths, owner);
        let still = drawn(&store, &paths, &item, "a");
        let (path, token) = (still.to_str().unwrap().to_owned(), Uuid::new_v4());
        store.begin(target(), token, Some(path.clone()), Some(path.clone())).unwrap();
        assert!(store.confirm(&target(), token, &path).unwrap());
        fs::remove_file(&still).unwrap();
        let staged = paths.owned_cache_dir(DirKind::Stills, Visibility::Private).unwrap().join("staged");
        fs::write(&staged, b"the same picture once more").unwrap();
        store.record(&item, Visibility::Public, &still, Some(&staged), false).unwrap();
        fs::rename(staged, &still).unwrap();
        store.begin(target(), Uuid::new_v4(), Some(path.clone()), Some(path)).unwrap();
    }

    #[test]
    fn some_desktops_can_let_go_of_one_wallpaper() {
        let (_temp, control, paths, owner) = fixture();
        let (one, two) = (media(&paths), media(&paths));
        let store = Store::new(control, &paths, owner);
        show(&store, &one);
        store.release(&[two.id], |_| true).unwrap();
        store.release(&[one.id], |target| target.display_id != 12).unwrap();
        assert_eq!(store.held().unwrap().len(), 1);
        store.release(&[one.id], |target| target.display_id == 12).unwrap();
        assert!(store.held().unwrap().is_empty());
    }

    #[test]
    fn a_damaged_ledger_is_put_aside_and_keeps_every_file() {
        for damage in [b"{bad".as_slice(), b"{}", b""] {
            let (_temp, control, paths, owner) = fixture();
            let item = media(&paths);
            let library = Library { items: vec![item.clone()], ..Library::default() };
            show(&Store::new(control.clone(), &paths, owner), &item);
            let file = control.root().join("artifacts.json");
            if damage.is_empty() {
                fs::remove_file(&file).unwrap();
            } else {
                fs::write(&file, damage).unwrap();
            }
            assert!(initialize(&control, &library, owner, false).is_err(), "a fixture of the updater");
            initialize(&control, &library, owner, true).unwrap();
            initialize(&control, &library, owner, false).unwrap();
            assert_eq!(crate::store::last_damaged(&file).is_some(), !damage.is_empty());
            let store = Store::new(control.clone(), &paths, owner);
            store.dismiss(&[item.id], &[(&item, Visibility::Public)]).unwrap();
            store.sweep(&HashSet::new()).unwrap();
            assert!(Path::new(&item.path).exists(), "nobody knows who shows it");
        }
    }

    #[test]
    fn a_pending_or_confirmed_lease_is_a_debt_and_history_is_not() {
        let owner = Uuid::new_v4();
        let mut ledger = Ledger::new(owner, &Library::default());
        let target = target();
        let token = Uuid::new_v4();
        assert!(ledger.held().is_empty());
        assert!(ledger.begin(target.clone(), token, None, Some("/fixture/original.png".into())));
        assert!(ledger.validate_for(owner, false).is_ok());
        assert!(!ledger.held().is_empty(), "a foreign pending command is still a native write");
        assert!(ledger.confirm(&target, token, "/fixture/original.png"));
        assert!(ledger.held().is_empty(), "an empty settled historical lease is not a write");
        ledger.legacy_ids.insert(Uuid::new_v4());
        ledger.legacy_direct.insert(Uuid::new_v4(), "/fixture/old.png".into());
        assert!(ledger.held().is_empty(), "catalogue history is not itself a live lease");
        // Classifier-only synthetic fields: never write this unbacked artifact.
        ledger.leases[0].confirmed = Some("/fixture/owned.png".into());
        assert!(!ledger.held().is_empty());
        ledger.leases[0].confirmed = None;
        ledger.leases[0].uncertain.insert("/fixture/old.png".into());
        assert!(!ledger.held().is_empty());
        ledger.leases[0].uncertain.clear();
        assert!(ledger.begin(
            target,
            Uuid::new_v4(),
            Some("/fixture/owned.png".into()),
            Some("/fixture/owned.png".into())
        ));
        assert!(!ledger.held().is_empty());
    }

    #[test]
    fn verified_ledger_snapshot_is_shared_until_either_durable_file_changes() {
        let (_temp, control, paths, owner) = fixture();
        let store = Store::new(Arc::clone(&control), &paths, owner);
        let first = store.snapshot().unwrap();
        assert!(Arc::ptr_eq(&first, &store.clone().snapshot().unwrap()));
        save(&control, &first).unwrap();
        assert!(!Arc::ptr_eq(&first, &store.snapshot().unwrap()));
        fs::remove_file(control.root().join("artifacts.initialized")).unwrap();
        assert!(store.snapshot().is_err());
    }

    #[test]
    fn initialized_artifact_ledger_loss_and_aliased_original_manifest_fail_closed() {
        let (temp, control, paths, owner) = fixture();
        let store = Store::new(control.clone(), &paths, owner);
        let foreign = temp.path().join("foreign.json");
        fs::write(&foreign, b"foreign sentinel").unwrap();
        std::os::unix::fs::symlink(&foreign, paths.swap_state_file()).unwrap();
        assert!(store.load_swap::<serde_json::Value>().is_err());
        assert!(store.save_swap(&serde_json::json!({"fixture":true})).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign sentinel");
        fs::remove_file(control.root().join("artifacts.json")).unwrap();
        assert!(load(&control, owner).is_err());
        control.commit(&control.root().join("privacy-relocation.json"), &serde_json::json!({})).unwrap();
        assert!(initialize(&control, &Library::default(), owner, true).is_err(), "an unfinished change needs it");
    }
}
