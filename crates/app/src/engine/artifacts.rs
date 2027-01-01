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
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::control::ControlLock;
use crate::engine::{
    desktop::{Mode, names_desktop, setter_space},
    old_stills::{self, Fate},
    source::Source,
    still,
};
use crate::model::{Item, ItemId, ItemKind, Library, MediaRoot, SourceFingerprint};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::default_screen::{DefaultAuthority, Snapshot, SourceProof};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileProof {
    device: u64,
    inode: u64,
    length: u64,
    modified: i64,
    nanos: i64,
    birth: Option<(u64, u32)>,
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
    let birth = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs(), duration.subsec_nanos()));
    Ok(FileProof {
        device: meta.dev(),
        inode: meta.ino(),
        length: meta.len(),
        modified: meta.mtime(),
        nanos: meta.mtime_nsec(),
        birth,
    })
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
    source: String,
    fingerprint: Option<SourceFingerprint>,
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
    pub mode: Mode,
    pub display_id: u32,
    pub display_uuid: String,
    pub space: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_authority: Option<DefaultAuthority>,
}

impl LeaseTarget {
    pub(super) fn valid(&self) -> bool {
        self.display_id != 0
            && !self.display_uuid.is_empty()
            && match &self.default_authority {
                None => setter_space(self.mode, &self.space),
                Some(authority) => {
                    self.mode == Mode::Screen
                        && self.space.is_empty()
                        && authority.valid()
                        && authority.display_number == self.display_id
                        && authority.physical_display == self.display_uuid
                }
            }
    }

    pub(super) fn native_default(authority: &DefaultAuthority) -> Self {
        Self {
            mode: Mode::Screen,
            display_id: authority.display_number,
            display_uuid: authority.physical_display.clone(),
            space: String::new(),
            default_authority: Some(authority.clone()),
        }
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
                || lease
                    .confirmed
                    .iter()
                    .chain(lease.uncertain.iter())
                    .chain(lease.pending.iter().filter_map(|pending| pending.artifact.as_ref()))
                    .any(|path| {
                        self.artifacts.get(path).is_none_or(|record| {
                            target.default_authority.is_some() && (record.private || record.kind != Kind::Media)
                        })
                    })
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
            // Dedicated current Screen never supersedes an unknown native
            // command. It must settle exact latest readback first.
            if target.default_authority.is_some() && lease.pending.is_some() {
                return false;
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
        if target.default_authority.is_some() || !names_desktop(&target.space) {
            return false;
        }
        self.confirm_observed(target, token, observed)
    }

    pub(super) fn confirm_default(
        &mut self,
        target: &LeaseTarget,
        token: Uuid,
        authority: &DefaultAuthority,
        observed: &str,
    ) -> bool {
        if !target.valid() || target.default_authority.as_ref() != Some(authority) {
            return false;
        }
        let confirmed = self.confirm_observed(target, token, observed);
        if confirmed {
            // Only an exact, confirmed restoration with no unresolved debts
            // may remove the empty typed lease. Old epochs remain held.
            self.leases.retain(|lease| {
                &lease.target != target
                    || lease.confirmed.is_some()
                    || lease.pending.is_some()
                    || !lease.uncertain.is_empty()
            });
        }
        confirmed
    }

    pub(super) fn abort_default_not_called(&mut self, target: &LeaseTarget, token: Uuid) -> bool {
        if !target.valid() || target.default_authority.is_none() {
            return false;
        }
        let Some(lease) = self.leases.iter_mut().find(|lease| &lease.target == target) else { return false };
        if lease.pending.as_ref().is_none_or(|pending| pending.token != token) {
            return false;
        }
        lease.pending = None;
        self.leases.retain(|lease| &lease.target != target || lease.confirmed.is_some() || !lease.uncertain.is_empty());
        true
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
        self.leases.retain(|lease| lease.target.default_authority.is_some() || !over(&lease.target));
        self.leases.len() != before
    }

    pub(super) fn leased(&self, path: &str) -> bool {
        self.leases.iter().any(|lease| {
            lease.confirmed.as_deref() == Some(path)
                || lease.uncertain.contains(path)
                || lease.pending.as_ref().and_then(|pending| pending.artifact.as_deref()) == Some(path)
        })
    }

    fn restore_debt_clear(&self) -> bool {
        self.leases
            .iter()
            .all(|lease| lease.confirmed.is_none() && lease.pending.is_none() && lease.uncertain.is_empty())
    }

    pub(super) fn pending(&self) -> Vec<(LeaseTarget, PendingLease)> {
        self.leases.iter().filter_map(|lease| Some((lease.target.clone(), lease.pending.clone()?))).collect()
    }

    /// Desktops that may show one of these files, and what was sent to them last.
    fn held(&self) -> Vec<(LeaseTarget, Option<PendingLease>)> {
        self.leases
            .iter()
            .filter(|lease| lease.target.default_authority.is_none())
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

fn save(control: &ControlLock, ledger: &Ledger) -> io::Result<()> {
    ledger.validate(ledger.owner)?;
    control.commit_artifact_ledger(ledger).map_err(|error| error.cause)
}

pub(crate) fn initialize(control: &ControlLock, _paths: &Paths, library: &Library, owner: Uuid) -> io::Result<()> {
    let marker = control.artifact_ledger_marker::<Marker>()?;
    if control.privacy_journal::<serde_json::Value>()?.is_some()
        && (marker.is_none() || control.artifact_ledger::<Ledger>()?.is_none())
    {
        return Err(invalid("Privacy transaction has missing artwork lease authority."));
    }
    if marker.as_ref().is_some_and(|marker| marker.owner != owner || marker.version != VERSION) {
        return Err(invalid("Invalid artwork ledger marker."));
    }
    match control.artifact_ledger::<Ledger>()? {
        Some(ledger) => ledger.validate(owner)?,
        None if marker.is_some() => return Err(invalid("The artwork lease ledger is missing.")),
        None => save(control, &Ledger::new(owner, library))?,
    }
    if marker.is_none() {
        control.commit_artifact_ledger_marker(&Marker { version: VERSION, owner }).map_err(|error| error.cause)?;
    }
    Ok(())
}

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

    pub(super) fn load_static<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        require_native_artifact(crate::staging_active())?;
        self.control.load_static()
    }

    pub(super) fn save_static<T: Serialize>(&self, value: &T) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        self.control.save_static(value).map_err(|error| error.cause)
    }

