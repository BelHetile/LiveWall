use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::NSImage;
use proto::{ApplyTarget, FillMode, Geometry, HotkeyScope, PropertyReport};
use uuid::Uuid;

use crate::app::{self, App};
use crate::engine::display::Display;
use crate::engine::scene::SceneUiState;
use crate::engine::still;
use crate::media::thumb;
use crate::model::{self, ItemId, ItemKind};
use crate::paths::DirKind;
use crate::platform::audio::CaptureStatus;
use crate::playlist::{self, EntryId, PlaylistId};
use crate::ui::ns;
use crate::ui::state::Scope;

const MAX_STRETCH: f64 = 1.25;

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
    pub used: Option<jiff::Timestamp>,
    pub favorite: bool,
    pub fits: bool,
    pub settings: Settings,
    pub modes: BTreeMap<FillMode, Geometry>,
    pub changed: bool,
    pub playable: bool,
    pub optimizable: bool,
    pub progress: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: Option<String>,
    pub duration: f64,
    pub bytes: u64,
    pub hotkey: Option<(String, HotkeyScope)>,
    pub hotkey_problem: Option<String>,
    pub scene_state: Option<SceneUiState>,
    pub audio_status: CaptureStatus,
    pub properties: Vec<PropertyReport>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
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
            crate::download::Phase::Downloading
                if report.progress > 0.0 || report.speed.is_some() =>
            {
                Stage::Downloading
            }
            crate::download::Phase::Merging => Stage::Merging,
            crate::download::Phase::Importing => Stage::Importing,
            _ => Stage::Preparing,
        };
        return Self {
            stage,
            percent: report.progress,
            speed: report.speed,
            eta: report.eta,
        };
    }

    fn preparing() -> Self {
        return Self {
            stage: Stage::Preparing,
            percent: 0.0,
            speed: None,
            eta: None,
        };
    }
}

#[derive(Clone, Copy)]
pub struct FolderLock {
    pub locked: bool,
    pub hidden: bool,
}

pub struct Entry {
    pub id: EntryId,
    pub item: usize,
    pub at: usize,
}

pub struct Playlist {
    pub model: playlist::Playlist,
    pub entries: Vec<Entry>,
    pub playable: usize,
    pub hotkey_problem: Option<String>,
}

impl Playlist {
    pub fn holds(&self, item: usize) -> bool {
        return self.entries.iter().any(|entry| entry.item == item);
    }
}

pub struct Run {
    pub target: ApplyTarget,
    pub playlist: PlaylistId,
    pub entry: EntryId,
}

#[allow(clippy::struct_excessive_bools)]
pub struct Library {
    pub items: Vec<Item>,
    pub lock: Option<Lock>,
    pub linked: bool,
    pub folders: Vec<String>,
    pub folder_ids: Vec<Uuid>,
    pub icons: Vec<Option<String>>,
    pub colors: Vec<Option<String>>,
    pub counts: Vec<usize>,
    pub icons_dir: PathBuf,
    pub locks: Vec<FolderLock>,
    pub unlocked: bool,
    pub has_locked: bool,
    pub spaces: Vec<String>,
    pub desktops: usize,
    pub assignments: Vec<(Target, usize)>,
    pub playlists: Vec<Playlist>,
    pub runs: Vec<Run>,
    pub running: Vec<Option<usize>>,
    pub downloads: Vec<Download>,
    pub status: Option<Status>,
}

pub struct Status {
    pub state: crate::app::PlayState,
    pub reason: Option<(String, String)>,
    pub sound: Option<crate::app::Sound>,
    pub scene: Option<SceneUiState>,
}

impl Library {
    pub fn markers(&self, item: usize) -> Vec<Target> {
        return self
            .assignments
            .iter()
            .filter(|(_, index)| *index == item)
            .map(|(target, _)| *target)
            .collect();
    }

    pub fn find(&self, target: Target) -> Option<usize> {
        return self
            .assignments
            .iter()
            .find(|(candidate, _)| *candidate == target)
            .map(|(_, index)| *index);
    }

