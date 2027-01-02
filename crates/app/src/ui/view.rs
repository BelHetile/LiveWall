use std::collections::{BTreeMap, HashMap, HashSet};
#[path = "folder_positions.rs"]
mod folder_positions;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use objc2_core_foundation::CGSize;
use proto::{FillMode, Geometry};
use serde_json::Value;
use uuid::Uuid;

use crate::app::{self, App};
use crate::engine::still;
use crate::media::thumb;
use crate::model::{self, ItemId, ItemKind, Playlist, PlaylistId};
use crate::paths::DirKind;
use crate::steam::{JobReport, Phase};
use crate::ui::state::{PrimaryScopeTicket, Scope, ScopeTicket};
use crate::ui::widgets;

#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub mode: FillMode,
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

#[allow(clippy::struct_excessive_bools)]
pub struct Item {
    pub id: ItemId,
    pub title: String,
    pub path: PathBuf,
    pub kind: ItemKind,
    pub folder: Option<usize>,
    pub image: Option<Retained<NSImage>>,
    pub added: jiff::Timestamp,
    pub settings: Settings,
    pub modes: BTreeMap<FillMode, Geometry>,
    pub changed: bool,
    pub playable: bool,
    pub reference: bool,
    pub availability: model::Availability,
    pub source_fingerprint: Option<model::SourceFingerprint>,
    pub media_revision: Option<ItemId>,
    pub optimizable: bool,
    pub progress: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: Option<String>,
    pub duration: f64,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
    pub hotkey: Option<proto::KeyCombo>,
    pub hotkey_scope: proto::HotkeyScope,
    pub hotkey_problem: Option<String>,
    pub sound: bool,
    pub properties: BTreeMap<String, Value>,
    pub problem: Option<Problem>,
}