    pub(super) fn clear_static<T: Serialize>(&self, expected: &T) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        // Clear only the same durable raw original, including exact archived
        // option bytes; Snapshot semantic equality is insufficient here.
        let expected = serde_json::to_value(expected).map_err(io::Error::other)?;
        self.control.clear_static(&expected)
    }

    pub(super) fn record(
        &self,
        item: &Item,
        source: &Source,
        visibility: Visibility,
        path: &Path,
        stage: Option<&Path>,
        direct: bool,
    ) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let current = self.snapshot()?;
        if let Some((path, value)) = self.new_record(&current, item, source, visibility, path, (stage, direct))? {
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
        source: &Source,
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
            source: source.path.to_string_lossy().into_owned(),
            fingerprint: Some(source.fingerprint),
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
        if let Some(previous) = existing {
            if previous == &record {
                return Ok(None);
            }
            // An unleased unpublished staging intent can be replaced only
            // when the destination never existed; never overwrite another inode.
            if ledger.leased(&path_text)
                || previous.legacy_uncertain
                || stage.is_none()
                || !fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                return Err(invalid("Artwork identity changed; retaining its previous lease."));
            }
        }
        Ok(Some((path_text, record)))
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

    pub(super) fn begin_public_static(
        &self,
        item: &Item,
        source: &Source,
        target: LeaseTarget,
        token: Uuid,
    ) -> io::Result<()> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        if let Some((path, value)) =
            self.new_record(&ledger, item, source, Visibility::Public, &source.path, (None, true))?
        {
            ledger.artifacts.insert(path, value);
        }
        let path = source.path_str().ok_or_else(|| invalid("Invalid static artwork path."))?.to_owned();
        self.begin_in(&mut ledger, target, token, Some(path.clone()), Some(path))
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
            if proof(path)? != record.proof
                || record.retired
                || record.private
                || (target.default_authority.is_some() && record.kind != Kind::Media)
            {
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

    pub(super) fn confirm_default(
        &self,
        target: &LeaseTarget,
        token: Uuid,
        observed: &Snapshot,
        expected: &SourceProof,
    ) -> io::Result<bool> {
        require_native_artifact(crate::staging_active())?;
        if !observed.valid() || &observed.source != expected || !expected.stamp.current() {
            return Ok(false);
        }
        let mut ledger = self.snapshot()?.as_ref().clone();
        let Some(pending) = ledger
            .pending()
            .into_iter()
            .find_map(|(identity, pending)| (&identity == target && pending.token == token).then_some(pending))
        else {
            return Ok(false);
        };
        if let Some(path) = pending.artifact.as_deref() {
            let Some(record) = ledger.artifacts.get(path) else { return Ok(false) };
            if path != expected.path() || record.private || record.retired || record.kind != Kind::Media {
                return Ok(false);
            }
            let path = Path::new(path);
            record.owned_path(&self.paths, path)?;
            if proof(path)? != record.proof {
                return Ok(false);
            }
        }
        if !ledger.confirm_default(target, token, &observed.authority, observed.source.path()) {
            return Ok(false);
        }
        save(&self.control, &ledger)?;
        Ok(true)
    }

    pub(super) fn exact_default_pending(
        &self,
        target: &LeaseTarget,
        token: Uuid,
        expected: &str,
        artifact: Option<&str>,
    ) -> io::Result<bool> {
        Ok(target.valid()
            && target.default_authority.is_some()
            && self.snapshot()?.pending().iter().any(|(identity, pending)| {
                identity == target
                    && pending.token == token
                    && pending.expected.as_deref() == Some(expected)
                    && pending.artifact.as_deref() == artifact
            }))
    }

    pub(super) fn abort_default_not_called(&self, target: &LeaseTarget, token: Uuid) -> io::Result<bool> {
        require_native_artifact(crate::staging_active())?;
        let mut ledger = self.snapshot()?.as_ref().clone();
        if !ledger.abort_default_not_called(target, token) {
            return Ok(false);
        }
        save(&self.control, &ledger)?;
        Ok(true)
    }

    pub(super) fn has_default_debt(&self) -> io::Result<bool> {
        Ok(self.snapshot()?.leases.iter().any(|lease| {
            lease.target.default_authority.is_some()
                && (lease.confirmed.is_some() || lease.pending.is_some() || !lease.uncertain.is_empty())
        }))
    }

    pub(super) fn static_admission(&self) -> io::Result<bool> {
        Ok(self.snapshot()?.restore_debt_clear())
    }

    pub(super) fn static_target_public(&self, path: &str) -> io::Result<bool> {
        let ledger = self.snapshot()?;
        let Some(record) = ledger.artifacts.get(path) else { return Ok(false) };
        if record.private || record.retired || record.kind != Kind::Media {
            return Ok(false);
        }
        let path = Path::new(path);
        record.owned_path(&self.paths, path)?;
        Ok(proof(path)? == record.proof)
    }

    pub(super) fn paths(&self) -> &Paths {
        &self.paths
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
        Ok(ledger
            .leases
            .iter()
            .filter(|lease| {
                lease
                    .confirmed
                    .iter()
                    .chain(lease.uncertain.iter())
                    .chain(lease.pending.iter().filter_map(|pending| pending.artifact.as_ref()))
                    .any(private)
            })
            .map(|lease| lease.target.clone())
            .collect())
    }

    pub(super) fn safe_target_already_requested(&self, target: &LeaseTarget) -> bool {
        self.snapshot().is_ok_and(|ledger| {
            ledger.leases.iter().any(|lease| {
                if lease.target.mode != target.mode
                    || lease.target.display_id != target.display_id
                    || lease.target.space != target.space
                    || lease.target.default_authority != target.default_authority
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

    /// A replaced file that a desktop shows is about to be exchanged. One that merely was not cleaned up yet keeps
    /// nobody from moving the library: its record names the folder it is in.
    pub(super) fn storage_idle(&self) -> bool {
        self.snapshot().is_ok_and(|ledger| {
            ledger
                .artifacts
                .iter()
                .all(|(path, record)| !(record.kind == Kind::Media && record.retired && ledger.leased(path)))
        })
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
            .map(|item| self.paths.managed_item_path(item, library.visibility(item)))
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
        Ok(_) => {
            if proof(path)? == record.proof {
                Ok(true)
            } else {
                Err(invalid("Retired artwork identity changed; preserving the file."))
            }
        }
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
    let path_text = path.to_str().ok_or_else(|| invalid("Retired media path is not representable."))?.to_owned();
    let stamp = proof(path)?;
    let mut record = ledger.artifacts.get(&path_text).cloned().unwrap_or_else(|| Artifact {
        item: id,
        revision,
        source: path_text.clone(),
        fingerprint: None,
        kind: Kind::Media,
        private: visibility == Visibility::Private,
        media_root: paths.media_root().cloned(),
        proof: stamp,
        retired: false,
        // A Phase5 committed journal can refer to an earlier direct image
        // path, while first initialization sees only the new manifest path.
        legacy_uncertain: ledger.legacy_direct.contains_key(&id) && still::accepts(&path_text),
    });
    if record.item != id
        || record.revision != revision
        || record.kind != Kind::Media
        || record.private != (visibility == Visibility::Private)
        || record.proof != stamp
        || record.media_root.as_ref() != paths.media_root()
    {
        return Err(invalid("Retired media no longer matches its recorded identity."));
    }
    record.owned_path(paths, path)?;
    record.retired = true;
    ledger.artifacts.insert(path_text.clone(), record.clone());
    save(control, &ledger)?;
    if !record.legacy_uncertain && !ledger.leased(&path_text) {
        if let Err(error) = remove_verified(paths, &path_text, &record) {
            tracing::warn!(%error,"retaining verified retirement for later cleanup");
            return Ok(());
        }
        ledger.artifacts.remove(&path_text);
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
            mode: Mode::PerSpace,
            display_id: 12,
            display_uuid: "physical-display-a".into(),
            space: "space-1".into(),
            default_authority: None,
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
                source: path.clone(),
                fingerprint: None,
                kind: Kind::Media,
                private: false,
                media_root: Some(MediaRoot {
                    path: "/synthetic-outside-fixture".into(),
                    owner: Uuid::new_v4(),
                    generation: Uuid::new_v4(),
                }),
                proof: FileProof { device: 1, inode: 2, length: 3, modified: 4, nanos: 5, birth: None },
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
    fn registering_a_static_source_and_its_lease_is_all_or_nothing() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        let source = Source::capture(&paths, &item, Visibility::Public).unwrap();
        let store = Store::new(control, &paths, owner);
        let first = store.snapshot().unwrap();
        assert!(store.begin_public_static(&item, &source, target(), Uuid::nil()).is_err());
        assert!(Arc::ptr_eq(&first, &store.snapshot().unwrap()));
        assert!(!store.knows(&item.path));
        let token = Uuid::new_v4();
        store.begin_public_static(&item, &source, target(), token).unwrap();
        let next = store.snapshot().unwrap();
        assert!(next.artifacts.contains_key(&item.path) && next.leased(&item.path));
    }

    #[test]
    fn durable_retired_media_waits_for_exact_latest_handoff_across_reopen() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        let source = Source::capture(&paths, &item, Visibility::Public).unwrap();
        let store = Store::new(control.clone(), &paths, owner);
        store.record(&item, &source, Visibility::Public, &source.path, None, true).unwrap();
        let first = Uuid::new_v4();
        store.begin(target(), first, Some(item.path.clone()), Some(item.path.clone())).unwrap();
        assert!(store.confirm(&target(), first, &item.path).unwrap());
        retire_media(&control, &paths, owner, item.id, None, Visibility::Public, &source.path).unwrap();
        assert!(source.path.exists());
        let reopened = Store::new(control.clone(), &paths, owner);
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(source.path.exists());
        let next = Uuid::new_v4();
        reopened.begin(target(), next, None, Some("/foreign-safe.png".into())).unwrap();
        assert!(!reopened.confirm(&target(), first, "/foreign-safe.png").unwrap());
        assert!(!reopened.confirm(&target(), next, &item.path).unwrap());
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(source.path.exists());
        assert!(reopened.confirm(&target(), next, "/foreign-safe.png").unwrap());
        reopened.sweep(&HashSet::new()).unwrap();
        assert!(!source.path.exists());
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
        let source = Source::capture(&paths, &active, Visibility::Public).unwrap();
        store.record(&active, &source, Visibility::Public, &source.path, None, true).unwrap();
        let first = Uuid::new_v4();
        store.begin(target(), first, Some(active.path.clone()), Some(active.path.clone())).unwrap();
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
    fn a_rotated_old_picture_does_not_keep_the_library_busy() {
        let (_temp, control, paths, owner) = fixture();
        let item = media(&paths);
        upgraded(&control, &paths, owner, &[&item]);
        let path = Path::new(&item.path);
        retire_media(&control, &paths, owner, item.id, None, Visibility::Public, path).unwrap();
        let store = Store::new(control.clone(), &paths, owner);
        assert!(path.exists(), "a desktop may still show it");
        assert!(store.storage_idle());
        assert_eq!(store.waiting(), [item.id]);
        store.clear_known_legacy(&store.waiting(), &HashSet::from([item.path.clone()])).unwrap();
        store.sweep(&HashSet::new()).unwrap();
        assert!(path.exists() && !store.waiting().is_empty());
        store.clear_known_legacy(&store.waiting(), &HashSet::new()).unwrap();
        store.sweep(&HashSet::new()).unwrap();
        assert!(!path.exists() && store.waiting().is_empty());
    }

    #[test]
    fn a_pending_or_confirmed_lease_is_a_debt_and_history_is_not() {
        let owner = Uuid::new_v4();
        let mut ledger = Ledger::new(owner, &Library::default());
        let target = target();
        let token = Uuid::new_v4();
        assert!(ledger.restore_debt_clear());
        assert!(ledger.begin(target.clone(), token, None, Some("/fixture/original.png".into())));
        assert!(ledger.validate_for(owner, false).is_ok());
        assert!(!ledger.restore_debt_clear(), "a foreign pending command is still a native write");
        assert!(ledger.confirm(&target, token, "/fixture/original.png"));
        assert!(ledger.restore_debt_clear(), "an empty settled historical lease is not a write");
        ledger.legacy_ids.insert(Uuid::new_v4());
        ledger.legacy_direct.insert(Uuid::new_v4(), "/fixture/old.png".into());
        assert!(ledger.restore_debt_clear(), "catalogue history is not itself a live lease");
        // Classifier-only synthetic fields: never write this unbacked artifact.
        ledger.leases[0].confirmed = Some("/fixture/owned.png".into());
        assert!(!ledger.restore_debt_clear());
        ledger.leases[0].confirmed = None;
        ledger.leases[0].uncertain.insert("/fixture/old.png".into());
        assert!(!ledger.restore_debt_clear());
        ledger.leases[0].uncertain.clear();
        assert!(ledger.begin(
            target,
            Uuid::new_v4(),
            Some("/fixture/owned.png".into()),
            Some("/fixture/owned.png".into())
        ));
        assert!(!ledger.restore_debt_clear());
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
        assert!(initialize(&control, &paths, &Library::default(), owner).is_err());
        assert!(load(&control, owner).is_err());
    }
}

#[cfg(test)]
#[path = "default_artifact_stress.rs"]
mod default_artifact_stress;
