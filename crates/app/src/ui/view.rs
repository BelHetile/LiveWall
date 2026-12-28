use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use proto::{FillMode, Geometry};
use serde_json::Value;
use uuid::Uuid;

use crate::app::{self, App};
use crate::engine::still;
use crate::media::thumb;
use crate::model::{self, ItemId, ItemKind, Playlist, PlaylistId};
use crate::paths::DirKind;
use crate::steam::{JobReport, Phase};
use crate::ui::state::Scope;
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

#[derive(Clone, PartialEq, Eq)]
pub enum Problem {
    NoFiles,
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

impl Target {
    const LOCK: isize = -3;

    pub fn tag(self) -> isize {
        return match self {
            Target::All => Scope::All.tag(),
            Target::Desktop(space) => Scope::Space(space).tag(),
            Target::Lock => Self::LOCK,
        };
    }

    pub fn from_tag(tag: isize) -> Self {
        return match Scope::from_tag(tag) {
            _ if tag == Self::LOCK => Target::Lock,
            Scope::All => Target::All,
            Scope::Space(space) => Target::Desktop(space),
        };
    }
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
    // Generic existence only; a sealed custom lock never exposes its item ID.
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
    pub desktops: usize,
    pub current: usize,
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

    pub fn effective_binding(&self, target: Target) -> PlaylistBinding {
        match target {
            Target::Desktop(space) if !self.explicit_spaces.contains(&space) => self.playlist_for(Target::All),
            other => self.playlist_for(other),
        }
    }

    pub fn effective_playlist(&self, space: usize) -> Option<PlaylistId> {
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
        explicit_or_default(
            self.explicit_spaces.contains(&space),
            self.find(Target::Desktop(space)),
            self.find(Target::All),
        )
    }