    pub fn showing(&self, scope: Scope) -> Vec<Target> {
        return match scope {
            Scope::All => self
                .assignments
                .iter()
                .map(|(target, _)| *target)
                .filter(|target| *target != Target::Lock)
                .collect(),
            Scope::Space(space) => [Target::Desktop(space), Target::All]
                .into_iter()
                .find(|target| self.find(*target).is_some())
                .into_iter()
                .collect(),
        };
    }

    pub fn effective(&self, space: usize) -> Option<usize> {
        return self
            .find(Target::Desktop(space))
            .or_else(|| self.find(Target::All));
    }

    pub fn desktops(&self, scope: Scope) -> Vec<(usize, Option<usize>)> {
        let spaces: Vec<usize> = match scope {
            Scope::All => (0..self.desktops).collect(),
            Scope::Space(space) => vec![space],
        };
        return spaces
            .into_iter()
            .map(|space| (space, self.effective(space)))
            .collect();
    }

    pub fn lock(&self) -> Option<usize> {
        return self.find(Target::Lock);
    }

    pub fn position(&self, id: ItemId) -> Option<usize> {
        return self.items.iter().position(|item| item.id == id);
    }

    pub fn playlist(&self, id: Option<PlaylistId>) -> Option<&Playlist> {
        let id = id?;
        return self
            .playlists
            .iter()
            .find(|playlist| playlist.model.id == id);
    }

    pub fn runs(&self, scope: Scope) -> Vec<&Run> {
        return match scope {
            Scope::All => self.runs.iter().collect(),
            Scope::Space(space) => self
                .running
                .get(space)
                .copied()
                .flatten()
                .and_then(|index| self.runs.get(index))
                .into_iter()
                .collect(),
        };
    }

    pub fn playing(&self, scope: Scope, playlist: PlaylistId) -> Vec<&Run> {
        let mut runs = self.runs(scope);
        runs.retain(|run| run.playlist == playlist);
        return runs;
    }

    pub fn target(&self, scope: Scope) -> Option<ApplyTarget> {
        return match scope {
            Scope::All => Some(ApplyTarget::Default),
            Scope::Space(space) => self.spaces.get(space).map(|space| ApplyTarget::Space {
                space: space.clone(),
            }),
        };
    }

    pub fn sealed(&self, folder: usize) -> bool {
        return !self.unlocked && self.locks.get(folder).is_some_and(|lock| lock.locked);
    }
}

#[derive(Default)]
pub struct Thumbs {
    images: HashMap<ItemId, (SystemTime, Retained<NSImage>)>,
    stills: HashMap<PathBuf, Retained<NSImage>>,
    requested: HashSet<ItemId>,
}

impl Thumbs {
    fn image(&mut self, app: &App, item: &model::Item) -> Option<Retained<NSImage>> {
        let file = thumb::file(
            &app.paths()
                .dir_for(DirKind::Thumbs, app.library().visibility(item)),
            item.id,
        );
        let Ok(stamp) = fs::metadata(&file).and_then(|meta| meta.modified()) else {
            if self.requested.insert(item.id) {
                app.ensure_thumbnail(item);
            }
            return None;
        };
        if let Some((seen, image)) = self.images.get(&item.id)
            && *seen == stamp
        {
            return Some(image.clone());
        }
        let image = load(&file)?;
        self.images.insert(item.id, (stamp, image.clone()));
        return Some(image);
    }

    fn still(&mut self, app: &App, item: &model::Item, time: f32) -> Option<Retained<NSImage>> {
        let key = still::cache_key(&item.path, still::mtime_secs(&item.path), f64::from(time));
        let file = still::cache_file(
            &app.paths()
                .dir_for(DirKind::Stills, app.library().visibility(item)),
            &key,
        );
        if let Some(image) = self.stills.get(&file) {
            return Some(image.clone());
        }
        let image = load(&file)?;
        self.stills.insert(file, image.clone());
        return Some(image);
    }
}

thread_local! {
    static IMAGES: RefCell<HashMap<PathBuf, (SystemTime, Retained<NSImage>)>> = RefCell::new(HashMap::new());
}

fn load(file: &Path) -> Option<Retained<NSImage>> {
    return NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(&file.to_string_lossy()));
}