impl Item {
    /// When the file changed last, asked right now; `modified` is as old as the last look at the size.
    pub fn changed_at(&self) -> Option<SystemTime> {
        fs::metadata(&self.path).and_then(|meta| meta.modified()).ok()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn sample(title: &str, kind: ItemKind) -> Self {
        return Self {
            id: ItemId::nil(),
            title: title.into(),
            path: PathBuf::new(),
            kind,
            folder: None,
            image: None,
            added: jiff::Timestamp::UNIX_EPOCH,
            settings: Settings {
                volume: 1.0,
                muted: false,
                speed: 1.0,
                mode: FillMode::default(),
                x: 0.0,
                y: 0.0,
                zoom: 1.0,
            },
            modes: BTreeMap::new(),
            changed: false,
            playable: true,
            reference: false,
            availability: model::Availability::Available,
            source_fingerprint: None,
            media_revision: None,
            optimizable: false,
            progress: None,
            width: 0,
            height: 0,
            fps: 0.0,
            codec: None,
            duration: 0.0,
            bytes: 0,
            modified: None,
            hotkey: None,
            hotkey_scope: proto::HotkeyScope::default(),
            hotkey_problem: None,
            sound: false,
            properties: BTreeMap::new(),
            problem: None,
        };
    }

    pub(super) fn artwork_source(&self) -> thumb::ArtworkSource<'_> {
        thumb::ArtworkSource {
            id: self.id,
            path: &self.path,
            kind: self.kind,
            duration_bits: self.duration.to_bits(),
            media_revision: self.media_revision,
            reference: self.source_fingerprint,
            availability: self.availability,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Problem {
    NoFiles,
    NotOptimized(String),
    Failed(String),
}

pub struct Steam {
    pub jobs: Vec<JobReport>,
    pub owned: HashSet<u64>,
    pub files: bool,
    pub account: Option<String>,
}

impl Steam {
    pub fn job(&self, id: u64) -> Option<&JobReport> {
        return self.jobs.iter().find(|job| job.workshop == Some(id));
    }

    pub fn fetches_files(&self) -> Option<&JobReport> {
        return self.jobs.iter().find(|job| job.workshop.is_none());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    All,
    Desktop(usize),
    Lock,
}

pub struct Lock {
    pub time: f64,
    pub image: Option<Retained<NSImage>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    Connecting,
    SignIn,
    Downloading,
    Merging,
    Importing,
}

pub struct Download {
    pub stage: Stage,
    pub percent: f64,
    pub speed: Option<f64>,
    pub eta: Option<f64>,
}

impl Download {
    fn from_report(report: &crate::download::JobReport) -> Self {
        let stage = match report.state {
            crate::download::Phase::Downloading if report.progress > 0.0 || report.speed.is_some() => {
                Stage::Downloading
            }
            crate::download::Phase::Merging => Stage::Merging,
            crate::download::Phase::Importing => Stage::Importing,
            _ => Stage::Preparing,
        };
        return Self { stage, percent: report.progress, speed: report.speed, eta: report.eta };
    }

    fn preparing() -> Self {
        return Self { stage: Stage::Preparing, percent: 0.0, speed: None, eta: None };
    }

    fn from_job(job: &JobReport) -> Self {
        let stage = match job.state {
            Phase::SignIn => Stage::SignIn,
            Phase::Downloading => Stage::Downloading,
            Phase::Importing => Stage::Importing,
            _ => Stage::Connecting,
        };
        return Self { stage, percent: job.progress, speed: None, eta: None };
    }
}

fn download_rows(app: &App, jobs: &[JobReport]) -> Vec<Download> {
    app.download_progress()
        .iter()
        .map(Download::from_report)
        .chain(std::iter::repeat_with(Download::preparing).take(app.preparing_downloads()))
        .chain(jobs.iter().map(Download::from_job))
        .collect()
}

impl Library {
    pub fn poll_progress(&mut self, app: &App) {
        self.steam.jobs = app.workshop_jobs().into_iter().filter(|job| job.state.is_active()).collect();
        self.downloads = download_rows(app, &self.steam.jobs);
        for item in self.items.iter_mut().filter(|item| item.optimizable) {
            item.progress = app.optimize_progress(item.id);
        }
        if self.transport_available() {
            self.next_change = app.next_change();
            self.waiting_playlist_video = app.playlist_waiting_video();
        }
    }
}

#[derive(Clone, Copy)]
pub struct FolderLock {
    pub locked: bool,
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistBinding {
    Unbound,
    Sealed,
    Visible(PlaylistId),
}

// Independent privacy, lock assignment and playback projection flags.
#[allow(clippy::struct_excessive_bools)]
pub struct Library {
    pub items: Vec<Item>,
    pub lock: Option<Lock>,
    // Whether the Lock Screen has a wallpaper of its own.
    pub lock_explicit: bool,
    pub folders: Vec<String>,
    pub folder_ids: Vec<Uuid>,
    pub playlists: Vec<Playlist>,
    // Explicit bindings may exist without a visible list or playable current item.
    pub playlist_bindings: Vec<(Target, Option<PlaylistId>)>,
    explicit_spaces: HashSet<usize>,
    pub icons: Vec<Option<String>>,
    pub icons_dir: PathBuf,
    pub locks: Vec<FolderLock>,
    pub unlocked: bool,
    pub has_locked: bool,
    pub spaces: Vec<String>,
    pub(super) primary_ticket: Option<PrimaryScopeTicket>,
    pub desktops: usize,
    pub current: usize,
    // Qualified current primary authority is separate from saved desired
    // assignments. Runtime-default-only may have no verified Space rows.
    pub primary_scope_available: bool,
    pub primary_direct_assignment: bool,
    pub primary_playback_protected: bool,
    primary_typed_pause_allowed: bool,
    pub paused_by_user: bool,
    primary_item: Option<usize>,
    pub next_change: Option<f64>,
    pub next_playlist_item: Option<ItemId>,
    pub waiting_playlist_video: bool,
    pub playlist_hotkey_failures: HashMap<PlaylistId, String>,
    pub assignments: Vec<(Target, usize)>,
    pub downloads: Vec<Download>,
    pub status: Option<Status>,
    pub steam: Steam,
}

pub struct Status {
    pub state: crate::app::PlayState,
    pub reason: Option<(String, String)>,
    pub sound: Option<crate::app::Sound>,
}

fn explicit_or_default(explicit: bool, scoped: Option<usize>, default: Option<usize>) -> Option<usize> {
    if explicit { scoped } else { scoped.or(default) }
}

impl Library {
    // Recovery may have an ambiguous old/new manifest. Even a formerly
    // public title or UUID cannot be treated as authorized until reopening
    // verifies which manifest owns the media. Do not query the raw model.
    pub(super) fn recovery_projection() -> Self {
        Self {
            items: Vec::new(),
            lock: None,
            lock_explicit: false,
            folders: Vec::new(),
            folder_ids: Vec::new(),
            playlists: Vec::new(),
            playlist_bindings: Vec::new(),
            explicit_spaces: HashSet::new(),
            icons: Vec::new(),
            icons_dir: PathBuf::new(),
            locks: Vec::new(),
            unlocked: false,
            has_locked: false,
            spaces: Vec::new(),
            primary_ticket: None,
            desktops: 0,
            current: 0,
            primary_scope_available: false,
            primary_direct_assignment: false,
            primary_playback_protected: false,
            primary_typed_pause_allowed: false,
            paused_by_user: false,
            primary_item: None,
            next_change: None,
            next_playlist_item: None,
            waiting_playlist_video: false,
            playlist_hotkey_failures: HashMap::new(),
            assignments: Vec::new(),
            downloads: Vec::new(),
            status: None,
            steam: Steam { jobs: Vec::new(), owned: HashSet::new(), files: false, account: None },
        }
    }

    /// The UI projection may be kept for actions while no one can see its artwork.
    pub fn release_artwork(&mut self) {
        for item in &mut self.items {
            item.image = None;
        }
        if let Some(lock) = &mut self.lock {
            lock.image = None;
        }
    }

    pub fn markers(&self, item: usize) -> Vec<Target> {
        return self.assignments.iter().filter(|(_, index)| *index == item).map(|(target, _)| *target).collect();
    }

    pub fn find(&self, target: Target) -> Option<usize> {
        return self.assignments.iter().find(|(candidate, _)| *candidate == target).map(|(_, index)| *index);
    }

    pub fn showing(&self, scope: Scope) -> Vec<Target> {
        return match scope {
            Scope::All => {
                self.assignments.iter().map(|(target, _)| *target).filter(|target| *target != Target::Lock).collect()
            }
            Scope::Space(space) if self.explicit_spaces.contains(&space) => {
                self.find(Target::Desktop(space)).map(|_| Target::Desktop(space)).into_iter().collect()
            }
            Scope::Space(space) => [Target::Desktop(space), Target::All]
                .into_iter()
                .find(|target| self.find(*target).is_some())
                .into_iter()
                .collect(),
        };
    }

    pub fn playlist(&self, id: PlaylistId) -> Option<&Playlist> {
        self.playlists.iter().find(|list| list.id == id)
    }

    pub fn playlist_for(&self, target: Target) -> PlaylistBinding {
        self.playlist_bindings
            .iter()
            .find(|(candidate, _)| *candidate == target)
            .map_or(PlaylistBinding::Unbound, |(_, id)| id.map_or(PlaylistBinding::Sealed, PlaylistBinding::Visible))
    }

    pub(super) fn scope_ticket(&self, scope: Scope) -> Option<ScopeTicket> {
        ScopeTicket::capture_bound(scope, &self.spaces, self.primary_ticket.as_ref())
    }

    pub(super) fn resolve_scope_ticket(&self, ticket: &ScopeTicket) -> Option<Scope> {
        ticket.resolve_bound(&self.spaces, self.primary_ticket.as_ref())
    }

    fn can_resolve_space(&self, space: usize) -> bool {
        if space == self.current { self.primary_scope_available } else { space < self.desktops }
    }

    pub fn current_wallpaper(&self) -> Option<usize> {
        if !self.primary_scope_available {
            return None;
        }
        self.primary_item.filter(|index| self.items.get(*index).is_some())
    }

    pub fn current_picture(&self) -> Option<&NSImage> {
        self.current_wallpaper().and_then(|index| self.items[index].image.as_deref())
    }

    pub fn transport_available(&self) -> bool {
        self.primary_scope_available && !self.primary_playback_protected && !self.primary_direct_assignment
    }

    pub fn pause_available(&self) -> bool {
        !self.primary_playback_protected && (self.transport_available() || self.primary_typed_pause_allowed)
    }

    pub fn playback_binding(&self) -> PlaylistBinding {
        if self.primary_playback_protected {
            PlaylistBinding::Sealed
        } else if self.primary_direct_assignment {
            PlaylistBinding::Unbound
        } else {
            self.effective_binding(Target::Desktop(self.current))
        }
    }

    pub fn effective_binding(&self, target: Target) -> PlaylistBinding {
        match target {
            Target::Desktop(space) if !self.can_resolve_space(space) => PlaylistBinding::Unbound,
            Target::Desktop(space) if !self.explicit_spaces.contains(&space) => self.playlist_for(Target::All),
            other => self.playlist_for(other),
        }
    }

    pub fn effective_playlist(&self, space: usize) -> Option<PlaylistId> {
        if !self.can_resolve_space(space)
            || (space == self.current && (self.primary_direct_assignment || self.primary_playback_protected))
        {
            return None;
        }
        match self.playlist_for(Target::Desktop(space)) {
            PlaylistBinding::Visible(id) => return Some(id),
            PlaylistBinding::Sealed => return None,
            PlaylistBinding::Unbound => {}
        }
        if self.explicit_spaces.contains(&space) {
            return None;
        }
        match self.playlist_for(Target::All) {
            PlaylistBinding::Visible(id) => Some(id),
            PlaylistBinding::Unbound | PlaylistBinding::Sealed => None,
        }
    }

    pub fn effective(&self, space: usize) -> Option<usize> {
        if !self.can_resolve_space(space) {
            return None;
        }
        explicit_or_default(
            self.explicit_spaces.contains(&space),
            self.find(Target::Desktop(space)),
            self.find(Target::All),
        )
    }

    // Saved desired desktop assignments and the one of the Lock Screen.
    // The current live primary item is projected independently.
    pub fn shown(&self, target: Target) -> Option<usize> {
        return match target {
            Target::Desktop(space) => self.effective(space),
            Target::Lock if self.lock_explicit => self.find(Target::Lock),
            Target::Lock if self.primary_scope_available => self.current_wallpaper(),
            Target::All | Target::Lock => self.find(Target::All), // illustrative saved default, never a native current claim
        };
    }

    // Only a wallpaper chosen for the Lock Screen needs a separate reference
    // check on the Desks page. Without one it uses the desktop source.
    pub(super) fn lock_reference_id(&self) -> Option<ItemId> {
        if !self.lock_explicit {
            return None;
        }
        self.items.get(self.find(Target::Lock)?).filter(|item| item.reference).map(|item| item.id)
    }

    pub fn picture(&self, target: Target) -> Option<&NSImage> {
        if target == Target::Lock && self.lock_explicit {
            return self.lock.as_ref().and_then(|lock| lock.image.as_deref());
        }
        return self.shown(target).and_then(|index| self.items[index].image.as_deref());
    }

    pub fn position(&self, id: ItemId) -> Option<usize> {
        return self.items.iter().position(|item| item.id == id);
    }

    pub fn folder_image(&self, folder: usize) -> Option<Retained<NSImage>> {
        let icon = self.icons.get(folder)?.as_deref()?;
        return icon_image(icon, &self.icons_dir, MENU_ICON);
    }

    pub fn sealed(&self, folder: usize) -> bool {
        return !self.unlocked && self.locks.get(folder).is_some_and(|lock| lock.locked);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ThumbStamp {
    file: PathBuf,
    source: String,
    fingerprint: Option<model::SourceFingerprint>,
    identity: CacheIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CacheIdentity {
    modified: SystemTime,
    length: u64,
    device: u64,
    inode: u64,
}

struct ThumbImage {
    stamp: ThumbStamp,
    image: Retained<NSImage>,
    bytes: usize,
}

pub(super) enum ThumbRead {
    Image(Retained<NSImage>),
    Pending,
    Deferred,
    Unavailable,
}

#[derive(Default)]
pub struct Thumbs {
    images: HashMap<ItemId, ThumbImage>,
    decoding: HashMap<ItemId, (ThumbStamp, Arc<()>)>,
    decoded: HashMap<ItemId, (ThumbStamp, Option<super::raster::Pixels>)>,
    freed: bool,
    lock: Option<(PathBuf, Retained<NSImage>)>,
    pub(super) weights: super::weights::Weights,
    peak: usize,
    peak_bytes: usize,
    evicted: usize,
}

impl Thumbs {
    pub fn release_artwork(&mut self) {
        self.evicted = self.evicted.saturating_add(self.images.len());
        self.images.clear();
        self.decoding.clear();
        self.decoded.clear();
        self.lock = None;
    }

    pub(super) fn allow_cover_cache(&mut self) -> bool {
        self.decoding.clear();
        self.decoded.clear();
        self.lock = None;
        self.images.values().map(|image| image.bytes).sum::<usize>() <= 12 * 1024 * 1024
    }

    pub(super) fn take_freed(&mut self) -> bool {
        std::mem::take(&mut self.freed)
    }

    fn retain_work(&mut self, wanted: impl Fn(ItemId) -> bool) {
        let before = self.decoding.len();
        self.decoding.retain(|id, _| wanted(*id));
        self.decoded.retain(|id, _| wanted(*id));
        self.freed |= self.decoding.len() < before;
    }

    pub(super) fn remove(&mut self, id: ItemId) {
        self.retain_work(|other| other != id);
        self.evict_image(id);
    }

    fn evict_image(&mut self, id: ItemId) {
        if self.images.remove(&id).is_some() {
            self.evicted = self.evicted.saturating_add(1);
        }
    }

    pub fn retain_demand(&mut self, wanted: &super::artwork::Demand) {
        let before = self.images.len();
        self.images.retain(|id, _| wanted.wants(*id));
        self.retain_work(|id| wanted.wants(id));
        self.evicted = self.evicted.saturating_add(before - self.images.len());
    }

    pub fn metrics(&self, metrics: &mut super::artwork::Metrics) {
        metrics.retained = self.images.len();
        metrics.estimated_bytes = self.images.values().map(|cached| cached.bytes).sum();
        metrics.peak_retained = self.peak;
        metrics.peak_estimated_bytes = self.peak_bytes;
        metrics.evicted = self.evicted;
    }

    fn directory(app: &App, item: &model::Item, live_position: Option<usize>) -> Option<PathBuf> {
        if !source_available(item.is_external(), item.availability)
            || !live_position
                .map_or_else(|| app.source_path_available(item.id), |at| app.source_path_available_at(at, item))
        {
            return None;
        }
        app.paths().owned_cache_dir(DirKind::Thumbs, app.library().visibility(item)).ok()
    }

    fn cached(&mut self, app: &App, item: &model::Item) -> Option<Retained<NSImage>> {
        if !self.images.contains_key(&item.id) {
            return None;
        }
        let stamp = Self::directory(app, item, None).and_then(|directory| thumbnail_stamp(&directory, item).ok());
        if let Some(cached) = self.images.get(&item.id)
            && stamp.as_ref() == Some(&cached.stamp)
        {
            return Some(cached.image.clone());
        }
        self.remove(item.id);
        None
    }

    pub fn read(&mut self, app: &App, item: &model::Item, live_position: usize) -> ThumbRead {
        let Some(directory) = Self::directory(app, item, Some(live_position)) else {
            self.remove(item.id);
            return ThumbRead::Unavailable;
        };
        let stamp = match thumbnail_stamp(&directory, item) {
            Ok(stamp) => stamp,
            Err(error) => {
                self.remove(item.id);
                if error.kind() != std::io::ErrorKind::NotFound {
                    return ThumbRead::Unavailable;
                }
                match app.request_thumbnail(item, live_position) {
                    thumb::Admission::Pending => return ThumbRead::Pending,
                    thumb::Admission::Deferred => return ThumbRead::Deferred,
                    // The importer may have published between our stat and
                    // admission. Recheck that exact bounded owned leaf once.
                    thumb::Admission::Unavailable => {
                        let Ok(stamp) = thumbnail_stamp(&directory, item) else { return ThumbRead::Unavailable };
                        stamp
                    }
                }
            }
        };
        if let Some(cached) = self.images.get(&item.id)
            && cached.stamp == stamp
        {
            return ThumbRead::Image(cached.image.clone());
        }
        self.evict_image(item.id);
        if self.images.len() >= super::artwork::MAX_ARTWORK {
            return ThumbRead::Unavailable;
        }
        let pixels = match self.decoded.remove(&item.id) {
            Some((done, pixel)) if done == stamp => pixel,
            _ => return self.schedule_decode(item.id, stamp),
        };
        let Some(pixels) = pixels else { return ThumbRead::Unavailable };
        let bytes = pixels.1;
        let image = NSImage::initWithCGImage_size(NSImage::alloc(), &pixels.0, CGSize::ZERO);
        // A replaced cache directory/leaf or source must not become visible
        // merely because its previous file was valid at the start of decode.
        if Self::directory(app, item, Some(live_position)).as_ref() != Some(&directory)
            || thumbnail_stamp(&directory, item).ok().as_ref() != Some(&stamp)
        {
            return ThumbRead::Unavailable;
        }
        self.images.insert(item.id, ThumbImage { stamp, image: image.clone(), bytes });
        self.peak = self.peak.max(self.images.len());
        self.peak_bytes = self.peak_bytes.max(self.images.values().map(|cached| cached.bytes).sum());
        ThumbRead::Image(image)
    }

    fn schedule_decode(&mut self, id: ItemId, stamp: ThumbStamp) -> ThumbRead {
        if self.decoding.get(&id).is_some_and(|(active, _)| *active == stamp) {
            return ThumbRead::Pending;
        }
        self.decoding.remove(&id);
        if self.decoding.len() >= 4 {
            return ThumbRead::Deferred;
        }
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let result_token = token.clone();
        let ticket = stamp.clone();
        if !super::raster::submit(&token, move || {
            let pixels = read_pixels(&ticket.file, &ticket.identity);
            super::deliver(move |ui| {
                let same = ui
                    .thumbs
                    .decoding
                    .get(&id)
                    .is_some_and(|(_, owner)| std::sync::Weak::ptr_eq(&result_token, &Arc::downgrade(owner)));
                if same {
                    ui.thumbs.decoding.remove(&id);
                    if ui.seen && !ui.recovery_required && ui.artwork.wants(id) {
                        ui.thumbs.decoded.insert(id, (ticket, pixels));
                        ui.artwork.completed(id, true);
                        ui.schedule_artwork();
                    }
                }
            });
        }) {
            return ThumbRead::Deferred;
        }
        self.decoding.insert(id, (stamp, owner));
        ThumbRead::Pending
    }

    fn still(&mut self, app: &App, item: &model::Item, time: f32) -> Option<Retained<NSImage>> {
        if !source_available(item.is_external(), item.availability) {
            self.lock = None;
            return None;
        }
        let visibility = app.library().visibility(item);
        let Some(key) = still::item_cache_key(app.paths(), item, visibility, f64::from(time)) else {
            self.lock = None;
            return None;
        };
        let Ok(directory) = app.paths().owned_cache_dir(DirKind::Stills, visibility) else {
            self.lock = None;
            return None;
        };
        let file = still::cache_file(&directory, &key);
        if let Some((_, image)) = self.lock.as_ref().filter(|(known, _)| *known == file) {
            return Some(image.clone());
        }
        self.lock = None;
        let image = load(&file)?;
        self.lock = Some((file, image.clone()));
        return Some(image);
    }

    fn keep(&mut self, shown: &[&model::Item]) {
        let known: HashSet<ItemId> = shown.iter().map(|item| item.id).collect();
        let before = self.images.len();
        self.images.retain(|id, _| known.contains(id));
        self.retain_work(|id| known.contains(&id));
        self.evicted = self.evicted.saturating_add(before - self.images.len());
        self.weights.retain(&known);
    }
}

fn thumbnail_stamp(directory: &Path, item: &model::Item) -> std::io::Result<ThumbStamp> {
    let file = thumb::item_file(directory, item);
    let identity = cache_identity(&file)?;
    Ok(ThumbStamp { file, source: item.path.clone(), fingerprint: item.source_fingerprint().copied(), identity })
}

pub(super) fn cache_identity(file: &Path) -> std::io::Result<CacheIdentity> {
    let meta = fs::symlink_metadata(file)?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.len() == 0
        || meta.len() > 8 * 1024 * 1024
        || file.canonicalize()? != file
    {
        return Err(std::io::Error::other("not an owned, bounded thumbnail"));
    }
    Ok(CacheIdentity { modified: meta.modified()?, length: meta.len(), device: meta.dev(), inode: meta.ino() })
}

fn read_pixels(file: &Path, expected: &CacheIdentity) -> Option<super::raster::Pixels> {
    let input = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(file).ok()?;
    let stat = input.metadata().ok()?;
    if !stat.is_file()
        || stat.nlink() != 1
        || stat.uid() != unsafe { libc::geteuid() }
        || stat.dev() != expected.device
        || stat.ino() != expected.inode
        || stat.len() != expected.length
        || stat.modified().ok() != Some(expected.modified)
    {
        return None;
    }
    let mut bytes = Vec::new();
    input.take(expected.length + 1).read_to_end(&mut bytes).ok()?;
    if u64::try_from(bytes.len()).ok()? != expected.length || cache_identity(file).ok().as_ref() != Some(expected) {
        return None;
    }
    let (image, cost) = super::workshop::preview::decode(&bytes, u32::from(thumb::MAX_PX))?;
    Some(super::raster::Pixels(image, cost))
}

pub(super) fn load_thumbnail(file: &Path) -> Option<(Retained<NSImage>, usize)> {
    let pixels = read_pixels(file, &cache_identity(file).ok()?)?;
    Some((NSImage::initWithCGImage_size(NSImage::alloc(), &pixels.0, CGSize::ZERO), pixels.1))
}

fn source_available(external: bool, availability: model::Availability) -> bool {
    availability != model::Availability::Unavailable && (!external || availability == model::Availability::Available)
}

fn fingerprint_time(time: model::FileTime) -> Option<SystemTime> {
    use std::time::Duration;
    let whole = Duration::from_secs(time.seconds.unsigned_abs());
    let nanos = Duration::from_nanos(u64::from(time.nanoseconds));
    let base = if time.seconds >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(whole)
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(whole)
    }?;
    base.checked_add(nanos)
}

const MENU_ICON: f64 = 16.0;

pub fn icon_image(icon: &str, icons_dir: &Path, size: f64) -> Option<Retained<NSImage>> {
    let image = match model::Icon::parse(icon)? {
        model::Icon::Symbol(name) => widgets::symbol(name, size * 0.8)?,
        model::Icon::Image(file) => load(&icons_dir.join(file))?,
    };
    if image.isTemplate() {
        return Some(image);
    }
    image.setSize(objc2_foundation::NSSize::new(size, size));
    return Some(image);
}

fn load(file: &Path) -> Option<Retained<NSImage>> {
    if !fs::symlink_metadata(file).is_ok_and(|note| note.is_file()) {
        return None;
    }
    return NSImage::initWithContentsOfFile(NSImage::alloc(), &widgets::raw(&file.to_string_lossy()));
}

#[allow(clippy::too_many_lines)]
pub fn build(app: &App, thumbs: &mut Thumbs, artwork: bool) -> Library {
    if app.persistence_status().recovery_required {
        thumbs.release_artwork();
        thumbs.weights.clear();
        return Library::recovery_projection();
    }
    let model = app.library();
    let defaults = app.settings();
    let unlocked = app.is_unlocked();
    let folders = app::visible_folders(model, unlocked);
    let folder_ids: Vec<Uuid> = folders.iter().map(|folder| folder.id).collect();
    let positions = folder_positions::index(folder_ids.iter().copied());
    let shown = app::visible_items(model, unlocked);
    let files = app.scene_files().is_some();
    let steam = Steam {
        jobs: app.workshop_jobs().into_iter().filter(|job| job.state.is_active()).collect(),
        owned: shown.iter().filter_map(|item| item.workshop).collect(),
        files,
        account: defaults.scenes.steam_account.clone(),
    };
    thumbs.keep(&shown);
    let items: Vec<Item> = shown
        .into_iter()
        .map(|item| {
            let geometry = item.geometry();
            let changed = item.volume.to_bits() != defaults.volume.to_bits()
                || item.speed.to_bits() != defaults.speed.to_bits()
                || !item.muted
                || item.mode != FillMode::Fill
                || item.modes.values().any(|stored| *stored != Geometry::default());
            let scene = item.kind == ItemKind::Scene;
            let fingerprint = item.source_fingerprint().copied();
            let available = source_available(item.is_external(), item.availability);
            // Linked sources are validated by the reference worker, not by
            // synchronously stat'ing the entire library on every UI refresh.
            let (modified, bytes) = if !available {
                thumbs.weights.remove(item.id);
                (None, 0)
            } else if let Some(fingerprint) = fingerprint {
                (fingerprint_time(fingerprint.modified), fingerprint.size)
            } else if artwork {
                thumbs.weights.get(app.paths(), item, app.library().visibility(item))
            } else {
                (None, 0)
            };
            let problem = if item.availability == model::Availability::Unavailable {
                Some(Problem::Failed("The wallpaper file is missing or is no longer safe to access.".into()))
            } else if scene && !files {
                Some(Problem::NoFiles)
            } else if item.needs_optimize
                && let Some(reason) = app.optimize_failure(item.id)
            {
                Some(Problem::NotOptimized(reason))
            } else {
                app.problem(item.id).map(Problem::Failed)
            };
            return Item {
                id: item.id,
                title: item.title.clone(),
                path: PathBuf::from(&item.path),
                kind: item.kind,
                folder: item.folder.and_then(|id| positions.get(&id).copied()),
                image: artwork.then(|| thumbs.cached(app, item)).flatten(),
                added: item.added_at,
                settings: Settings {
                    volume: f64::from(item.volume),
                    muted: item.muted,
                    speed: f64::from(item.speed),
                    mode: item.mode,
                    x: geometry.x,
                    y: geometry.y,
                    zoom: geometry.zoom,
                },
                modes: item.modes.clone(),
                changed,
                playable: item.is_playable(),
                reference: item.is_external(),
                availability: item.availability,
                source_fingerprint: fingerprint,
                media_revision: item.media_revision,
                optimizable: available && !item.is_external() && item.needs_optimize,
                progress: (available && !item.is_external() && item.needs_optimize)
                    .then(|| app.optimize_progress(item.id))
                    .flatten(),
                width: item.width,
                height: item.height,
                fps: item.fps,
                codec: item.codec.clone(),
                duration: item.duration,
                bytes,
                modified,
                hotkey: item.hotkey.as_ref().map(|bound| bound.combo.clone()),
                hotkey_scope: item.hotkey.as_ref().map_or_else(proto::HotkeyScope::default, |bound| bound.scope),
                hotkey_problem: app.item_hotkey_failure(item.id).map(ToString::to_string),
                sound: item.has_sound(),
                properties: item.properties.clone(),
                problem,
            };
        })
        .collect();

    thumbs.weights.start();
    let (spaces, current) = app.desktops();
    let primary_scope_available = app.primary_scope_available();
    let primary_playback_protected = app.primary_playback_protected();
    let primary_direct_assignment = !primary_playback_protected && app.primary_direct_assignment();
    let primary_item = if primary_scope_available {
        app.primary_visible_item().and_then(|id| items.iter().position(|item| item.id == id))
    } else {
        None
    };
    let placement = &model.placement;
    let playlists: Vec<Playlist> = app::visible_playlists(model, unlocked).into_iter().cloned().collect();
    let visible_binding = |id: PlaylistId| playlists.iter().any(|list| list.id == id).then_some(id);
    let mut playlist_bindings = Vec::new();
    let mut explicit_spaces = HashSet::new();
    if let Some(id) = placement.default.playlist {
        playlist_bindings.push((Target::All, visible_binding(id)));
    }
    for (index, space) in spaces.iter().enumerate() {
        if placement.spaces.get(space).is_some_and(|entry| entry.item.is_some() || entry.playlist.is_some()) {
            explicit_spaces.insert(index);
        }
        if let Some(id) = placement.spaces.get(space).and_then(|assignment| assignment.playlist) {
            playlist_bindings.push((Target::Desktop(index), visible_binding(id)));
        }
    }
    let position = |id: Option<ItemId>, space: Option<&str>| {
        let id = id?;
        let shown = if unlocked || !model.is_private_id(id) {
            id
        } else if app.reveals_desktop() {
            return None;
        } else {
            model.replacement(space)?
        };
        return items.iter().position(|item| item.id == shown);
    };
    let mut assignments: Vec<(Target, usize)> = Vec::new();
    let default = if placement.default.playlist.is_some() {
        model.resolve(None, app.reveals_desktop()).and_then(|id| items.iter().position(|item| item.id == id))
    } else {
        position(placement.default.item, None)
    };
    if let Some(index) = default {
        assignments.push((Target::All, index));
    }
    for (space, uuid) in spaces.iter().enumerate() {
        let assigned = placement.spaces.get(uuid);
        let index = if assigned.is_some_and(|assignment| assignment.playlist.is_some()) {
            model.resolve(Some(uuid), app.reveals_desktop()).and_then(|id| items.iter().position(|item| item.id == id))
        } else {
            position(assigned.and_then(|assignment| assignment.item), Some(uuid.as_str()))
        };
        if let Some(index) = index {
            assignments.push((Target::Desktop(space), index));
        }
    }
    let chosen = model.lock_screen();
    let lock = chosen.and_then(|lock| {
        let index = items.iter().position(|item| item.id == lock.item)?;
        assignments.push((Target::Lock, index));
        let entry = model.items.iter().find(|entry| entry.id == lock.item)?;
        // Nothing is drawn while the Lock Screen keeps a picture of macOS.
        let image =
            artwork.then(|| thumbs.still(app, entry, lock.time)).flatten().or_else(|| items[index].image.clone());
        return Some(Lock { time: f64::from(lock.time), image });
    });
    if lock.is_none() || !artwork {
        thumbs.lock = None;
    }
    let downloads = download_rows(app, &steam.jobs);
    let status = app.wallpaper_status().filter(|_| primary_scope_available).map(|status| Status {
        state: status.state,
        reason: status.reason.map(|reason| (reason.brief(), reason.localized())),
        sound: status.sound,
    });

    let next_playlist_item = app.playlist_next_preview().filter(|id| {
        primary_scope_available
            && !primary_playback_protected
            && !primary_direct_assignment
            && items.iter().any(|item| item.id == *id)
    });
    let playlist_hotkey_failures = playlists
        .iter()
        .filter_map(|list| app.playlist_hotkey_failure(list.id).map(|error| (list.id, error.to_owned())))
        .collect();
    return Library {
        items,
        lock,
        lock_explicit: chosen.is_some(),
        folders: folders.iter().map(|folder| folder.name.clone()).collect(),
        folder_ids,
        playlists,
        playlist_bindings,
        explicit_spaces,
        icons: folders.iter().map(|folder| folder.icon.clone()).collect(),
        icons_dir: app.paths().icons_dir(),
        locks: folders.iter().map(|folder| FolderLock { locked: folder.locked, hidden: folder.hidden }).collect(),
        unlocked,
        has_locked: model.folders.iter().any(|folder| folder.locked),
        desktops: spaces.len(),
        current,
        primary_scope_available,
        primary_direct_assignment,
        primary_playback_protected,
        primary_typed_pause_allowed: app.primary_typed_pause_allowed(),
        paused_by_user: !primary_playback_protected && app.paused_by_user(),
        primary_item,
        next_change: app
            .next_change()
            .filter(|_| primary_scope_available && !primary_playback_protected && !primary_direct_assignment),
        next_playlist_item,
        waiting_playlist_video: primary_scope_available
            && !primary_playback_protected
            && !primary_direct_assignment
            && app.playlist_waiting_video(),
        playlist_hotkey_failures,
        spaces,
        primary_ticket: app.primary_scope_ticket(),
        assignments,
        downloads,
        status,
        steam,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSSize;

    #[test]
    fn recovery_projection_never_contains_item_folder_schedule_or_assignment_metadata() {
        let library = Library::recovery_projection();
        assert!(library.items.is_empty() && library.folder_ids.is_empty() && library.folders.is_empty());
        assert!(library.playlists.is_empty() && library.playlist_bindings.is_empty());
        assert!(library.assignments.is_empty() && library.lock.is_none() && !library.lock_explicit);
        assert!(library.lock_reference_id().is_none());
        assert!(library.shown(Target::Desktop(0)).is_none() && library.next_playlist_item.is_none());
        assert!(library.status.is_none() && library.downloads.is_empty());
        assert!(library.steam.jobs.is_empty() && library.steam.owned.is_empty() && library.steam.account.is_none());
        assert!(!library.unlocked && library.icons_dir.as_os_str().is_empty());
    }

    #[test]
    fn no_qualified_primary_never_falls_through_to_saved_global_as_current() {
        let mut library = Library::recovery_projection();
        library.assignments.push((Target::All, 0));
        library.current = 0;
        assert!(library.current_wallpaper().is_none());
        assert!(library.effective(library.current).is_none());
        assert_eq!(library.effective_binding(Target::Desktop(library.current)), PlaylistBinding::Unbound);
        // Follow is explicitly illustrative when no actual primary is
        // qualified; the underlying saved desired default is unchanged.
        assert_eq!(library.shown(Target::Lock), Some(0));
        library.primary_scope_available = true;
        assert_eq!(library.effective(library.current), Some(0));
        // Qualified runtime global still needs an exact visible live item.
        assert!(library.current_wallpaper().is_none());
    }

    #[test]
    fn typed_and_protected_primary_do_not_project_unrelated_legacy_playlist_transport() {
        let mut library = Library::recovery_projection();
        let id = Uuid::new_v4();
        library.primary_scope_available = true;
        library.playlist_bindings.push((Target::All, Some(id)));
        assert_eq!(library.playback_binding(), PlaylistBinding::Visible(id));
        assert!(library.transport_available() && library.pause_available());
        library.primary_direct_assignment = true;
        assert_eq!(library.playback_binding(), PlaylistBinding::Unbound);
        assert!(library.effective_playlist(library.current).is_none());
        assert!(!library.transport_available() && !library.pause_available());
        library.primary_typed_pause_allowed = true;
        assert!(library.pause_available() && !library.transport_available());
        library.primary_direct_assignment = false;
        library.primary_playback_protected = true;
        assert_eq!(library.playback_binding(), PlaylistBinding::Sealed);
        assert!(!library.transport_available() && !library.pause_available());
        assert!(library.effective_playlist(library.current).is_none());
    }

    #[test]
    fn explicit_empty_or_hidden_playlist_never_appears_as_default_wallpaper() {
        assert_eq!(explicit_or_default(true, None, Some(3)), None);
        assert_eq!(explicit_or_default(true, Some(2), Some(3)), Some(2));
        assert_eq!(explicit_or_default(false, None, Some(3)), Some(3));
    }

    #[test]
    fn unavailable_sources_never_authorize_artwork_or_metadata() {
        use model::Availability::{Available, Unavailable, Unknown};
        assert!(!source_available(false, Unavailable));
        assert!(!source_available(true, Unavailable));
        assert!(!source_available(true, Unknown));
        assert!(source_available(true, Available));
        assert!(source_available(false, Available));
        assert!(source_available(false, Unknown));
    }

    #[test]
    fn bounded_cache_load_rejects_aliases_and_downsamples_real_pixels() {
        use objc2_core_foundation::{CFMutableData, CFString};
        use objc2_image_io::CGImageDestination;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let file = root.join("cache.jpg");
        let source = crate::media::orient::image_from_pixels(960, 480, &vec![128u8; 960 * 480 * 4]).unwrap();
        let data = CFMutableData::new(None, 0).unwrap();
        let png = CFString::from_str("public.png");
        let dest = unsafe { CGImageDestination::with_data(&data, &png, 1, None) }.unwrap();
        unsafe { dest.add_image(&source, None) };
        assert!(unsafe { dest.finalize() });
        let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap()) };
        fs::write(&file, bytes).unwrap();
        let first = cache_identity(&file).unwrap();
        let (image, cost) = load_thumbnail(&file).unwrap();
        let size = image.size();
        assert!((size.width - 480.0).abs() < 0.01 && (size.height - 240.0).abs() < 0.01);
        assert!((480 * 240 * 4..=480 * 480 * 4).contains(&cost));
        assert_eq!(cache_identity(&file).unwrap(), first);
        let hard = root.join("hard.jpg");
        fs::hard_link(&file, &hard).unwrap();
        assert!(cache_identity(&file).is_err() && cache_identity(&hard).is_err());
        fs::remove_file(hard).unwrap();
        let alias = root.join("alias.jpg");
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        assert!(cache_identity(&alias).is_err());
        fs::remove_file(&file).unwrap();
        fs::File::create(&file).unwrap().set_len(8 * 1024 * 1024 + 1).unwrap();
        assert!(cache_identity(&file).is_err());
    }

    #[test]
    fn closing_library_drops_artwork_but_keeps_cheap_size_metadata() {
        let id = Uuid::new_v4();
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(1.0, 1.0));
        let mut thumbs = Thumbs::default();
        thumbs.images.insert(
            id,
            ThumbImage {
                stamp: ThumbStamp {
                    file: PathBuf::from("thumb"),
                    source: "source".into(),
                    fingerprint: None,
                    identity: CacheIdentity { modified: SystemTime::UNIX_EPOCH, length: 1, device: 1, inode: 1 },
                },
                image: image.clone(),
                bytes: 4,
            },
        );
        thumbs.lock = Some((PathBuf::from("still"), image));
        let paths = crate::paths::Paths::at(PathBuf::from("fixture"));
        let item = super::super::weights::test_item(id);
        thumbs.weights.get(&paths, &item, crate::paths::Visibility::Public);
        thumbs.release_artwork();
        assert!(thumbs.images.is_empty());
        assert!(thumbs.lock.is_none());
        assert_eq!(thumbs.weights.queued(), 1);
        thumbs.weights.get(&paths, &item, crate::paths::Visibility::Public);
        assert_eq!(thumbs.weights.queued(), 1);
        assert_eq!(thumbs.evicted, 1);
    }
}

#[cfg(test)]
#[path = "view_lock_reference_stress.rs"]
mod view_lock_reference_stress;