    // What a desktop or the lock screen shows; the lock screen follows the desktop until it gets its own.
    pub fn shown(&self, target: Target) -> Option<usize> {
        return match target {
            Target::All => self.find(Target::All),
            Target::Desktop(space) => self.effective(space),
            Target::Lock if self.lock_explicit => self.find(Target::Lock),
            Target::Lock => self.effective(self.current),
        };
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

#[derive(Default)]
pub struct Thumbs {
    images: HashMap<ItemId, (PathBuf, SystemTime, Retained<NSImage>)>,
    lock: Option<(PathBuf, Retained<NSImage>)>,
    requested: HashMap<ItemId, PathBuf>,
    weights: HashMap<ItemId, (Option<SystemTime>, u64)>,
}

impl Thumbs {
    pub fn release_artwork(&mut self) {
        self.images.clear();
        self.lock = None;
        // Keep cheap request/size bookkeeping so reopening doesn't launch duplicate work.
    }

    fn image(&mut self, app: &App, item: &model::Item) -> Option<Retained<NSImage>> {
        if !source_available(item.is_external(), item.availability) {
            self.images.remove(&item.id);
            self.requested.remove(&item.id);
            return None;
        }
        let Ok(directory) = app.paths().owned_cache_dir(DirKind::Thumbs, app.library().visibility(item)) else {
            self.images.remove(&item.id);
            self.requested.remove(&item.id);
            return None;
        };
        let file = thumb::item_file(&directory, item);
        let Ok(stamp) = fs::symlink_metadata(&file).and_then(|meta| {
            if meta.is_file() { meta.modified() } else { Err(std::io::Error::other("not a regular thumbnail")) }
        }) else {
            self.images.remove(&item.id);
            if self.requested.get(&item.id) != Some(&file) {
                self.requested.insert(item.id, file);
                app.ensure_thumbnail(item);
            }
            return None;
        };
        if let Some((cached, seen, image)) = self.images.get(&item.id)
            && *cached == file
            && *seen == stamp
        {
            return Some(image.clone());
        }
        let image = load(&file)?;
        self.images.insert(item.id, (file, stamp, image.clone()));
        Some(image)
    }

    // Counting the files of a folder takes a while, so it is done once per change.
    fn weight(&mut self, app: &App, item: &model::Item) -> (Option<SystemTime>, u64) {
        // Never follow a serialized external/forged directory. Verify the
        // current managed UUID path and owner before even reading its size.
        if item.is_external() || !source_available(false, item.availability) {
            self.weights.remove(&item.id);
            return (None, 0);
        }
        let Ok(path) = app.paths().managed_item_path(item, app.library().visibility(item)) else {
            self.weights.remove(&item.id);
            return (None, 0);
        };
        let Ok(note) = fs::symlink_metadata(&path) else { return (None, 0) };
        let modified = note.modified().ok();
        if !note.is_dir() {
            return (modified, note.len());
        }
        let known = self.weights.get(&item.id).copied().filter(|(seen, _)| *seen == modified);
        return known.unwrap_or_else(|| {
            let counted = (modified, scene::bundle::weight(&path));
            self.weights.insert(item.id, counted);
            return counted;
        });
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
        let image = load(&file)?;
        self.lock = Some((file, image.clone()));
        return Some(image);
    }

    fn keep(&mut self, shown: &[&model::Item]) {
        let known: HashSet<ItemId> = shown.iter().map(|item| item.id).collect();
        self.images.retain(|id, _| known.contains(id));
        self.weights.retain(|id, _| known.contains(id));
        self.requested.retain(|id, _| known.contains(id));
    }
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
    let model = app.library();
    let defaults = app.settings();
    let unlocked = app.is_unlocked();
    let folders = app::visible_folders(model, unlocked);
    let folder_ids: Vec<Uuid> = folders.iter().map(|folder| folder.id).collect();
    let files = app.scene_files().is_some();
    let steam = Steam {
        jobs: app.workshop_jobs().into_iter().filter(|job| job.state.is_active()).collect(),
        owned: app::visible_items(model, unlocked).iter().filter_map(|item| item.workshop).collect(),
        files,
        account: defaults.scenes.steam_account.clone(),
    };
    let shown = app::visible_items(model, unlocked);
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
                (None, 0)
            } else if let Some(fingerprint) = fingerprint {
                (fingerprint_time(fingerprint.modified), fingerprint.size)
            } else if artwork {
                thumbs.weight(app, item)
            } else {
                (None, 0)
            };
            let problem = if item.availability == model::Availability::Unavailable {
                Some(Problem::Failed("The wallpaper file is missing or is no longer safe to access.".into()))
            } else if scene && !files {
                Some(Problem::NoFiles)
            } else {
                app.problem(item.id).map(Problem::Failed)
            };
            return Item {
                id: item.id,
                title: item.title.clone(),
                path: PathBuf::from(&item.path),
                kind: item.kind,
                folder: item.folder.and_then(|id| folder_ids.iter().position(|candidate| *candidate == id)),
                image: artwork.then(|| thumbs.image(app, item)).flatten(),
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

    let (spaces, current) = app.desktops();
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
    let lock = placement.lock.and_then(|lock| {
        let index = items.iter().position(|item| item.id == lock.item)?;
        assignments.push((Target::Lock, index));
        let entry = model.items.iter().find(|entry| entry.id == lock.item)?;
        let image = artwork.then(|| thumbs.still(app, entry, lock.time)).flatten();
        return Some(Lock { time: f64::from(lock.time), image });
    });
    let downloads = app
        .download_progress()
        .iter()
        .map(Download::from_report)
        .chain(std::iter::repeat_with(Download::preparing).take(app.preparing_downloads()))
        .chain(steam.jobs.iter().map(Download::from_job))
        .collect();
    let status = app.wallpaper_status().map(|status| Status {
        state: status.state,
        reason: status.reason.map(|reason| (reason.brief(), reason.localized())),
        sound: status.sound,
    });

    let next_playlist_item = app.playlist_next_preview().filter(|id| items.iter().any(|item| item.id == *id));
    let playlist_hotkey_failures = playlists
        .iter()
        .filter_map(|list| app.playlist_hotkey_failure(list.id).map(|error| (list.id, error.to_owned())))
        .collect();
    return Library {
        items,
        lock,
        lock_explicit: placement.lock.is_some(),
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
        next_change: app.next_change(),
        next_playlist_item,
        waiting_playlist_video: app.playlist_waiting_video(),
        playlist_hotkey_failures,
        spaces,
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
    fn closing_library_drops_artwork_but_keeps_thumbnail_job_bookkeeping() {
        let id = Uuid::new_v4();
        let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(1.0, 1.0));
        let mut thumbs = Thumbs::default();
        thumbs.images.insert(id, (PathBuf::from("thumb"), SystemTime::UNIX_EPOCH, image.clone()));
        thumbs.lock = Some((PathBuf::from("still"), image));
        thumbs.requested.insert(id, PathBuf::from("thumb"));
        thumbs.weights.insert(id, (Some(SystemTime::UNIX_EPOCH), 42));

        thumbs.release_artwork();
        assert!(thumbs.images.is_empty());
        assert!(thumbs.lock.is_none());
        assert!(thumbs.requested.contains_key(&id));
        assert_eq!(thumbs.weights[&id].1, 42);
    }
}