pub fn icon_file(file: &Path) -> Option<Retained<NSImage>> {
    let modified = fs::metadata(file).and_then(|meta| meta.modified()).ok()?;
    let cached = IMAGES.with_borrow(|cache| {
        let (seen, image) = cache.get(file)?;
        return (*seen == modified).then(|| image.clone());
    });
    if cached.is_some() {
        return cached;
    }
    let image = load(file)?;
    IMAGES.with_borrow_mut(|cache| cache.insert(file.to_path_buf(), (modified, image.clone())));
    return Some(image);
}

fn playlists(app: &App, items: &[Item]) -> Vec<Playlist> {
    let places: HashMap<ItemId, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.id, index))
        .collect();
    return app
        .library()
        .playlists
        .iter()
        .map(|playlist| {
            let entries: Vec<Entry> = playlist
                .entries
                .iter()
                .enumerate()
                .filter_map(|(at, entry)| {
                    let item = places.get(&entry.item).copied()?;
                    return Some(Entry {
                        id: entry.id,
                        item,
                        at,
                    });
                })
                .collect();
            return Playlist {
                playable: entries
                    .iter()
                    .filter(|entry| items[entry.item].playable)
                    .count(),
                entries,
                hotkey_problem: app
                    .playlist_hotkey_failure(playlist.id)
                    .map(ToString::to_string),
                model: playlist.clone(),
            };
        })
        .collect();
}

fn runs(app: &App, spaces: &[String]) -> (Vec<Run>, Vec<Option<usize>>) {
    let placement = &app.library().placement;
    let own = spaces.iter().filter_map(|space| {
        let run = placement.runs.get(space)?;
        let target = ApplyTarget::Space {
            space: space.clone(),
        };
        return Some((target, run));
    });
    let runs: Vec<Run> = placement
        .run
        .iter()
        .map(|run| (ApplyTarget::Default, run))
        .chain(own)
        .map(|(target, run)| Run {
            target,
            playlist: run.playlist,
            entry: run.entry,
        })
        .collect();
    let running = spaces
        .iter()
        .map(|space| {
            let target = app.run_target(Some(space))?;
            return runs.iter().position(|run| run.target == target);
        })
        .collect();
    return (runs, running);
}

fn fits(item: &model::Item, screen: Option<&Display>) -> bool {
    let Some(screen) = screen.filter(|_| item.width > 0 && item.height > 0) else {
        return true;
    };
    let size = screen.frame.size;
    let stretch = (size.width * screen.scale / f64::from(item.width))
        .max(size.height * screen.scale / f64::from(item.height));
    return stretch <= MAX_STRETCH;
}

fn item_properties(app: &App, id: ItemId) -> Vec<PropertyReport> {
    let Some(entry) = app.library().item(id) else {
        return Vec::new();
    };
    if !matches!(entry.kind, ItemKind::Scene | ItemKind::Web) {
        return Vec::new();
    }
    return crate::properties::Schema::load(Path::new(&entry.path))
        .report(&entry.properties, crate::i18n::language());
}

pub fn load_properties(app: &App, library: &mut Library, id: Option<ItemId>) {
    let Some(id) = id else {
        return;
    };
    let Some(item) = library.items.iter_mut().find(|item| item.id == id) else {
        return;
    };
    item.properties = item_properties(app, id);
}

#[allow(clippy::too_many_lines)]
pub fn build(app: &App, thumbs: &mut Thumbs, selected: Option<ItemId>) -> Library {
    let model = app.library();
    let defaults = app.settings();
    let unlocked = app.is_unlocked();
    let folders = app::visible_folders(model, unlocked);
    let screen = MainThreadMarker::new().map(Display::main);
    let folder_ids: Vec<Uuid> = folders.iter().map(|folder| folder.id).collect();
    let items: Vec<Item> = app::visible_items(model, unlocked)
        .into_iter()
        .map(|item| {
            let geometry = item.geometry();
            let changed = item.volume.to_bits() != defaults.volume.to_bits()
                || item.speed.to_bits() != defaults.speed.to_bits()
                || !item.muted
                || item.mode != FillMode::Fill
                || item
                    .modes
                    .values()
                    .any(|stored| *stored != Geometry::default());
            return Item {
                id: item.id,
                title: item.title.clone(),
                path: PathBuf::from(&item.path),
                kind: item.kind,
                folder: item
                    .folder
                    .and_then(|id| folder_ids.iter().position(|candidate| *candidate == id)),
                image: thumbs.image(app, item),
                added: item.added_at,
                used: item.used_at,
                favorite: item.favorite,
                fits: fits(item, screen.as_ref()),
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
                playable: item.playable,
                optimizable: item.needs_optimize,
                progress: item
                    .needs_optimize
                    .then(|| app.optimize_progress(item.id))
                    .flatten(),
                width: item.width,
                height: item.height,
                fps: item.fps,
                codec: item.codec.clone(),
                duration: item.duration,
                bytes: item.bytes.unwrap_or_else(|| {
                    return fs::metadata(&item.path).map_or(0, |meta| meta.len());
                }),
                hotkey: item
                    .hotkey
                    .as_ref()
                    .map(|bound| (crate::hotkey::display(&bound.combo), bound.scope)),
                hotkey_problem: app.item_hotkey_failure(item.id).map(ToString::to_string),
                scene_state: app.scene_state(item.id).cloned(),
                audio_status: app.audio_status().clone(),
                properties: if selected == Some(item.id)
                    && matches!(item.kind, ItemKind::Scene | ItemKind::Web)
                {
                    crate::properties::Schema::load(Path::new(&item.path))
                        .report(&item.properties, crate::i18n::language())
                } else {
                    Vec::new()
                },
            };
        })
        .collect();

    let (spaces, _) = app.desktops();
    let placement = &model.placement;
    let position = |id: Option<ItemId>, space: Option<&str>| {
        let id = id?;
        let shown = if unlocked || !model.is_private_id(id) {
            id
        } else {
            model.replacement(space)?
        };
        return items.iter().position(|item| item.id == shown);
    };
    let mut assignments: Vec<(Target, usize)> = Vec::new();
    if let Some(index) = position(placement.default.item, None) {
        assignments.push((Target::All, index));
    }
    for (space, uuid) in spaces.iter().enumerate() {
        let assigned = placement
            .spaces
            .get(uuid)
            .and_then(|assignment| assignment.item);
        if let Some(index) = position(assigned, Some(uuid.as_str())) {
            assignments.push((Target::Desktop(space), index));
        }
    }
    let followed = || model.followed(&spaces, unlocked);
    let lock = placement.lock.or_else(followed).and_then(|lock| {
        let index = items.iter().position(|item| item.id == lock.item)?;
        assignments.push((Target::Lock, index));
        let entry = model.item(lock.item)?;
        let image = thumbs.still(app, entry, lock.time);
        return Some(Lock {
            time: f64::from(lock.time),
            image,
        });
    });
    let downloads = app
        .download_progress()
        .iter()
        .map(Download::from_report)
        .chain(std::iter::repeat_with(Download::preparing).take(app.preparing_downloads()))
        .collect();
    let status = app.wallpaper_status().map(|status| Status {
        state: status.state,
        reason: status
            .reason
            .map(|reason| (reason.brief(), reason.localized())),
        sound: status.sound,
        scene: status.scene,
    });

    let (runs, running) = runs(app, &spaces);

    return Library {
        playlists: playlists(app, &items),
        runs,
        running,
        lock,
        linked: placement.lock.is_none(),
        folders: folders.iter().map(|folder| folder.name.clone()).collect(),
        counts: (0..folder_ids.len())
            .map(|folder| {
                items
                    .iter()
                    .filter(|item| item.folder == Some(folder))
                    .count()
            })
            .collect(),
        icons: folders.iter().map(|folder| folder.icon.clone()).collect(),
        colors: folders.iter().map(|folder| folder.color.clone()).collect(),
        folder_ids,
        items,
        icons_dir: app.paths().icons_dir(),
        locks: folders
            .iter()
            .map(|folder| FolderLock {
                locked: folder.locked,
                hidden: folder.hidden,
            })
            .collect(),
        unlocked,
        has_locked: model.folders.iter().any(|folder| folder.locked),
        desktops: spaces.len(),
        spaces,
        assignments,
        downloads,
        status,
    };
}
